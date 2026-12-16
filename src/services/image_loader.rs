use crate::services::thumbnail_cache::touch_cache_file;
use crate::services::ThumbnailCache;
use crate::utils::diagnostics::{trace_enabled, trace_log, DiagnosticsLog};
use crate::utils::http::shared_http_agent;
use gtk4::gdk;
use gtk4::glib;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use ureq::ResponseExt;

pub const DEFAULT_PREVIEW_MAX_W: u32 = 2560;
pub const DEFAULT_PREVIEW_MAX_H: u32 = 1600;
const MIN_PREVIEW_MAX_W: u32 = 1920;
const MIN_PREVIEW_MAX_H: u32 = 1200;
const MAX_PREVIEW_MAX_W: u32 = 3840;
const MAX_PREVIEW_MAX_H: u32 = 2400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureKind {
    Thumbnail,
    Preview,
}

/// Computes crisp physical pixel decode bounds from logical monitor dimensions and scale factor.
pub fn compute_preview_target_bounds(logical_w: i32, logical_h: i32, scale_factor: i32) -> (u32, u32) {
    let scale = scale_factor.clamp(1, 4);
    let phys_w = (logical_w.max(1280) * scale) as u32;
    let phys_h = (logical_h.max(720) * scale) as u32;
    (
        phys_w.clamp(MIN_PREVIEW_MAX_W, MAX_PREVIEW_MAX_W),
        phys_h.clamp(MIN_PREVIEW_MAX_H, MAX_PREVIEW_MAX_H),
    )
}

#[derive(Clone, Debug)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

struct LoadJob {
    path: PathBuf,
    kind: TextureKind,
    max_w: u32,
    max_h: u32,
    token: CancelToken,
    reply: async_channel::Sender<Result<gdk::Texture, String>>,
}

struct DecodedPayload {
    width: u32,
    height: u32,
    bytes: glib::Bytes,
}

#[derive(Default)]
struct PendingQueues {
    // Drained strictly before `thumb` so active preview loads are never delayed by grid scrolling.
    preview: VecDeque<LoadJob>,
    thumb: VecDeque<LoadJob>,
}

impl PendingQueues {
    fn push(&mut self, job: LoadJob) {
        match job.kind {
            TextureKind::Preview => {
                self.preview.retain(|j| !j.token.is_cancelled());
                self.preview.push_back(job);
            }
            TextureKind::Thumbnail => {
                if self.thumb.len() > 64 {
                    self.thumb.retain(|j| !j.token.is_cancelled());
                }
                self.thumb.push_back(job);
            }
        }
    }

    fn pop_next(&mut self) -> Option<LoadJob> {
        self.preview.pop_back().or_else(|| self.thumb.pop_back())
    }
}

type SamplePayload = Arc<(u32, u32, Vec<u8>)>;

#[derive(Clone)]
pub struct ImageLoaderService {
    thumbs: ThumbnailCache,
    queues: Arc<(Mutex<PendingQueues>, Condvar)>,
    thumb_lru: Arc<Mutex<LruTextureCache>>,
    preview_lru: Arc<Mutex<LruTextureCache>>,
    sample_lru: Arc<Mutex<LruSampleCache>>,
    active_jobs: Arc<AtomicUsize>,
    diag: DiagnosticsLog,
}

struct LruSampleCache {
    cap: usize,
    map: HashMap<PathBuf, SamplePayload>,
    order: VecDeque<PathBuf>,
}

impl LruSampleCache {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            map: HashMap::with_capacity(cap),
            order: VecDeque::with_capacity(cap),
        }
    }

    fn get(&mut self, key: &Path) -> Option<SamplePayload> {
        let s = self.map.get(key)?.clone();
        self.order.retain(|k| k != key);
        self.order.push_back(key.to_path_buf());
        Some(s)
    }

    fn insert(&mut self, key: PathBuf, sample: SamplePayload) {
        if self.map.contains_key(&key) {
            self.order.retain(|k| k != &key);
        } else if self.map.len() >= self.cap {
            if let Some(evicted) = self.order.pop_front() {
                self.map.remove(&evicted);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, sample);
    }
}

struct LruTextureCache {
    cap: usize,
    map: HashMap<String, gdk::Texture>,
    order: VecDeque<String>,
}

