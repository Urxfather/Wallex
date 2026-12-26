use crate::services::image_loader::{fetch_and_decode_remote_original, sanitize_url_for_error};
use crate::utils::crypto::sha256_hex;
use crate::utils::diagnostics::{trace_log, DiagnosticsLog};
use crate::utils::paths::{host_command, is_flatpak};
use crate::wallpaper::{DeviceInfo, WallpaperFitMode};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use image::ImageFormat;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

#[derive(Clone)]
pub struct DesktopWallpaperService {
    diag: DiagnosticsLog,
}

impl DesktopWallpaperService {
    pub fn new(diag: DiagnosticsLog) -> Self {
        Self { diag }
    }

    pub fn detect_desktop_session() -> String {
        std::env::var("XDG_CURRENT_DESKTOP")
            .or_else(|_| std::env::var("DESKTOP_SESSION"))
            .unwrap_or_else(|_| "Unknown Linux DE".to_string())
    }

    pub fn detect_display_backend() -> String {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            "Wayland".to_string()
        } else if std::env::var_os("DISPLAY").is_some() {
            "X11".to_string()
        } else {
            "Headless".to_string()
        }
    }

    pub fn has_gnome_background_schema() -> bool {
        gio::SettingsSchemaSource::default()
            .and_then(|src| src.lookup("org.gnome.desktop.background", true))
            .is_some()
    }

    pub fn current_gnome_wallpaper_path(&self) -> Option<PathBuf> {
        if Self::has_gnome_background_schema() && !is_flatpak() {
            let settings = gio::Settings::new("org.gnome.desktop.background");
            let dark_uri = settings.string("picture-uri-dark");
            let light_uri = settings.string("picture-uri");
            let uri = if !dark_uri.is_empty() {
                dark_uri
            } else {
                light_uri
            };
            if uri.is_empty() {
                return None;
            }
            let file = gio::File::for_uri(uri.as_str());
            return file.path();
        }

        for key in ["picture-uri-dark", "picture-uri"] {
            if let Ok(out) = host_command("gsettings")
                .args(["get", "org.gnome.desktop.background", key])
                .output()
            {
                if out.status.success() {
                    let raw = String::from_utf8_lossy(&out.stdout)
                        .trim()
                        .trim_matches('\'')
                        .to_string();
                    if !raw.is_empty() {
                        if let Some(p) = gio::File::for_uri(&raw).path() {
                            return Some(p);
                        }
                    }
                }
            }
        }
        None
    }

    pub fn needs_apply_preparation(path: &Path) -> bool {
        let s = path.to_string_lossy();
        if s.starts_with("https://") || s.starts_with("http://") {
            return true;
        }
        matches!(
            path.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .as_deref(),
            Some("gif" | "webp" | "bmp" | "tif" | "tiff")
        )
    }

    /// Resolves any local or remote wallpaper source into a validated, desktop-setter-compatible
    /// absolute local file path inside `apply_cache_dir`, never mutating catalog originals.
    pub fn prepare_apply_path(
        &self,
        source: &Path,
        apply_cache_dir: &Path,
    ) -> Result<PathBuf, String> {
        let raw = source.to_string_lossy();
        let is_remote = raw.starts_with("https://") || raw.starts_with("http://");

        if !is_remote {
            if !source.exists() {
                return Err(format!("Wallpaper file not found: {}", source.display()));
            }
            if !Self::needs_apply_preparation(source) {
                return Ok(std::fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf()));
            }

            let canonical_src =
                std::fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
            let decoded = image::ImageReader::open(&canonical_src)
                .map_err(|e| format!("Failed opening wallpaper image: {e}"))?
                .with_guessed_format()
                .map_err(|e| format!("Failed inspecting wallpaper format: {e}"))?
                .decode()
                .map_err(|e| format!("Failed decoding wallpaper image: {e}"))?;
            if decoded.width() == 0 || decoded.height() == 0 {
                return Err("Wallpaper image has zero dimensions".to_string());
            }

            std::fs::create_dir_all(apply_cache_dir)
                .map_err(|e| format!("Could not create wallpaper cache dir: {e}"))?;
            let key = sha256_hex(canonical_src.to_string_lossy().as_bytes());
            let out_png = apply_cache_dir.join(format!("{key}_apply.png"));
            write_apply_png_atomic(&decoded, &out_png)?;
            return Ok(std::fs::canonicalize(&out_png).unwrap_or(out_png));
        }

        if !raw.starts_with("https://") {
            return Err("Remote wallpaper URL must use HTTPS".to_string());
        }

        std::fs::create_dir_all(apply_cache_dir)
            .map_err(|e| format!("Could not create wallpaper cache dir: {e}"))?;
        let key = sha256_hex(raw.as_bytes());

        // Check if an already-verified apply-ready local file exists in cache
        for ext in ["jpg", "png"] {
            let cached_apply = apply_cache_dir.join(format!("{key}_apply.{ext}"));
            if cached_apply.is_file() {
                if let Ok(reader) =
                    image::ImageReader::open(&cached_apply).and_then(|r| r.with_guessed_format())
                {
                    if let Ok(img) = reader.decode() {
                        if img.width() > 0 && img.height() > 0 {
                            trace_log(
                                "DesktopWallpaper",
                                format!(
                                    "apply cache hit file={} dim={}x{}",
                                    cached_apply.display(),
                                    img.width(),
                                    img.height()
                                ),
                            );
                            return Ok(
                                std::fs::canonicalize(&cached_apply).unwrap_or(cached_apply)
                            );
                        }
                    }
                }
            }
        }

        let (bytes, fmt, img) = fetch_and_decode_remote_original(raw.as_ref(), None).map_err(|e| {
            format!(
                "Failed preparing remote wallpaper ({}): {e}",
                sanitize_url_for_error(raw.as_ref())
            )
        })?;

        // Always keep the untouched original bytes in cache
        let orig_ext = match fmt {
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Png => "png",
            ImageFormat::Gif => "gif",
            ImageFormat::WebP => "webp",
            ImageFormat::Bmp => "bmp",
            ImageFormat::Tiff => "tiff",
            _ => "img",
        };
        let orig_cache = apply_cache_dir.join(format!("{key}_orig.{orig_ext}"));
        let _ = write_bytes_atomic(&bytes, &orig_cache);

        // Pass JPEG/PNG originals directly; convert GIF/WebP/other formats into a universal
        // apply-ready local PNG copy so GNOME/KDE/Hyprland/Sway apply frame 0 reliably.
        let apply_path = match fmt {
            ImageFormat::Jpeg | ImageFormat::Png => {
                let p = apply_cache_dir.join(format!("{key}_apply.{orig_ext}"));
                write_bytes_atomic(&bytes, &p)?;
                p
            }
            _ => {
                let p = apply_cache_dir.join(format!("{key}_apply.png"));
                write_apply_png_atomic(&img, &p)?;
                p
            }
        };

        trace_log(
            "DesktopWallpaper",
            format!(
                "prepared remote wallpaper path={} orig_fmt={fmt:?} dim={}x{}",
                apply_path.display(),
                img.width(),
                img.height()
            ),
        );
        Ok(std::fs::canonicalize(&apply_path).unwrap_or(apply_path))
    }

    pub fn gnome_shell_extension_dbus(method: &str, uuid: &str) -> Option<bool> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        let res = bus
            .call_sync(
                Some("org.gnome.Shell.Extensions"),
                "/org/gnome/Shell/Extensions",
                "org.gnome.Shell.Extensions",
                method,
                Some(&glib::Variant::tuple_from_iter([uuid.to_variant()])),
                Some(glib::VariantTy::new("(b)").ok()?),
                gio::DBusCallFlags::NONE,
                3000,
                gio::Cancellable::NONE,
            )
            .ok()?;
        res.child_value(0).get::<bool>()
    }

    /// Disables live-wallpaper GNOME extensions (`org.waywallen.gnome@waywallen.io` and legacy)
    /// before applying a static wallpaper so Waywallen's opaque black `LiveWallpaper` fallback actor
    /// never covers the GNOME desktop background when live playback is inactive.
    pub fn disable_live_extensions_for_static() {
        if !is_flatpak() && !Self::has_gnome_background_schema() {
            return;
        }
        for uuid in [
            crate::services::waywallen_engine::WAYWALLEN_EXTENSION_UUID,
            crate::services::waywallen_engine::LEGACY_EXTENSION_UUID,
        ] {
            if Self::gnome_shell_extension_dbus("DisableExtension", uuid).is_none() {
                let _ = host_command("gnome-extensions")
                    .args(["disable", uuid])
                    .output();
            }
        }
    }

    /// Applies a static wallpaper through `org.freedesktop.portal.Wallpaper.SetWallpaperFile`
    /// so Flatpak builds set the host background natively across GNOME, KDE, and portal-enabled DEs.
    fn apply_via_xdg_wallpaper_portal(&self, canonical: &Path) -> Result<String, String> {
        let file = std::fs::File::open(canonical)
            .map_err(|e| format!("Failed opening wallpaper for portal: {e}"))?;
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .map_err(|e| format!("Session D-Bus unavailable: {e}"))?;
        let fd_list = gio::UnixFDList::new();
        let idx = fd_list
            .append(&file)
            .map_err(|e| format!("Failed attaching wallpaper fd: {e}"))?;
        let opts = glib::VariantDict::new(None);
        opts.insert("show-preview", false);
        opts.insert("set-on", "both");
        let handle_var = unsafe {
            <glib::Variant as glib::translate::FromGlibPtrNone<*mut glib::ffi::GVariant>>::from_glib_none(
                glib::ffi::g_variant_new_handle(idx),
            )
        };
        let params = glib::Variant::tuple_from_iter([
            "".to_variant(),
            handle_var,
            opts.end(),
        ]);
        bus.call_with_unix_fd_list_sync(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Wallpaper",
            "SetWallpaperFile",
            Some(&params),
            Some(glib::VariantTy::new("(o)").map_err(|e| e.to_string())?),
            gio::DBusCallFlags::NONE,
            10_000,
            Some(&fd_list),
            gio::Cancellable::NONE,
        )
        .map_err(|e| format!("XDG Wallpaper Portal failed: {e}"))?;
        drop(file);
        self.diag.record(
            "DesktopWallpaper",
            format!("Applied {} via XDG Desktop Wallpaper Portal", canonical.display()),
        );
        Ok("Applied via XDG Wallpaper Portal".to_string())
    }

    pub fn validate_local_static_image(image_path: &Path) -> Result<(PathBuf, u32, u32), String> {
        let raw_str = image_path.to_string_lossy();
        if raw_str.starts_with("https://") || raw_str.starts_with("http://") {
            return Err(format!(
                "Remote wallpaper must be cached locally before applying ({})",
                sanitize_url_for_error(&raw_str)
            ));
        }
        if !image_path.exists() {
            return Err(format!("Wallpaper file not found: {}", image_path.display()));
        }
        let canonical =
            std::fs::canonicalize(image_path).unwrap_or_else(|_| image_path.to_path_buf());
        let meta = std::fs::metadata(&canonical)
            .map_err(|e| format!("Cannot read wallpaper file {}: {e}", canonical.display()))?;
        if meta.len() == 0 {
            return Err(format!("Wallpaper file is empty: {}", canonical.display()));
        }
        let reader = image::ImageReader::open(&canonical)
            .map_err(|e| format!("Failed opening wallpaper image: {e}"))?
            .with_guessed_format()
            .map_err(|e| format!("Failed detecting wallpaper image format: {e}"))?;
        let (w, h) = reader
            .into_dimensions()
            .map_err(|e| format!("Invalid or corrupt wallpaper image: {e}"))?;
        if w == 0 || h == 0 {
            return Err("Wallpaper image has zero dimensions".to_string());
        }
        Ok((canonical, w, h))
    }

    pub fn apply_wallpaper(
        &self,
        image_path: &Path,
        fit_mode: WallpaperFitMode,
        sync_dark_and_light: bool,
    ) -> Result<String, String> {
        let (canonical, w, h) = Self::validate_local_static_image(image_path)?;
        let file = gio::File::for_path(&canonical);
        let uri = file.uri();

        let desktop = Self::detect_desktop_session().to_ascii_lowercase();

        // 0. Flatpak sandbox: prefer XDG Desktop Wallpaper Portal (works on GNOME, KDE, etc.)
        if is_flatpak() {
            if desktop.contains("gnome") || desktop.contains("ubuntu") || desktop.contains("budgie") {
                Self::disable_live_extensions_for_static();
            }
            if let Ok(msg) = self.apply_via_xdg_wallpaper_portal(&canonical) {
                return Ok(msg);
            }
        }

        // 1. Primary GNOME / Libadwaita native GIO Settings path
        if !is_flatpak() && Self::has_gnome_background_schema() && (desktop.contains("gnome") || desktop.contains("ubuntu") || desktop.contains("budgie")) {
            Self::disable_live_extensions_for_static();

            let settings = gio::Settings::new("org.gnome.desktop.background");
            settings
                .set_string("picture-uri", uri.as_str())
                .map_err(|e| format!("Failed setting picture-uri: {e}"))?;
            if sync_dark_and_light {
                settings
                    .set_string("picture-uri-dark", uri.as_str())
                    .map_err(|e| format!("Failed setting picture-uri-dark: {e}"))?;
            }
            settings
                .set_string("picture-options", fit_mode.gsettings_value())
                .map_err(|e| format!("Failed setting picture-options: {e}"))?;
            gio::Settings::sync();

            let applied_uri = settings.string("picture-uri");
            if applied_uri.as_str() != uri.as_str() {
                return Err(format!(
                    "GNOME GSettings did not persist picture-uri (expected {}, got {})",
                    uri, applied_uri
                ));
            }

            self.diag.record(
                "DesktopWallpaper",
                format!(
                    "Applied {} ({}x{}) via GIO org.gnome.desktop.background ({})",
                    canonical.display(),
                    w,
                    h,
                    fit_mode.gsettings_value()
                ),
            );
            return Ok(format!(
                "Applied via GNOME native background API ({})",
                fit_mode.label()
            ));
        }

        // 2. KDE Plasma fallback
        if desktop.contains("kde") || desktop.contains("plasma") {
            let status = host_command("plasma-apply-wallpaperimage")
                .arg(&canonical)
                .status()
                .map_err(|e| format!("Failed launching plasma-apply-wallpaperimage: {e}"))?;
            if status.success() {
                self.diag.record("DesktopWallpaper", "Applied via plasma-apply-wallpaperimage");
                return Ok("Applied via KDE Plasma wallpaper tool".to_string());
            }
            return Err(format!(
                "plasma-apply-wallpaperimage exited with status {status}"
            ));
        }

        // 3. Hyprland / Sway fallback
        if desktop.contains("hyprland") {
            let status = host_command("hyprctl")
                .args(["hyprpaper", "wallpaper", &format!(",{}", canonical.display())])
                .status()
                .map_err(|e| format!("Failed running hyprctl hyprpaper: {e}"))?;
            if status.success() {
                self.diag.record("DesktopWallpaper", "Applied via hyprctl hyprpaper");
                return Ok("Applied via Hyprland hyprpaper".to_string());
            }
            return Err(format!("hyprctl hyprpaper exited with status {status}"));
        }
        if desktop.contains("sway") {
            let status = host_command("swaymsg")
                .args(["output", "*", "bg", &canonical.display().to_string(), "fill"])
                .status()
                .map_err(|e| format!("Failed running swaymsg: {e}"))?;
            if status.success() {
                self.diag.record("DesktopWallpaper", "Applied via swaymsg");
                return Ok("Applied via Sway background command".to_string());
            }
            return Err(format!("swaymsg exited with status {status}"));
        }

        // 4. Flatpak host gsettings fallback for GNOME / custom WMs
        if is_flatpak() && (desktop.contains("gnome") || desktop.contains("ubuntu") || desktop.contains("budgie")) {
            let _ = host_command("gsettings")
                .args(["set", "org.gnome.desktop.background", "picture-uri", uri.as_str()])
                .status();
            if sync_dark_and_light {
                let _ = host_command("gsettings")
                    .args(["set", "org.gnome.desktop.background", "picture-uri-dark", uri.as_str()])
                    .status();
            }
            let st = host_command("gsettings")
                .args(["set", "org.gnome.desktop.background", "picture-options", fit_mode.gsettings_value()])
                .status();
            if st.map(|s| s.success()).unwrap_or(false) {
                return Ok(format!("Applied via host GNOME gsettings ({})", fit_mode.label()));
            }
        }

        // 4. Fallback to GNOME GSettings if schema exists even under custom WM
        if Self::has_gnome_background_schema() {
            Self::disable_live_extensions_for_static();
            let settings = gio::Settings::new("org.gnome.desktop.background");
            settings
                .set_string("picture-uri", uri.as_str())
                .map_err(|e| format!("Failed setting picture-uri: {e}"))?;
            if sync_dark_and_light {
                settings
                    .set_string("picture-uri-dark", uri.as_str())
                    .map_err(|e| format!("Failed setting picture-uri-dark: {e}"))?;
            }
            settings
                .set_string("picture-options", fit_mode.gsettings_value())
                .map_err(|e| format!("Failed setting picture-options: {e}"))?;
            gio::Settings::sync();
            return Ok("Applied via GIO org.gnome.desktop.background".to_string());
        }

        Err(format!(
            "No supported desktop wallpaper setter available for session '{}'",
            Self::detect_desktop_session()
        ))
    }

    pub fn build_devices_overview(
        &self,
        primary_monitor_label: &str,
        demo_paths: (Option<String>, Option<String>),
    ) -> Vec<DeviceInfo> {
        static HOSTNAME: OnceLock<String> = OnceLock::new();
        let hostname = HOSTNAME
            .get_or_init(|| {
                std::fs::read_to_string("/etc/hostname")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "linux-workstation".to_string())
            })
            .as_str();

        let current_path = self.current_gnome_wallpaper_path();
        let current_title = current_path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "System Default".to_string());

        vec![
            DeviceInfo {
                id: "local-workstation".into(),
                name: format!("{hostname} (This Linux PC)"),
                device_type: "Linux Desktop".into(),
                os_label: format!(
                    "{} · {}",
                    Self::detect_desktop_session(),
                    Self::detect_display_backend()
                ),
                display_resolution: primary_monitor_label.to_string(),
                is_live_local: true,
                is_connected: true,
                current_wallpaper_title: current_title,
                current_wallpaper_path: current_path.map(|p| p.display().to_string()),
                sync_status: if Self::has_gnome_background_schema() {
                    "Live GIO Background Sync Active".into()
                } else {
                    "Local Session Detected".into()
                },
            },
            DeviceInfo {
                id: "demo-studio-display".into(),
                name: "[Demo Data] Studio Ultrawide 34\"".into(),
                device_type: "Simulated Secondary Display".into(),
                os_label: "Fedora Workstation · Wayland Output".into(),
                display_resolution: "3440 × 1440 (21:9)".into(),
                is_live_local: false,
                is_connected: true,
                current_wallpaper_title: "Fuji Dawn GT (Sample Demo)".into(),
                current_wallpaper_path: demo_paths.0,
                sync_status: "Demonstration Data — Multi-monitor daemon planned".into(),
            },
            DeviceInfo {
                id: "demo-companion-laptop".into(),
                name: "[Demo Data] ThinkPad X1 Carbon".into(),
                device_type: "Simulated Linked Device".into(),
                os_label: "GNOME 47 · Remote Sync Mock".into(),
                display_resolution: "2880 × 1800 (16:10)".into(),
                is_live_local: false,
                is_connected: false,
                current_wallpaper_title: "Nebula Velvet (Sample Demo)".into(),
                current_wallpaper_path: demo_paths.1,
                sync_status: "Demonstration Data — Cloud device sync offline".into(),
            },
        ]
    }
}

