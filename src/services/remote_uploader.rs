use crate::services::keyring::SecretString;
use crate::services::video_probe::{generate_video_thumbnail, validate_and_normalize_thumbnail};
use crate::utils::crypto::{hex_encode, random_hex};
use crate::utils::diagnostics::trace_log;
use crate::utils::http::shared_http_agent;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::{BufReader, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const MAX_UPLOAD_FILE_BYTES: u64 = 35 * 1024 * 1024;
pub const MAX_PARALLEL_UPLOADS: usize = 3;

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

#[derive(Debug, Clone)]
pub struct UploadJobSpec {
    pub id: String,
    pub image: ValidatedLocalImage,
    pub title: String,
    pub category_slug: String,
    pub tags: Vec<String>,
    pub collection: UploadCollection,
    pub custom_thumbnail_path: Option<PathBuf>,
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
        img.resize(max_edge, max_edge, image::imageops::FilterType::CatmullRom)
    } else {
        img
    };
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating thumbnail directory: {e}"))?;
    }
    let rgb = resized.to_rgb8();
    let (w, h) = rgb.dimensions();
    let mut encoded = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 88);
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
    pub auth_ms: u64,
    pub imagekit_ms: u64,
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
    on_progress: Box<dyn FnMut(u64, u64) + Send>,
}

impl<R: Read> ProgressReader<R> {
    fn new(inner: R, total_bytes: u64, on_progress: Box<dyn FnMut(u64, u64) + Send>) -> Self {
        Self {
            inner,
            bytes_sent: 0,
            total_bytes,
            last_emit_bytes: 0,
            last_emit_at: Instant::now(),
            on_progress,
        }
    }
}