impl LruTextureCache {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            map: HashMap::with_capacity(cap),
            order: VecDeque::with_capacity(cap),
        }
    }

    fn get(&mut self, key: &str) -> Option<gdk::Texture> {
        let tex = self.map.get(key)?.clone();
        self.order.retain(|k| k != key);
        self.order.push_back(key.to_string());
        Some(tex)
    }

    fn insert(&mut self, key: String, tex: gdk::Texture) {
        if self.map.contains_key(&key) {
            self.order.retain(|k| k != &key);
        } else if self.map.len() >= self.cap {
            if let Some(evicted) = self.order.pop_front() {
                self.map.remove(&evicted);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, tex);
    }

    fn len(&self) -> usize {
        self.map.len()
    }
}

impl ImageLoaderService {
    pub fn new(thumbs: ThumbnailCache, diag: DiagnosticsLog) -> Self {
        let queues = Arc::new((Mutex::new(PendingQueues::default()), Condvar::new()));
        let active_jobs = Arc::new(AtomicUsize::new(0));
        let svc = Self {
            thumbs,
            queues,
            thumb_lru: Arc::new(Mutex::new(LruTextureCache::new(96))),
            preview_lru: Arc::new(Mutex::new(LruTextureCache::new(8))),
            sample_lru: Arc::new(Mutex::new(LruSampleCache::new(256))),
            active_jobs,
            diag,
        };
        svc.spawn_workers(4);
        svc
    }

