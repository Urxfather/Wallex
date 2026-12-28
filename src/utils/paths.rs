use directories::ProjectDirs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Returns `true` when Wallex is executing inside a Flatpak sandbox.
pub fn is_flatpak() -> bool {
    Path::new("/.flatpak-info").exists() || std::env::var_os("FLATPAK_ID").is_some()
}

/// Returns `true` when Wallex is executing inside a Snap sandbox.
pub fn is_snap() -> bool {
    std::env::var_os("SNAP").is_some()
}

/// Builds a `Command` that executes `program` on the host session when running inside Flatpak
/// (`flatpak-spawn --host`), or directly when running natively.
pub fn host_command(program: &str) -> Command {
    if is_flatpak() {
        let mut cmd = Command::new("flatpak-spawn");
        cmd.arg("--host").arg(program);
        cmd
    } else {
        Command::new(program)
    }
}

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub assets_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub thumb_cache_dir: PathBuf,
    pub config_dir: PathBuf,
    pub default_downloads_dir: PathBuf,
    pub db_path: PathBuf,
    pub settings_path: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Self {
        let proj = ProjectDirs::from("io", "wallex", "Wallex");
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));

        let data_dir = proj
            .as_ref()
            .map(|p| p.data_local_dir().to_path_buf())
            .unwrap_or_else(|| home.join(".local/share/wallex"));
        let cache_dir = proj
            .as_ref()
            .map(|p| p.cache_dir().to_path_buf())
            .unwrap_or_else(|| home.join(".cache/wallex"));
        let config_dir = proj
            .as_ref()
            .map(|p| p.config_dir().to_path_buf())
            .unwrap_or_else(|| home.join(".config/wallex"));

        let pictures_dir = directories::UserDirs::new()
            .and_then(|u| u.picture_dir().map(Path::to_path_buf))
            .unwrap_or_else(|| home.join("Pictures"));
        let default_downloads_dir = pictures_dir.join("Wallex");

        let thumb_cache_dir = cache_dir.join("thumbs");
        let db_path = data_dir.join("wallex.db");
        let settings_path = config_dir.join("settings.json");

        let assets_dir = locate_assets_dir(&data_dir);

        for dir in [
            &data_dir,
            &cache_dir,
            &thumb_cache_dir,
            &config_dir,
            &default_downloads_dir,
        ] {
            let _ = std::fs::create_dir_all(dir);
        }

        Self {
            assets_dir,
            data_dir,
            cache_dir,
            thumb_cache_dir,
            config_dir,
            default_downloads_dir,
            db_path,
            settings_path,
        }
    }

    pub fn wallpaper_file(&self, filename: &str) -> PathBuf {
        if filename.starts_with("https://") || filename.starts_with("http://") {
            return PathBuf::from(filename);
        }
        let candidate = Path::new(filename);
        if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            self.assets_dir.join("wallpapers").join(filename)
        }
    }

    pub fn catalog_file(&self) -> PathBuf {
        self.assets_dir.join("catalog.json")
    }

    pub fn logo_file(&self) -> PathBuf {
        self.assets_dir
            .join("icons")
            .join("hicolor")
            .join("scalable")
            .join("apps")
            .join("io.wallex.Desktop.svg")
    }
}

fn locate_assets_dir(data_dir: &Path) -> PathBuf {
    if let Ok(env_dir) = std::env::var("WALLEX_ASSETS_DIR") {
        let p = PathBuf::from(env_dir);
        if p.join("catalog.json").exists() {
            return p;
        }
    }

    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("assets"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("assets"));
            if let Some(p1) = dir.parent() {
                candidates.push(p1.join("assets"));
                candidates.push(p1.join("share/wallex/assets"));
                if let Some(p2) = p1.parent() {
                    candidates.push(p2.join("assets"));
                    candidates.push(p2.join("share/wallex/assets"));
                }
            }
        }
    }
    if let Ok(snap_dir) = std::env::var("SNAP") {
        let p = PathBuf::from(snap_dir).join("usr/share/wallex/assets");
        if p.join("catalog.json").exists() {
            return p;
        }
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets"));
    candidates.push(data_dir.join("assets"));
    candidates.push(PathBuf::from("/app/share/wallex/assets"));
    candidates.push(PathBuf::from("/usr/share/wallex/assets"));

    for candidate in candidates {
        if candidate.join("catalog.json").exists() {
            return candidate;
        }
    }

    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets")
}
