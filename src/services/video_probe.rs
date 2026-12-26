use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

static FFMPEG_THUMB_SPAWN_COUNT: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static THREAD_FFMPEG_THUMB_SPAWN_COUNT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Returns the total number of automatic `ffmpeg` thumbnail extraction processes spawned in-process.
pub fn ffmpeg_thumb_spawn_count() -> u64 {
    FFMPEG_THUMB_SPAWN_COUNT.load(Ordering::Relaxed)
}

/// Returns the number of automatic `ffmpeg` thumbnail extraction processes spawned on the current thread.
pub fn thread_ffmpeg_thumb_spawn_count() -> u64 {
    THREAD_FFMPEG_THUMB_SPAWN_COUNT.with(|c| c.get())
}

#[derive(Debug)]
enum CommandRunError {
    NotFound(String),
    Cancelled,
    TimedOut,
    Io(String),
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
}

fn run_command_with_timeout_and_cancel(
    mut cmd: Command,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<Output, CommandRunError> {
    if is_cancelled(cancel) {
        return Err(CommandRunError::Cancelled);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(CommandRunError::NotFound(e.to_string()));
        }
        Err(e) => {
            return Err(CommandRunError::Io(e.to_string()));
        }
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });

    let started = Instant::now();
    let status = loop {
        if is_cancelled(cancel) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_thread.join();
            let _ = err_thread.join();
            return Err(CommandRunError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return Err(CommandRunError::TimedOut);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(CommandRunError::Io(e.to_string()));
            }
        }
    };

    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

#[derive(Debug, Clone)]
pub struct VideoMetadata {
    pub width: u32,
    pub height: u32,
    pub duration_secs: f64,
    pub file_size_bytes: u64,
    pub video_format: String,
    pub has_audio: bool,
}

#[derive(Deserialize)]
struct FfprobeOutput {
    #[serde(default)]
    streams: Vec<FfprobeStream>,
    #[serde(default)]
    format: Option<FfprobeFormat>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    #[serde(default)]
    codec_type: String,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    duration: Option<String>,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    #[serde(default)]
    format_name: String,
    #[serde(default)]
    duration: Option<String>,
    #[serde(default)]
    size: Option<String>,
}

pub fn validate_video_extension(path: &Path) -> Result<&'static str, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "m4v" => Ok("MP4"),
        "webm" => Ok("WEBM"),
        _ => Err("Unsupported video format. Please choose an MP4 or WebM video.".to_string()),
    }
}

/// Computes a fast deterministic content-based live wallpaper ID (`live-<12 hex chars>`)
/// by hashing file size + up to 256 KB slices from head, middle, and tail (< 1 ms even on 100 MB videos).
/// This guarantees identical videos queued from different paths deduplicate consistently.
pub fn compute_video_content_id(path: &Path, size_bytes: u64) -> Result<String, String> {
    let mut f = std::fs::File::open(path)
        .map_err(|e| format!("Cannot open video for fingerprint: {e}"))?;
    let mut hasher = Sha256::new();
    hasher.update(size_bytes.to_le_bytes());
    let chunk: u64 = 256 * 1024;
    let mut buf = vec![0u8; chunk as usize];

    let read_slice = |file: &mut std::fs::File, offset: u64, buf: &mut [u8], hasher: &mut Sha256| -> std::io::Result<()> {
        file.seek(SeekFrom::Start(offset))?;
        let n = file.read(buf)?;
        hasher.update(&buf[..n]);
        Ok(())
    };

    read_slice(&mut f, 0, &mut buf, &mut hasher)
        .map_err(|e| format!("Failed fingerprinting video head: {e}"))?;
    if size_bytes > chunk * 2 {
        let mid = (size_bytes / 2).saturating_sub(chunk / 2);
        read_slice(&mut f, mid, &mut buf, &mut hasher)
            .map_err(|e| format!("Failed fingerprinting video middle: {e}"))?;
    }
    if size_bytes > chunk {
        let tail = size_bytes.saturating_sub(chunk);
        read_slice(&mut f, tail, &mut buf, &mut hasher)
            .map_err(|e| format!("Failed fingerprinting video tail: {e}"))?;
    }

    let digest = hasher.finalize();
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    Ok(format!("live-{hex}"))
}