    fn spawn_workers(&self, count: usize) {
        for idx in 0..count {
            let queues = self.queues.clone();
            let thumbs = self.thumbs.clone();
            let samples = self.sample_lru.clone();
            let active = self.active_jobs.clone();
            std::thread::Builder::new()
                .name(format!("wallex-img-worker-{idx}"))
                .spawn(move || loop {
                    let job = {
                        let (lock, cvar) = &*queues;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                        while guard.preview.is_empty() && guard.thumb.is_empty() {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        guard.pop_next()
                    };

                    let Some(job) = job else {
                        continue;
                    };
                    if job.token.is_cancelled() {
                        continue;
                    }

                    active.fetch_add(1, Ordering::Relaxed);
                    let decoded = decode_image(&thumbs, &samples, &job.path, job.kind, job.max_w, job.max_h);
                    active.fetch_sub(1, Ordering::Relaxed);

                    if job.token.is_cancelled() {
                        if job.path.to_string_lossy().starts_with("http") {
                            trace_log(
                                "ImageLoader",
                                format!("worker cancelled before reply path={}", job.path.display()),
                            );
                        }
                        continue;
                    }

                    // Convert payload -> MemoryTexture on GTK main context via async_channel receiver
                    match decoded {
                        Ok(payload) => {
                            let (tx_main, rx_main) = async_channel::bounded::<()>(1);
                            let reply = job.reply.clone();
                            let token = job.token.clone();
                            glib::MainContext::default().invoke(move || {
                                if !token.is_cancelled() {
                                    let tex = gdk::MemoryTexture::new(
                                        payload.width as i32,
                                        payload.height as i32,
                                        gdk::MemoryFormat::R8g8b8a8,
                                        &payload.bytes,
                                        (payload.width * 4) as usize,
                                    );
                                    let _ = reply.send_blocking(Ok(tex.into()));
                                }
                                let _ = tx_main.try_send(());
                            });
                            let _ = rx_main.recv_blocking();
                        }
                        Err(e) => {
                            let _ = job.reply.send_blocking(Err(e));
                        }
                    }
                })
                .ok();
        }
    }

    pub fn cache_key(path: &Path, kind: TextureKind) -> String {
        match kind {
            TextureKind::Thumbnail => format!("thumb:{}", path.display()),
            TextureKind::Preview => Self::preview_cache_key(path, DEFAULT_PREVIEW_MAX_W, DEFAULT_PREVIEW_MAX_H),
        }
    }

    pub fn preview_cache_key(path: &Path, max_w: u32, max_h: u32) -> String {
        format!("preview:{max_w}x{max_h}:{}", path.display())
    }

    pub fn get_cached(&self, path: &Path, kind: TextureKind) -> Option<gdk::Texture> {
        let key = Self::cache_key(path, kind);
        let cache = match kind {
            TextureKind::Thumbnail => &self.thumb_lru,
            TextureKind::Preview => &self.preview_lru,
        };
        cache.lock().ok()?.get(&key)
    }

    pub fn get_cached_preview(&self, path: &Path, max_w: u32, max_h: u32) -> Option<gdk::Texture> {
        let key = Self::preview_cache_key(path, max_w, max_h);
        self.preview_lru.lock().ok()?.get(&key)
    }

    pub fn get_sample_rgba(&self, path: &Path) -> Option<Arc<(u32, u32, Vec<u8>)>> {
        self.sample_lru.lock().ok()?.get(path)
    }

    pub fn store_cached(&self, path: &Path, kind: TextureKind, texture: gdk::Texture) {
        let key = Self::cache_key(path, kind);
        let cache = match kind {
            TextureKind::Thumbnail => &self.thumb_lru,
            TextureKind::Preview => &self.preview_lru,
        };
        if let Ok(mut guard) = cache.lock() {
            guard.insert(key, texture);
        }
    }

    pub fn store_cached_preview(
        &self,
        path: &Path,
        max_w: u32,
        max_h: u32,
        texture: gdk::Texture,
    ) {
        let key = Self::preview_cache_key(path, max_w, max_h);
        if let Ok(mut guard) = self.preview_lru.lock() {
            guard.insert(key, texture);
        }
    }

    pub fn request_texture(
        &self,
        path: PathBuf,
        kind: TextureKind,
        token: CancelToken,
    ) -> async_channel::Receiver<Result<gdk::Texture, String>> {
        match kind {
            TextureKind::Thumbnail => self.enqueue_job(path, TextureKind::Thumbnail, 580, 580, token),
            TextureKind::Preview => {
                self.request_preview(path, DEFAULT_PREVIEW_MAX_W, DEFAULT_PREVIEW_MAX_H, token)
            }
        }
    }

    pub fn request_preview(
        &self,
        path: PathBuf,
        max_w: u32,
        max_h: u32,
        token: CancelToken,
    ) -> async_channel::Receiver<Result<gdk::Texture, String>> {
        let (max_w, max_h) = (
            max_w.clamp(MIN_PREVIEW_MAX_W, MAX_PREVIEW_MAX_W),
            max_h.clamp(MIN_PREVIEW_MAX_H, MAX_PREVIEW_MAX_H),
        );
        self.enqueue_job(path, TextureKind::Preview, max_w, max_h, token)
    }

    fn enqueue_job(
        &self,
        path: PathBuf,
        kind: TextureKind,
        max_w: u32,
        max_h: u32,
        token: CancelToken,
    ) -> async_channel::Receiver<Result<gdk::Texture, String>> {
        let (tx, rx) = async_channel::bounded(1);

        let cached = match kind {
            TextureKind::Thumbnail => self.get_cached(&path, kind),
            TextureKind::Preview => self.get_cached_preview(&path, max_w, max_h),
        };
        if let Some(tex) = cached {
            let _ = tx.try_send(Ok(tex));
            return rx;
        }

        let (lock, cvar) = &*self.queues;
        if let Ok(mut guard) = lock.lock() {
            let is_preview = kind == TextureKind::Preview;
            guard.push(LoadJob {
                path,
                kind,
                max_w,
                max_h,
                token,
                reply: tx,
            });
            if is_preview {
                cvar.notify_all();
            } else {
                cvar.notify_one();
            }
        }
        rx
    }

    pub fn cached_count(&self) -> usize {
        let t = self.thumb_lru.lock().map(|g| g.len()).unwrap_or(0);
        let p = self.preview_lru.lock().map(|g| g.len()).unwrap_or(0);
        t + p
    }

    pub fn active_jobs(&self) -> usize {
        self.active_jobs.load(Ordering::Relaxed)
    }

    pub fn clear_memory_caches(&self) {
        if let Ok(mut g) = self.thumb_lru.lock() {
            *g = LruTextureCache::new(96);
        }
        if let Ok(mut g) = self.preview_lru.lock() {
            *g = LruTextureCache::new(8);
        }
        if let Ok(mut g) = self.sample_lru.lock() {
            *g = LruSampleCache::new(256);
        }
        self.diag.record("ImageLoader", "Cleared in-memory texture caches");
    }
}

fn cache_small_rgba_sample(
    sample_lru: &Arc<Mutex<LruSampleCache>>,
    path: &Path,
    src_w: u32,
    src_h: u32,
    rgba_raw: &[u8],
) {
    let sw = src_w as usize;
    let sh = src_h as usize;
    if sw == 0 || sh == 0 || rgba_raw.len() < sw * sh * 4 {
        return;
    }
    const DW: usize = 56;
    const DH: usize = 56;
    let mut small = vec![0u8; DW * DH * 4];
    for dy in 0..DH {
        let y0 = (dy * sh) / DH;
        let y1 = (((dy + 1) * sh) / DH).max(y0 + 1).min(sh);
        for dx in 0..DW {
            let x0 = (dx * sw) / DW;
            let x1 = (((dx + 1) * sw) / DW).max(x0 + 1).min(sw);
            let mut ra = 0u32;
            let mut ga = 0u32;
            let mut ba = 0u32;
            let mut cnt = 0u32;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = (sy * sw + sx) * 4;
                    ra += rgba_raw[i] as u32;
                    ga += rgba_raw[i + 1] as u32;
                    ba += rgba_raw[i + 2] as u32;
                    cnt += 1;
                }
            }
            let out = (dy * DW + dx) * 4;
            if cnt > 0 {
                small[out] = (ra / cnt) as u8;
                small[out + 1] = (ga / cnt) as u8;
                small[out + 2] = (ba / cnt) as u8;
            }
            small[out + 3] = 255;
        }
    }
    if let Ok(mut g) = sample_lru.lock() {
        g.insert(path.to_path_buf(), Arc::new((DW as u32, DH as u32, small)));
    }
}

