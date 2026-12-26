use crate::services::keyring::SecretString;
use crate::services::video_probe::{
    generate_video_thumbnail_with_options, is_valid_thumbnail_file,
    prepare_custom_thumbnail_for_upload,
};
use crate::utils::crypto::{hex_encode, random_hex};
use crate::utils::diagnostics::trace_log;
use crate::utils::http::shared_http_agent;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::{BufReader, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const MAX_UPLOAD_FILE_BYTES: u64 = 35 * 1024 * 1024;
pub const MAX_PARALLEL_UPLOADS: usize = 3;
pub const MAX_PARALLEL_LIVE_UPLOADS: usize = 2;

pub const UPLOAD_CATEGORIES: &[(&str, &str)] = &[
    ("landscape", "Landscape"),
    ("abstract", "Abstract"),
    ("nature", "Nature"),
    ("minimal", "Minimal"),
    ("space", "Space"),
    ("dark", "Dark"),
    ("anime", "Anime"),
    ("architecture", "Architecture"),
    ("aerial", "Aerial"),
    ("cars", "Cars"),
    ("illustration", "Illustration"),
    ("tech", "Tech"),
    ("other", "Other"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadCollection {
    Community,
    Curated,
}

impl UploadCollection {
    pub fn as_slug(self) -> &'static str {
        match self {
            Self::Community => "community",
            Self::Curated => "curated",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Community => "Community",
            Self::Curated => "Curated",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ValidatedLocalImage {
    pub path: PathBuf,
    pub file_name: String,
    pub default_title: String,
    pub mime_type: &'static str,
    pub format_label: &'static str,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
    pub sha256_hash: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaticUploadCheckpoint {
    pub sha256_hash: String,
    pub uploaded_file_id: Option<String>,
    pub thumb_source_key: String,
    pub uploaded_thumb_file_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UploadJobSpec {
    pub id: String,
    pub image: ValidatedLocalImage,
    pub title: String,
    pub category_slug: String,
    pub tags: Vec<String>,
    pub collection: UploadCollection,
    pub custom_thumbnail_path: Option<PathBuf>,
    pub checkpoint: StaticUploadCheckpoint,
}

/// Formats an estimated remaining time cleanly (`--`, `14s`, `2m 08s`, `1h 05m`).
pub fn format_eta_secs(eta_secs: Option<u64>) -> String {
    let Some(secs) = eta_secs else {
        return "--".to_string();
    };
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

/// Formats transfer speed cleanly (`--` or `X.XX MB/s`).
pub fn format_speed_mbps(bytes_per_sec: f64) -> String {
    if !bytes_per_sec.is_finite() || bytes_per_sec <= 1.0 {
        "--".to_string()
    } else {
        format!("{:.2} MB/s", bytes_per_sec / (1024.0 * 1024.0))
    }
}

/// Generates an EXIF/aspect-ratio-preserving JPEG thumbnail from a static wallpaper image.
pub fn generate_static_thumbnail(
    src_path: &Path,
    out_path: &Path,
    max_edge: u32,
) -> Result<(u32, u32), String> {
    let reader = image::ImageReader::open(src_path)
        .map_err(|e| format!("Failed opening image for thumbnail generation: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("Failed detecting image format for thumbnail: {e}"))?;
    let img = reader
        .decode()
        .map_err(|e| format!("Failed decoding image for thumbnail generation: {e}"))?;
    if img.width() == 0 || img.height() == 0 {
        return Err("Image has zero dimensions; cannot generate thumbnail".into());
    }
    let resized = if img.width() > max_edge || img.height() > max_edge {
        // Triangle downscaling is 2-4x faster than CatmullRom while keeping crisp 256-640px thumbnails
        img.resize(max_edge, max_edge, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating thumbnail directory: {e}"))?;
    }
    let rgb = resized.to_rgb8();
    let (w, h) = rgb.dimensions();
    let mut encoded = Vec::with_capacity(65_536);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 86);
    enc.encode(
        rgb.as_raw(),
        w,
        h,
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| format!("Failed encoding static thumbnail: {e}"))?;
    std::fs::write(out_path, &encoded)
        .map_err(|e| format!("Failed writing generated static thumbnail: {e}"))?;
    Ok((w, h))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadStage {
    Queued,
    Authenticating,
    UploadingImageKit,
    FinalizingD1,
    Succeeded,
    Duplicate,
    Failed,
}

#[derive(Debug, Clone)]
pub struct UploadSuccess {
    pub wallpaper_id: String,
    pub title: String,
    pub duplicate: bool,
    pub thumb_gen_ms: u64,
    pub auth_ms: u64,
    pub imagekit_ms: u64,
    pub thumb_upload_ms: u64,
    pub finalize_ms: u64,
    pub total_ms: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone)]
pub struct UploadFailure {
    pub message: String,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone)]
pub enum UploadEvent {
    Progress {
        job_id: String,
        stage: UploadStage,
        fraction: f64,
        bytes_sent: u64,
        bytes_total: u64,
        speed_bps: f64,
        eta_secs: Option<u64>,
    },
    CheckpointUpdated {
        job_id: String,
        checkpoint: StaticUploadCheckpoint,
    },
    JobFinished {
        job_id: String,
        result: Result<UploadSuccess, UploadFailure>,
    },
    BatchCompleted {
        succeeded: usize,
        duplicates: usize,
        failed: usize,
        wall_ms: u64,
    },
}

#[derive(Deserialize)]
struct UploadAuthResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    duplicate: bool,
    #[serde(default)]
    upload_url: String,
    #[serde(default)]
    public_key: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    expire: u64,
    #[serde(default)]
    signature: String,
    wallpaper: Option<ReturnedWallpaper>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct ImageKitUploadResponse {
    #[serde(rename = "fileId", default)]
    file_id: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    help: Option<String>,
}

#[derive(Serialize)]
struct FinalizePayload<'a> {
    file_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    thumbnail_file_id: Option<&'a str>,
    title: &'a str,
    category_slug: &'a str,
    tags: &'a [String],
    collection: &'a str,
    sha256_hash: &'a str,
}

#[derive(Deserialize)]
struct FinalizeResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    duplicate: bool,
    wallpaper: Option<ReturnedWallpaper>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct ReturnedWallpaper {
    id: String,
    #[serde(default)]
    title: String,
}

#[derive(Deserialize)]
struct JsonErrorBody {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

pub fn title_from_filename(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Wallpaper");
    let words: Vec<String> = stem
        .split(['_', '-', '.'])
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() {
        "Untitled".to_string()
    } else {
        words.join(" ")
    }
}

pub fn parse_tags_input(raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for part in raw.split(',') {
        let clean = part.trim();
        if !clean.is_empty() {
            let key = clean.to_ascii_lowercase();
            if seen.insert(key) {
                out.push(clean.to_string());
                if out.len() >= 16 {
                    break;
                }
            }
        }
    }
    out
}

pub fn collect_images_in_folder(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_recursive(dir, 0, &mut out);
    out.sort();
    out
}

fn collect_recursive(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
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
            collect_recursive(&p, depth + 1, out);
        } else if p.is_file() && is_supported_extension(&p) {
            out.push(p);
        }
    }
}

fn is_supported_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff" | "avif")
    )
}

pub fn detect_magic_mime(head: &[u8]) -> Option<(&'static str, &'static str)> {
    if head.len() < 12 {
        return None;
    }
    if head[0] == 0xff && head[1] == 0xd8 && head[2] == 0xff {
        return Some(("image/jpeg", "JPEG"));
    }
    if head[0..4] == [0x89, 0x50, 0x4e, 0x47] {
        return Some(("image/png", "PNG"));
    }
    if &head[0..3] == b"GIF" {
        return Some(("image/gif", "GIF"));
    }
    if &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some(("image/webp", "WEBP"));
    }
    if &head[0..2] == b"BM" {
        return Some(("image/bmp", "BMP"));
    }
    if head[0..4] == [0x49, 0x49, 0x2a, 0x00] || head[0..4] == [0x4d, 0x4d, 0x00, 0x2a] {
        return Some(("image/tiff", "TIFF"));
    }
    if &head[4..11] == b"ftypavi" {
        return Some(("image/avif", "AVIF"));
    }
    None
}

pub fn inspect_local_image(path: &Path) -> Result<ValidatedLocalImage, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("Not a regular file: {}", path.display()));
    }
    let size_bytes = meta.len();
    if size_bytes == 0 {
        return Err(format!("Empty file (0 bytes): {}", path.display()));
    }
    if size_bytes > MAX_UPLOAD_FILE_BYTES {
        return Err(format!(
            "File exceeds 35 MiB limit ({:.1} MiB): {}",
            size_bytes as f64 / (1024.0 * 1024.0),
            path.display()
        ));
    }

    let mut file = File::open(path).map_err(|e| format!("Failed opening {}: {e}", path.display()))?;
    let mut head = [0u8; 16];
    let head_read = file
        .read(&mut head)
        .map_err(|e| format!("Failed reading header {}: {e}", path.display()))?;
    let (mime_type, format_label) = detect_magic_mime(&head[..head_read])
        .ok_or_else(|| format!("Unsupported or invalid image file: {}", path.display()))?;

    let mut hasher = Sha256::new();
    hasher.update(&head[..head_read]);
    let mut buf = [0u8; 65536];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed hashing {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let sha256_hash = hex_encode(&hasher.finalize());

    let (width, height) = image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map(|r| r.into_dimensions())
        .ok()
        .and_then(Result::ok)
        .unwrap_or((0, 0));

    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("wallpaper.jpg")
        .to_string();

    Ok(ValidatedLocalImage {
        path: path.to_path_buf(),
        default_title: title_from_filename(path),
        file_name,
        mime_type,
        format_label,
        width,
        height,
        size_bytes,
        sha256_hash,
    })
}

fn sanitize_multipart_token(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '"' | '\r' | '\n'))
        .collect()
}

pub fn build_multipart_framing(
    boundary: &str,
    fields: &[(&str, &str)],
    file_field: &str,
    file_name: &str,
    file_mime: &str,
) -> (Vec<u8>, Vec<u8>) {
    let mut prefix = Vec::with_capacity(512);
    for (k, v) in fields {
        let clean_k = sanitize_multipart_token(k);
        prefix.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{clean_k}\"\r\n\r\n{v}\r\n"
            )
            .as_bytes(),
        );
    }
    let clean_field = sanitize_multipart_token(file_field);
    let clean_name = sanitize_multipart_token(file_name);
    prefix.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{clean_field}\"; filename=\"{clean_name}\"\r\nContent-Type: {file_mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    let suffix = format!("\r\n--{boundary}--\r\n").into_bytes();
    (prefix, suffix)
}

struct ProgressReader<R> {
    inner: R,
    bytes_sent: u64,
    total_bytes: u64,
    last_emit_bytes: u64,
    last_emit_at: Instant,
    started_at: Instant,
    ema_bps: f64,
    on_progress: Box<dyn FnMut(u64, u64, f64, Option<u64>) + Send>,
    cancel: Option<Arc<AtomicBool>>,
}

impl<R: Read> ProgressReader<R> {
    fn new(
        inner: R,
        total_bytes: u64,
        on_progress: Box<dyn FnMut(u64, u64, f64, Option<u64>) + Send>,
    ) -> Self {
        let now = Instant::now();
        Self {
            inner,
            bytes_sent: 0,
            total_bytes,
            last_emit_bytes: 0,
            last_emit_at: now,
            started_at: now,
            ema_bps: 0.0,
            on_progress,
            cancel: None,
        }
    }

    fn with_cancel(mut self, cancel: Option<Arc<AtomicBool>>) -> Self {
        self.cancel = cancel;
        self
    }
}