/// Recursively collects supported live video files (`.mp4`, `.m4v`, `.webm`) in `dir`,
/// returning `(supported_paths, skipped_with_reason)` cleanly without descending into hidden dirs.
pub fn collect_videos_in_folder(dir: &Path) -> (Vec<PathBuf>, Vec<(PathBuf, String)>) {
    fn walk(dir: &Path, depth: usize, supported: &mut Vec<PathBuf>, skipped: &mut Vec<(PathBuf, String)>) {
        if depth > 4 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if name.starts_with('.') {
                    continue;
                }
            }
            if p.is_dir() {
                walk(&p, depth + 1, supported, skipped);
            } else if p.is_file() {
                match validate_video_extension(&p) {
                    Ok(_) => supported.push(p),
                    Err(_) => {
                        let ext = p
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("no-ext")
                            .to_string();
                        skipped.push((p, format!("Unsupported extension (.{ext})")));
                    }
                }
            }
        }
    }
    let mut supported = Vec::new();
    let mut skipped = Vec::new();
    walk(dir, 0, &mut supported, &mut skipped);
    supported.sort();
    skipped.sort_by(|a, b| a.0.cmp(&b.0));
    (supported, skipped)
}

pub fn probe_video_file(path: &Path) -> Result<VideoMetadata, String> {
    probe_video_file_cancellable(path, None)
}

pub fn probe_video_file_cancellable(
    path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<VideoMetadata, String> {
    if is_cancelled(cancel) {
        return Err("Video inspection cancelled.".to_string());
    }
    if !path.is_file() {
        return Err(format!("Video file not found: {}", path.display()));
    }
    let fmt_from_ext = validate_video_extension(path)?;
    let meta = std::fs::metadata(path).map_err(|e| format!("Cannot read video metadata: {e}"))?;
    let file_size_bytes = meta.len();
    if file_size_bytes == 0 {
        return Err("Video file is empty (0 bytes).".to_string());
    }
    if file_size_bytes > 250 * 1024 * 1024 {
        return Err("Video file exceeds 250 MB maximum limit.".to_string());
    }

    let mut cmd = Command::new("ffprobe");
    cmd.args([
        "-v",
        "quiet",
        "-probesize",
        "10M",
        "-analyzeduration",
        "5M",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ])
    .arg(path);

    let out = match run_command_with_timeout_and_cancel(cmd, Duration::from_secs(15), cancel) {
        Ok(o) => o,
        Err(CommandRunError::Cancelled) => {
            return Err("Video inspection cancelled.".to_string());
        }
        Err(CommandRunError::TimedOut) => {
            return Err("Timed out while inspecting video metadata (ffprobe).".to_string());
        }
        Err(CommandRunError::NotFound(e)) | Err(CommandRunError::Io(e)) => {
            return Err(format!("ffprobe is required to inspect video files: {e}"));
        }
    };

    if !out.status.success() {
        return Err("Invalid or unreadable video stream (ffprobe failed).".to_string());
    }

    let parsed: FfprobeOutput = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("Failed parsing ffprobe output: {e}"))?;

    let video_stream = parsed
        .streams
        .iter()
        .find(|s| s.codec_type == "video")
        .ok_or_else(|| "File does not contain a valid video stream.".to_string())?;

    let has_audio = parsed.streams.iter().any(|s| s.codec_type == "audio");
    let width = video_stream.width.unwrap_or(0);
    let height = video_stream.height.unwrap_or(0);
    if width == 0 || height == 0 {
        return Err("Could not determine video resolution.".to_string());
    }

    let duration_secs = parsed
        .format
        .as_ref()
        .and_then(|f| f.duration.as_deref())
        .or(video_stream.duration.as_deref())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);

    let video_format = parsed
        .format
        .as_ref()
        .map(|f| {
            let fn_low = f.format_name.to_ascii_lowercase();
            if fn_low.contains("webm") {
                "WEBM".to_string()
            } else if fn_low.contains("mp4") || fn_low.contains("mov") {
                "MP4".to_string()
            } else {
                fmt_from_ext.to_string()
            }
        })
        .unwrap_or_else(|| fmt_from_ext.to_string());

    let final_size = parsed
        .format
        .as_ref()
        .and_then(|f| f.size.as_deref())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(file_size_bytes);

    Ok(VideoMetadata {
        width,
        height,
        duration_secs,
        file_size_bytes: final_size,
        video_format,
        has_audio,
    })
}