impl<R: Read> Read for ProgressReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.bytes_sent += n as u64;
            let delta = self.bytes_sent - self.last_emit_bytes;
            if delta >= 65536
                || self.last_emit_at.elapsed() >= Duration::from_millis(75)
                || self.bytes_sent >= self.total_bytes
            {
                self.last_emit_bytes = self.bytes_sent;
                self.last_emit_at = Instant::now();
                (self.on_progress)(self.bytes_sent, self.total_bytes);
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
    let (tx, rx) = async_channel::bounded(256);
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
                if let Ok(h) = std::thread::Builder::new()
                    .name(format!("wallex-upload-worker-{w_idx}"))
                    .spawn(move || loop {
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
                        let res = execute_single_upload(&base, &tok, &job, &tx_w);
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
    let size_bytes = std::fs::metadata(file_path)
        .map_err(|e| format!("Cannot read {}: {e}", file_path.display()))?
        .len();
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

    let mut auth_resp = shared_http_agent()
        .post(&auth_url)
        .header(
            "Authorization",
            &format!("Bearer {}", admin_token.expose_secret()),
        )
        .header("Content-Type", "application/json")
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .send(auth_json.to_string().as_bytes())
        .map_err(|e| format!("Worker auth request failed: {e}"))?;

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

    if auth_parsed.upload_url.is_empty()
        || auth_parsed.public_key.is_empty()
        || auth_parsed.signature.is_empty()
        || auth_parsed.token.is_empty()
    {
        return Err("Worker upload-auth response missing ImageKit upload signature fields".into());
    }

    let ik_t0 = Instant::now();
    let boundary = format!(
        "----WallexUpload{}",
        random_hex(12).unwrap_or_else(|_| "7b8f9c2a1d".into())
    );
    let expire_str = auth_parsed.expire.to_string();
    let ik_folder = if auth_parsed.folder.is_empty() {
        folder
    } else {
        auth_parsed.folder.as_str()
    };
    let fields = [
        ("fileName", file_name),
        ("publicKey", auth_parsed.public_key.as_str()),
        ("token", auth_parsed.token.as_str()),
        ("expire", expire_str.as_str()),
        ("signature", auth_parsed.signature.as_str()),
        ("folder", ik_folder),
        ("useUniqueFileName", "true"),
    ];
    let (prefix, suffix) = build_multipart_framing(&boundary, &fields, "file", file_name, mime_type);
    let prefix_byte_len = prefix.len() as u64;
    let total_body_len = prefix_byte_len + size_bytes + suffix.len() as u64;
    let file_handle = File::open(file_path)
        .map_err(|e| format!("Failed opening {file_name} for upload: {e}"))?;
    let stream = Cursor::new(prefix)
        .chain(BufReader::with_capacity(65536, file_handle))
        .chain(Cursor::new(suffix));

    let upload_timeout = Duration::from_secs(((size_bytes / 16_384) + 180).clamp(180, 1800));
    let mut ik_resp = if let Some(cb) = on_bytes {
        let progress_reader = ProgressReader::new(
            stream,
            total_body_len,
            Box::new(move |sent, total| {
                cb(sent.saturating_sub(prefix_byte_len).min(size_bytes), total.max(1));
            }),
        );
        shared_http_agent()
            .post(&auth_parsed.upload_url)
            .header(
                "Content-Type",
                &format!("multipart/form-data; boundary={boundary}"),
            )
            .header("Content-Length", &total_body_len.to_string())
            .config()
            .http_status_as_error(false)
            .timeout_recv_response(Some(Duration::from_secs(90)))
            .timeout_global(Some(upload_timeout))
            .build()
            .send(ureq::SendBody::from_owned_reader(progress_reader))
    } else {
        shared_http_agent()
            .post(&auth_parsed.upload_url)
            .header(
                "Content-Type",
                &format!("multipart/form-data; boundary={boundary}"),
            )
            .header("Content-Length", &total_body_len.to_string())
            .config()
            .http_status_as_error(false)
            .timeout_recv_response(Some(Duration::from_secs(90)))
            .timeout_global(Some(upload_timeout))
            .build()
            .send(ureq::SendBody::from_owned_reader(stream))
    }
    .map_err(|e| format!("Direct ImageKit upload failed: {e}"))?;

    let ik_status = ik_resp.status().as_u16();
    let ik_body = ik_resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Failed reading ImageKit response: {e}"))?;
    let ik_ms = ik_t0.elapsed().as_millis() as u64;

    if !(200..300).contains(&ik_status) {
        let msg = serde_json::from_str::<ImageKitUploadResponse>(&ik_body)
            .ok()
            .and_then(|r| r.message.or(r.help))
            .unwrap_or_else(|| format!("ImageKit returned HTTP {ik_status}"));
        return Err(format!("ImageKit upload error: {msg}"));
    }
    let ik_parsed: ImageKitUploadResponse = serde_json::from_str(&ik_body)
        .map_err(|e| format!("Invalid ImageKit upload JSON response: {e}"))?;
    if ik_parsed.file_id.is_empty() {
        return Err("ImageKit upload response omitted fileId".into());
    }

    Ok((auth_parsed, ik_parsed, auth_ms, ik_ms))
}

fn execute_single_upload(
    base_url: &str,
    admin_token: &SecretString,
    job: &UploadJobSpec,
    tx: &async_channel::Sender<UploadEvent>,
) -> Result<UploadSuccess, UploadFailure> {
    let total_t0 = Instant::now();
    let job_id = &job.id;
    let total_size = job.image.size_bytes;

    let fail = |msg: String| UploadFailure {
        message: sanitize_error_message(&msg),
        elapsed_ms: total_t0.elapsed().as_millis() as u64,
    };

    // Prepare automatic or optional custom thumbnail FIRST so invalid thumbnails fail clearly
    let tmp_thumb_path = std::env::temp_dir().join(format!(
        "wallex_static_thumb_{}_{}.jpg",
        std::process::id(),
        random_hex(6).unwrap_or_else(|_| "01".into())
    ));
    let _thumb_guard = TempFileGuard(Some(tmp_thumb_path.clone()));
    if let Some(custom_thumb) = job.custom_thumbnail_path.as_ref() {
        validate_and_normalize_thumbnail(custom_thumb, &tmp_thumb_path).map_err(fail)?;
    } else {
        generate_static_thumbnail(&job.image.path, &tmp_thumb_path, 640).map_err(fail)?;
    }

    // Stage 1 + 2: Auth + Direct upload of original wallpaper
    let _ = tx.send_blocking(UploadEvent::Progress {
        job_id: job_id.clone(),
        stage: UploadStage::Authenticating,
        fraction: 0.04,
        bytes_sent: 0,
        bytes_total: total_size,
    });

    let tx_prog = tx.clone();
    let jid_prog = job_id.clone();
    let _ = tx.send_blocking(UploadEvent::Progress {
        job_id: job_id.clone(),
        stage: UploadStage::UploadingImageKit,
        fraction: 0.08,
        bytes_sent: 0,
        bytes_total: total_size,
    });
    let (auth_parsed, ik_parsed, auth_ms, orig_ik_ms) = upload_file_via_worker_auth(
        base_url,
        admin_token,
        "/wallex/wallpapers",
        &job.image.path,
        &job.image.file_name,
        job.image.mime_type,
        Some(&job.image.sha256_hash),
        Some(Box::new(move |file_sent, total_body| {
            let frac = 0.08 + 0.67 * (file_sent as f64 / total_body.max(1) as f64).clamp(0.0, 1.0);
            let _ = tx_prog.try_send(UploadEvent::Progress {
                job_id: jid_prog.clone(),
                stage: UploadStage::UploadingImageKit,
                fraction: frac,
                bytes_sent: file_sent,
                bytes_total: total_size,
            });
        })),
    )
    .map_err(fail)?;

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
        });
        return Ok(UploadSuccess {
            wallpaper_id: wp.id,
            title: wp.title,
            duplicate: true,
            auth_ms,
            imagekit_ms: 0,
            finalize_ms: 0,
            total_ms: total_t0.elapsed().as_millis() as u64,
            bytes: total_size,
        });
    }

    // Upload thumbnail to /wallex/thumbnails
    let thumb_name = format!("{}_thumb.jpg", &job.image.sha256_hash[..12]);
    let (_, ik_thumb_parsed, _, thumb_ik_ms) = upload_file_via_worker_auth(
        base_url,
        admin_token,
        "/wallex/thumbnails",
        &tmp_thumb_path,
        &thumb_name,
        "image/jpeg",
        None,
        None,
    )
    .map_err(|e| fail(format!("Thumbnail upload failed: {e}")))?;

    let ik_ms = orig_ik_ms + thumb_ik_ms;

    // Stage 3: Finalize metadata in Cloudflare D1 via Worker validation
    let _ = tx.send_blocking(UploadEvent::Progress {
        job_id: job_id.clone(),
        stage: UploadStage::FinalizingD1,
        fraction: 0.90,
        bytes_sent: total_size,
        bytes_total: total_size,
    });

    let fin_t0 = Instant::now();
    let fin_url = format!("{base_url}/api/admin/upload-finalize");
    let fin_body = serde_json::to_string(&FinalizePayload {
        file_id: &ik_parsed.file_id,
        thumbnail_file_id: Some(ik_thumb_parsed.file_id.as_str()),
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
        id: ik_parsed.file_id,
        title: job.title.clone(),
    });
    let total_ms = total_t0.elapsed().as_millis() as u64;
    trace_log(
        "Uploader",
        format!(
            "uploaded id={} dup={} bytes={} auth={}ms ik={}ms finalize={}ms total={}ms",
            wp.id, fin_parsed.duplicate, total_size, auth_ms, ik_ms, finalize_ms, total_ms
        ),
    );

    Ok(UploadSuccess {
        wallpaper_id: wp.id,
        title: wp.title,
        duplicate: fin_parsed.duplicate,
        auth_ms,
        imagekit_ms: ik_ms,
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

#[derive(Debug, Clone)]
pub struct LiveCloudUploadResult {
    pub video_url: String,
    pub thumbnail_url: String,
    pub imagekit_file_id: String,
    pub imagekit_thumbnail_id: String,
}

/// Uploads a live video and its verified non-black thumbnail directly to ImageKit and registers it in Worker D1.
pub fn upload_live_wallpaper_to_cloud(
    worker_base_url: &str,
    admin_token: &SecretString,
    req: &LiveCloudUploadRequest,
) -> Result<LiveCloudUploadResult, String> {
    let base_url = worker_base_url.trim().trim_end_matches('/');
    if base_url.is_empty() {
        return Err("Worker API URL is empty".into());
    }

    let tmp_thumb = std::env::temp_dir().join(format!(
        "wallex_live_thumb_{}_{}.jpg",
        std::process::id(),
        random_hex(6).unwrap_or_else(|_| "01".into())
    ));
    let _guard = TempFileGuard(Some(tmp_thumb.clone()));
    if let Some(custom_p) = req.custom_thumbnail_path.as_ref() {
        validate_and_normalize_thumbnail(custom_p, &tmp_thumb)?;
    } else {
        generate_video_thumbnail(&req.local_video_path, &tmp_thumb)?;
    }

    let thumb_name = format!("{}_thumb.jpg", req.id);
    let (_, ik_thumb, _, _) = upload_file_via_worker_auth(
        base_url,
        admin_token,
        "/wallex/live-thumbnails",
        &tmp_thumb,
        &thumb_name,
        "image/jpeg",
        None,
        None,
    )
    .map_err(|e| format!("Live thumbnail upload failed: {e}"))?;

    if ik_thumb.url.is_empty() {
        return Err("ImageKit thumbnail upload did not return a thumbnail URL".into());
    }

    let ext = if req.video_format.eq_ignore_ascii_case("WEBM") {
        "webm"
    } else {
        "mp4"
    };
    let mime = if ext == "webm" { "video/webm" } else { "video/mp4" };
    let video_name = req
        .local_video_path
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}.{ext}", req.id));

    let (_, ik_video, _, _) = upload_file_via_worker_auth(
        base_url,
        admin_token,
        "/wallex/live-videos",
        &req.local_video_path,
        &video_name,
        mime,
        None,
        None,
    )
    .map_err(|e| format!("Live video upload failed: {e}"))?;

    if ik_video.url.is_empty() {
        return Err("ImageKit video upload did not return a video URL".into());
    }

    let body = serde_json::json!({
        "id": req.id,
        "title": req.title,
        "description": req.description,
        "video_url": ik_video.url,
        "thumbnail_url": ik_thumb.url,
        "imagekit_file_id": ik_video.file_id,
        "imagekit_thumbnail_id": ik_thumb.file_id,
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
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(600 * attempt as u64));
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

    Ok(LiveCloudUploadResult {
        video_url: ik_video.url,
        thumbnail_url: ik_thumb.url,
        imagekit_file_id: ik_video.file_id,
        imagekit_thumbnail_id: ik_thumb.file_id,
    })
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
            Box::new(move |sent, tot| {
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
}