impl<R: Read> Read for ProgressReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self
            .cancel
            .as_ref()
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or(false)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "Upload cancelled by user",
            ));
        }
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.bytes_sent += n as u64;
            let delta = self.bytes_sent - self.last_emit_bytes;
            let elapsed_win = self.last_emit_at.elapsed();
            if delta >= 262_144
                || elapsed_win >= Duration::from_millis(100)
                || self.bytes_sent >= self.total_bytes
            {
                let dt = elapsed_win.as_secs_f64().max(0.001);
                let inst_bps = delta as f64 / dt;
                let total_dt = self.started_at.elapsed().as_secs_f64().max(0.001);
                let avg_bps = self.bytes_sent as f64 / total_dt;
                if self.ema_bps <= 0.0 {
                    self.ema_bps = avg_bps;
                } else {
                    self.ema_bps = 0.35 * inst_bps + 0.65 * self.ema_bps;
                }
                let speed = if self.ema_bps > 0.0 { self.ema_bps } else { avg_bps };
                let remaining = self.total_bytes.saturating_sub(self.bytes_sent);
                let eta_secs = if self.bytes_sent >= self.total_bytes {
                    Some(0)
                } else if speed > 1024.0 {
                    Some((remaining as f64 / speed).ceil() as u64)
                } else {
                    None
                };
                self.last_emit_bytes = self.bytes_sent;
                self.last_emit_at = Instant::now();
                (self.on_progress)(self.bytes_sent, self.total_bytes, speed, eta_secs);
            }
        }
        Ok(n)
    }
}

/// Launches bounded parallel direct-to-ImageKit + D1-finalize uploads.
/// Keeps original files completely uncompressed/unresized; reports live per-file progress and timings.
pub fn start_upload_batch(
    api_url: String,
    admin_token: SecretString,
    jobs: Vec<UploadJobSpec>,
) -> async_channel::Receiver<UploadEvent> {
    start_upload_batch_cancellable(api_url, admin_token, jobs, None)
}

/// Cancellable variant of `start_upload_batch` supporting instant abort across workers.
pub fn start_upload_batch_cancellable(
    api_url: String,
    admin_token: SecretString,
    jobs: Vec<UploadJobSpec>,
    cancel: Option<Arc<AtomicBool>>,
) -> async_channel::Receiver<UploadEvent> {
    let (tx, rx) = async_channel::bounded(512);
    if jobs.is_empty() {
        let _ = tx.try_send(UploadEvent::BatchCompleted {
            succeeded: 0,
            duplicates: 0,
            failed: 0,
            wall_ms: 0,
        });
        return rx;
    }

    let worker_count = jobs.len().min(MAX_PARALLEL_UPLOADS).max(1);
    let queue = Arc::new((Mutex::new(VecDeque::from(jobs)), Condvar::new()));
    let summary = Arc::new(Mutex::new((0usize, 0usize, 0usize)));
    let clean_base = api_url.trim().trim_end_matches('/').to_string();

    std::thread::Builder::new()
        .name("wallex-upload-coordinator".into())
        .spawn(move || {
            let batch_t0 = Instant::now();
            let mut handles = Vec::with_capacity(worker_count);
            for w_idx in 0..worker_count {
                let q = queue.clone();
                let sum = summary.clone();
                let tx_w = tx.clone();
                let base = clean_base.clone();
                let tok = admin_token.clone();
                let cancel_w = cancel.clone();
                if let Ok(h) = std::thread::Builder::new()
                    .name(format!("wallex-upload-worker-{w_idx}"))
                    .spawn(move || loop {
                        if cancel_w
                            .as_ref()
                            .map(|c| c.load(Ordering::Relaxed))
                            .unwrap_or(false)
                        {
                            break;
                        }
                        let job = {
                            let Ok(mut guard) = q.0.lock() else {
                                break;
                            };
                            guard.pop_front()
                        };
                        let Some(job) = job else {
                            break;
                        };
                        let job_id = job.id.clone();
                        let res = execute_single_upload(
                            &base,
                            &tok,
                            &job,
                            &tx_w,
                            cancel_w.as_ref(),
                        );
                        if let Ok(mut g) = sum.lock() {
                            match &res {
                                Ok(ok) if ok.duplicate => g.1 += 1,
                                Ok(_) => g.0 += 1,
                                Err(_) => g.2 += 1,
                            }
                        }
                        let _ = tx_w.send_blocking(UploadEvent::JobFinished {
                            job_id,
                            result: res,
                        });
                    })
                {
                    handles.push(h);
                }
            }
            for h in handles {
                let _ = h.join();
            }
            let (succeeded, duplicates, failed) = summary.lock().map(|g| *g).unwrap_or((0, 0, 0));
            let wall_ms = batch_t0.elapsed().as_millis() as u64;
            trace_log(
                "Uploader",
                format!(
                    "batch complete ok={succeeded} dup={duplicates} failed={failed} wall_ms={wall_ms}"
                ),
            );
            let _ = tx.send_blocking(UploadEvent::BatchCompleted {
                succeeded,
                duplicates,
                failed,
                wall_ms,
            });
        })
        .ok();

    rx
}

struct TempFileGuard(Option<PathBuf>);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn is_upload_cancelled(cancel: Option<&Arc<AtomicBool>>) -> bool {
    cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
}