fn evaluate_frame_visual_quality(img: &image::DynamicImage) -> (f64, bool) {
    let tiny = img.thumbnail(160, 160).to_rgb8();
    let pixels = tiny.as_raw();
    let n = (pixels.len() / 3) as f64;
    if n < 1.0 {
        return (0.0, false);
    }

    let mut sum_luma = 0.0_f64;
    let mut sum_luma_sq = 0.0_f64;
    let mut sum_chroma = 0.0_f64;
    let mut non_black = 0usize;
    let mut non_white = 0usize;

    for chunk in pixels.chunks_exact(3) {
        let r = chunk[0] as f64;
        let g = chunk[1] as f64;
        let b = chunk[2] as f64;
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        sum_luma += luma;
        sum_luma_sq += luma * luma;
        sum_chroma += max_c - min_c;
        if luma > 16.0 {
            non_black += 1;
        }
        if luma < 245.0 {
            non_white += 1;
        }
    }

    let mean_luma = sum_luma / n;
    let variance = (sum_luma_sq / n - mean_luma * mean_luma).max(0.0);
    let std_dev = variance.sqrt();
    let mean_chroma = sum_chroma / n;
    let non_black_frac = non_black as f64 / n;
    let non_white_frac = non_white as f64 / n;

    let is_usable = mean_luma >= 14.0
        && non_black_frac >= 0.14
        && std_dev >= 7.5
        && !(mean_luma > 246.0 && std_dev < 10.0)
        && non_white_frac >= 0.05;

    let score = std_dev + mean_chroma * 0.55 - (128.0 - mean_luma).abs() * 0.10;
    (score, is_usable)
}

/// Validates any image thumbnail file and writes an aspect-ratio-preserving JPEG copy atomically.
pub fn validate_and_normalize_thumbnail(
    src_image_path: &Path,
    thumb_out_path: &Path,
) -> Result<(u32, u32), String> {
    if !src_image_path.is_file() {
        return Err(format!(
            "Selected thumbnail file does not exist: {}",
            src_image_path.display()
        ));
    }
    let meta = std::fs::metadata(src_image_path)
        .map_err(|e| format!("Cannot read selected thumbnail: {e}"))?;
    if meta.len() == 0 {
        return Err("Selected thumbnail file is empty (0 bytes).".to_string());
    }

    let decoded = image::ImageReader::open(src_image_path)
        .map_err(|e| format!("Cannot open selected thumbnail: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("Could not detect thumbnail image format: {e}"))?
        .decode()
        .map_err(|e| {
            format!(
                "Selected file '{}' is not a valid image ({e}).",
                src_image_path.display()
            )
        })?;

    if decoded.width() == 0 || decoded.height() == 0 {
        return Err("Selected thumbnail has zero dimensions.".to_string());
    }

    let resized = if decoded.width() > 1280 || decoded.height() > 1280 {
        decoded.resize(1280, 1280, image::imageops::FilterType::CatmullRom)
    } else {
        decoded
    };

    if let Some(parent) = thumb_out_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating thumbnail directory: {e}"))?;
    }

    let tmp = thumb_out_path.with_extension(format!("norm.{}.tmp.jpg", std::process::id()));
    let rgb = resized.to_rgb8();
    let (w, h) = rgb.dimensions();
    let mut encoded = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 90);
    enc.encode(
        rgb.as_raw(),
        w,
        h,
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| format!("Failed encoding normalized thumbnail: {e}"))?;

    std::fs::write(&tmp, &encoded)
        .map_err(|e| format!("Failed writing thumbnail temp file: {e}"))?;
    if let Err(e) = std::fs::rename(&tmp, thumb_out_path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Failed saving normalized thumbnail: {e}"));
    }
    Ok((w, h))
}

/// Checks whether a local thumbnail path exists, is a valid decodable image, and isn't blank/black.
pub fn is_valid_thumbnail_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Ok(reader) = image::ImageReader::open(path).and_then(|r| r.with_guessed_format()) else {
        return false;
    };
    let Ok(img) = reader.decode() else {
        return false;
    };
    if img.width() == 0 || img.height() == 0 {
        return false;
    }
    let (_, usable) = evaluate_frame_visual_quality(&img);
    usable
}

#[derive(Debug, Clone)]
pub struct PreparedCustomThumbnail {
    pub path: PathBuf,
    pub file_ext: &'static str,
    pub mime_type: &'static str,
    pub width: u32,
    pub height: u32,
    pub byte_len: u64,
    pub preserved_original_bytes: bool,
}