fn next_apply_seq() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

fn write_bytes_atomic(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let tmp = dest.with_extension(format!("part.{}", next_apply_seq()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("Failed writing cached wallpaper: {e}"))?;
    std::fs::rename(&tmp, dest).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Failed committing cached wallpaper: {e}")
    })
}

fn write_apply_png_atomic(img: &image::DynamicImage, dest: &Path) -> Result<(), String> {
    let tmp = dest.with_extension(format!("png.{}.tmp", next_apply_seq()));
    img.to_rgba8()
        .save_with_format(&tmp, ImageFormat::Png)
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("Failed encoding apply-ready PNG: {e}")
        })?;
    std::fs::rename(&tmp, dest).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Failed finalizing apply-ready PNG: {e}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_prepare_apply_path_converts_gif_without_touching_original() {
        let dir = std::env::temp_dir().join(format!("wallex_apply_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache_dir = dir.join("applied");
        std::fs::create_dir_all(&dir).unwrap();

        let gif_src = dir.join("fireplace.gif");
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(24, 16, |x, y| {
            image::Rgb([(x * 9) as u8, (y * 15) as u8, 200])
        }));
        img.write_to(&mut std::fs::File::create(&gif_src).unwrap(), ImageFormat::Gif)
            .expect("write gif");
        let orig_bytes = std::fs::read(&gif_src).unwrap();

        let svc = DesktopWallpaperService::new(DiagnosticsLog::new());
        let prepared = svc
            .prepare_apply_path(&gif_src, &cache_dir)
            .expect("prepare local gif for apply");

        assert!(prepared.exists());
        assert_eq!(prepared.extension().and_then(|e| e.to_str()), Some("png"));
        assert_ne!(prepared, gif_src);
        assert_eq!(std::fs::read(&gif_src).unwrap(), orig_bytes);

        let png_decoded = image::open(&prepared).expect("open apply png");
        assert_eq!((png_decoded.width(), png_decoded.height()), (24, 16));

        // Ensure remote URL is caught cleanly by apply_wallpaper if called directly without prep
        let remote_err = svc
            .apply_wallpaper(
                Path::new("https://ik.imagekit.io/wallex/wallex/wallpapers/fireplace_test.gif?updatedAt=123"),
                WallpaperFitMode::Zoom,
                true,
            )
            .unwrap_err();
        assert!(!remote_err.contains("updatedAt"));
        assert!(remote_err.contains("cached locally"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_sanitize_url_for_error_strips_query_and_shortens() {
        let short = sanitize_url_for_error(
            "https://ik.imagekit.io/wallex/wallex/wallpapers/fireplace_oRTPIzAaV.gif?updatedAt=1796625136385&token=secret123",
        );
        assert_eq!(short, "ik.imagekit.io/…/fireplace_oRTPIzAaV.gif");
        assert!(!short.contains("updatedAt"));
        assert!(!short.contains("secret123"));
    }

    #[test]
    fn test_validate_local_static_image_rejects_empty_or_corrupt_files() {
        let dir = std::env::temp_dir().join(format!("wallex_static_val_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let empty_p = dir.join("empty.jpg");
        std::fs::write(&empty_p, b"").unwrap();
        let err_empty = DesktopWallpaperService::validate_local_static_image(&empty_p).unwrap_err();
        assert!(err_empty.contains("empty"));

        let corrupt_p = dir.join("corrupt.jpg");
        std::fs::write(&corrupt_p, b"not-a-valid-jpeg-header").unwrap();
        let err_corrupt = DesktopWallpaperService::validate_local_static_image(&corrupt_p).unwrap_err();
        assert!(err_corrupt.contains("Invalid") || err_corrupt.contains("Failed"));

        let valid_p = dir.join("valid.png");
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(32, 24, |_, _| {
            image::Rgb([40, 120, 220])
        }));
        img.save(&valid_p).unwrap();
        let (canon, w, h) = DesktopWallpaperService::validate_local_static_image(&valid_p).unwrap();
        assert!(canon.is_file());
        assert_eq!((w, h), (32, 24));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