fn sleep_cancellable(dur: Duration, cancel: Option<&Arc<AtomicBool>>) -> bool {
    let start = Instant::now();
    while start.elapsed() < dur {
        if is_upload_cancelled(cancel) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    !is_upload_cancelled(cancel)
}

#[allow(dead_code)]
fn upload_file_via_worker_auth(
    base_url: &str,
    admin_token: &SecretString,
    folder: &str,
    file_path: &Path,
    file_name: &str,
    mime_type: &str,
    sha256_opt: Option<&str>,
    on_bytes: Option<Box<dyn Fn(u64, u64) + Send>>,
) -> Result<(UploadAuthResponse, ImageKitUploadResponse, u64, u64), String> {
    let cb = on_bytes.map(|f| Arc::new(Mutex::new(f))).map(|arc_f| {
        let cb: Arc<dyn Fn(u64, u64, f64, Option<u64>) + Send + Sync> =
            Arc::new(move |sent, total, _speed_bps, _eta_secs| {
                if let Ok(guard) = arc_f.lock() {
                    (guard)(sent, total);
                }
            });
        cb
    });
    upload_file_via_worker_auth_with_options(
        base_url,
        admin_token,
        folder,
        file_path,
        file_name,
        mime_type,
        sha256_opt,
        cb,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn request_upload_auth_only(
    base_url: &str,
    admin_token: &SecretString,
    folder: &str,
    file_name: &str,
    size_bytes: u64,
    sha256_opt: Option<&str>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(UploadAuthResponse, u64), String> {
    if is_upload_cancelled(cancel) {
        return Err("Upload cancelled by user.".into());
    }
    let auth_t0 = Instant::now();
    let auth_url = format!("{base_url}/api/admin/upload-auth");
    let mut auth_json = serde_json::json!({
        "folder": folder,
        "file_name": file_name,
        "file_size_bytes": size_bytes,
    });
    if let Some(hash) = sha256_opt {
        auth_json["sha256_hash"] = serde_json::json!(hash);
    }

    let mut auth_resp_opt = None;
    let mut last_auth_err = String::new();
    for attempt in 0..3 {
        if is_upload_cancelled(cancel) {
            return Err("Upload cancelled by user.".into());
        }
        if attempt > 0
            && !sleep_cancellable(Duration::from_millis(500 * attempt as u64), cancel)
        {
            return Err("Upload cancelled by user.".into());
        }
        match shared_http_agent()
            .post(&auth_url)
            .header(
                "Authorization",
                &format!("Bearer {}", admin_token.expose_secret()),
            )
            .header("Content-Type", "application/json")
            .config()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(12)))
            .timeout_recv_response(Some(Duration::from_secs(25)))
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .send(auth_json.to_string().as_bytes())
        {
            Ok(resp) => {
                let st = resp.status().as_u16();
                if st >= 500 || st == 429 {
                    last_auth_err = format!("Worker auth HTTP {st}");
                    continue;
                }
                auth_resp_opt = Some(resp);
                break;
            }
            Err(e) => {
                last_auth_err = format!("Worker auth request failed: {e}");
            }
        }
    }
    let mut auth_resp = auth_resp_opt.ok_or(last_auth_err)?;
    let auth_status = auth_resp.status().as_u16();
    let auth_body = auth_resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Failed reading Worker auth response: {e}"))?;
    let auth_ms = auth_t0.elapsed().as_millis() as u64;

    if auth_status == 401 {
        return Err(
            "Worker rejected admin token (HTTP 401). Check your keyring WALLEX_ADMIN_TOKEN.".into(),
        );
    }
    let auth_parsed: UploadAuthResponse = serde_json::from_str(&auth_body)
        .map_err(|e| format!("Invalid Worker auth response (HTTP {auth_status}): {e}"))?;
    if !(200..300).contains(&auth_status) || !auth_parsed.ok {
        return Err(auth_parsed
            .error
            .unwrap_or_else(|| format!("Worker auth error (HTTP {auth_status})")));
    }
    if !auth_parsed.duplicate
        && (auth_parsed.upload_url.is_empty()
            || auth_parsed.public_key.is_empty()
            || auth_parsed.signature.is_empty()
            || auth_parsed.token.is_empty())
    {
        return Err("Worker upload-auth response missing ImageKit upload signature fields".into());
    }
    Ok((auth_parsed, auth_ms))
}

#[allow(clippy::too_many_arguments)]
fn upload_file_with_auth_and_progress(
    auth_parsed: &UploadAuthResponse,
    folder: &str,
    file_path: &Path,
    file_name: &str,
    mime_type: &str,
    on_bytes: Option<Arc<dyn Fn(u64, u64, f64, Option<u64>) + Send + Sync>>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(ImageKitUploadResponse, u64), String> {
    if is_upload_cancelled(cancel) {
        return Err("Upload cancelled by user.".into());
    }
    let size_bytes = std::fs::metadata(file_path)
        .map_err(|e| format!("Cannot read {}: {e}", file_path.display()))?
        .len();
    let expire_str = auth_parsed.expire.to_string();
    let ik_folder = if auth_parsed.folder.is_empty() {
        folder
    } else {
        auth_parsed.folder.as_str()
    };
    let send_timeout = Duration::from_secs(((size_bytes / 16_384) + 180).clamp(180, 1800));
    let recv_timeout = Duration::from_secs(120);
    let global_timeout = send_timeout + recv_timeout;

    let mut last_ik_err = String::new();
    for attempt in 0..3 {
        if is_upload_cancelled(cancel) {
            return Err("Upload cancelled by user.".into());
        }
        if attempt > 0
            && !sleep_cancellable(Duration::from_millis(900 * attempt as u64), cancel)
        {
            return Err("Upload cancelled by user.".into());
        }
        let ik_t0 = Instant::now();
        let boundary = format!(
            "----WallexUpload{}",
            random_hex(12).unwrap_or_else(|_| "7b8f9c2a1d".into())
        );
        let fields = [
            ("fileName", file_name),
            ("publicKey", auth_parsed.public_key.as_str()),
            ("token", auth_parsed.token.as_str()),
            ("expire", expire_str.as_str()),
            ("signature", auth_parsed.signature.as_str()),
            ("folder", ik_folder),
            ("useUniqueFileName", "true"),
        ];
        let (prefix, suffix) =
            build_multipart_framing(&boundary, &fields, "file", file_name, mime_type);
        let prefix_byte_len = prefix.len() as u64;
        let total_body_len = prefix_byte_len + size_bytes + suffix.len() as u64;
        let file_handle = File::open(file_path)
            .map_err(|e| format!("Failed opening {file_name} for upload: {e}"))?;
        let stream = Cursor::new(prefix)
            .chain(BufReader::with_capacity(512 * 1024, file_handle))
            .chain(Cursor::new(suffix));

        let cb_clone = on_bytes.clone();
        let progress_reader = ProgressReader::new(
            stream,
            total_body_len,
            Box::new(move |sent, total, speed_bps, eta_secs| {
                if let Some(cb) = cb_clone.as_ref() {
                    cb(
                        sent.saturating_sub(prefix_byte_len).min(size_bytes),
                        total.max(1),
                        speed_bps,
                        eta_secs,
                    );
                }
            }),
        )
        .with_cancel(cancel.cloned());

        let send_res = shared_http_agent()
            .post(&auth_parsed.upload_url)
            .header(
                "Content-Type",
                &format!("multipart/form-data; boundary={boundary}"),
            )
            .header("Content-Length", &total_body_len.to_string())
            .config()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_send_body(Some(send_timeout))
            .timeout_recv_response(Some(recv_timeout))
            .timeout_global(Some(global_timeout))
            .build()
            .send(ureq::SendBody::from_owned_reader(progress_reader));

        if is_upload_cancelled(cancel) {
            return Err("Upload cancelled by user.".into());
        }

        match send_res {
            Ok(mut ik_resp) => {
                let ik_status = ik_resp.status().as_u16();
                let ik_body = ik_resp
                    .body_mut()
                    .read_to_string()
                    .map_err(|e| format!("Failed reading ImageKit response: {e}"))?;
                let ik_ms = ik_t0.elapsed().as_millis() as u64;
                if (200..300).contains(&ik_status) {
                    let ik_parsed: ImageKitUploadResponse = serde_json::from_str(&ik_body)
                        .map_err(|e| format!("Invalid ImageKit upload JSON response: {e}"))?;
                    if ik_parsed.file_id.is_empty() {
                        return Err("ImageKit upload response omitted fileId".into());
                    }
                    return Ok((ik_parsed, ik_ms));
                }
                let msg = serde_json::from_str::<ImageKitUploadResponse>(&ik_body)
                    .ok()
                    .and_then(|r| r.message.or(r.help))
                    .unwrap_or_else(|| format!("ImageKit returned HTTP {ik_status}"));
                last_ik_err = format!("ImageKit upload error: {msg}");
                if ik_status < 500 && ik_status != 429 {
                    return Err(last_ik_err);
                }
            }
            Err(e) => {
                if is_upload_cancelled(cancel) {
                    return Err("Upload cancelled by user.".into());
                }
                last_ik_err = format!("Direct ImageKit upload failed: {e}");
            }
        }
    }

    Err(last_ik_err)
}

#[allow(clippy::too_many_arguments)]
fn upload_file_via_worker_auth_with_options(
    base_url: &str,
    admin_token: &SecretString,
    folder: &str,
    file_path: &Path,
    file_name: &str,
    mime_type: &str,
    sha256_opt: Option<&str>,
    on_bytes: Option<Arc<dyn Fn(u64, u64, f64, Option<u64>) + Send + Sync>>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(UploadAuthResponse, ImageKitUploadResponse, u64, u64), String> {
    let size_bytes = std::fs::metadata(file_path)
        .map_err(|e| format!("Cannot read {}: {e}", file_path.display()))?
        .len();
    let (auth_parsed, auth_ms) = request_upload_auth_only(
        base_url,
        admin_token,
        folder,
        file_name,
        size_bytes,
        sha256_opt,
        cancel,
    )?;
    if auth_parsed.duplicate {
        return Ok((
            auth_parsed,
            ImageKitUploadResponse {
                file_id: String::new(),
                url: String::new(),
                message: None,
                help: None,
            },
            auth_ms,
            0,
        ));
    }
    let (ik_parsed, ik_ms) = upload_file_with_auth_and_progress(
        &auth_parsed,
        folder,
        file_path,
        file_name,
        mime_type,
        on_bytes,
        cancel,
    )?;
    Ok((auth_parsed, ik_parsed, auth_ms, ik_ms))
}

fn execute_single_upload(
    base_url: &str,
    admin_token: &SecretString,
    job: &UploadJobSpec,
    tx: &async_channel::Sender<UploadEvent>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<UploadSuccess, UploadFailure> {
    let total_t0 = Instant::now();
    let job_id = &job.id;
    let total_size = job.image.size_bytes;

    let fail = |msg: String| UploadFailure {
        message: sanitize_error_message(&msg),
        elapsed_ms: total_t0.elapsed().as_millis() as u64,
    };

    if is_upload_cancelled(cancel) {
        return Err(fail("Upload cancelled by user.".into()));
    }

    let mut ckpt = if job.checkpoint.sha256_hash == job.image.sha256_hash {
        job.checkpoint.clone()
    } else {
        StaticUploadCheckpoint {
            sha256_hash: job.image.sha256_hash.clone(),
            ..Default::default()
        }
    };

    let custom_thumb_key = job
        .custom_thumbnail_path
        .as_ref()
        .map(|p| format!("custom:{}", p.display()))
        .unwrap_or_default();
    if ckpt.thumb_source_key != custom_thumb_key {
        ckpt.thumb_source_key = custom_thumb_key.clone();
        ckpt.uploaded_thumb_file_id = None;
    }

    let mut thumb_gen_ms = 0u64;
    let mut auth_ms = 0u64;
    let mut orig_ik_ms = 0u64;
    let mut thumb_upload_ms = 0u64;

    // Only upload a separate thumbnail for static wallpapers when user provided a custom thumbnail
    // or when the format isn't edge-transformable by ImageKit (BMP/TIFF/GIF/AVIF).
    let needs_separate_thumb = job.custom_thumbnail_path.is_some()
        || !matches!(
            job.image.mime_type,
            "image/jpeg" | "image/png" | "image/webp"
        );

    // Stage 1: Authenticate / duplicate check FIRST (before touching CPU thumbnail work)
    let _ = tx.send_blocking(UploadEvent::Progress {
        job_id: job_id.clone(),
        stage: UploadStage::Authenticating,
        fraction: 0.04,
        bytes_sent: 0,
        bytes_total: total_size,
        speed_bps: 0.0,
        eta_secs: None,
    });

    let main_auth_opt = if ckpt.uploaded_file_id.is_none() {
        let (auth_parsed, a_ms) = request_upload_auth_only(
            base_url,
            admin_token,
            "/wallex/wallpapers",
            &job.image.file_name,
            total_size,
            Some(&job.image.sha256_hash),
            cancel,
        )
        .map_err(&fail)?;
        auth_ms += a_ms;
        if auth_parsed.duplicate {
            let wp = auth_parsed.wallpaper.unwrap_or(ReturnedWallpaper {
                id: job.image.sha256_hash.clone(),
                title: job.title.clone(),
            });
            let _ = tx.send_blocking(UploadEvent::Progress {
                job_id: job_id.clone(),
                stage: UploadStage::Duplicate,
                fraction: 1.0,
                bytes_sent: total_size,
                bytes_total: total_size,
                speed_bps: 0.0,
                eta_secs: Some(0),
            });
            return Ok(UploadSuccess {
                wallpaper_id: wp.id,
                title: wp.title,
                duplicate: true,
                thumb_gen_ms: 0,
                auth_ms,
                imagekit_ms: 0,
                thumb_upload_ms: 0,
                finalize_ms: 0,
                total_ms: total_t0.elapsed().as_millis() as u64,
                bytes: total_size,
            });
        }
        Some(auth_parsed)
    } else {
        None
    };

    // Stage 2: Prepare optional custom/fallback thumbnail + fetch thumb auth in parallel with original upload
    let tmp_thumb_base = std::env::temp_dir().join(format!(
        "wallex_static_thumb_{}_{}",
        std::process::id(),
        random_hex(6).unwrap_or_else(|_| "01".into())
    ));
    let mut prepared_thumb_guard = TempFileGuard(None);
    let mut prepared_thumb: Option<(PathBuf, String, String)> = None;
    let mut thumb_auth_res: Option<Result<(UploadAuthResponse, u64), String>> = None;
    let mut orig_upload_res: Option<Result<(ImageKitUploadResponse, u64), String>> = None;

    let need_thumb_upload = needs_separate_thumb && ckpt.uploaded_thumb_file_id.is_none();

    if main_auth_opt.is_some() || need_thumb_upload {
        let tx_prog = tx.clone();
        let jid_prog = job_id.clone();
        if main_auth_opt.is_some() {
            let _ = tx.send_blocking(UploadEvent::Progress {
                job_id: job_id.clone(),
                stage: UploadStage::UploadingImageKit,
                fraction: 0.08,
                bytes_sent: 0,
                bytes_total: total_size,
                speed_bps: 0.0,
                eta_secs: None,
            });
        }

        let thumb_prep_res: Result<Option<(PathBuf, String, String, u64)>, String> =
            std::thread::scope(|s| {
                let h_orig = main_auth_opt.as_ref().map(|auth_p| {
                    let tx_p = tx_prog.clone();
                    let jid_p = jid_prog.clone();
                    s.spawn(move || {
                        let cb: Arc<dyn Fn(u64, u64, f64, Option<u64>) + Send + Sync> =
                            Arc::new(move |file_sent, _total_body, speed_bps, eta_secs| {
                                let frac = 0.08
                                    + 0.72
                                        * (file_sent as f64 / total_size.max(1) as f64)
                                            .clamp(0.0, 1.0);
                                let _ = tx_p.try_send(UploadEvent::Progress {
                                    job_id: jid_p.clone(),
                                    stage: UploadStage::UploadingImageKit,
                                    fraction: frac,
                                    bytes_sent: file_sent,
                                    bytes_total: total_size,
                                    speed_bps,
                                    eta_secs,
                                });
                            });
                        upload_file_with_auth_and_progress(
                            auth_p,
                            "/wallex/wallpapers",
                            &job.image.path,
                            &job.image.file_name,
                            job.image.mime_type,
                            Some(cb),
                            cancel,
                        )
                    })
                });

                let h_thumb_prep = if need_thumb_upload {
                    Some(s.spawn(|| -> Result<(PathBuf, String, String, u64), String> {
                        let tg_t0 = Instant::now();
                        if let Some(custom_thumb) = job.custom_thumbnail_path.as_ref() {
                            let prep = prepare_custom_thumbnail_for_upload(
                                custom_thumb,
                                &tmp_thumb_base,
                                5 * 1024 * 1024,
                            )?;
                            Ok((
                                prep.path,
                                prep.file_ext.to_string(),
                                prep.mime_type.to_string(),
                                tg_t0.elapsed().as_millis() as u64,
                            ))
                        } else {
                            let jpg_out = tmp_thumb_base.with_extension("jpg");
                            generate_static_thumbnail(&job.image.path, &jpg_out, 640)?;
                            Ok((
                                jpg_out,
                                "jpg".to_string(),
                                "image/jpeg".to_string(),
                                tg_t0.elapsed().as_millis() as u64,
                            ))
                        }
                    }))
                } else {
                    None
                };

                let h_thumb_auth = if need_thumb_upload {
                    let t_name = format!("{}_thumb.jpg", &job.image.sha256_hash[..12]);
                    Some(s.spawn(move || {
                        request_upload_auth_only(
                            base_url,
                            admin_token,
                            "/wallex/thumbnails",
                            &t_name,
                            128 * 1024,
                            None,
                            cancel,
                        )
                    }))
                } else {
                    None
                };

                if let Some(h) = h_orig {
                    orig_upload_res = Some(
                        h.join()
                            .map_err(|_| "Original upload worker panicked".to_string())?,
                    );
                }
                if let Some(h) = h_thumb_auth {
                    thumb_auth_res = Some(
                        h.join()
                            .map_err(|_| "Thumbnail auth worker panicked".to_string())?,
                    );
                }
                if let Some(h) = h_thumb_prep {
                    let tup = h
                        .join()
                        .map_err(|_| "Thumbnail prep worker panicked".to_string())??;
                    Ok(Some(tup))
                } else {
                    Ok(None)
                }
            });

        if let Some((p, ext, mime, tg_ms)) = thumb_prep_res.map_err(&fail)? {
            prepared_thumb_guard = TempFileGuard(Some(p.clone()));
            thumb_gen_ms = tg_ms;
            prepared_thumb = Some((p, ext, mime));
        }

        if let Some(res) = orig_upload_res {
            let (ik_parsed, ms) = res.map_err(&fail)?;
            orig_ik_ms = ms;
            ckpt.uploaded_file_id = Some(ik_parsed.file_id);
            let _ = tx.send_blocking(UploadEvent::CheckpointUpdated {
                job_id: job_id.clone(),
                checkpoint: ckpt.clone(),
            });
        }
    }

    let _keep_guard = prepared_thumb_guard;
    let file_id = ckpt
        .uploaded_file_id
        .clone()
        .ok_or_else(|| fail("Missing uploaded ImageKit file ID".into()))?;

    if need_thumb_upload {
        if let (Some((t_path, t_ext, t_mime)), Some(t_auth_r)) = (prepared_thumb, thumb_auth_res) {
            let (t_auth, t_a_ms) = t_auth_r.map_err(|e| fail(format!("Thumbnail auth failed: {e}")))?;
            auth_ms += t_a_ms;
            let thumb_name = format!("{}_thumb.{t_ext}", &job.image.sha256_hash[..12]);
            let (ik_thumb_parsed, t_ik_ms) = upload_file_with_auth_and_progress(
                &t_auth,
                "/wallex/thumbnails",
                &t_path,
                &thumb_name,
                &t_mime,
                None,
                cancel,
            )
            .map_err(|e| fail(format!("Thumbnail upload failed: {e}")))?;
            thumb_upload_ms = t_ik_ms;
            ckpt.uploaded_thumb_file_id = Some(ik_thumb_parsed.file_id);
            let _ = tx.send_blocking(UploadEvent::CheckpointUpdated {
                job_id: job_id.clone(),
                checkpoint: ckpt.clone(),
            });
        }
    }

    // Stage 3: Finalize metadata in Cloudflare D1 via Worker validation
    let _ = tx.send_blocking(UploadEvent::Progress {
        job_id: job_id.clone(),
        stage: UploadStage::FinalizingD1,
        fraction: 0.92,
        bytes_sent: total_size,
        bytes_total: total_size,
        speed_bps: 0.0,
        eta_secs: Some(1),
    });

    let fin_t0 = Instant::now();
    let fin_url = format!("{base_url}/api/admin/upload-finalize");
    let fin_body = serde_json::to_string(&FinalizePayload {
        file_id: &file_id,
        thumbnail_file_id: ckpt.uploaded_thumb_file_id.as_deref(),
        title: &job.title,
        category_slug: &job.category_slug,
        tags: &job.tags,
        collection: job.collection.as_slug(),
        sha256_hash: &job.image.sha256_hash,
    })
    .map_err(|e| fail(format!("Failed serializing finalize payload: {e}")))?;

    let mut fin_resp = shared_http_agent()
        .post(&fin_url)
        .header(
            "Authorization",
            &format!("Bearer {}", admin_token.expose_secret()),
        )
        .header("Content-Type", "application/json")
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(25)))
        .build()
        .send(fin_body.as_bytes())
        .map_err(|e| fail(format!("Worker finalize request failed: {e}")))?;

    let fin_status = fin_resp.status().as_u16();
    let fin_text = fin_resp
        .body_mut()
        .read_to_string()
        .map_err(|e| fail(format!("Failed reading Worker finalize response: {e}")))?;
    let finalize_ms = fin_t0.elapsed().as_millis() as u64;

    if !(200..300).contains(&fin_status) {
        let err_msg = serde_json::from_str::<JsonErrorBody>(&fin_text)
            .ok()
            .and_then(|b| b.error.or(b.message))
            .unwrap_or_else(|| format!("Finalize failed (HTTP {fin_status})"));
        return Err(fail(err_msg));
    }

    let fin_parsed: FinalizeResponse = serde_json::from_str(&fin_text)
        .map_err(|e| fail(format!("Invalid Worker finalize response: {e}")))?;
    if !fin_parsed.ok {
        return Err(fail(
            fin_parsed
                .error
                .unwrap_or_else(|| "Worker finalize returned ok=false".into()),
        ));
    }

    let wp = fin_parsed.wallpaper.unwrap_or(ReturnedWallpaper {
        id: file_id,
        title: job.title.clone(),
    });
    let total_ms = total_t0.elapsed().as_millis() as u64;
    trace_log(
        "Uploader",
        format!(
            "uploaded id={} dup={} bytes={} thumb_gen={}ms auth={}ms ik={}ms thumb_up={}ms finalize={}ms total={}ms",
            wp.id,
            fin_parsed.duplicate,
            total_size,
            thumb_gen_ms,
            auth_ms,
            orig_ik_ms,
            thumb_upload_ms,
            finalize_ms,
            total_ms
        ),
    );

    Ok(UploadSuccess {
        wallpaper_id: wp.id,
        title: wp.title,
        duplicate: fin_parsed.duplicate,
        thumb_gen_ms,
        auth_ms,
        imagekit_ms: orig_ik_ms,
        thumb_upload_ms,
        finalize_ms,
        total_ms,
        bytes: total_size,
    })
}

fn sanitize_error_message(msg: &str) -> String {
    msg.chars().take(280).collect()
}

#[derive(Debug, Clone)]
pub enum RemoteCategoryOutcome {
    Created {
        id: String,
        slug: String,
        name: String,
        description: String,
        icon_name: String,
        accent_hex: String,
    },
    Duplicate(String),
    ValidationError(String),
    Unauthorized(String),
    EndpointMissing,
    NetworkOrServerError(String),
}

#[derive(Deserialize)]
struct CreateCategoryResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    category: Option<CreateCategoryPayload>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct CreateCategoryPayload {
    id: String,
    slug: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    icon_name: String,
    #[serde(default)]
    accent_hex: String,
}

pub fn create_remote_category(
    worker_base_url: &str,
    admin_token: &SecretString,
    name: &str,
    description: &str,
    icon_name: &str,
    accent_hex: &str,
) -> RemoteCategoryOutcome {
    let base_url = worker_base_url.trim().trim_end_matches('/');
    if base_url.is_empty() {
        return RemoteCategoryOutcome::EndpointMissing;
    }
    let url = format!("{base_url}/api/admin/categories");
    let body = serde_json::json!({
        "name": name,
        "description": description,
        "icon_name": icon_name,
        "accent_hex": accent_hex,
    });
    let agent = shared_http_agent();
    let res = agent
        .post(&url)
        .header(
            "Authorization",
            &format!("Bearer {}", admin_token.expose_secret()),
        )
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .send(body.to_string().as_bytes());

    match res {
        Ok(mut resp) => {
            let status = resp.status().as_u16();
            let text = resp.body_mut().read_to_string().unwrap_or_default();
            let parsed = serde_json::from_str::<CreateCategoryResponse>(&text).ok();
            if (200..300).contains(&status) {
                if let Some(p) = parsed {
                    if p.ok {
                        if let Some(cat) = p.category {
                            return RemoteCategoryOutcome::Created {
                                id: cat.id,
                                slug: cat.slug,
                                name: cat.name,
                                description: cat.description,
                                icon_name: if cat.icon_name.is_empty() {
                                    icon_name.to_string()
                                } else {
                                    cat.icon_name
                                },
                                accent_hex: if cat.accent_hex.is_empty() {
                                    accent_hex.to_string()
                                } else {
                                    cat.accent_hex
                                },
                            };
                        }
                    }
                    if let Some(err) = p.error {
                        return RemoteCategoryOutcome::ValidationError(sanitize_error_message(&err));
                    }
                }
                return RemoteCategoryOutcome::NetworkOrServerError(
                    "Unexpected Worker category response".into(),
                );
            }

            let err_msg = parsed
                .and_then(|p| p.error)
                .unwrap_or_else(|| format!("HTTP {status}"));
            match status {
                401 | 403 => RemoteCategoryOutcome::Unauthorized(sanitize_error_message(&err_msg)),
                404 => RemoteCategoryOutcome::EndpointMissing,
                409 => RemoteCategoryOutcome::Duplicate(sanitize_error_message(&err_msg)),
                400 | 422 => {
                    RemoteCategoryOutcome::ValidationError(sanitize_error_message(&err_msg))
                }
                _ => RemoteCategoryOutcome::NetworkOrServerError(sanitize_error_message(&err_msg)),
            }
        }
        Err(e) => RemoteCategoryOutcome::NetworkOrServerError(sanitize_error_message(&format!("{e}"))),
    }
}

#[derive(Debug, Clone)]
pub struct LiveCloudUploadRequest {
    pub id: String,
    pub title: String,
    pub description: String,
    pub local_video_path: PathBuf,
    pub custom_thumbnail_path: Option<PathBuf>,
    pub category_slug: String,
    pub duration_secs: f64,
    pub width: u32,
    pub height: u32,
    pub file_size_bytes: u64,
    pub video_format: String,
    pub has_audio: bool,
    pub audio_allowed: bool,
    pub published: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCloudUploadTimings {
    pub thumb_gen_ms: u64,
    pub auth_ms: u64,
    pub thumb_upload_ms: u64,
    pub video_upload_ms: u64,
    pub d1_register_ms: u64,
    pub total_ms: u64,
    pub video_bytes: u64,
    pub avg_upload_mbps: f64,
}

#[derive(Debug, Clone)]
pub struct LiveCloudUploadResult {
    pub video_url: String,
    pub thumbnail_url: String,
    pub imagekit_file_id: String,
    pub imagekit_thumbnail_id: String,
    pub timings: LiveCloudUploadTimings,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCloudUploadCheckpoint {
    pub thumb_source_key: String,
    pub prepared_thumb_path: Option<PathBuf>,
    pub prepared_thumb_ext: Option<String>,
    pub prepared_thumb_mime: Option<String>,
    pub thumbnail_url: Option<String>,
    pub imagekit_thumbnail_id: Option<String>,
    pub video_url: Option<String>,
    pub imagekit_file_id: Option<String>,
}

fn emit_live_progress(
    cb: Option<&(dyn Fn(f64, &str) + Send + Sync)>,
    frac: f64,
    msg: &str,
) {
    if let Some(f) = cb {
        f(frac.clamp(0.0, 1.0), msg);
    }
}

/// Uploads a live video and its verified non-black thumbnail directly to ImageKit and registers it in Worker D1.
pub fn upload_live_wallpaper_to_cloud(
    worker_base_url: &str,
    admin_token: &SecretString,
    req: &LiveCloudUploadRequest,
) -> Result<LiveCloudUploadResult, String> {
    let mut checkpoint = LiveCloudUploadCheckpoint::default();
    upload_live_wallpaper_to_cloud_with_options(
        worker_base_url,
        admin_token,
        req,
        &mut checkpoint,
        None,
        None,
    )
}

/// Uploads a live video and its thumbnail directly to ImageKit and registers metadata in Worker D1,
/// prioritizing any custom thumbnail without ever invoking FFmpeg, supporting live progress,
/// immediate cancellation, and checkpoint-based retries so already-uploaded assets are skipped.
pub fn upload_live_wallpaper_to_cloud_with_options(
    worker_base_url: &str,
    admin_token: &SecretString,
    req: &LiveCloudUploadRequest,
    checkpoint: &mut LiveCloudUploadCheckpoint,
    cancel: Option<&Arc<AtomicBool>>,
    on_progress: Option<Arc<dyn Fn(f64, &str) + Send + Sync>>,
) -> Result<LiveCloudUploadResult, String> {
    let total_t0 = Instant::now();
    let prog_ref = on_progress.as_deref();
    if is_upload_cancelled(cancel) {
        return Err("Publishing cancelled by user.".into());
    }

    let base_url = worker_base_url.trim().trim_end_matches('/');
    if base_url.is_empty() {
        return Err("Worker API URL is empty".into());
    }

    // 1. Check thumbnail checkpoint state (strict custom thumbnail priority)
    let thumb_source_key = if let Some(custom_p) = req.custom_thumbnail_path.as_ref() {
        format!("custom:{}", custom_p.display())
    } else {
        format!("auto:{}", req.local_video_path.display())
    };
    if checkpoint.thumb_source_key != thumb_source_key {
        checkpoint.thumb_source_key = thumb_source_key.clone();
        checkpoint.prepared_thumb_path = None;
        checkpoint.prepared_thumb_ext = None;
        checkpoint.prepared_thumb_mime = None;
        checkpoint.thumbnail_url = None;
        checkpoint.imagekit_thumbnail_id = None;
    }

    let need_thumb_upload = checkpoint
        .thumbnail_url
        .as_ref()
        .map(|u| u.is_empty())
        .unwrap_or(true)
        || checkpoint
            .imagekit_thumbnail_id
            .as_ref()
            .map(|i| i.is_empty())
            .unwrap_or(true);
    let need_video_upload = checkpoint
        .video_url
        .as_ref()
        .map(|u| u.is_empty())
        .unwrap_or(true)
        || checkpoint
            .imagekit_file_id
            .as_ref()
            .map(|i| i.is_empty())
            .unwrap_or(true);

    let ext = if req.video_format.eq_ignore_ascii_case("WEBM") {
        "webm"
    } else {
        "mp4"
    };
    let video_mime = if ext == "webm" { "video/webm" } else { "video/mp4" };
    let video_name = req
        .local_video_path
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}.{ext}", req.id));
    let video_size_bytes = std::fs::metadata(&req.local_video_path)
        .map(|m| m.len())
        .unwrap_or(req.file_size_bytes);

    let mut owned_temp_thumb: Option<PathBuf> = None;
    let mut thumb_gen_ms = 0u64;
    let mut auth_ms = 0u64;
    let mut thumb_auth_opt: Option<UploadAuthResponse> = None;
    let mut video_auth_opt: Option<UploadAuthResponse> = None;

    emit_live_progress(
        prog_ref,
        0.04,
        if req.custom_thumbnail_path.is_some() {
            "Preparing custom thumbnail & requesting upload authorization..."
        } else {
            "Preparing video thumbnail & requesting upload authorization..."
        },
    );

    // Phase 1: Overlap thumbnail prep / auto extraction + thumb upload-auth + video upload-auth!
    let auth_t0 = Instant::now();
    let (thumb_prep_res, thumb_auth_res, video_auth_res) = std::thread::scope(|s| {
        let h_prep = s.spawn(|| -> Result<Option<(PathBuf, String, String, bool, u64)>, String> {
            if !need_thumb_upload {
                return Ok(None);
            }
            let tg_t0 = Instant::now();
            if let Some(custom_p) = req.custom_thumbnail_path.as_ref() {
                if let (Some(p), Some(ext), Some(mime)) = (
                    checkpoint
                        .prepared_thumb_path
                        .as_ref()
                        .filter(|p| p.is_file())
                        .cloned(),
                    checkpoint.prepared_thumb_ext.clone(),
                    checkpoint.prepared_thumb_mime.clone(),
                ) {
                    Ok(Some((p, ext, mime, false, 0)))
                } else {
                    let out_base = std::env::temp_dir().join(format!(
                        "wallex_live_custom_{}_{}",
                        std::process::id(),
                        random_hex(6).unwrap_or_else(|_| "01".into())
                    ));
                    let prep =
                        prepare_custom_thumbnail_for_upload(custom_p, &out_base, 5 * 1024 * 1024)?;
                    Ok(Some((
                        prep.path,
                        prep.file_ext.to_string(),
                        prep.mime_type.to_string(),
                        true,
                        tg_t0.elapsed().as_millis() as u64,
                    )))
                }
            } else if let Some(reused) = checkpoint
                .prepared_thumb_path
                .as_ref()
                .filter(|p| is_valid_thumbnail_file(p))
                .cloned()
            {
                Ok(Some((reused, "jpg".to_string(), "image/jpeg".to_string(), false, 0)))
            } else {
                let tmp_thumb = std::env::temp_dir().join(format!(
                    "wallex_live_thumb_{}_{}.jpg",
                    std::process::id(),
                    random_hex(6).unwrap_or_else(|_| "01".into())
                ));
                generate_video_thumbnail_with_options(
                    &req.local_video_path,
                    &tmp_thumb,
                    cancel.map(|c| c.as_ref()),
                    Duration::from_secs(45),
                )?;
                Ok(Some((
                    tmp_thumb,
                    "jpg".to_string(),
                    "image/jpeg".to_string(),
                    false,
                    tg_t0.elapsed().as_millis() as u64,
                )))
            }
        });

        let h_tauth = if need_thumb_upload {
            let t_name = format!("{}_thumb.jpg", req.id);
            Some(s.spawn(move || {
                request_upload_auth_only(
                    base_url,
                    admin_token,
                    "/wallex/live-thumbnails",
                    &t_name,
                    256 * 1024,
                    None,
                    cancel,
                )
            }))
        } else {
            None
        };

        let h_vauth = if need_video_upload {
            let v_name = video_name.clone();
            Some(s.spawn(move || {
                request_upload_auth_only(
                    base_url,
                    admin_token,
                    "/wallex/live-videos",
                    &v_name,
                    video_size_bytes,
                    None,
                    cancel,
                )
            }))
        } else {
            None
        };

        let prep_r = h_prep
            .join()
            .unwrap_or_else(|_| Err("Thumbnail preparation worker panicked".into()));
        let t_r = h_tauth
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err("Thumbnail auth worker panicked".into()))
            })
            .transpose();
        let v_r = h_vauth
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err("Video auth worker panicked".into()))
            })
            .transpose();
        (prep_r, t_r, v_r)
    });

    let thumb_prep = thumb_prep_res?;
    if let Some((ref p, ref t_ext, ref t_mime, is_owned_tmp, tg_ms)) = thumb_prep {
        thumb_gen_ms = tg_ms;
        checkpoint.prepared_thumb_path = Some(p.clone());
        checkpoint.prepared_thumb_ext = Some(t_ext.clone());
        checkpoint.prepared_thumb_mime = Some(t_mime.clone());
        if is_owned_tmp {
            owned_temp_thumb = Some(p.clone());
        }
    }
    let _tmp_custom_guard = TempFileGuard(owned_temp_thumb);

    if let Some((t_auth, _)) = thumb_auth_res? {
        thumb_auth_opt = Some(t_auth);
    }
    if let Some((v_auth, _)) = video_auth_res? {
        video_auth_opt = Some(v_auth);
    }
    if need_thumb_upload || need_video_upload {
        auth_ms = auth_t0.elapsed().as_millis() as u64;
    }

    if is_upload_cancelled(cancel) {
        return Err("Publishing cancelled by user.".into());
    }

    // Phase 2: Upload thumbnail & video CONCURRENTLY using pre-fetched auths (skipping any cached checkpoint parts)
    let mut thumb_upload_ms = 0u64;
    let mut video_upload_ms = 0u64;

    let cached_thumb = match (
        checkpoint.thumbnail_url.clone(),
        checkpoint.imagekit_thumbnail_id.clone(),
    ) {
        (Some(url), Some(fid)) if !url.is_empty() && !fid.is_empty() => Some((url, fid)),
        _ => None,
    };
    let cached_video = match (
        checkpoint.video_url.clone(),
        checkpoint.imagekit_file_id.clone(),
    ) {
        (Some(url), Some(fid)) if !url.is_empty() && !fid.is_empty() => Some((url, fid)),
        _ => None,
    };

    if cached_thumb.is_some() && cached_video.is_some() {
        emit_live_progress(prog_ref, 0.90, "Thumbnail & video already uploaded; publishing metadata...");
    }

    let (thumb_res_opt, video_res_opt) = if cached_thumb.is_none() || cached_video.is_none() {
        std::thread::scope(|s| {
            let h_thumb = if cached_thumb.is_none() {
                let (thumb_upload_path, thumb_ext, thumb_mime, _, _) = thumb_prep
                    .as_ref()
                    .ok_or_else(|| "Prepared thumbnail path missing".to_string())?;
                let t_auth = thumb_auth_opt
                    .as_ref()
                    .ok_or_else(|| "Missing pre-fetched thumbnail auth".to_string())?;
                let thumb_name = format!("{}_thumb.{thumb_ext}", req.id);
                let prog_t = on_progress.clone();
                let t_path = thumb_upload_path.clone();
                let t_m = thumb_mime.clone();
                let video_already_done = cached_video.is_some();
                Some(s.spawn(move || {
                    if video_already_done {
                        emit_live_progress(prog_t.as_deref(), 0.50, "Uploading thumbnail...");
                    }
                    upload_file_with_auth_and_progress(
                        t_auth,
                        "/wallex/live-thumbnails",
                        &t_path,
                        &thumb_name,
                        &t_m,
                        None,
                        cancel,
                    )
                    .map_err(|e| format!("Live thumbnail upload failed: {e}"))
                }))
            } else {
                None
            };

            let h_video = if cached_video.is_none() {
                let v_auth = video_auth_opt
                    .as_ref()
                    .ok_or_else(|| "Missing pre-fetched video auth".to_string())?;
                let vid_total_mb = (video_size_bytes as f64 / (1024.0 * 1024.0)).max(0.1);
                let prog_v = on_progress.clone();
                let cb_v: Option<Arc<dyn Fn(u64, u64, f64, Option<u64>) + Send + Sync>> =
                    prog_v.map(|p| {
                        let cb: Arc<dyn Fn(u64, u64, f64, Option<u64>) + Send + Sync> =
                            Arc::new(move |sent, _total, speed_bps, eta_secs| {
                                let ratio =
                                    (sent as f64 / video_size_bytes.max(1) as f64).clamp(0.0, 1.0);
                                let frac = 0.15 + 0.75 * ratio;
                                let pct = (ratio * 100.0).round() as u32;
                                let sent_mb = sent as f64 / (1024.0 * 1024.0);
                                let spd = format_speed_mbps(speed_bps);
                                let eta = format_eta_secs(eta_secs);
                                p(
                                    frac,
                                    &format!(
                                        "Uploading video: {sent_mb:.1} / {vid_total_mb:.1} MB ({pct}%) · {spd} · ETA {eta}"
                                    ),
                                );
                            });
                        cb
                    });
                emit_live_progress(
                    prog_ref,
                    0.15,
                    &format!("Uploading video & thumbnail: 0.0 / {vid_total_mb:.1} MB (0%)..."),
                );
                let v_path = req.local_video_path.clone();
                let v_name = video_name.clone();
                Some(s.spawn(move || {
                    upload_file_with_auth_and_progress(
                        v_auth,
                        "/wallex/live-videos",
                        &v_path,
                        &v_name,
                        video_mime,
                        cb_v,
                        cancel,
                    )
                    .map_err(|e| format!("Live video upload failed: {e}"))
                }))
            } else {
                None
            };

            let t_res = h_thumb.map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err("Live thumbnail upload worker panicked".into()))
            });
            let v_res = h_video.map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err("Live video upload worker panicked".into()))
            });
            Ok::<_, String>((t_res, v_res))
        })?
    } else {
        (None, None)
    };

    // Save any partial successes to checkpoint BEFORE propagating any error so Retry skips finished parts
    if let Some(Ok((ref ik_thumb, t_ms))) = thumb_res_opt {
        if !ik_thumb.url.is_empty() {
            thumb_upload_ms = t_ms;
            checkpoint.thumbnail_url = Some(ik_thumb.url.clone());
            checkpoint.imagekit_thumbnail_id = Some(ik_thumb.file_id.clone());
        }
    }
    if let Some(Ok((ref ik_video, v_ms))) = video_res_opt {
        if !ik_video.url.is_empty() {
            video_upload_ms = v_ms;
            checkpoint.video_url = Some(ik_video.url.clone());
            checkpoint.imagekit_file_id = Some(ik_video.file_id.clone());
        }
    }

    let (thumb_url, thumb_file_id) = match cached_thumb {
        Some((url, fid)) => (url, fid),
        None => {
            let (ik_thumb, _) = thumb_res_opt
                .ok_or_else(|| "Thumbnail upload did not execute".to_string())??;
            if ik_thumb.url.is_empty() {
                return Err("ImageKit thumbnail upload did not return a thumbnail URL".into());
            }
            (ik_thumb.url, ik_thumb.file_id)
        }
    };

    let (video_url, video_file_id) = match cached_video {
        Some((url, fid)) => (url, fid),
        None => {
            let (ik_video, _) = video_res_opt
                .ok_or_else(|| "Video upload did not execute".to_string())??;
            if ik_video.url.is_empty() {
                return Err("ImageKit video upload did not return a video URL".into());
            }
            emit_live_progress(prog_ref, 0.90, "Media uploaded. Finalizing catalog entry...");
            (ik_video.url, ik_video.file_id)
        }
    };

    if is_upload_cancelled(cancel) {
        return Err("Publishing cancelled by user.".into());
    }

    // 4. Register / publish metadata in Worker D1
    let d1_t0 = Instant::now();
    emit_live_progress(prog_ref, 0.93, "Publishing metadata to Wallex D1 catalog...");
    let body = serde_json::json!({
        "id": req.id,
        "title": req.title,
        "description": req.description,
        "video_url": video_url,
        "thumbnail_url": thumb_url,
        "imagekit_file_id": video_file_id,
        "imagekit_thumbnail_id": thumb_file_id,
        "category_slug": req.category_slug,
        "duration_secs": req.duration_secs,
        "width": req.width,
        "height": req.height,
        "file_size_bytes": req.file_size_bytes,
        "video_format": req.video_format,
        "has_audio": req.has_audio,
        "audio_allowed": req.audio_allowed,
        "published": req.published,
        "created_at": req.created_at,
    });

    let body_bytes = body.to_string().into_bytes();
    let reg_url = format!("{base_url}/api/admin/live-wallpapers");
    let mut reg_ok = false;
    let mut last_reg_err = String::new();
    for attempt in 0..3 {
        if is_upload_cancelled(cancel) {
            return Err("Publishing cancelled by user.".into());
        }
        if attempt > 0 {
            if !sleep_cancellable(Duration::from_millis(600 * attempt as u64), cancel) {
                return Err("Publishing cancelled by user.".into());
            }
        }
        match shared_http_agent()
            .post(&reg_url)
            .header(
                "Authorization",
                &format!("Bearer {}", admin_token.expose_secret()),
            )
            .header("Content-Type", "application/json")
            .config()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(25)))
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .send(&body_bytes)
        {
            Ok(mut resp) => {
                let status = resp.status().as_u16();
                let txt = resp.body_mut().read_to_string().unwrap_or_default();
                if (200..300).contains(&status) {
                    reg_ok = true;
                    break;
                }
                let msg = serde_json::from_str::<JsonErrorBody>(&txt)
                    .ok()
                    .and_then(|b| b.error.or(b.message))
                    .unwrap_or_else(|| format!("HTTP {status}"));
                last_reg_err = format!("Worker live catalog registration failed: {msg}");
                if status < 500 && status != 429 {
                    return Err(last_reg_err);
                }
            }
            Err(e) => {
                last_reg_err = format!("Worker live wallpaper registration failed: {e}");
            }
        }
    }
    if !reg_ok {
        return Err(last_reg_err);
    }

    let d1_register_ms = d1_t0.elapsed().as_millis() as u64;
    let total_ms = total_t0.elapsed().as_millis() as u64;
    let avg_upload_mbps = if video_upload_ms > 0 {
        (video_size_bytes as f64 / (1024.0 * 1024.0)) / (video_upload_ms as f64 / 1000.0)
    } else {
        0.0
    };
    trace_log(
        "LiveUploader",
        format!(
            "published id={} bytes={} thumb_gen={}ms auth={}ms thumb_up={}ms video_up={}ms ({:.2} MB/s) d1={}ms total={}ms",
            req.id,
            video_size_bytes,
            thumb_gen_ms,
            auth_ms,
            thumb_upload_ms,
            video_upload_ms,
            avg_upload_mbps,
            d1_register_ms,
            total_ms
        ),
    );

    emit_live_progress(prog_ref, 1.0, "Published live wallpaper successfully.");
    Ok(LiveCloudUploadResult {
        video_url,
        thumbnail_url: thumb_url,
        imagekit_file_id: video_file_id,
        imagekit_thumbnail_id: thumb_file_id,
        timings: LiveCloudUploadTimings {
            thumb_gen_ms,
            auth_ms,
            thumb_upload_ms,
            video_upload_ms,
            d1_register_ms,
            total_ms,
            video_bytes: video_size_bytes,
            avg_upload_mbps,
        },
    })
}