/// Validates a user-selected custom thumbnail image and prepares an upload-ready copy at
/// `out_base_no_ext.<ext>` without ever modifying `src_image_path` or invoking FFmpeg.
/// Preserves the exact original file bytes for JPEG/PNG/WebP images within `max_upload_bytes`.
pub fn prepare_custom_thumbnail_for_upload(
    src_image_path: &Path,
    out_base_no_ext: &Path,
    max_upload_bytes: u64,
) -> Result<PreparedCustomThumbnail, String> {
    if !src_image_path.is_file() {
        return Err(format!(
            "Selected thumbnail file does not exist: {}",
            src_image_path.display()
        ));
    }
    let meta = std::fs::metadata(src_image_path)
        .map_err(|e| format!("Cannot read selected thumbnail: {e}"))?;
    let file_len = meta.len();
    if file_len == 0 {
        return Err("Selected thumbnail file is empty (0 bytes).".to_string());
    }

    let reader = image::ImageReader::open(src_image_path)
        .map_err(|e| format!("Cannot open selected thumbnail: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("Could not detect thumbnail image format: {e}"))?;
    let fmt = reader.format();
    let decoded = reader.decode().map_err(|e| {
        format!(
            "Selected file '{}' is not a valid image ({e}).",
            src_image_path.display()
        )
    })?;
    let (orig_w, orig_h) = (decoded.width(), decoded.height());
    if orig_w == 0 || orig_h == 0 {
        return Err("Selected thumbnail has zero dimensions.".to_string());
    }

    if let Some(parent) = out_base_no_ext.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating thumbnail directory: {e}"))?;
    }

    let native_meta = match fmt {
        Some(image::ImageFormat::Jpeg) => Some(("jpg", "image/jpeg")),
        Some(image::ImageFormat::Png) => Some(("png", "image/png")),
        Some(image::ImageFormat::WebP) => Some(("webp", "image/webp")),
        _ => None,
    };

    if let Some((ext, mime)) = native_meta {
        if file_len <= max_upload_bytes {
            let dest = out_base_no_ext.with_extension(ext);
            if dest != src_image_path {
                let tmp = out_base_no_ext.with_extension(format!("copy.{}.tmp.{ext}", std::process::id()));
                std::fs::copy(src_image_path, &tmp)
                    .map_err(|e| format!("Failed staging custom thumbnail copy: {e}"))?;
                if let Err(e) = std::fs::rename(&tmp, &dest) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(format!("Failed finalizing custom thumbnail copy: {e}"));
                }
            }
            return Ok(PreparedCustomThumbnail {
                path: dest,
                file_ext: ext,
                mime_type: mime,
                width: orig_w,
                height: orig_h,
                byte_len: file_len,
                preserved_original_bytes: true,
            });
        }
    }

    let dest_jpg = out_base_no_ext.with_extension("jpg");
    let (w, h) = validate_and_normalize_thumbnail(src_image_path, &dest_jpg)?;
    let norm_len = std::fs::metadata(&dest_jpg)
        .map_err(|e| format!("Failed reading normalized thumbnail: {e}"))?
        .len();
    if norm_len > max_upload_bytes {
        let _ = std::fs::remove_file(&dest_jpg);
        return Err(format!(
            "Selected thumbnail is still larger than the {} MB limit after normalization.",
            max_upload_bytes / (1024 * 1024)
        ));
    }
    Ok(PreparedCustomThumbnail {
        path: dest_jpg,
        file_ext: "jpg",
        mime_type: "image/jpeg",
        width: w,
        height: h,
        byte_len: norm_len,
        preserved_original_bytes: false,
    })
}

pub fn generate_video_thumbnail(video_path: &Path, thumb_out_path: &Path) -> Result<(), String> {
    generate_video_thumbnail_with_options(
        video_path,
        thumb_out_path,
        None,
        Duration::from_secs(45),
    )
}