/// Appends ImageKit's `tr=orig-true` parameter when targeting ImageKit without an existing transform
/// so account-level automatic optimization (which stalls large GIFs for 20s+) is bypassed cleanly.
pub fn imagekit_original_url(url: &str) -> String {
    if !url.contains("ik.imagekit.io") || url.contains("tr=") {
        return url.to_string();
    }
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}tr=orig-true")
}

/// Validates HTTP status, intermediate ImageKit HTML placeholders, and MIME content-type before image decode.
pub fn validate_remote_image_response(
    url: &str,
    status: u16,
    content_type: &str,
    is_intermediate: bool,
    bytes: &[u8],
) -> Result<(), String> {
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status} from {url}"));
    }
    if is_intermediate {
        return Err(format!(
            "ImageKit intermediate response (asset still preparing) for {url}"
        ));
    }
    if bytes.is_empty() {
        return Err(format!("Empty HTTP {status} body from {url}"));
    }
    let ct_low = content_type.trim().to_ascii_lowercase();
    if ct_low.starts_with("text/")
        || ct_low.contains("application/json")
        || ct_low.contains("application/xml")
    {
        let preview_txt = String::from_utf8_lossy(&bytes[..bytes.len().min(120)])
            .trim()
            .to_string();
        return Err(format!(
            "Non-image Content-Type '{content_type}' (HTTP {status}, {} bytes): {preview_txt}",
            bytes.len()
        ));
    }
    Ok(())
}

/// Strips URL query parameters and truncates long URLs for safe user-facing errors.
pub fn sanitize_url_for_error(url: &str) -> String {
    let base = url.split(['?', '#']).next().unwrap_or(url).trim();
    if let Some(after_scheme) = base.strip_prefix("https://").or_else(|| base.strip_prefix("http://")) {
        let host = after_scheme.split('/').next().unwrap_or("remote");
        let file = after_scheme.rsplit('/').next().unwrap_or("asset");
        let short = if file.is_empty() || file == host {
            host.to_string()
        } else {
            format!("{host}/…/{file}")
        };
        if short.chars().count() > 68 {
            return short.chars().take(68).collect::<String>() + "…";
        }
        return short;
    }
    if base.chars().count() > 68 {
        base.chars().take(68).collect::<String>() + "…"
    } else {
        base.to_string()
    }
}

