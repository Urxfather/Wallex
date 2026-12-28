use crate::services::image_loader::{fetch_and_decode_remote_original, sanitize_url_for_error};
use crate::utils::crypto::sha256_hex;
use crate::utils::diagnostics::{trace_log, DiagnosticsLog};
use crate::utils::paths::{host_command, is_flatpak, is_snap};
use crate::wallpaper::{DeviceInfo, WallpaperFitMode};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use image::ImageFormat;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

#[derive(Clone)]
pub struct DesktopWallpaperService {
    diag: DiagnosticsLog,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalResponse {
    pub request_path: String,
    pub code: Option<u32>,
    pub results: HashMap<String, String>,
}

/// Pure matcher for `org.freedesktop.portal.Request.Response` signal routing.
/// Matches either the exact `expected_or_returned_path` OR any request path ending with
/// `/<handle_token>` before `SetWallpaperFile` returns its `(o)` path.
pub fn request_path_matches(
    signal_obj_path: &str,
    expected_or_returned_path: Option<&str>,
    handle_token: &str,
) -> bool {
    if let Some(target) = expected_or_returned_path {
        if signal_obj_path == target {
            return true;
        }
    }
    !handle_token.is_empty() && signal_obj_path.ends_with(&format!("/{handle_token}"))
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

    /// Maps an `org.freedesktop.portal.Request.Response` status code to `Result`.
    pub fn interpret_portal_response(code: u32) -> Result<String, String> {
        match code {
            0 => Ok("Applied via XDG Wallpaper Portal".to_string()),
            1 => Err("Wallpaper change was cancelled or denied in system prompt".to_string()),
            other => Err(format!(
                "XDG Wallpaper Portal failed to apply wallpaper (response code {other})"
            )),
        }
    }

    fn has_stored_wallpaper_permission(bus: &gio::DBusConnection) -> bool {
        let Ok(ty) = glib::VariantTy::new("(a{sas}v)") else {
            return false;
        };
        let Ok(res) = bus.call_sync(
            Some("org.freedesktop.impl.portal.PermissionStore"),
            "/org/freedesktop/impl/portal/PermissionStore",
            "org.freedesktop.impl.portal.PermissionStore",
            "Lookup",
            Some(&glib::Variant::tuple_from_iter([
                "wallpaper".to_variant(),
                "wallpaper".to_variant(),
            ])),
            Some(ty),
            gio::DBusCallFlags::NONE,
            1500,
            gio::Cancellable::NONE,
        ) else {
            return false;
        };
        let perms_dict = res.child_value(0);
        let n = perms_dict.n_children();
        for i in 0..n {
            let entry = perms_dict.child_value(i);
            let vals = entry.child_value(1);
            for j in 0..vals.n_children() {
                if vals.child_value(j).get::<String>().as_deref() == Some("yes") {
                    return true;
                }
            }
        }
        false
    }

    /// Executes `SetWallpaperFile` via a portal caller abstraction and awaits `Request.Response`,
    /// enabling deterministic unit testing of success, rejection, cancellation, timeout, and FD errors.
    fn run_wallpaper_portal_with<F>(
        &self,
        canonical: &Path,
        parent_window: &str,
        show_preview: bool,
        invoke: F,
    ) -> Result<String, String>
    where
        F: FnOnce(&Path, &str, &str, bool) -> Result<PortalResponse, String>,
    {
        static PORTAL_TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);
        let token = format!(
            "wallex_wp_{}_{}",
            std::process::id(),
            PORTAL_TOKEN_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        trace_log(
            "DesktopWallpaper",
            format!(
                "Portal SetWallpaperFile invoke token={token} parent_window={:?} set_on=both show_preview={show_preview}",
                parent_window
            ),
        );
        let resp = invoke(canonical, parent_window, &token, show_preview)?;
        trace_log(
            "DesktopWallpaper",
            format!(
                "Portal SetWallpaperFile handle={} response={:?} results={:?}",
                resp.request_path, resp.code, resp.results
            ),
        );
        match resp.code {
            Some(code) => {
                let res = Self::interpret_portal_response(code);
                if res.is_ok() {
                    self.diag.record(
                        "DesktopWallpaper",
                        format!(
                            "Applied {} via XDG Desktop Wallpaper Portal ({})",
                            canonical.display(),
                            resp.request_path
                        ),
                    );
                } else if let Err(ref err) = res {
                    self.diag
                        .record("DesktopWallpaper", format!("{err} ({})", resp.request_path));
                }
                res
            }
            None => {
                let err = format!(
                    "Timed out waiting for XDG Wallpaper Portal Response ({})",
                    resp.request_path
                );
                self.diag.record("DesktopWallpaper", err.clone());
                Err(err)
            }
        }
    }

    /// Applies a static wallpaper through `org.freedesktop.portal.Wallpaper.SetWallpaperFile`
    /// and awaits `org.freedesktop.portal.Request::Response` before reporting success.
    fn apply_via_xdg_wallpaper_portal(
        &self,
        canonical: &Path,
        parent_window: &str,
    ) -> Result<String, String> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .map_err(|e| format!("Session D-Bus unavailable: {e}"))?;
        let show_preview = !Self::has_stored_wallpaper_permission(&bus);

        self.run_wallpaper_portal_with(canonical, parent_window, show_preview, |path, pw, token, preview| {
            let file = std::fs::File::open(path)
                .map_err(|e| format!("Failed opening wallpaper FD for portal: {e}"))?;
            let meta = file
                .metadata()
                .map_err(|e| format!("Failed inspecting wallpaper FD metadata: {e}"))?;
            if meta.len() == 0 {
                return Err("Cannot pass empty wallpaper file FD to portal".to_string());
            }
            let fd_list = gio::UnixFDList::new();
            let idx = fd_list
                .append(&file)
                .map_err(|e| format!("Failed attaching wallpaper fd: {e}"))?;

            let sender_clean = bus
                .unique_name()
                .map(|s| s.trim_start_matches(':').replace('.', "_"))
                .unwrap_or_default();
            let expected_req = format!("/org/freedesktop/portal/desktop/request/{sender_clean}/{token}");

            let ctx = glib::MainContext::new();
            let main_loop = glib::MainLoop::new(Some(&ctx), false);
            let _guard = ctx
                .acquire()
                .map_err(|e| format!("Failed acquiring MainContext for portal wait: {e:?}"))?;

            #[derive(Default)]
            struct WaitState {
                target_path: Option<String>,
                handle_token: String,
                early_events: Vec<(String, Option<u32>, HashMap<String, String>)>,
                matched: Option<(Option<u32>, HashMap<String, String>)>,
            }

            let outcome: Arc<Mutex<WaitState>> = Arc::new(Mutex::new(WaitState {
                target_path: Some(expected_req.clone()),
                handle_token: token.to_string(),
                early_events: Vec::new(),
                matched: None,
            }));
            let outcome_sig = outcome.clone();
            let loop_sig = main_loop.clone();

            let _sub = ctx
                .with_thread_default(|| {
                    bus.subscribe_to_signal(
                        Some("org.freedesktop.portal.Desktop"),
                        Some("org.freedesktop.portal.Request"),
                        Some("Response"),
                        None,
                        None,
                        gio::DBusSignalFlags::NONE,
                        move |sig_ref| {
                            let code = sig_ref.parameters.child_value(0).get::<u32>();
                            let mut results_map = HashMap::new();
                            let dict_v = sig_ref.parameters.child_value(1);
                            for i in 0..dict_v.n_children() {
                                let entry = dict_v.child_value(i);
                                if let Some(k) = entry.child_value(0).get::<String>() {
                                    results_map.insert(k, format!("{}", entry.child_value(1)));
                                }
                            }
                            if let Ok(mut guard) = outcome_sig.lock() {
                                if request_path_matches(
                                    sig_ref.object_path,
                                    guard.target_path.as_deref(),
                                    &guard.handle_token,
                                ) {
                                    guard.matched = Some((code, results_map));
                                    loop_sig.quit();
                                } else {
                                    guard.early_events.push((
                                        sig_ref.object_path.to_string(),
                                        code,
                                        results_map,
                                    ));
                                }
                            }
                        },
                    )
                })
                .map_err(|e| format!("Failed setting thread-default MainContext: {e:?}"))?;

            let opts = glib::VariantDict::new(None);
            opts.insert("handle_token", token);
            opts.insert("show-preview", preview);
            opts.insert("set-on", "both");
            let handle_var = unsafe {
                <glib::Variant as glib::translate::FromGlibPtrNone<*mut glib::ffi::GVariant>>::from_glib_none(
                    glib::ffi::g_variant_new_handle(idx),
                )
            };
            let params = glib::Variant::tuple_from_iter([
                pw.to_variant(),
                handle_var,
                opts.end(),
            ]);

            let call_res = bus.call_with_unix_fd_list_sync(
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
            );
            drop(file);

            let returned_req = match call_res {
                Ok(ret) => ret
                    .0
                    .child_value(0)
                    .get::<String>()
                    .unwrap_or_else(|| expected_req.clone()),
                Err(e) => {
                    trace_log("DesktopWallpaper", format!("Portal SetWallpaperFile D-Bus error: {e}"));
                    return Err(format!("XDG Wallpaper Portal call failed: {e}"));
                }
            };

            if let Ok(mut guard) = outcome.lock() {
                guard.target_path = Some(returned_req.clone());
                if guard.matched.is_none() {
                    if let Some(pos) = guard
                        .early_events
                        .iter()
                        .position(|(p, _, _)| p == &returned_req)
                    {
                        let (_, c, r) = guard.early_events.remove(pos);
                        guard.matched = Some((c, r));
                    }
                }
                if let Some((code, results)) = guard.matched.take() {
                    return Ok(PortalResponse {
                        request_path: returned_req,
                        code,
                        results,
                    });
                }
            }

            let loop_timeout = main_loop.clone();
            let timeout_src = glib::timeout_source_new(
                Duration::from_secs(45),
                None,
                glib::Priority::DEFAULT,
                move || {
                    loop_timeout.quit();
                    glib::ControlFlow::Break
                },
            );
            timeout_src.attach(Some(&ctx));

            let _ = ctx.with_thread_default(|| {
                main_loop.run();
            });

            timeout_src.destroy();

            let (code, results) = outcome
                .lock()
                .ok()
                .and_then(|mut g| g.matched.take())
                .unwrap_or((None, HashMap::new()));
            Ok(PortalResponse {
                request_path: returned_req,
                code,
                results,
            })
        })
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
        self.apply_wallpaper_with_parent(image_path, fit_mode, sync_dark_and_light, "")
    }