/// Extracts a verified non-black representative JPEG thumbnail from `video_path`.
/// Uses fast keyframe seeking (`-noaccurate_seek` before `-i`), skips audio/subtitle streams,
/// supports immediate cancellation + bounded per-attempt & overall timeouts, and never hangs UI.
pub fn generate_video_thumbnail_with_options(
    video_path: &Path,
    thumb_out_path: &Path,
    cancel: Option<&AtomicBool>,
    max_total_timeout: Duration,
) -> Result<(), String> {
    if is_cancelled(cancel) {
        return Err("Thumbnail generation cancelled.".to_string());
    }
    let meta = probe_video_file_cancellable(video_path, cancel)?;
    if let Some(parent) = thumb_out_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating thumbnail directory: {e}"))?;
    }

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dur = if meta.duration_secs.is_finite() && meta.duration_secs > 0.2 {
        meta.duration_secs
    } else {
        4.0
    };

    let mut seeks: Vec<f64> = Vec::new();
    for pct in [0.22_f64, 0.45, 0.72, 0.12] {
        let t = (dur * pct).clamp(0.15, (dur - 0.15).max(0.15));
        if seeks.iter().all(|&x| (x - t).abs() > 0.25) {
            seeks.push(t);
        }
    }
    let fallback_t = 0.5_f64.min((dur - 0.05).max(0.0));
    if seeks.is_empty() || seeks.iter().all(|&x| (x - fallback_t).abs() > 0.25) {
        seeks.push(fallback_t);
    }

    let tmp_candidate =
        thumb_out_path.with_extension(format!("cand.{}.{}.jpg", std::process::id(), seq));
    let best_tmp =
        thumb_out_path.with_extension(format!("best.{}.{}.jpg", std::process::id(), seq));
    let mut best_score = f64::NEG_INFINITY;
    let mut best_found = false;
    let mut ffmpeg_failed_err: Option<String> = None;
    let mut timed_out = false;
    let mut rejected_blank_count = 0usize;
    let started = Instant::now();

    for seek in &seeks {
        if is_cancelled(cancel) {
            let _ = std::fs::remove_file(&tmp_candidate);
            let _ = std::fs::remove_file(&best_tmp);
            return Err("Thumbnail generation cancelled.".to_string());
        }
        let elapsed = started.elapsed();
        if elapsed >= max_total_timeout {
            timed_out = true;
            break;
        }
        let per_attempt = (max_total_timeout - elapsed).min(Duration::from_secs(12));

        let _ = std::fs::remove_file(&tmp_candidate);
        let seek_str = format!("{seek:.2}");
        FFMPEG_THUMB_SPAWN_COUNT.fetch_add(1, Ordering::Relaxed);
        THREAD_FFMPEG_THUMB_SPAWN_COUNT.with(|c| c.set(c.get().saturating_add(1)));
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-y",
            "-ss",
            &seek_str,
            "-noaccurate_seek",
            "-i",
        ])
        .arg(video_path)
        .args([
            "-an",
            "-sn",
            "-dn",
            "-threads",
            "2",
            "-frames:v",
            "1",
            "-vf",
            "scale='min(1280,iw)':-2:flags=bilinear",
            "-q:v",
            "3",
        ])
        .arg(&tmp_candidate);

        let out = match run_command_with_timeout_and_cancel(cmd, per_attempt, cancel) {
            Ok(o) => o,
            Err(CommandRunError::Cancelled) => {
                let _ = std::fs::remove_file(&tmp_candidate);
                let _ = std::fs::remove_file(&best_tmp);
                return Err("Thumbnail generation cancelled.".to_string());
            }
            Err(CommandRunError::TimedOut) => {
                timed_out = true;
                let _ = std::fs::remove_file(&tmp_candidate);
                if best_found || started.elapsed() >= max_total_timeout {
                    break;
                }
                continue;
            }
            Err(CommandRunError::NotFound(e)) | Err(CommandRunError::Io(e)) => {
                let _ = std::fs::remove_file(&tmp_candidate);
                let _ = std::fs::remove_file(&best_tmp);
                return Err(format!("ffmpeg is required to generate video thumbnails: {e}"));
            }
        };

        if !out.status.success()
            || !tmp_candidate.is_file()
            || std::fs::metadata(&tmp_candidate)
                .map(|m| m.len() == 0)
                .unwrap_or(true)
        {
            let err_snip = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if !err_snip.is_empty() {
                ffmpeg_failed_err =
                    Some(err_snip.lines().last().unwrap_or("ffmpeg error").to_string());
            }
            continue;
        }

        let decoded = match image::ImageReader::open(&tmp_candidate)
            .and_then(|r| r.with_guessed_format())
            .map_err(|e| e.to_string())
            .and_then(|r| r.decode().map_err(|e| e.to_string()))
        {
            Ok(img) if img.width() > 0 && img.height() > 0 => img,
            _ => continue,
        };

        let (score, is_usable) = evaluate_frame_visual_quality(&decoded);
        if !is_usable {
            rejected_blank_count += 1;
            continue;
        }

        if score > best_score {
            best_score = score;
            if std::fs::rename(&tmp_candidate, &best_tmp).is_ok() {
                best_found = true;
            }
            // Fast-accept once a clearly vibrant, non-blank representative frame is found
            if score >= 28.0 {
                break;
            }
        }
    }

    let _ = std::fs::remove_file(&tmp_candidate);

    if best_found && best_tmp.is_file() {
        std::fs::rename(&best_tmp, thumb_out_path)
            .map_err(|e| format!("Failed saving generated thumbnail: {e}"))?;
        return Ok(());
    }
    let _ = std::fs::remove_file(&best_tmp);

    if timed_out {
        Err(
            "Automatic thumbnail extraction timed out for this video. Please retry or select a custom thumbnail image."
                .to_string(),
        )
    } else if rejected_blank_count > 0 {
        Err("Only black or blank frames were detected in this video. Please choose a custom thumbnail image.".to_string())
    } else if let Some(msg) = ffmpeg_failed_err {
        Err(format!("Failed generating thumbnail from video ({msg})."))
    } else {
        Err("Failed generating a valid thumbnail from video.".to_string())
    }
}