/// Downloads and validates a remote original image (handling ImageKit `tr=orig-true`,
/// query params, redirects, and intermediate HTML responses), returning raw bytes, detected format,
/// and decoded `DynamicImage` without mutating the source bytes.
pub fn fetch_and_decode_remote_original(
    remote_url: &str,
    max_fallback_dims: Option<(u32, u32)>,
) -> Result<(Vec<u8>, image::ImageFormat, image::DynamicImage), String> {
    let orig_url = imagekit_original_url(remote_url);
    let mut candidates: Vec<(&'static str, String)> = vec![("original", orig_url.clone())];
    if orig_url != remote_url {
        candidates.push(("raw_url", remote_url.to_string()));
    }
    if remote_url.contains("ik.imagekit.io") {
        let (fw, fh) = max_fallback_dims.unwrap_or((3840, 2400));
        let sep = if remote_url.contains('?') { '&' } else { '?' };
        candidates.push((
            "imagekit_webp_fallback",
            format!("{remote_url}{sep}tr=w-{fw},h-{fh},c-at_max,f-webp,q-92"),
        ));
    }

    let short_target = sanitize_url_for_error(remote_url);
    let mut last_err = String::new();
    for (stage, url) in candidates {
        match fetch_remote_image(&url) {
            Ok(bytes) => {
                let magic: String = bytes.iter().take(12).map(|b| format!("{b:02x}")).collect();
                let guessed_res = image::guess_format(&bytes);
                let guessed = guessed_res
                    .as_ref()
                    .map(|f| format!("{f:?}"))
                    .unwrap_or_else(|e| format!("err:{e}"));
                match image::load_from_memory(&bytes) {
                    Ok(img) if img.width() > 0 && img.height() > 0 => {
                        let fmt = guessed_res.unwrap_or(image::ImageFormat::Png);
                        trace_log(
                            "ImageLoader",
                            format!(
                                "remote decoded stage={stage} url={url} format={guessed} dim={}x{} bytes={}",
                                img.width(),
                                img.height(),
                                bytes.len()
                            ),
                        );
                        return Ok((bytes, fmt, img));
                    }
                    Ok(_) => {
                        last_err = format!("Decoded empty image from {short_target}");
                        trace_log("ImageLoader", format!("remote empty stage={stage} url={url}"));
                    }
                    Err(e) => {
                        last_err = format!("Invalid or unsupported image ({guessed}) from {short_target}: {e}");
                        trace_log(
                            "ImageLoader",
                            format!(
                                "remote decode FAILED stage={stage} url={url} bytes={} magic={magic} guessed={guessed}: {e}",
                                bytes.len()
                            ),
                        );
                    }
                }
            }
            Err(e) => {
                trace_log(
                    "ImageLoader",
                    format!("remote fetch FAILED stage={stage} url={url}: {e}"),
                );
                last_err = format!("Download failed for {short_target}: {e}");
            }
        }
    }
    Err(if last_err.is_empty() {
        format!("Failed downloading image from {short_target}")
    } else {
        last_err
    })
}

fn decode_remote_preview(
    remote_url: &str,
    max_w: u32,
    max_h: u32,
) -> Result<image::DynamicImage, String> {
    let (_, _, img) = fetch_and_decode_remote_original(remote_url, Some((max_w, max_h)))?;
    Ok(img)
}

fn decode_image(
    thumbs: &ThumbnailCache,
    sample_lru: &Arc<Mutex<LruSampleCache>>,
    path: &Path,
    kind: TextureKind,
    max_w: u32,
    max_h: u32,
) -> Result<DecodedPayload, String> {
    let remote_url = path.to_string_lossy();
    let remote = remote_url.starts_with("https://") || remote_url.starts_with("http://");
    let (w, h, raw) = match kind {
        TextureKind::Thumbnail if remote => {
            let cached = thumbs.thumb_path(path, 580);
            if cached.exists() {
                if let Ok(reader) = image::ImageReader::open(&cached).and_then(|r| r.with_guessed_format()) {
                    if let Ok(img) = reader.decode() {
                        if img.width() > 0 && img.height() > 0 {
                            touch_cache_file(&cached);
                            let rgba = img.to_rgba8();
                            let (w, h) = rgba.dimensions();
                            let raw = rgba.into_raw();
                            trace_log(
                                "ImageLoader",
                                format!(
                                    "remote cache hit file={} dim={}x{} {}",
                                    cached.display(),
                                    w,
                                    h,
                                    rgba_summary(&raw)
                                ),
                            );
                            cache_small_rgba_sample(sample_lru, path, w, h, &raw);
                            return Ok(DecodedPayload {
                                width: w,
                                height: h,
                                bytes: glib::Bytes::from_owned(raw),
                            });
                        }
                    }
                }
            }
            let url = if remote_url.contains("ik.imagekit.io") {
                if remote_url.contains("?tr=") && remote_url.find('?').map(|q| remote_url[q + 1..].contains("?tr=")).unwrap_or(false) {
                    remote_url.replace("?tr=", "&tr=")
                } else if remote_url.contains("tr=") {
                    remote_url.to_string()
                } else {
                    format!(
                        "{}{}tr=w-640,c-at_max,f-webp,q-82",
                        remote_url,
                        if remote_url.contains('?') { "&" } else { "?" }
                    )
                }
            } else {
                remote_url.to_string()
            };
            let bytes = match fetch_remote_image(&url) {
                Ok(b) => b,
                Err(_) if remote_url.contains("ik.imagekit.io") => {
                    let orig = imagekit_original_url(&remote_url);
                    fetch_remote_image(&orig)?
                }
                Err(e) => return Err(e),
            };
            let magic: String = bytes.iter().take(12).map(|b| format!("{b:02x}")).collect();
            let guessed = image::guess_format(&bytes).map(|f| format!("{f:?}")).unwrap_or_else(|e| format!("err:{e}"));
            let img = image::load_from_memory(&bytes).map_err(|e| {
                trace_log(
                    "ImageLoader",
                    format!("remote decode FAILED url={url} bytes={} magic={magic} guessed={guessed}: {e}", bytes.len()),
                );
                format!("Failed decoding remote thumbnail: {e}")
            })?;
            if img.width() == 0 || img.height() == 0 {
                return Err(format!("Decoded empty remote thumbnail for {url}"));
            }
            let orig_color = format!("{:?}", img.color());
            let resized = if img.width() > 580 || img.height() > 580 {
                img.resize(580, 580, image::imageops::FilterType::Triangle)
            } else { img };
            let seq = {
                static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                TMP_SEQ.fetch_add(1, Ordering::Relaxed)
            };
            let tmp = cached.with_extension(format!("jpg.{seq}.tmp"));
            let save_res = resized.to_rgb8().save_with_format(&tmp, image::ImageFormat::Jpeg);
            if save_res.is_ok() {
                let _ = std::fs::rename(&tmp, &cached);
            }
            let rgba = resized.to_rgba8();
            let (w, h) = rgba.dimensions();
            let raw = rgba.into_raw();
            trace_log(
                "ImageLoader",
                format!(
                    "remote decoded url={url} guessed={guessed} color={orig_color} dim={}x{} {} cache_save={:?}",
                    w,
                    h,
                    rgba_summary(&raw),
                    save_res.err()
                ),
            );
            (w, h, raw)
        }
        TextureKind::Thumbnail => thumbs.load_or_generate_rgba(path, 580)?,
        TextureKind::Preview => {
            if remote {
                let cached = thumbs.preview_path(path, max_w, max_h);
                if cached.exists() {
                    if let Ok(reader) = image::ImageReader::open(&cached).and_then(|r| r.with_guessed_format()) {
                        if let Ok(img) = reader.decode() {
                            if img.width() > 0 && img.height() > 0 {
                                touch_cache_file(&cached);
                                let rgba = img.to_rgba8();
                                let (w, h) = rgba.dimensions();
                                let raw = rgba.into_raw();
                                trace_log(
                                    "ImageLoader",
                                    format!(
                                        "preview disk cache hit file={} dim={}x{} {}",
                                        cached.display(),
                                        w,
                                        h,
                                        rgba_summary(&raw)
                                    ),
                                );
                                cache_small_rgba_sample(sample_lru, path, w, h, &raw);
                                return Ok(DecodedPayload {
                                    width: w,
                                    height: h,
                                    bytes: glib::Bytes::from_owned(raw),
                                });
                            }
                        }
                    }
                }
            }

            let img = if remote {
                decode_remote_preview(&remote_url, max_w, max_h)?
            } else {
                let opened = image::ImageReader::open(path)
                    .map_err(|e| format!("Failed opening preview {}: {e}", path.display()))?
                    .with_guessed_format()
                    .map_err(|e| format!("Failed guessing format {}: {e}", path.display()))?
                    .decode()
                    .map_err(|e| format!("Failed decoding preview {}: {e}", path.display()))?;
                trace_log(
                    "ImageLoader",
                    format!(
                        "local preview decoded path={} dim={}x{}",
                        path.display(),
                        opened.width(),
                        opened.height()
                    ),
                );
                opened
            };
            if img.width() == 0 || img.height() == 0 {
                return Err(format!("Decoded empty preview for {}", path.display()));
            }
            let sized = if img.width() > max_w || img.height() > max_h {
                img.resize(max_w, max_h, image::imageops::FilterType::CatmullRom)
            } else {
                img
            };
            if remote {
                let cached = thumbs.preview_path(path, max_w, max_h);
                let seq = {
                    static PREVIEW_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                    PREVIEW_SEQ.fetch_add(1, Ordering::Relaxed)
                };
                let tmp = cached.with_extension(format!("jpg.{seq}.tmp"));
                let mut file_buf = Vec::new();
                let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file_buf, 94);
                let rgb = sized.to_rgb8();
                if enc.encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8).is_ok()
                    && std::fs::write(&tmp, &file_buf).is_ok()
                {
                    let _ = std::fs::rename(&tmp, &cached);
                }
            }
            let rgba = sized.to_rgba8();
            let (w, h) = rgba.dimensions();
            (w, h, rgba.into_raw())
        }
    };

    cache_small_rgba_sample(sample_lru, path, w, h, &raw);

    Ok(DecodedPayload {
        width: w,
        height: h,
        bytes: glib::Bytes::from_owned(raw),
    })
}

