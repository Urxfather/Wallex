use crate::utils::crypto::sha256_hex;
use image::imageops::FilterType;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub fn touch_cache_file(path: &Path) {
    if let Ok(file) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// Evicts least-recently-used (oldest `modified` timestamp) files across `cache_dirs`
/// until total size is `<= max_bytes`. Never touches files outside `cache_dirs`
/// or temporary in-flight `*.tmp` / `*.part.*` files.
pub fn enforce_cache_limit(cache_dirs: &[&Path], max_bytes: u64) -> (usize, u64) {
    struct Entry {
        path: PathBuf,
        len: u64,
        modified: SystemTime,
    }

    let mut entries = Vec::new();
    let mut total_bytes: u64 = 0;

    for dir in cache_dirs {
        let Ok(rd) = std::fs::read_dir(dir) else {
            continue;
        };
        for item in rd.flatten() {
            let path = item.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.ends_with(".tmp") || name.contains(".part.") {
                continue;
            }
            let Ok(meta) = item.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let len = meta.len();
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            total_bytes = total_bytes.saturating_add(len);
            entries.push(Entry { path, len, modified });
        }
    }

    if total_bytes <= max_bytes {
        return (0, total_bytes);
    }

    entries.sort_by_key(|e| e.modified);
    let mut removed = 0usize;
    for entry in entries {
        if total_bytes <= max_bytes {
            break;
        }
        if std::fs::remove_file(&entry.path).is_ok() {
            total_bytes = total_bytes.saturating_sub(entry.len);
            removed += 1;
        }
    }
    (removed, total_bytes)
}

#[derive(Clone)]
pub struct ThumbnailCache {
    dir: PathBuf,
}

impl ThumbnailCache {
    pub fn new(dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn thumb_path(&self, source_path: &Path, max_dim: u32) -> PathBuf {
        let key = sha256_hex(format!("{}:{max_dim}", source_path.display()).as_bytes());
        self.dir.join(format!("{key}.jpg"))
    }

    pub fn preview_path(&self, source_path: &Path, max_w: u32, max_h: u32) -> PathBuf {
        let key = sha256_hex(format!("preview:{}:{max_w}x{max_h}", source_path.display()).as_bytes());
        self.dir.join(format!("preview_{key}.jpg"))
    }

    /// Loads or generates a cached thumbnail on a background thread, returning RGBA8 bytes
    /// ready for instant zero-decode `gdk::MemoryTexture` upload on the main thread.
    pub fn load_or_generate_rgba(
        &self,
        source_path: &Path,
        max_dim: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let cached = self.thumb_path(source_path, max_dim);
        if cached.exists() {
            if let Ok(reader) = image::ImageReader::open(&cached).and_then(|r| r.with_guessed_format()) {
                if let Ok(img) = reader.decode() {
                    touch_cache_file(&cached);
                    let rgba = img.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    return Ok((w, h, rgba.into_raw()));
                }
            }
        }

        let src = image::ImageReader::open(source_path)
            .map_err(|e| format!("Failed opening {}: {e}", source_path.display()))?
            .with_guessed_format()
            .map_err(|e| format!("Failed guessing format {}: {e}", source_path.display()))?
            .decode()
            .map_err(|e| format!("Failed decoding {}: {e}", source_path.display()))?;
        let resized = if src.width() > max_dim || src.height() > max_dim {
            src.resize(max_dim, max_dim, FilterType::Triangle)
        } else {
            src
        };

        // Write JPEG cache atomically via temp file
        let tmp = cached.with_extension("jpg.tmp");
        let rgb = resized.to_rgb8();
        if rgb.save_with_format(&tmp, image::ImageFormat::Jpeg).is_ok() {
            let _ = std::fs::rename(&tmp, &cached);
        }

        let rgba = resized.to_rgba8();
        let (w, h) = rgba.dimensions();
        Ok((w, h, rgba.into_raw()))
    }

    pub fn disk_stats(&self) -> (usize, u64) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return (0, 0);
        };
        let mut count = 0usize;
        let mut bytes = 0u64;
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    count += 1;
                    bytes += meta.len();
                }
            }
        }
        (count, bytes)
    }

    pub fn clear(&self) -> Result<(), String> {
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Ok(())
    }

    pub fn enforce_for_paths(&self, applied_dir: &Path, limit_mb: u32) -> (usize, u64) {
        let max_bytes = (limit_mb.clamp(100, 1024) as u64) * 1024 * 1024;
        enforce_cache_limit(&[&self.dir, applied_dir], max_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn lru_eviction_removes_oldest_cache_files_and_preserves_downloads() {
        let base = std::env::temp_dir().join(format!("wallex_lru_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let thumbs_dir = base.join("cache/thumbs");
        let applied_dir = base.join("cache/applied");
        let downloads_dir = base.join("downloads");
        std::fs::create_dir_all(&thumbs_dir).unwrap();
        std::fs::create_dir_all(&applied_dir).unwrap();
        std::fs::create_dir_all(&downloads_dir).unwrap();

        let now = SystemTime::now();
        let old_thumb = thumbs_dir.join("oldest.jpg");
        let mid_applied = applied_dir.join("middle.png");
        let new_thumb = thumbs_dir.join("newest.jpg");
        let user_dl = downloads_dir.join("user_saved.png");

        std::fs::write(&old_thumb, vec![1u8; 600]).unwrap();
        std::fs::write(&mid_applied, vec![2u8; 600]).unwrap();
        std::fs::write(&new_thumb, vec![3u8; 600]).unwrap();
        std::fs::write(&user_dl, vec![4u8; 2000]).unwrap();

        std::fs::OpenOptions::new()
            .write(true)
            .open(&old_thumb)
            .unwrap()
            .set_modified(now - Duration::from_secs(300))
            .unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&mid_applied)
            .unwrap()
            .set_modified(now - Duration::from_secs(120))
            .unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&new_thumb)
            .unwrap()
            .set_modified(now - Duration::from_secs(10))
            .unwrap();

        let (removed, remaining) = enforce_cache_limit(&[&thumbs_dir, &applied_dir], 1200);
        assert_eq!(removed, 1);
        assert_eq!(remaining, 1200);
        assert!(!old_thumb.exists(), "oldest cached file must be evicted first");
        assert!(mid_applied.exists(), "newer applied file should remain");
        assert!(new_thumb.exists(), "newest cached file should remain");
        assert!(user_dl.exists(), "explicit user downloads must never be removed");

        let _ = std::fs::remove_dir_all(&base);
    }
}