/// Computes preview window `(width, height)` that fits inside `82%` of `(mon_w, mon_h)` while
/// preserving the wallpaper/video aspect ratio `(src_w, src_h)` cleanly.
pub fn compute_preview_window_size(src_w: u32, src_h: u32, mon_w: i32, mon_h: i32) -> (i32, i32) {
    let chrome_h = 92.0_f64;
    let max_w = ((mon_w.max(640) as f64) * 0.84).min(1280.0).max(480.0);
    let max_content_h = (((mon_h.max(480) as f64) * 0.84) - chrome_h)
        .min(780.0)
        .max(280.0);

    let (w, h) = if src_w > 0 && src_h > 0 {
        let sw = src_w as f64;
        let sh = src_h as f64;
        let scale = (max_w / sw).min(max_content_h / sh).min(1.0).max(0.05);
        let cw = (sw * scale).round();
        let ch = (sh * scale).round();
        // Keep aspect ratio intact while honoring sensible minimum frame
        if cw < 360.0 || ch < 220.0 {
            let up = (360.0 / cw.max(1.0)).max(220.0 / ch.max(1.0));
            let fit_up = up.min((max_w / cw.max(1.0)).min(max_content_h / ch.max(1.0)));
            (
                (cw * fit_up).round().clamp(320.0, max_w) as i32,
                (ch * fit_up).round().clamp(200.0, max_content_h) as i32,
            )
        } else {
            (cw as i32, ch as i32)
        }
    } else {
        let default_w = max_w.min(920.0) as i32;
        let default_h = ((default_w as f64) * 9.0 / 16.0).min(max_content_h) as i32;
        (default_w, default_h)
    };
    (w, h + chrome_h as i32)
}

/// Returns a lightweight cached preview proxy (max 1280px wide) for high-resolution (>1280px)
/// videos so repeated live previews play smoothly at 30 FPS with minimal CPU & texture bandwidth.
/// Falls back to `source_video` cleanly when resolution is already <=1280px or `ffmpeg` fails.
pub fn resolve_fast_preview_video(
    source_video: &Path,
    cache_dir: &Path,
    src_width: u32,
) -> PathBuf {
    let width = if src_width > 0 {
        src_width
    } else {
        probe_video_file(source_video).map(|m| m.width).unwrap_or(0)
    };
    if width <= 1280 || !source_video.is_file() {
        return source_video.to_path_buf();
    }

    let Ok(meta) = std::fs::metadata(source_video) else {
        return source_video.to_path_buf();
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let canon = std::fs::canonicalize(source_video).unwrap_or_else(|_| source_video.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canon.to_string_lossy().as_bytes());
    hasher.update(meta.len().to_le_bytes());
    hasher.update(mtime.to_le_bytes());
    let key = format!("{:x}", hasher.finalize());

    let proxy_dir = cache_dir.join("video_previews");
    let _ = std::fs::create_dir_all(&proxy_dir);
    let proxy_path = proxy_dir.join(format!("{}_720p.mp4", &key[..24]));
    if proxy_path.is_file()
        && std::fs::metadata(&proxy_path)
            .map(|m| m.len() > 8192)
            .unwrap_or(false)
    {
        return proxy_path;
    }

    let tmp_path = proxy_dir.join(format!("{}_{}_720p.tmp.mp4", &key[..24], std::process::id()));
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-i",
        ])
        .arg(source_video)
        .args([
            "-vf",
            "scale=min(1280\\,iw):-2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "24",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "copy",
            "-movflags",
            "+faststart",
        ])
        .arg(&tmp_path)
        .output();

    let ok = status.map(|o| o.status.success()).unwrap_or(false)
        && tmp_path.is_file()
        && std::fs::metadata(&tmp_path)
            .map(|m| m.len() > 8192)
            .unwrap_or(false);
    if ok && std::fs::rename(&tmp_path, &proxy_path).is_ok() {
        prune_preview_proxy_dir(&proxy_dir, 120 * 1024 * 1024);
        return proxy_path;
    }
    let _ = std::fs::remove_file(&tmp_path);
    source_video.to_path_buf()
}