fn rgba_summary(raw: &[u8]) -> String {
    if raw.len() < 4 {
        return "rgba=empty".into();
    }
    let mut r_sum = 0u64;
    let mut g_sum = 0u64;
    let mut b_sum = 0u64;
    let mut a_sum = 0u64;
    let mut px_cnt = 0u64;
    for chunk in raw.chunks_exact(4).step_by(17) {
        r_sum += chunk[0] as u64;
        g_sum += chunk[1] as u64;
        b_sum += chunk[2] as u64;
        a_sum += chunk[3] as u64;
        px_cnt += 1;
    }
    if px_cnt == 0 {
        return "rgba=0".into();
    }
    format!(
        "rgba_mean=({},{},{},{})",
        r_sum / px_cnt,
        g_sum / px_cnt,
        b_sum / px_cnt,
        a_sum / px_cnt
    )
}

fn sanitize_error_url_refs(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    for word in msg.split_inclusive(' ') {
        if word.starts_with("https://") || word.starts_with("http://") {
            let trimmed = word.trim_end_matches([':', ';', ',', ')']);
            let suffix = &word[trimmed.len()..];
            out.push_str(&sanitize_url_for_error(trimmed));
            out.push_str(suffix);
        } else {
            out.push_str(word);
        }
    }
    out
}

