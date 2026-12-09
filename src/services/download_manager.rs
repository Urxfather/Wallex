use crate::backend::WallpaperRepository;
use crate::storage::sqlite::epoch_now;
use crate::utils::diagnostics::DiagnosticsLog;
use crate::utils::http::shared_http_agent;
use crate::wallpaper::{DownloadRecord, DownloadStatus, ImageQuality, Wallpaper};
use image::ImageFormat;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone)]
pub struct DownloadManager {
    diag: DiagnosticsLog,
}

impl DownloadManager {
    pub fn new(diag: DiagnosticsLog) -> Self {
        Self { diag }
    }

    pub fn download_wallpaper<R: WallpaperRepository + ?Sized + 'static>(
        &self,
        wallpaper: &Wallpaper,
        source_path: &Path,
        dest_dir: &Path,
        quality: ImageQuality,
        repo: Arc<R>,
    ) -> async_channel::Receiver<Result<DownloadRecord, String>> {
        let (tx, rx) = async_channel::bounded(1);
        let wallpaper = wallpaper.clone();
        let source_path = source_path.to_path_buf();
        let dest_dir = dest_dir.to_path_buf();
        let diag = self.diag.clone();

        std::thread::Builder::new()
            .name("wallex-download".into())
            .spawn(move || {
                let res = perform_save(&wallpaper, &source_path, &dest_dir, quality, &repo);
                match &res {
                    Ok(rec) => diag.record(
                        "DownloadManager",
                        format!("Saved {} -> {}", rec.title, rec.file_path),
                    ),
                    Err(e) => diag.record("DownloadManager", format!("Download error: {e}")),
                }
                let _ = tx.send_blocking(res);
            })
            .ok();

        rx
    }
}

fn perform_save<R: WallpaperRepository + ?Sized>(
    wallpaper: &Wallpaper,
    source_path: &Path,
    dest_dir: &Path,
    quality: ImageQuality,
    repo: &Arc<R>,
) -> Result<DownloadRecord, String> {
    let source = source_path.to_string_lossy();
    let remote_url = source.starts_with("https://") || source.starts_with("http://");
    if !remote_url && !source_path.exists() {
        return Err(format!("Source asset missing: {}", source_path.display()));
    }
    std::fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Cannot create download directory {}: {e}", dest_dir.display()))?;

    let safe_stem = wallpaper
        .id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect::<String>();
    let ext = match quality {
        ImageQuality::Original => detect_source_extension(source_path),
        ImageQuality::High | ImageQuality::Balanced => "jpg",
    };
    let target_name = format!("{safe_stem}_{}x{}.{ext}", wallpaper.width, wallpaper.height);
    let target_path: PathBuf = dest_dir.join(&target_name);

    let remote_bytes = if remote_url {
        Some(shared_http_agent().get(source.as_ref()).call()
            .map_err(|e| format!("Could not download remote wallpaper: {e}"))?
            .into_body().with_config().limit(40 * 1024 * 1024).read_to_vec()
            .map_err(|e| format!("Could not read remote wallpaper: {e}"))?)
    } else { None };

    match quality {
        ImageQuality::Original => {
            if let Some(bytes) = &remote_bytes {
                std::fs::write(&target_path, bytes).map_err(|e| format!("Failed saving wallpaper: {e}"))?;
            } else {
                std::fs::copy(source_path, &target_path)
                    .map_err(|e| format!("Failed copying wallpaper: {e}"))?;
            }
        }
        ImageQuality::High | ImageQuality::Balanced => {
            let img = if let Some(bytes) = &remote_bytes {
                image::load_from_memory(bytes)
            } else { image::open(source_path) }
                .map_err(|e| format!("Failed decoding wallpaper for export: {e}"))?;
            let resized = if quality == ImageQuality::Balanced && (img.width() > 1920 || img.height() > 1080) {
                img.resize(1920, 1080, image::imageops::FilterType::Lanczos3)
            } else {
                img
            };
            let mut out = std::fs::File::create(&target_path)
                .map_err(|e| format!("Failed creating target file: {e}"))?;
            resized
                .to_rgb8()
                .write_to(&mut out, ImageFormat::Jpeg)
                .map_err(|e| format!("Failed encoding export JPEG: {e}"))?;
        }
    }

    let size = std::fs::metadata(&target_path).map(|m| m.len()).unwrap_or(wallpaper.file_size_bytes);
    let rec = DownloadRecord {
        id: format!("dl-{}-{}", wallpaper.id, epoch_now()),
        wallpaper_id: wallpaper.id.clone(),
        title: wallpaper.title.clone(),
        filename: target_name,
        file_path: target_path.display().to_string(),
        status: DownloadStatus::Completed,
        file_size_bytes: size,
        width: wallpaper.width,
        height: wallpaper.height,
        created_at: epoch_now(),
    };
    repo.record_download(&rec)?;
    Ok(rec)
}

fn detect_source_extension(source_path: &Path) -> &'static str {
    if let Ok(reader) = image::ImageReader::open(source_path) {
        if let Ok(guessed) = reader.with_guessed_format() {
            if let Some(fmt) = guessed.format() {
                return match fmt {
                    ImageFormat::Png => "png",
                    ImageFormat::WebP => "webp",
                    ImageFormat::Bmp => "bmp",
                    ImageFormat::Gif => "gif",
                    _ => "jpg",
                };
            }
        }
    }
    match source_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "png",
        Some("webp") => "webp",
        Some("bmp") => "bmp",
        Some("gif") => "gif",
        _ => "jpg",
    }
}