fn prune_preview_proxy_dir(dir: &Path, max_bytes: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<(PathBuf, u64, std::time::SystemTime)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("mp4") {
                return None;
            }
            let m = e.metadata().ok()?;
            let t = m.modified().unwrap_or(UNIX_EPOCH);
            Some((p, m.len(), t))
        })
        .collect();
    let mut total: u64 = entries.iter().map(|e| e.1).sum();
    if total <= max_bytes {
        return;
    }
    entries.sort_by_key(|e| e.2);
    for (p, sz, _) in entries {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(sz);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_validate_video_extension() {
        assert_eq!(validate_video_extension(Path::new("clip.mp4")).unwrap(), "MP4");
        assert_eq!(validate_video_extension(Path::new("clip.webm")).unwrap(), "WEBM");
        assert!(validate_video_extension(Path::new("clip.png")).is_err());
    }

    #[test]
    fn test_probe_initial_test_mp4_if_present() {
        let p = PathBuf::from("/home/uxf01/Downloads/10115-wallsflow-com.mp4");
        if !p.is_file() {
            return;
        }
        let meta = probe_video_file(&p).expect("probe 10115-wallsflow-com.mp4");
        assert_eq!((meta.width, meta.height), (1920, 1080));
        assert_eq!(meta.video_format, "MP4");
        assert!(!meta.has_audio);
        assert!(meta.duration_secs > 9.0 && meta.duration_secs < 11.0);

        let tmp_thumb = std::env::temp_dir().join(format!("wallex_vthumb_{}.jpg", std::process::id()));
        generate_video_thumbnail(&p, &tmp_thumb).expect("generate thumb");
        assert!(tmp_thumb.is_file());
        assert!(std::fs::metadata(&tmp_thumb).unwrap().len() > 1000);
        assert!(is_valid_thumbnail_file(&tmp_thumb));
        let _ = std::fs::remove_file(&tmp_thumb);
    }

    #[test]
    fn test_video_thumbnail_skips_black_intro_and_rejects_pure_black() {
        let dir = std::env::temp_dir().join(format!("wallex_vthumb_black_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let pure_black_mp4 = dir.join("pure_black.mp4");
        let gen_black = Command::new("ffmpeg")
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=640x360:d=3",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&pure_black_mp4)
            .output();
        let Ok(out_b) = gen_black else {
            return;
        };
        if !out_b.status.success() {
            return;
        }
        let black_thumb = dir.join("black_thumb.jpg");
        assert!(generate_video_thumbnail(&pure_black_mp4, &black_thumb).is_err());
        assert!(!black_thumb.exists());

        // Video with 1.5s solid black fade-in followed by 2.5s colorful pattern
        let mixed_mp4 = dir.join("mixed_intro.mp4");
        let gen_mix = Command::new("ffmpeg")
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=640x360:d=1.5",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=640x360:d=2.5",
                "-filter_complex",
                "[0:v][1:v]concat=n=2:v=1:a=0[v]",
                "-map",
                "[v]",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&mixed_mp4)
            .output()
            .unwrap();
        assert!(gen_mix.status.success());

        let mix_thumb = dir.join("mixed_thumb.jpg");
        generate_video_thumbnail(&mixed_mp4, &mix_thumb).expect("pick non-black frame");
        assert!(is_valid_thumbnail_file(&mix_thumb));

        // Corrupt image file must be rejected by validate_and_normalize_thumbnail
        let bad_img = dir.join("not_an_image.mp4");
        std::fs::write(&bad_img, b"ftypisom not a jpeg").unwrap();
        assert!(validate_and_normalize_thumbnail(&bad_img, &dir.join("out.jpg")).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_compute_preview_window_size_preserves_aspect_and_fits_screen() {
        let (w16, h16) = compute_preview_window_size(3840, 2160, 1920, 1080);
        assert!(w16 <= (1920 * 85 / 100));
        assert!(h16 <= (1080 * 88 / 100));
        let content_h = (h16 - 92).max(1) as f64;
        let ratio = (w16 as f64) / content_h;
        assert!((ratio - (16.0 / 9.0)).abs() < 0.08, "ratio={ratio}");

        // Portrait 9:16 wallpaper on 1920x1080 screen must shrink height to fit monitor
        let (wp, hp) = compute_preview_window_size(2160, 3840, 1920, 1080);
        assert!(wp <= 1920 && hp <= 1080, "portrait size {wp}x{hp} must fit");
        let pratio = (wp as f64) / ((hp - 92).max(1) as f64);
        assert!((pratio - (9.0 / 16.0)).abs() < 0.08, "portrait ratio={pratio}");
    }

    #[test]
    fn test_prepare_custom_thumbnail_preserves_png_with_zero_ffmpeg() {
        let dir = std::env::temp_dir().join(format!("wallex_custom_thumb_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let src_png = dir.join("custom.png");
        let img = image::RgbImage::from_fn(320, 180, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, 220])
        });
        img.save_with_format(&src_png, image::ImageFormat::Png).unwrap();
        let orig_bytes = std::fs::read(&src_png).unwrap();

        let spawns_before = thread_ffmpeg_thumb_spawn_count();
        let out_base = dir.join("staged_thumb");
        let prep = prepare_custom_thumbnail_for_upload(&src_png, &out_base, 5 * 1024 * 1024)
            .expect("prepare custom png");
        let spawns_after = thread_ffmpeg_thumb_spawn_count();

        assert_eq!(spawns_before, spawns_after, "custom thumbnail must trigger zero ffmpeg spawns");
        assert!(prep.preserved_original_bytes);
        assert_eq!(prep.file_ext, "png");
        assert_eq!(prep.mime_type, "image/png");
        assert_eq!((prep.width, prep.height), (320, 180));
        assert_eq!(std::fs::read(&prep.path).unwrap(), orig_bytes);
        assert_eq!(std::fs::read(&src_png).unwrap(), orig_bytes);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_video_thumbnail_cancellation_and_4k_if_present() {
        let dir = std::env::temp_dir().join(format!("wallex_vthumb_cancel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Real 4K file test if present on workstation
        let real_4k = PathBuf::from("/home/uxf01/Videos/Wallpapers/Wallex/live-2539b0ccf65d.mp4");
        if real_4k.is_file() {
            let meta = probe_video_file(&real_4k).expect("probe 4k mp4");
            assert!(meta.width >= 3840);
            let out_4k_thumb = dir.join("real_4k_thumb.jpg");
            let t0 = Instant::now();
            generate_video_thumbnail(&real_4k, &out_4k_thumb).expect("4k auto thumb");
            let elapsed = t0.elapsed();
            assert!(is_valid_thumbnail_file(&out_4k_thumb));
            assert!(elapsed < Duration::from_secs(15), "4K extraction took {:?}", elapsed);

            // Cancelled extraction must abort immediately and not write output
            let cancel = AtomicBool::new(true);
            let cancelled_out = dir.join("cancelled.jpg");
            let err = generate_video_thumbnail_with_options(
                &real_4k,
                &cancelled_out,
                Some(&cancel),
                Duration::from_secs(30),
            )
            .unwrap_err();
            assert!(err.to_ascii_lowercase().contains("cancel"), "err={err}");
            assert!(!cancelled_out.exists());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_video_content_id_and_folder_collector() {
        let dir = std::env::temp_dir().join(format!("wallex_vfolder_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("nested")).unwrap();

        let v1 = dir.join("cyber_city.mp4");
        let v2 = dir.join("nested/cyber_copy.mp4");
        let v3 = dir.join("loop.webm");
        let bad = dir.join("notes.txt");
        let img = dir.join("poster.jpg");
        let hidden = dir.join(".hidden.mp4");
        let payload: Vec<u8> = (0..(600 * 1024)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&v1, &payload).unwrap();
        std::fs::write(&v2, &payload).unwrap();
        std::fs::write(&v3, b"webm-bytes").unwrap();
        std::fs::write(&bad, b"text").unwrap();
        std::fs::write(&img, b"jpg").unwrap();
        std::fs::write(&hidden, b"hidden").unwrap();

        let id1 = compute_video_content_id(&v1, payload.len() as u64).unwrap();
        let id2 = compute_video_content_id(&v2, payload.len() as u64).unwrap();
        assert_eq!(id1, id2, "identical content in different folders must share fingerprint");
        assert!(id1.starts_with("live-") && id1.len() == 17);

        let (sup, skip) = collect_videos_in_folder(&dir);
        assert_eq!(sup.len(), 3);
        assert_eq!(skip.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