fn fetch_remote_image(url: &str) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://") {
        return Err("Remote wallpaper URL must use HTTPS".into());
    }
    let t0 = if trace_enabled() {
        Some(std::time::Instant::now())
    } else {
        None
    };
    let mut last_io_err = None;
    let mut response_opt = None;
    for attempt in 0..2 {
        match shared_http_agent().get(url).call() {
            Ok(resp) => {
                response_opt = Some(resp);
                break;
            }
            Err(e) => {
                let err_txt = e.to_string();
                trace_log(
                    "ImageLoader",
                    format!("HTTP call FAILED (attempt {}) url={url}: {err_txt}", attempt + 1),
                );
                last_io_err = Some(err_txt);
            }
        }
    }
    let mut response = match response_opt {
        Some(r) => r,
        None => {
            return Err(format!(
                "Network request failed for {}: {}",
                sanitize_url_for_error(url),
                last_io_err.unwrap_or_else(|| "connection error".into())
            ))
        }
    };
    let status = response.status().as_u16();
    let final_uri = response.get_uri().to_string();
    let ctype = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let is_intermediate = response
        .headers()
        .get("is-intermediate-response")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let body = response
        .body_mut()
        .with_config()
        .limit(40 * 1024 * 1024)
        .read_to_vec()
        .map_err(|e| {
            trace_log(
                "ImageLoader",
                format!("HTTP read FAILED url={url} status={status}: {e}"),
            );
            format!("Remote image download failed: {e}")
        })?;
    if let Err(reason) =
        validate_remote_image_response(&final_uri, status, &ctype, is_intermediate, &body)
    {
        let safe_reason = sanitize_error_url_refs(&reason);
        trace_log(
            "ImageLoader",
            format!("HTTP rejected url={url} final_url={final_uri}: {reason}"),
        );
        return Err(safe_reason);
    }
    if let Some(start) = t0 {
        let redir_note = if final_uri != url {
            format!(" final_url={final_uri}")
        } else {
            String::new()
        };
        trace_log(
            "ImageLoader",
            format!(
                "HTTP ok url={url}{redir_note} status={status} ct={ctype} bytes={} ms={:.1}",
                body.len(),
                start.elapsed().as_secs_f64() * 1000.0
            ),
        );
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk4::prelude::*;

    #[test]
    fn test_webp_decode_and_jpeg_cache_roundtrip() {
        let mut img_buf = image::RgbImage::new(64, 36);
        for (x, y, px) in img_buf.enumerate_pixels_mut() {
            *px = image::Rgb([
                (40 + ((x * 3) % 180)) as u8,
                (110 + ((y * 3) % 120)) as u8,
                85,
            ]);
        }
        let mut webp_bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img_buf)
            .write_to(&mut webp_bytes, image::ImageFormat::WebP)
            .expect("encode test webp");

        let decoded = image::load_from_memory(webp_bytes.get_ref()).expect("decode test webp");
        assert_eq!((decoded.width(), decoded.height()), (64, 36));
        let rgba = decoded.to_rgba8();
        let raw = rgba.into_raw();

        let dir = std::env::temp_dir().join(format!(
            "wallex_webp_roundtrip_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let cache_jpg = dir.join("thumb.jpg");
        decoded
            .to_rgb8()
            .save_with_format(&cache_jpg, image::ImageFormat::Jpeg)
            .expect("save jpeg cache");
        let reloaded = image::ImageReader::open(&cache_jpg)
            .unwrap()
            .with_guessed_format()
            .unwrap()
            .decode()
            .unwrap()
            .to_rgba8();
        let r0 = reloaded.get_pixel(32, 18);
        assert!(r0[0] > 20 && r0[1] > 50 && r0[3] == 255);

        let gb = glib::Bytes::from_owned(raw);
        let tex = gdk::MemoryTexture::new(64, 36, gdk::MemoryFormat::R8g8b8a8, &gb, 64 * 4);
        let mut downloaded = vec![0u8; 64 * 36 * 4];
        tex.download(&mut downloaded, 64 * 4);
        assert!(downloaded.iter().any(|&v| v > 50));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_preview_target_bounds_and_priority_queue() {
        assert_eq!(compute_preview_target_bounds(1920, 1080, 1), (1920, 1200));
        assert_eq!(compute_preview_target_bounds(2560, 1440, 1), (2560, 1440));
        assert_eq!(compute_preview_target_bounds(1920, 1080, 2), (3840, 2160));
        assert_eq!(compute_preview_target_bounds(5120, 2880, 2), (3840, 2400));

        let mut queues = PendingQueues::default();
        let (tx1, _rx1) = async_channel::bounded(1);
        let (tx2, _rx2) = async_channel::bounded(1);
        let (tx3, _rx3) = async_channel::bounded(1);
        queues.push(LoadJob {
            path: PathBuf::from("thumb1.jpg"),
            kind: TextureKind::Thumbnail,
            max_w: 580,
            max_h: 580,
            token: CancelToken::new(),
            reply: tx1,
        });
        queues.push(LoadJob {
            path: PathBuf::from("thumb2.jpg"),
            kind: TextureKind::Thumbnail,
            max_w: 580,
            max_h: 580,
            token: CancelToken::new(),
            reply: tx2,
        });
        queues.push(LoadJob {
            path: PathBuf::from("preview1.jpg"),
            kind: TextureKind::Preview,
            max_w: 2560,
            max_h: 1440,
            token: CancelToken::new(),
            reply: tx3,
        });

        // Preview must always drain before queued thumbnails, even when thumbnails were added earlier or later.
        let first = queues.pop_next().expect("preview job first");
        assert_eq!(first.kind, TextureKind::Preview);
        assert_eq!(first.path, PathBuf::from("preview1.jpg"));
        let second = queues.pop_next().expect("latest thumbnail second");
        assert_eq!(second.kind, TextureKind::Thumbnail);
        assert_eq!(second.path, PathBuf::from("thumb2.jpg"));
    }

    #[test]
    fn test_gif_decode_and_imagekit_url_validation() {
        // 1. Verify GIF decoding works cleanly at exact source dimensions
        let mut gif_buf = Vec::new();
        {
            let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(32, 18, |x, y| {
                image::Rgb([(x * 7) as u8, (y * 12) as u8, 180])
            }));
            img.write_to(&mut std::io::Cursor::new(&mut gif_buf), image::ImageFormat::Gif)
                .expect("encode test gif");
        }
        let decoded = image::load_from_memory(&gif_buf).expect("decode GIF89a image");
        assert_eq!((decoded.width(), decoded.height()), (32, 18));

        // 2. Verify ImageKit original bypass helper & HTML intermediate rejection
        assert_eq!(
            imagekit_original_url(
                "https://ik.imagekit.io/wallex/wallex/wallpapers/box_3RI1ozF7jT.gif?updatedAt=1796625162107"
            ),
            "https://ik.imagekit.io/wallex/wallex/wallpapers/box_3RI1ozF7jT.gif?updatedAt=1796625162107&tr=orig-true"
        );
        assert_eq!(
            imagekit_original_url("https://ik.imagekit.io/wallex/a.jpg"),
            "https://ik.imagekit.io/wallex/a.jpg?tr=orig-true"
        );
        assert!(validate_remote_image_response(
            "https://ik.imagekit.io/wallex/x.gif",
            200,
            "text/html; charset=utf-8",
            true,
            b"The asset is currently being prepared",
        )
        .is_err());
        assert!(validate_remote_image_response(
            "https://ik.imagekit.io/wallex/x.gif",
            200,
            "image/gif",
            false,
            &gif_buf,
        )
        .is_ok());
    }
}
