use serde::Deserialize;
use std::path::Path;
use std::process::Command;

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

pub fn probe_video_file(path: &Path) -> Result<VideoMetadata, String> {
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

    let out = Command::new("ffprobe")
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("ffprobe is required to inspect video files: {e}"))?;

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

pub fn generate_video_thumbnail(video_path: &Path, thumb_out_path: &Path) -> Result<(), String> {
    let meta = probe_video_file(video_path)?;
    if let Some(parent) = thumb_out_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating thumbnail directory: {e}"))?;
    }

    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dur = if meta.duration_secs.is_finite() && meta.duration_secs > 0.2 {
        meta.duration_secs
    } else {
        4.0
    };

    let mut seeks: Vec<f64> = Vec::new();
    for pct in [0.22_f64, 0.40, 0.58, 0.75, 0.12] {
        let t = (dur * pct).clamp(0.15, (dur - 0.15).max(0.15));
        if seeks.iter().all(|&x| (x - t).abs() > 0.20) {
            seeks.push(t);
        }
    }
    for fixed in [2.0_f64, 1.0, 0.5, 0.0] {
        let t = fixed.min((dur - 0.05).max(0.0));
        if seeks.iter().all(|&x| (x - t).abs() > 0.15) {
            seeks.push(t);
        }
    }

    let tmp_candidate = thumb_out_path.with_extension(format!("cand.{}.{}.jpg", std::process::id(), seq));
    let best_tmp = thumb_out_path.with_extension(format!("best.{}.{}.jpg", std::process::id(), seq));
    let mut best_score = f64::NEG_INFINITY;
    let mut best_found = false;
    let mut ffmpeg_failed_err: Option<String> = None;
    let mut rejected_blank_count = 0usize;

    for (idx, seek) in seeks.iter().enumerate() {
        let _ = std::fs::remove_file(&tmp_candidate);
        let seek_str = format!("{seek:.2}");
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-y", "-ss", &seek_str, "-i"])
            .arg(video_path)
            .args([
                "-vframes",
                "1",
                "-vf",
                if idx == seeks.len() - 1 {
                    "thumbnail=n=16,scale=1280:-2:flags=lanczos"
                } else {
                    "scale=1280:-2:flags=lanczos"
                },
                "-q:v",
                "2",
            ])
            .arg(&tmp_candidate);

        let out = match cmd.output() {
            Ok(o) => o,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_candidate);
                let _ = std::fs::remove_file(&best_tmp);
                return Err(format!("ffmpeg is required to generate video thumbnails: {e}"));
            }
        };

        if !out.status.success()
            || !tmp_candidate.is_file()
            || std::fs::metadata(&tmp_candidate).map(|m| m.len() == 0).unwrap_or(true)
        {
            let err_snip = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if !err_snip.is_empty() {
                ffmpeg_failed_err = Some(err_snip.lines().last().unwrap_or("ffmpeg error").to_string());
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
            // Fast-accept once a clearly vibrant, high-contrast representative frame is found
            if score >= 38.0 {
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

    if rejected_blank_count > 0 {
        Err("Only black or blank frames were detected in this video. Please choose a custom thumbnail image.".to_string())
    } else if let Some(msg) = ffmpeg_failed_err {
        Err(format!("Failed generating thumbnail from video ({msg})."))
    } else {
        Err("Failed generating a valid thumbnail from video.".to_string())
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
}