    pub fn apply_wallpaper_with_parent(
        &self,
        image_path: &Path,
        fit_mode: WallpaperFitMode,
        sync_dark_and_light: bool,
        parent_window: &str,
    ) -> Result<String, String> {
        let (canonical, w, h) = Self::validate_local_static_image(image_path)?;
        let file = gio::File::for_path(&canonical);
        let uri = file.uri();

        let desktop = Self::detect_desktop_session().to_ascii_lowercase();

        // 0. Sandboxed (Snap / Flatpak):
        // Under strict Snap confinement, always use XDG Desktop Wallpaper Portal and never
        // fall back to direct host gsettings or shell commands.
        if is_snap() {
            return self.apply_via_xdg_wallpaper_portal(&canonical, parent_window);
        }
        if is_flatpak() {
            if desktop.contains("gnome") || desktop.contains("ubuntu") || desktop.contains("budgie") {
                Self::disable_live_extensions_for_static();
            }
            if let Ok(msg) = self.apply_via_xdg_wallpaper_portal(&canonical, parent_window) {
                return Ok(msg);
            }
        }

        // 1. Primary GNOME / Libadwaita native GIO Settings path
        if !is_flatpak() && !is_snap() && Self::has_gnome_background_schema() && (desktop.contains("gnome") || desktop.contains("ubuntu") || desktop.contains("budgie")) {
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

    #[test]
    fn test_portal_wallpaper_success_rejection_cancel_timeout_and_invalid_fd() {
        let dir = std::env::temp_dir().join(format!("wallex_portal_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let valid_p = dir.join("wall.png");
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(32, 24, |_, _| {
            image::Rgb([80, 140, 240])
        }));
        img.save(&valid_p).unwrap();

        let svc = DesktopWallpaperService::new(DiagnosticsLog::new());

        // 1. Portal success (Request.Response code = 0)
        let ok_res = svc.run_wallpaper_portal_with(&valid_p, "wayland:abc", true, |_p, pw, tok, prev| {
            assert_eq!(pw, "wayland:abc");
            assert!(prev);
            Ok(PortalResponse {
                request_path: format!("/org/freedesktop/portal/desktop/request/1_1/{tok}"),
                code: Some(0),
                results: HashMap::new(),
            })
        });
        assert_eq!(ok_res.unwrap(), "Applied via XDG Wallpaper Portal");

        // 2. Portal cancellation / denial (Request.Response code = 1)
        let cancel_err = svc
            .run_wallpaper_portal_with(&valid_p, "", false, |_p, _pw, tok, _prev| {
                Ok(PortalResponse {
                    request_path: format!("/org/freedesktop/portal/desktop/request/1_1/{tok}"),
                    code: Some(1),
                    results: HashMap::new(),
                })
            })
            .unwrap_err();
        assert!(cancel_err.contains("cancelled") || cancel_err.contains("denied"));

        // 3. Portal rejection / failure (Request.Response code = 2)
        let reject_err = svc
            .run_wallpaper_portal_with(&valid_p, "", false, |_p, _pw, tok, _prev| {
                Ok(PortalResponse {
                    request_path: format!("/org/freedesktop/portal/desktop/request/1_1/{tok}"),
                    code: Some(2),
                    results: HashMap::new(),
                })
            })
            .unwrap_err();
        assert!(reject_err.contains("response code 2"));

        // 4. Portal timeout (no Request.Response received)
        let timeout_err = svc
            .run_wallpaper_portal_with(&valid_p, "", true, |_p, _pw, tok, _prev| {
                Ok(PortalResponse {
                    request_path: format!("/org/freedesktop/portal/desktop/request/1_1/{tok}"),
                    code: None,
                    results: HashMap::new(),
                })
            })
            .unwrap_err();
        assert!(timeout_err.contains("Timed out"));

        // 5. Request-path matching (exact match AND token suffix match when portal differs)
        assert!(request_path_matches(
            "/org/freedesktop/portal/desktop/request/1_77/wallex_wp_1_1",
            Some("/org/freedesktop/portal/desktop/request/1_77/wallex_wp_1_1"),
            "wallex_wp_1_1"
        ));
        assert!(request_path_matches(
            "/org/freedesktop/portal/desktop/request/1_99/wallex_wp_1_1",
            Some("/org/freedesktop/portal/desktop/request/1_77/other"),
            "wallex_wp_1_1"
        ));
        assert!(!request_path_matches(
            "/org/freedesktop/portal/desktop/request/1_77/unrelated_token",
            Some("/org/freedesktop/portal/desktop/request/1_77/wallex_wp_1_1"),
            "wallex_wp_1_1"
        ));

        // 6. Invalid image FD (missing / empty file rejected before reporting success)
        let missing_p = dir.join("missing.jpg");
        let missing_err = svc
            .apply_via_xdg_wallpaper_portal(&missing_p, "")
            .unwrap_err();
        assert!(missing_err.contains("Failed opening wallpaper FD"));

        let empty_p = dir.join("empty.jpg");
        std::fs::write(&empty_p, b"").unwrap();
        let empty_err = svc.apply_via_xdg_wallpaper_portal(&empty_p, "").unwrap_err();
        assert!(empty_err.contains("empty"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_worker_main_context_delivers_response_signal() {
        let ctx = glib::MainContext::new();
        let main_loop = glib::MainLoop::new(Some(&ctx), false);
        let _guard = ctx.acquire().unwrap();
        let delivered = Arc::new(Mutex::new(None::<u32>));
        let delivered_c = delivered.clone();
        let loop_c = main_loop.clone();

        let src = glib::idle_source_new(None, glib::Priority::DEFAULT, move || {
            *delivered_c.lock().unwrap() = Some(0);
            loop_c.quit();
            glib::ControlFlow::Break
        });
        src.attach(Some(&ctx));

        ctx.with_thread_default(|| {
            main_loop.run();
        })
        .unwrap();

        assert_eq!(*delivered.lock().unwrap(), Some(0));
    }
}