#[derive(Debug, Clone)]
pub struct LiveBatchJobSpec {
    pub job_id: String,
    pub req: LiveCloudUploadRequest,
    pub checkpoint: LiveCloudUploadCheckpoint,
    pub upload_to_cloud: bool,
    pub local_live_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub enum LiveBatchEvent {
    Progress {
        job_id: String,
        fraction: f64,
        message: String,
        bytes_sent: u64,
        bytes_total: u64,
    },
    JobFinished {
        job_id: String,
        checkpoint: LiveCloudUploadCheckpoint,
        result: Result<(String, String, Option<LiveCloudUploadTimings>), String>,
        elapsed_ms: u64,
    },
    BatchCompleted {
        succeeded: usize,
        failed: usize,
        wall_ms: u64,
    },
}

/// Executes controlled parallel live wallpaper publishing (`MAX_PARALLEL_LIVE_UPLOADS = 2`)
/// with per-video progress, cancellation, checkpoint preservation for Retry/Resume, and zero-copy
/// `hard_link` (or overlapped background copy) for local library staging.
pub fn start_live_upload_batch_cancellable(
    worker_base_url: String,
    admin_token: Option<SecretString>,
    jobs: Vec<LiveBatchJobSpec>,
    cancel: Option<Arc<AtomicBool>>,
) -> async_channel::Receiver<LiveBatchEvent> {
    let (tx, rx) = async_channel::bounded(512);
    if jobs.is_empty() {
        let _ = tx.try_send(LiveBatchEvent::BatchCompleted {
            succeeded: 0,
            failed: 0,
            wall_ms: 0,
        });
        return rx;
    }

    let worker_count = jobs.len().min(MAX_PARALLEL_LIVE_UPLOADS).max(1);
    let queue = Arc::new(Mutex::new(VecDeque::from(jobs)));
    let summary = Arc::new(Mutex::new((0usize, 0usize)));
    let clean_base = worker_base_url.trim().trim_end_matches('/').to_string();

    std::thread::Builder::new()
        .name("wallex-live-batch-coord".into())
        .spawn(move || {
            let batch_t0 = Instant::now();
            let mut handles = Vec::with_capacity(worker_count);
            for w_idx in 0..worker_count {
                let q = queue.clone();
                let sum = summary.clone();
                let tx_w = tx.clone();
                let base = clean_base.clone();
                let tok = admin_token.clone();
                let cancel_w = cancel.clone();
                if let Ok(h) = std::thread::Builder::new()
                    .name(format!("wallex-live-batch-{w_idx}"))
                    .spawn(move || loop {
                        if cancel_w
                            .as_ref()
                            .map(|c| c.load(Ordering::Relaxed))
                            .unwrap_or(false)
                        {
                            break;
                        }
                        let job = {
                            let Ok(mut g) = q.lock() else { break };
                            g.pop_front()
                        };
                        let Some(mut job) = job else { break };
                        let t0 = Instant::now();
                        let jid = job.job_id.clone();

                        let res = execute_live_batch_item(
                            &base,
                            tok.as_ref(),
                            &mut job,
                            &tx_w,
                            cancel_w.as_ref(),
                        );
                        if let Ok(mut g) = sum.lock() {
                            if res.is_ok() {
                                g.0 += 1;
                            } else {
                                g.1 += 1;
                            }
                        }
                        let _ = tx_w.send_blocking(LiveBatchEvent::JobFinished {
                            job_id: jid,
                            checkpoint: job.checkpoint,
                            result: res,
                            elapsed_ms: t0.elapsed().as_millis() as u64,
                        });
                    })
                {
                    handles.push(h);
                }
            }
            for h in handles {
                let _ = h.join();
            }
            let (succeeded, failed) = summary.lock().map(|g| *g).unwrap_or((0, 0));
            let wall_ms = batch_t0.elapsed().as_millis() as u64;
            trace_log(
                "LiveBatch",
                format!("batch complete ok={succeeded} failed={failed} wall_ms={wall_ms}"),
            );
            let _ = tx.send_blocking(LiveBatchEvent::BatchCompleted {
                succeeded,
                failed,
                wall_ms,
            });
        })
        .ok();

    rx
}

fn execute_live_batch_item(
    base_url: &str,
    admin_token: Option<&SecretString>,
    job: &mut LiveBatchJobSpec,
    tx: &async_channel::Sender<LiveBatchEvent>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(String, String, Option<LiveCloudUploadTimings>), String> {
    if is_upload_cancelled(cancel) {
        return Err("Publishing cancelled by user.".into());
    }
    let src_video = job.req.local_video_path.clone();
    let total_bytes = std::fs::metadata(&src_video)
        .map(|m| m.len())
        .unwrap_or(job.req.file_size_bytes);
    if job.upload_to_cloud && total_bytes > 100 * 1024 * 1024 {
        return Err("Video exceeds 100 MB online catalog limit.".into());
    }
    std::fs::create_dir_all(&job.local_live_dir)
        .map_err(|e| format!("Failed creating live_wallpapers folder: {e}"))?;
    let ext = if job.req.video_format.eq_ignore_ascii_case("WEBM") {
        "webm"
    } else {
        "mp4"
    };
    let dest_video = job.local_live_dir.join(format!("{}.{ext}", job.req.id));
    let dest_thumb_base = job.local_live_dir.join(format!("{}_thumb", job.req.id));
    let dest_thumb_jpg = job.local_live_dir.join(format!("{}_thumb.jpg", job.req.id));

    let need_copy = dest_video != src_video
        && std::fs::metadata(&dest_video)
            .map(|m| m.len() != total_bytes)
            .unwrap_or(true);
    let copied_via_link = if need_copy {
        std::fs::hard_link(&src_video, &dest_video).is_ok()
    } else {
        true
    };

    if job.upload_to_cloud {
        let tok = admin_token
            .ok_or_else(|| "Admin token missing from keyring for cloud upload.".to_string())?;
        let tx_p = tx.clone();
        let jid = job.job_id.clone();
        let cb: Arc<dyn Fn(f64, &str) + Send + Sync> = Arc::new(move |frac, msg| {
            let sent = ((frac.clamp(0.15, 0.90) - 0.15) / 0.75 * total_bytes as f64) as u64;
            let _ = tx_p.try_send(LiveBatchEvent::Progress {
                job_id: jid.clone(),
                fraction: frac,
                message: msg.to_string(),
                bytes_sent: sent.min(total_bytes),
                bytes_total: total_bytes,
            });
        });

        // Overlap cross-filesystem copy with cloud upload (uploading directly from src_video)
        let (copy_res, upload_res) = std::thread::scope(|s| {
            let h_copy = if !copied_via_link {
                let sv = src_video.clone();
                let dv = dest_video.clone();
                Some(s.spawn(move || {
                    std::fs::copy(&sv, &dv)
                        .map(|_| ())
                        .map_err(|e| format!("Failed copying video to local library: {e}"))
                }))
            } else {
                None
            };
            let up = upload_live_wallpaper_to_cloud_with_options(
                base_url,
                tok,
                &job.req,
                &mut job.checkpoint,
                cancel,
                Some(cb),
            );
            let cp = h_copy
                .map(|h| h.join().unwrap_or_else(|_| Err("Local copy panicked".into())))
                .unwrap_or(Ok(()));
            (cp, up)
        });
        let up = upload_res?;
        copy_res?;

        // Persist local copy of thumbnail for offline/downloads panel cleanly
        if let Some(prep_p) = job.checkpoint.prepared_thumb_path.as_ref() {
            let target_t = if let Some(ext_t) = job.checkpoint.prepared_thumb_ext.as_deref() {
                dest_thumb_base.with_extension(ext_t)
            } else {
                dest_thumb_jpg
            };
            if prep_p != &target_t && prep_p.is_file() && !target_t.is_file() {
                let _ = std::fs::copy(prep_p, &target_t);
            }
        }
        Ok((up.video_url, up.thumbnail_url, Some(up.timings)))
    } else {
        if !copied_via_link {
            std::fs::copy(&src_video, &dest_video)
                .map_err(|e| format!("Failed copying video to local library: {e}"))?;
        }
        let local_thumb = if let Some(ct) = job.req.custom_thumbnail_path.as_ref() {
            let prep = prepare_custom_thumbnail_for_upload(ct, &dest_thumb_base, 5 * 1024 * 1024)?;
            prep.path
        } else if let Some(cached) = job
            .checkpoint
            .prepared_thumb_path
            .as_ref()
            .filter(|p| is_valid_thumbnail_file(p))
            .cloned()
        {
            if cached != dest_thumb_jpg {
                std::fs::copy(&cached, &dest_thumb_jpg)
                    .map_err(|e| format!("Failed saving thumbnail: {e}"))?;
            }
            dest_thumb_jpg
        } else {
            generate_video_thumbnail_with_options(
                &dest_video,
                &dest_thumb_jpg,
                cancel.map(|c| c.as_ref()),
                Duration::from_secs(45),
            )?;
            dest_thumb_jpg
        };
        let _ = tx.try_send(LiveBatchEvent::Progress {
            job_id: job.job_id.clone(),
            fraction: 1.0,
            message: "Saved to local library.".into(),
            bytes_sent: total_bytes,
            bytes_total: total_bytes,
        });
        Ok((
            dest_video.to_string_lossy().to_string(),
            local_thumb.to_string_lossy().to_string(),
            None,
        ))
    }
}

pub fn update_remote_live_wallpaper(
    worker_base_url: &str,
    admin_token: &SecretString,
    id: &str,
    title: &str,
    description: &str,
    category_slug: &str,
    audio_allowed: bool,
    published: bool,
) -> Result<(), String> {
    let base_url = worker_base_url.trim().trim_end_matches('/');
    if base_url.is_empty() {
        return Ok(());
    }
    let body = serde_json::json!({
        "title": title,
        "description": description,
        "category_slug": category_slug,
        "audio_allowed": audio_allowed,
        "published": published,
    });
    let resp = shared_http_agent()
        .patch(&format!("{base_url}/api/admin/live-wallpapers/{id}"))
        .header(
            "Authorization",
            &format!("Bearer {}", admin_token.expose_secret()),
        )
        .header("Content-Type", "application/json")
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .send(body.to_string().as_bytes())
        .map_err(|e| format!("Remote live wallpaper update failed: {e}"))?;
    let status = resp.status().as_u16();
    if status == 404 {
        return Ok(());
    }
    if !(200..300).contains(&status) {
        return Err(format!("Remote update rejected (HTTP {status})"));
    }
    Ok(())
}

pub fn delete_remote_live_wallpaper(
    worker_base_url: &str,
    admin_token: &SecretString,
    id: &str,
) -> Result<(), String> {
    let base_url = worker_base_url.trim().trim_end_matches('/');
    if base_url.is_empty() {
        return Ok(());
    }
    let resp = shared_http_agent()
        .delete(&format!("{base_url}/api/admin/live-wallpapers/{id}"))
        .header(
            "Authorization",
            &format!("Bearer {}", admin_token.expose_secret()),
        )
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .call()
        .map_err(|e| format!("Remote live wallpaper delete failed: {e}"))?;
    let status = resp.status().as_u16();
    if status == 404 || (200..300).contains(&status) {
        Ok(())
    } else {
        Err(format!("Remote delete rejected (HTTP {status})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_inspect_local_image_valid_png_and_rejects_non_image() {
        let dir = std::env::temp_dir().join(format!("wallex_upl_inspect_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        let png_path = dir.join("my_sunset-01.png");
        let img = image::RgbImage::from_fn(32, 18, |x, y| image::Rgb([(x * 6) as u8, (y * 10) as u8, 200]));
        img.save_with_format(&png_path, image::ImageFormat::Png).unwrap();

        let validated = inspect_local_image(&png_path).expect("valid png");
        assert_eq!(validated.mime_type, "image/png");
        assert_eq!(validated.format_label, "PNG");
        assert_eq!((validated.width, validated.height), (32, 18));
        assert_eq!(validated.default_title, "My Sunset 01");
        assert_eq!(validated.sha256_hash.len(), 64);

        let bad_path = dir.join("fake.png");
        std::fs::write(&bad_path, b"not a real image payload").unwrap();
        assert!(inspect_local_image(&bad_path).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_multipart_stream_preserves_original_bytes_and_reports_progress() {
        let dir = std::env::temp_dir().join(format!("wallex_upl_stream_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        let orig_bytes: Vec<u8> = (0..131_072).map(|i| (i % 251) as u8).collect();
        let file_path = dir.join("orig.bin");
        std::fs::write(&file_path, &orig_bytes).unwrap();

        let (prefix, suffix) = build_multipart_framing(
            "----TestBoundary",
            &[("publicKey", "pub_123"), ("token", "tok_abc")],
            "file",
            "orig.png",
            "image/png",
        );
        let total = (prefix.len() + orig_bytes.len() + suffix.len()) as u64;
        let f = File::open(&file_path).unwrap();
        let chain = Cursor::new(prefix.clone())
            .chain(f)
            .chain(Cursor::new(suffix.clone()));

        let events = Arc::new(Mutex::new(Vec::new()));
        let ev_clone = events.clone();
        let mut reader = ProgressReader::new(
            chain,
            total,
            Box::new(move |sent, tot, _speed_bps, _eta_secs| {
                ev_clone.lock().unwrap().push((sent, tot));
            }),
        );
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();

        assert_eq!(out.len() as u64, total);
        let body_start = prefix.len();
        let body_end = out.len() - suffix.len();
        assert_eq!(&out[body_start..body_end], orig_bytes.as_slice());
        assert!(!events.lock().unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_generate_static_thumbnail_preserves_aspect_and_rejects_invalid() {
        let dir = std::env::temp_dir().join(format!("wallex_static_thumb_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let src_png = dir.join("wide.png");
        let img = image::RgbImage::from_fn(1280, 640, |x, y| {
            image::Rgb([((x / 5) % 255) as u8, ((y / 3) % 255) as u8, 180])
        });
        img.save_with_format(&src_png, image::ImageFormat::Png).unwrap();

        let out_jpg = dir.join("wide_thumb.jpg");
        let (tw, th) = generate_static_thumbnail(&src_png, &out_jpg, 640).expect("static thumb");
        assert_eq!((tw, th), (640, 320));
        assert!(out_jpg.is_file());

        let bad = dir.join("corrupt.png");
        std::fs::write(&bad, b"broken-image-data").unwrap();
        assert!(generate_static_thumbnail(&bad, &dir.join("bad_thumb.jpg"), 640).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[derive(Default)]
    struct MockLiveServerState {
        auth_hits: usize,
        ik_thumb_hits: usize,
        ik_video_hits: usize,
        ik_static_hits: usize,
        d1_publish_hits: usize,
        d1_finalize_hits: usize,
        fail_video_upload: bool,
        fail_d1_finalize: bool,
        return_duplicate: bool,
        last_thumb_body: Vec<u8>,
        last_d1_body: String,
    }

    fn spawn_mock_live_server(
        state: Arc<Mutex<MockLiveServerState>>,
        shutdown: Arc<AtomicBool>,
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock listener");
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://127.0.0.1:{}", addr.port());
        let base_clone = base_url.clone();

        let handle = std::thread::spawn(move || {
            while !shutdown.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut reader = BufReader::new(stream.try_clone().unwrap());

                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    continue;
                }
                let mut content_len: usize = 0;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = h.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = trimmed.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse::<usize>().unwrap_or(0);
                        }
                    }
                }
                let mut body = vec![0u8; content_len];
                if content_len > 0 {
                    if reader.read_exact(&mut body).is_err() {
                        continue;
                    }
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("/");
                let body_str = String::from_utf8_lossy(&body);
                let (status_line, resp_json) = if path == "/api/admin/upload-auth" {
                    let mut st = state.lock().unwrap();
                    st.auth_hits += 1;
                    let folder = if body_str.contains("/wallex/live-thumbnails") {
                        "/wallex/live-thumbnails"
                    } else if body_str.contains("/wallex/thumbnails") {
                        "/wallex/thumbnails"
                    } else if body_str.contains("/wallex/wallpapers") {
                        "/wallex/wallpapers"
                    } else {
                        "/wallex/live-videos"
                    };
                    if st.return_duplicate && folder == "/wallex/wallpapers" {
                        (
                            "200 OK",
                            serde_json::json!({
                                "ok": true,
                                "duplicate": true,
                                "wallpaper": { "id": "dup_1", "title": "Existing" }
                            })
                            .to_string(),
                        )
                    } else {
                        (
                            "200 OK",
                            serde_json::json!({
                                "ok": true,
                                "duplicate": false,
                                "upload_url": format!("{base_clone}/ik-upload"),
                                "public_key": "pub_test",
                                "folder": folder,
                                "token": "tok_test",
                                "expire": 9999999999_u64,
                                "signature": "sig_test"
                            })
                            .to_string(),
                        )
                    }
                } else if path == "/ik-upload" {
                    let mut st = state.lock().unwrap();
                    if body_str.contains("/wallex/live-thumbnails")
                        || body_str.contains("/wallex/thumbnails")
                    {
                        st.ik_thumb_hits += 1;
                        st.last_thumb_body = body.clone();
                        (
                            "200 OK",
                            serde_json::json!({
                                "fileId": "ik_thumb_1",
                                "url": "https://ik.imagekit.io/test/thumb_1.png"
                            })
                            .to_string(),
                        )
                    } else if body_str.contains("/wallex/wallpapers") {
                        st.ik_static_hits += 1;
                        (
                            "200 OK",
                            serde_json::json!({
                                "fileId": "ik_static_1",
                                "url": "https://ik.imagekit.io/test/wall_1.png"
                            })
                            .to_string(),
                        )
                    } else if st.fail_video_upload {
                        st.ik_video_hits += 1;
                        (
                            "400 Bad Request",
                            serde_json::json!({
                                "message": "Simulated video upload rejection"
                            })
                            .to_string(),
                        )
                    } else {
                        st.ik_video_hits += 1;
                        (
                            "200 OK",
                            serde_json::json!({
                                "fileId": "ik_video_1",
                                "url": "https://ik.imagekit.io/test/video_1.mp4"
                            })
                            .to_string(),
                        )
                    }
                } else if path == "/api/admin/upload-finalize" {
                    let mut st = state.lock().unwrap();
                    st.d1_finalize_hits += 1;
                    st.last_d1_body = body_str.to_string();
                    if st.fail_d1_finalize {
                        (
                            "422 Unprocessable Entity",
                            serde_json::json!({ "ok": false, "error": "Simulated finalize rejection" })
                                .to_string(),
                        )
                    } else {
                        (
                            "200 OK",
                            serde_json::json!({
                                "ok": true,
                                "duplicate": false,
                                "wallpaper": { "id": "wp_static_1", "title": "Static One" }
                            })
                            .to_string(),
                        )
                    }
                } else if path == "/api/admin/live-wallpapers" {
                    let mut st = state.lock().unwrap();
                    st.d1_publish_hits += 1;
                    st.last_d1_body = body_str.to_string();
                    ("200 OK", serde_json::json!({ "ok": true }).to_string())
                } else {
                    ("404 Not Found", serde_json::json!({ "error": "not found" }).to_string())
                };

                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_json.len(),
                    resp_json
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        (base_url, handle)
    }

    fn write_sample_mp4(path: &Path) -> bool {
        let out = std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=640x360:d=2",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(path)
            .output();
        matches!(out, Ok(o) if o.status.success() && path.is_file())
    }

    #[test]
    fn test_live_cloud_upload_custom_thumb_triggers_zero_ffmpeg_and_uses_exact_bytes() {
        let dir = std::env::temp_dir().join(format!("wallex_live_upl_custom_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let video_path = dir.join("clip.mp4");
        std::fs::write(&video_path, vec![0xAA; 8192]).unwrap();
        let custom_png = dir.join("custom_thumb.png");
        let img = image::RgbImage::from_fn(240, 135, |x, y| {
            image::Rgb([((x * 3) % 255) as u8, ((y * 5) % 255) as u8, 210])
        });
        img.save_with_format(&custom_png, image::ImageFormat::Png).unwrap();
        let custom_bytes = std::fs::read(&custom_png).unwrap();

        let state = Arc::new(Mutex::new(MockLiveServerState::default()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let (base_url, srv) = spawn_mock_live_server(state.clone(), shutdown.clone());

        let tok = SecretString::new("test_admin_tok");
        let mut ckpt = LiveCloudUploadCheckpoint::default();
        let spawns_before = crate::services::video_probe::thread_ffmpeg_thumb_spawn_count();

        let res = upload_live_wallpaper_to_cloud_with_options(
            &base_url,
            &tok,
            &LiveCloudUploadRequest {
                id: "live-custom-1".into(),
                title: "Custom Thumb Live".into(),
                description: "Desc".into(),
                local_video_path: video_path,
                custom_thumbnail_path: Some(custom_png.clone()),
                category_slug: "abstract".into(),
                duration_secs: 4.0,
                width: 3840,
                height: 2160,
                file_size_bytes: 8192,
                video_format: "MP4".into(),
                has_audio: false,
                audio_allowed: false,
                published: true,
                created_at: "1700000000".into(),
            },
            &mut ckpt,
            None,
            None,
        )
        .expect("custom thumb cloud publish");

        let spawns_after = crate::services::video_probe::thread_ffmpeg_thumb_spawn_count();

        assert_eq!(spawns_after, spawns_before, "custom thumbnail must trigger ZERO ffmpeg calls");
        assert_eq!(res.thumbnail_url, "https://ik.imagekit.io/test/thumb_1.png");
        {
            let st = state.lock().unwrap();
            assert_eq!(st.ik_thumb_hits, 1);
            assert_eq!(st.ik_video_hits, 1);
            assert_eq!(st.d1_publish_hits, 1);
            assert!(
                st.last_thumb_body.windows(custom_bytes.len()).any(|w| w == custom_bytes.as_slice()),
                "uploaded custom thumbnail payload must match exact original PNG bytes"
            );
            assert!(st.last_d1_body.contains("https://ik.imagekit.io/test/thumb_1.png"));
        }

        // If a real 62MB 4K MP4 exists on workstation, verify custom thumb publish also triggers 0 ffmpeg spawns
        let real_4k = PathBuf::from("/home/uxf01/Videos/Wallpapers/Wallex/live-6cc978621636.mp4");
        if real_4k.is_file() {
            let fsize_4k = std::fs::metadata(&real_4k).unwrap().len();
            let spawns_4k_before = crate::services::video_probe::thread_ffmpeg_thumb_spawn_count();
            let mut ckpt_4k = LiveCloudUploadCheckpoint::default();
            let res_4k = upload_live_wallpaper_to_cloud_with_options(
                &base_url,
                &tok,
                &LiveCloudUploadRequest {
                    id: "live-4k-custom".into(),
                    title: "4K Custom Thumb".into(),
                    description: "".into(),
                    local_video_path: real_4k,
                    custom_thumbnail_path: Some(custom_png),
                    category_slug: "abstract".into(),
                    duration_secs: 10.0,
                    width: 3840,
                    height: 2160,
                    file_size_bytes: fsize_4k,
                    video_format: "MP4".into(),
                    has_audio: false,
                    audio_allowed: false,
                    published: true,
                    created_at: "1700000002".into(),
                },
                &mut ckpt_4k,
                None,
                None,
            )
            .expect("4K custom thumb publish");
            let spawns_4k_after = crate::services::video_probe::thread_ffmpeg_thumb_spawn_count();
            assert_eq!(spawns_4k_after, spawns_4k_before, "4K custom thumb must trigger ZERO ffmpeg spawns");
            assert_eq!(res_4k.thumbnail_url, "https://ik.imagekit.io/test/thumb_1.png");
        }

        shutdown.store(true, Ordering::Relaxed);
        let _ = srv.join();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_live_cloud_upload_auto_thumb_retry_and_cancel() {
        let dir = std::env::temp_dir().join(format!("wallex_live_upl_auto_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let video_path = dir.join("sample.mp4");
        if !write_sample_mp4(&video_path) {
            return;
        }
        let fsize = std::fs::metadata(&video_path).unwrap().len();

        let state = Arc::new(Mutex::new(MockLiveServerState {
            fail_video_upload: true,
            ..Default::default()
        }));
        let shutdown = Arc::new(AtomicBool::new(false));
        let (base_url, srv) = spawn_mock_live_server(state.clone(), shutdown.clone());
        let tok = SecretString::new("test_admin_tok");
        let req = LiveCloudUploadRequest {
            id: "live-auto-1".into(),
            title: "Auto Thumb Live".into(),
            description: "".into(),
            local_video_path: video_path.clone(),
            custom_thumbnail_path: None,
            category_slug: "abstract".into(),
            duration_secs: 2.0,
            width: 640,
            height: 360,
            file_size_bytes: fsize,
            video_format: "MP4".into(),
            has_audio: false,
            audio_allowed: false,
            published: true,
            created_at: "1700000001".into(),
        };

        // 1. First attempt: generates auto thumb, uploads thumb cleanly, fails on video upload
        let mut ckpt = LiveCloudUploadCheckpoint::default();
        let err = upload_live_wallpaper_to_cloud_with_options(&base_url, &tok, &req, &mut ckpt, None, None)
            .unwrap_err();
        assert!(err.contains("Live video upload failed"), "err={err}");
        assert!(ckpt.thumbnail_url.is_some());
        assert!(ckpt.prepared_thumb_path.as_ref().map(|p| p.is_file()).unwrap_or(false));

        // 2. Retry with checkpoint: must skip both ffmpeg extraction AND thumbnail upload!
        state.lock().unwrap().fail_video_upload = false;
        let spawns_before_retry = crate::services::video_probe::thread_ffmpeg_thumb_spawn_count();
        let ok_res = upload_live_wallpaper_to_cloud_with_options(&base_url, &tok, &req, &mut ckpt, None, None)
            .expect("retry publish should resume");
        let spawns_after_retry = crate::services::video_probe::thread_ffmpeg_thumb_spawn_count();
        assert_eq!(spawns_after_retry, spawns_before_retry, "retry must reuse already generated auto thumbnail");
        assert_eq!(ok_res.video_url, "https://ik.imagekit.io/test/video_1.mp4");

        {
            let st = state.lock().unwrap();
            assert_eq!(st.ik_thumb_hits, 1, "thumbnail must not be uploaded twice on retry");
            assert_eq!(st.ik_video_hits, 2);
            assert_eq!(st.d1_publish_hits, 1);
        }

        // 3. Pre-start cancellation check (must abort immediately without calling upload endpoints)
        let cancel_pre = Arc::new(AtomicBool::new(true));
        let mut ckpt_cancel = LiveCloudUploadCheckpoint::default();
        let hits_before_cancel = state.lock().unwrap().ik_video_hits;
        let pre_err = upload_live_wallpaper_to_cloud_with_options(
            &base_url,
            &tok,
            &req,
            &mut ckpt_cancel,
            Some(&cancel_pre),
            None,
        )
        .unwrap_err();
        assert!(pre_err.to_ascii_lowercase().contains("cancel"), "pre_err={pre_err}");
        assert_eq!(state.lock().unwrap().ik_video_hits, hits_before_cancel, "pre-cancelled upload must not hit ImageKit");
        assert_eq!(state.lock().unwrap().d1_publish_hits, 1);

        // 4. Mid-stream cancellation check during video streaming (aborts D1 publish cleanly)
        let cancel_mid = Arc::new(AtomicBool::new(false));
        let cancel_cb_flag = cancel_mid.clone();
        let mut ckpt_mid = LiveCloudUploadCheckpoint::default();
        let mid_err = upload_live_wallpaper_to_cloud_with_options(
            &base_url,
            &tok,
            &req,
            &mut ckpt_mid,
            Some(&cancel_mid),
            Some(Arc::new(move |frac, _msg| {
                if frac >= 0.25 {
                    cancel_cb_flag.store(true, Ordering::Relaxed);
                }
            })),
        )
        .unwrap_err();
        assert!(mid_err.to_ascii_lowercase().contains("cancel"), "mid_err={mid_err}");
        assert_eq!(state.lock().unwrap().d1_publish_hits, 1, "cancelled upload must not publish D1");

        // 5. Controlled parallel live batch (2 concurrent) + failure retry + checkpoint reuse
        let local_live_dir = dir.join("live_lib");
        state.lock().unwrap().fail_video_upload = true;
        let hits_before_batch = state.lock().unwrap().ik_thumb_hits;
        let batch_job = LiveBatchJobSpec {
            job_id: "batch-1".into(),
            req: req.clone(),
            checkpoint: LiveCloudUploadCheckpoint::default(),
            upload_to_cloud: true,
            local_live_dir: local_live_dir.clone(),
        };
        let rx_b1 = start_live_upload_batch_cancellable(
            base_url.clone(),
            Some(tok.clone()),
            vec![batch_job.clone()],
            None,
        );
        let mut failed_ckpt = None;
        while let Ok(ev) = rx_b1.recv_blocking() {
            if let LiveBatchEvent::JobFinished { checkpoint, result, .. } = ev {
                assert!(result.is_err());
                failed_ckpt = Some(checkpoint);
            } else if let LiveBatchEvent::BatchCompleted { succeeded, failed, .. } = ev {
                assert_eq!((succeeded, failed), (0, 1));
                break;
            }
        }
        let f_ckpt = failed_ckpt.expect("checkpoint returned on batch failure");
        assert!(f_ckpt.thumbnail_url.is_some(), "thumb uploaded concurrently should be checkpointed");

        state.lock().unwrap().fail_video_upload = false;
        let retry_job = LiveBatchJobSpec {
            checkpoint: f_ckpt,
            ..batch_job
        };
        let rx_b2 = start_live_upload_batch_cancellable(
            base_url.clone(),
            Some(tok),
            vec![retry_job],
            None,
        );
        let mut ok_urls = None;
        while let Ok(ev) = rx_b2.recv_blocking() {
            if let LiveBatchEvent::JobFinished { result, .. } = ev {
                ok_urls = Some(result.expect("batch retry succeeds"));
            } else if let LiveBatchEvent::BatchCompleted { succeeded, failed, .. } = ev {
                assert_eq!((succeeded, failed), (1, 0));
                break;
            }
        }
        assert!(ok_urls.is_some());
        assert_eq!(state.lock().unwrap().ik_thumb_hits, hits_before_batch + 1, "retry must not re-upload thumbnail");

        shutdown.store(true, Ordering::Relaxed);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_static_batch_upload_skips_redundant_thumb_and_retries_from_checkpoint() {
        let dir = std::env::temp_dir().join(format!("wallex_static_batch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let png_path = dir.join("wall.png");
        let img = image::RgbImage::from_fn(256, 144, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, 220])
        });
        img.save_with_format(&png_path, image::ImageFormat::Png).unwrap();
        let validated = inspect_local_image(&png_path).expect("inspect png");

        let state = Arc::new(Mutex::new(MockLiveServerState {
            fail_d1_finalize: true,
            ..Default::default()
        }));
        let shutdown = Arc::new(AtomicBool::new(false));
        let (base_url, srv) = spawn_mock_live_server(state.clone(), shutdown.clone());
        let tok = SecretString::new("test_admin_tok");

        // Attempt 1: uploads original (skips redundant static thumb upload!), fails at D1 finalize
        let job = UploadJobSpec {
            id: "upl-1".into(),
            image: validated.clone(),
            title: "Static One".into(),
            category_slug: "abstract".into(),
            tags: vec!["4k".into()],
            collection: UploadCollection::Curated,
            custom_thumbnail_path: None,
            checkpoint: StaticUploadCheckpoint::default(),
        };
        let rx = start_upload_batch_cancellable(base_url.clone(), tok.clone(), vec![job.clone()], None);
        let mut saved_ckpt: Option<StaticUploadCheckpoint> = None;
        let mut saw_fail = false;
        while let Ok(ev) = rx.recv_blocking() {
            match ev {
                UploadEvent::CheckpointUpdated { checkpoint, .. } => {
                    saved_ckpt = Some(checkpoint);
                }
                UploadEvent::JobFinished { result, .. } => {
                    saw_fail = result.is_err();
                }
                UploadEvent::BatchCompleted { .. } => break,
                _ => {}
            }
        }
        assert!(saw_fail);
        let ckpt = saved_ckpt.expect("checkpoint should save uploaded_file_id before finalize");
        assert_eq!(ckpt.uploaded_file_id.as_deref(), Some("ik_static_1"));
        {
            let st = state.lock().unwrap();
            assert_eq!(st.ik_static_hits, 1);
            assert_eq!(st.ik_thumb_hits, 0, "standard PNG without custom thumb should not upload separate thumbnail");
            assert_eq!(st.d1_finalize_hits, 1);
        }

        // Attempt 2 (Retry): uses saved checkpoint and MUST NOT re-upload original image!
        state.lock().unwrap().fail_d1_finalize = false;
        let mut retry_job = job.clone();
        retry_job.checkpoint = ckpt;
        let rx2 = start_upload_batch_cancellable(base_url.clone(), tok.clone(), vec![retry_job], None);
        let mut retry_ok = None;
        while let Ok(ev) = rx2.recv_blocking() {
            match ev {
                UploadEvent::JobFinished { result, .. } => {
                    retry_ok = Some(result.expect("retry finalize succeeds"));
                }
                UploadEvent::BatchCompleted { .. } => break,
                _ => {}
            }
        }
        let ok = retry_ok.expect("retry finished");
        assert!(!ok.duplicate);
        {
            let st = state.lock().unwrap();
            assert_eq!(st.ik_static_hits, 1, "retry must skip re-uploading already uploaded image");
            assert_eq!(st.ik_thumb_hits, 0);
            assert_eq!(st.d1_finalize_hits, 2);
        }

        // Attempt 3 (Duplicate): returns duplicate immediately without hitting ImageKit
        state.lock().unwrap().return_duplicate = true;
        let rx3 = start_upload_batch_cancellable(base_url, tok, vec![job], None);
        let mut dup_ok = None;
        while let Ok(ev) = rx3.recv_blocking() {
            match ev {
                UploadEvent::JobFinished { result, .. } => {
                    dup_ok = Some(result.expect("duplicate succeeds"));
                }
                UploadEvent::BatchCompleted { .. } => break,
                _ => {}
            }
        }
        assert!(dup_ok.unwrap().duplicate);
        assert_eq!(state.lock().unwrap().ik_static_hits, 1);

        shutdown.store(true, Ordering::Relaxed);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
