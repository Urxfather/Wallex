use crate::utils::diagnostics::trace_log;
use crate::utils::paths::{host_command, is_flatpak, AppPaths};
use crate::wallpaper::{LiveWallpaper, LiveWallpaperSettings};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const WAYWALLEN_EXTENSION_UUID: &str = "org.waywallen.gnome@waywallen.io";
pub const LEGACY_EXTENSION_UUID: &str = "wallex-live-wallpaper@wallex.io";
const DAEMON_BUS_NAME: &str = "org.waywallen.waywallen.Daemon";
const DAEMON_OBJ_PATH: &str = "/org/waywallen/waywallen/Daemon";
const DAEMON_IFACE: &str = "org.waywallen.waywallen.Daemon1";

#[derive(Debug, Clone)]
pub struct WaywallenInstallation {
    pub waywallen_bin: PathBuf,
    pub switch_bin: PathBuf,
    pub renderer_bin: Option<PathBuf>,
    pub runtime_root: Option<PathBuf>,
    pub source: &'static str,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct WaywallenDisplay {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub settings_key: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub paused: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct WaywallenStatusJson {
    #[serde(default)]
    pub service: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub stopped: bool,
    #[serde(default)]
    pub scan_in_progress: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct DisplayListJson {
    #[serde(default)]
    displays: Vec<WaywallenDisplay>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct WallpaperListJson {
    #[serde(default)]
    wallpapers: Vec<WaywallenWallpaperJson>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[allow(dead_code)]
struct WaywallenWallpaperJson {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    resource: String,
    #[serde(rename = "type", default)]
    wp_type: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[allow(dead_code)]
struct ApplyJson {
    #[serde(default)]
    deferred: bool,
    #[serde(default)]
    name: String,
    #[serde(default)]
    renderer_id: String,
    #[serde(default)]
    wallpaper_id: String,
    #[serde(default)]
    targets: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Default)]
pub struct WaywallenTelemetry {
    pub installed: bool,
    pub install_source: String,
    pub daemon_running: bool,
    pub daemon_state: String,
    pub extension_state: String,
    pub displays: Vec<WaywallenDisplay>,
    pub decoder_mode: Option<String>,
    pub renderer_rss_kb: Option<u64>,
    pub renderer_cpu_pct: Option<f32>,
    pub daemon_rss_kb: Option<u64>,
    pub gpu_summary: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WaywallenApplyOutcome {
    pub waywallen_wallpaper_id: String,
    pub renderer_id: String,
    pub target_displays: usize,
    pub staged_path: PathBuf,
    pub decoder_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesktopRenderReadiness {
    pub extension_state: String,
    pub extension_active: bool,
    pub daemon_healthy: bool,
    pub daemon_stopped: bool,
    pub registered_displays: usize,
    pub renderer_alive: bool,
}

impl DesktopRenderReadiness {
    pub fn is_rendering_on_desktop(&self) -> bool {
        self.extension_active
            && self.daemon_healthy
            && !self.daemon_stopped
            && self.registered_displays > 0
            && self.renderer_alive
    }
}

#[derive(Clone)]
pub struct WaywallenEngine {
    paths: AppPaths,
}

impl WaywallenEngine {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }

    fn home_dir() -> PathBuf {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"))
    }

    pub fn video_library_dir(&self) -> PathBuf {
        let base = std::env::var_os("XDG_VIDEOS_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| Self::home_dir().join("Videos"));
        base.join("Wallpapers")
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.video_library_dir().join("Wallex")
    }

    pub fn daemon_log_path(&self) -> PathBuf {
        self.paths.cache_dir.join("waywallen_daemon.log")
    }

    pub fn detect_installation(&self) -> Option<WaywallenInstallation> {
        // 1. Explicit env override (also used in automated tests with mock scripts)
        if let Ok(explicit) = std::env::var("WALLEX_WAYWALLEN_BIN") {
            let bin = PathBuf::from(explicit.trim());
            if let Some(inst) = Self::installation_from_daemon_bin(&bin, "env-override") {
                return Some(inst);
            }
        }

        let home = Self::home_dir();

        // 2. Managed extracted AppImage runtime inside Wallex data dirs
        let managed_candidates = [
            (
                self.paths
                    .data_dir
                    .join("waywallen/squashfs-root/usr/bin/waywallen"),
                "wallex-managed",
            ),
            (
                home.join(".local/share/wallex/waywallen/squashfs-root/usr/bin/waywallen"),
                "wallex-managed",
            ),
            (
                PathBuf::from("/usr/libexec/wallex/waywallen/usr/bin/waywallen"),
                "system-bundled",
            ),
            (
                PathBuf::from("/usr/lib64/wallex/waywallen/usr/bin/waywallen"),
                "system-bundled",
            ),
            (
                PathBuf::from("/opt/waywallen/squashfs-root/usr/bin/waywallen"),
                "opt-waywallen",
            ),
        ];
        for (bin, src) in managed_candidates {
            if let Some(inst) = Self::installation_from_daemon_bin(&bin, src) {
                return Some(inst);
            }
        }

        // 3. Standard user local & system PATH binaries
        let local_bin = home.join(".local/bin/waywallen");
        if let Some(inst) = Self::installation_from_daemon_bin(&local_bin, "local-bin") {
            return Some(inst);
        }
        if let (Some(ww), Some(sw)) = (find_in_path("waywallen"), find_in_path("waywallen-switch")) {
            return Some(WaywallenInstallation {
                renderer_bin: find_in_path("waywallen-video-renderer"),
                runtime_root: Self::infer_runtime_root(&ww),
                waywallen_bin: ww,
                switch_bin: sw,
                source: "system-path",
            });
        }
        if is_flatpak() {
            if let (Ok(out_w), Ok(out_s)) = (
                host_command("which").arg("waywallen").output(),
                host_command("which").arg("waywallen-switch").output(),
            ) {
                if out_w.status.success() && out_s.status.success() {
                    let ww = PathBuf::from(String::from_utf8_lossy(&out_w.stdout).trim());
                    let sw = PathBuf::from(String::from_utf8_lossy(&out_s.stdout).trim());
                    return Some(WaywallenInstallation {
                        renderer_bin: None,
                        runtime_root: Self::infer_runtime_root(&ww),
                        waywallen_bin: ww,
                        switch_bin: sw,
                        source: "host-path",
                    });
                }
            }
        }

        None
    }

    fn installation_from_daemon_bin(
        daemon_bin: &Path,
        source: &'static str,
    ) -> Option<WaywallenInstallation> {
        if !daemon_bin.is_file() {
            return None;
        }
        let parent = daemon_bin.parent()?;
        let switch_bin = parent.join("waywallen-switch");
        let switch_bin = if switch_bin.is_file() {
            switch_bin
        } else {
            find_in_path("waywallen-switch")?
        };
        let renderer_cand = parent.join("waywallen-video-renderer");
        Some(WaywallenInstallation {
            waywallen_bin: daemon_bin.to_path_buf(),
            switch_bin,
            renderer_bin: renderer_cand.is_file().then_some(renderer_cand),
            runtime_root: Self::infer_runtime_root(daemon_bin),
            source,
        })
    }

    fn infer_runtime_root(bin: &Path) -> Option<PathBuf> {
        // Expect <root>/usr/bin/waywallen when running from an extracted AppImage tree
        let usr_bin = bin.parent()?;
        if usr_bin.file_name().and_then(|s| s.to_str()) == Some("bin") {
            let usr = usr_bin.parent()?;
            if usr.file_name().and_then(|s| s.to_str()) == Some("usr") && usr.join("lib").is_dir()
            {
                return usr.parent().map(Path::to_path_buf);
            }
        }
        None
    }

    fn apply_runtime_env(&self, cmd: &mut Command, inst: &WaywallenInstallation) {
        if let Some(root) = &inst.runtime_root {
            let lib = root.join("usr/lib");
            let plugins = root.join("usr/plugins");
            let qml = root.join("usr/qml");
            if lib.is_dir() {
                cmd.env("LD_LIBRARY_PATH", prepend_env_path("LD_LIBRARY_PATH", &lib));
            }
            if plugins.is_dir() {
                cmd.env("QT_PLUGIN_PATH", prepend_env_path("QT_PLUGIN_PATH", &plugins));
            }
            if qml.is_dir() {
                let q = prepend_env_path("QML2_IMPORT_PATH", &qml);
                cmd.env("QML2_IMPORT_PATH", &q);
                cmd.env("QML_IMPORT_PATH", &q);
            }
        }
    }

    fn run_switch(&self, inst: &WaywallenInstallation, args: &[&str]) -> Result<String, String> {
        let mut cmd = host_command(&inst.switch_bin.to_string_lossy());
        self.apply_runtime_env(&mut cmd, inst);
        cmd.arg("--json").args(args);
        let out = cmd
            .output()
            .map_err(|e| format!("Failed executing waywallen-switch {:?}: {e}", args))?;
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if out.status.success() {
            Ok(stdout)
        } else {
            let detail = if stderr.is_empty() { stdout } else { stderr };
            Err(if detail.is_empty() {
                format!("waywallen-switch {:?} failed with {}", args, out.status)
            } else {
                detail
            })
        }
    }

    pub fn gnome_extension_state(uuid: &str) -> String {
        if let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
            if let Ok(ty) = glib::VariantTy::new("(a{sv})") {
                if let Ok(res) = bus.call_sync(
                    Some("org.gnome.Shell.Extensions"),
                    "/org/gnome/Shell/Extensions",
                    "org.gnome.Shell.Extensions",
                    "GetExtensionInfo",
                    Some(&glib::Variant::tuple_from_iter([uuid.to_variant()])),
                    Some(ty),
                    gio::DBusCallFlags::NONE,
                    2000,
                    gio::Cancellable::NONE,
                ) {
                    let info = glib::VariantDict::new(Some(&res.child_value(0)));
                    if let Ok(Some(state)) = info.lookup::<f64>("state") {
                        return match state as i32 {
                            1 => "ACTIVE".to_string(),
                            2 | 4 => "INITIALIZED".to_string(),
                            3 => "ERROR".to_string(),
                            5 => "OUT_OF_DATE".to_string(),
                            6 => "DISABLED".to_string(),
                            _ => "INSTALLED".to_string(),
                        };
                    }
                    if !info.contains("uuid") {
                        return "NOT_INSTALLED".to_string();
                    }
                }
            }
        }
        let Ok(out) = host_command("gnome-extensions")
            .args(["info", uuid])
            .output()
        else {
            return "UNAVAILABLE".to_string();
        };
        if !out.status.success() {
            return "NOT_INSTALLED".to_string();
        }
        let txt = String::from_utf8_lossy(&out.stdout);
        for line in txt.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("State:") {
                return rest.trim().to_string();
            }
        }
        "INSTALLED".to_string()
    }

    fn find_extension_zip(&self) -> Option<PathBuf> {
        let home = Self::home_dir();
        let dir_candidates = [
            self.paths.data_dir.join("waywallen"),
            home.join(".local/share/wallex/waywallen"),
            self.paths.assets_dir.join("waywallen-display"),
            PathBuf::from("/usr/share/wallex/waywallen"),
        ];
        for dir in dir_candidates {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                        if name.starts_with("waywallen-gnome-") && name.ends_with(".zip") {
                            return Some(p);
                        }
                    }
                }
            }
        }
        None
    }

    /// Disables Waywallen's GNOME Shell extension (`org.waywallen.gnome@waywallen.io`) so static
    /// GNOME wallpapers are never hidden behind its disconnected black fallback actor.
    pub fn disable_extension() {
        if crate::services::DesktopWallpaperService::gnome_shell_extension_dbus(
            "DisableExtension",
            WAYWALLEN_EXTENSION_UUID,
        )
        .is_none()
        {
            let _ = host_command("gnome-extensions")
                .args(["disable", WAYWALLEN_EXTENSION_UUID])
                .output();
        }
    }

    pub fn is_video_renderer_alive() -> bool {
        if let Ok(v) = std::env::var("WALLEX_MOCK_RENDERER_ALIVE") {
            return v.trim() == "1";
        }
        sample_waywallen_processes().1.is_some()
    }

    pub fn is_gnome_session_ready() -> bool {
        if std::env::var_os("WALLEX_MOCK_SESSION_READY").is_some() {
            return std::env::var("WALLEX_MOCK_SESSION_READY")
                .map(|v| v.trim() == "1")
                .unwrap_or(false);
        }
        let has_display = std::env::var_os("WAYLAND_DISPLAY")
            .filter(|v| !v.is_empty())
            .is_some()
            || std::env::var_os("DISPLAY")
                .filter(|v| !v.is_empty())
                .is_some();
        if !has_display {
            return false;
        }
        let Ok(out) = Command::new("gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.gnome.Shell",
                "--object-path",
                "/org/gnome/Shell",
                "--method",
                "org.freedesktop.DBus.Properties.Get",
                "org.gnome.Shell.Extensions",
                "ShellVersion",
            ])
            .output()
        else {
            return false;
        };
        out.status.success()
    }

    pub fn wait_for_gnome_session_ready(timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            if Self::is_gnome_session_ready() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("GNOME Wayland graphical session did not become ready in time".to_string());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    pub fn check_desktop_render_readiness(
        &self,
        inst: &WaywallenInstallation,
    ) -> DesktopRenderReadiness {
        let ext_state = Self::gnome_extension_state(WAYWALLEN_EXTENSION_UUID);
        let extension_active = ext_state == "ACTIVE";
        let status = self.query_status(inst).ok();
        let daemon_healthy = status
            .as_ref()
            .map(|s| s.service == "waywallen" && s.state == "healthy")
            .unwrap_or(false);
        let daemon_stopped = status.as_ref().map(|s| s.stopped).unwrap_or(true);
        let registered_displays = if daemon_healthy {
            self.query_displays(inst).map(|d| d.len()).unwrap_or(0)
        } else {
            0
        };
        let renderer_alive = Self::is_video_renderer_alive();

        let readiness = DesktopRenderReadiness {
            extension_state: ext_state,
            extension_active,
            daemon_healthy,
            daemon_stopped,
            registered_displays,
            renderer_alive,
        };
        trace_log(
            "WaywallenEngine",
            format!(
                "Readiness ext={} daemon_ok={} stopped={} displays={} renderer_alive={} ready={}",
                readiness.extension_state,
                readiness.daemon_healthy,
                readiness.daemon_stopped,
                readiness.registered_displays,
                readiness.renderer_alive,
                readiness.is_rendering_on_desktop()
            ),
        );
        readiness
    }

    pub fn resolve_graphical_session_id() -> Option<String> {
        if let Ok(sid) = std::env::var("XDG_SESSION_ID") {
            let trimmed = sid.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        let user = std::env::var("USER").ok()?;
        if let Ok(out) = Command::new("loginctl")
            .args(["show-user", user.trim(), "-p", "Display", "--value"])
            .output()
        {
            if out.status.success() {
                let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
        None
    }

    /// Ensures `org.waywallen.gnome@waywallen.io` is installed & enabled and the legacy
    /// `wallex-live-wallpaper@wallex.io` extension is disabled so two engines never collide.
    pub fn ensure_extension_ready(&self) -> Result<(), String> {
        // Always disable legacy extension before using Waywallen to avoid dual background actors.
        if crate::services::DesktopWallpaperService::gnome_shell_extension_dbus(
            "DisableExtension",
            LEGACY_EXTENSION_UUID,
        )
        .is_none()
        {
            let _ = host_command("gnome-extensions")
                .args(["disable", LEGACY_EXTENSION_UUID])
                .output();
        }

        let ext_dir = Self::home_dir()
            .join(".local/share/gnome-shell/extensions")
            .join(WAYWALLEN_EXTENSION_UUID);
        if !ext_dir.join("extension.js").is_file() {
            if let Some(zip) = self.find_extension_zip() {
                let _ = host_command("gnome-extensions")
                    .args(["install", "--force", &zip.to_string_lossy()])
                    .output();
            }
        }

        let state_before = Self::gnome_extension_state(WAYWALLEN_EXTENSION_UUID);
        if state_before == "NOT_INSTALLED" {
            if ext_dir.join("extension.js").is_file() {
                return Err(
                    "Waywallen GNOME extension was installed to ~/.local/share/gnome-shell/extensions/ \
                     and requires one GNOME Shell logout/login on Wayland to load."
                        .to_string(),
                );
            }
            return Err(
                "Waywallen GNOME extension (org.waywallen.gnome@waywallen.io) is not installed."
                    .to_string(),
            );
        }

        if crate::services::DesktopWallpaperService::gnome_shell_extension_dbus(
            "EnableExtension",
            WAYWALLEN_EXTENSION_UUID,
        )
        .is_none()
        {
            let _ = host_command("gnome-extensions")
                .args(["enable", WAYWALLEN_EXTENSION_UUID])
                .output();
        }
        Ok(())
    }

    pub fn query_status(&self, inst: &WaywallenInstallation) -> Result<WaywallenStatusJson, String> {
        let raw = self.run_switch(inst, &["status"])?;
        serde_json::from_str::<WaywallenStatusJson>(&raw)
            .map_err(|e| format!("Invalid Waywallen status JSON: {e} ({raw})"))
    }

    pub fn query_displays(&self, inst: &WaywallenInstallation) -> Result<Vec<WaywallenDisplay>, String> {
        let raw = self.run_switch(inst, &["display", "list"])?;
        let parsed = serde_json::from_str::<DisplayListJson>(&raw)
            .map_err(|e| format!("Invalid display list JSON: {e} ({raw})"))?;
        Ok(parsed.displays)
    }

    /// Reuses an existing healthy daemon or starts `--no-ui --no-tray --display-backend gnome-shell --no-restore`.
    pub fn ensure_daemon_running(&self, inst: &WaywallenInstallation) -> Result<(), String> {
        if let Ok(st) = self.query_status(inst) {
            if st.service == "waywallen" && st.state == "healthy" {
                return Ok(());
            }
        }

        let _ = std::fs::create_dir_all(&self.paths.cache_dir);
        let log_file = std::fs::File::create(self.daemon_log_path())
            .map_err(|e| format!("Cannot open Waywallen daemon log: {e}"))?;
        let err_file = log_file.try_clone().map_err(|e| e.to_string())?;

        let mut cmd = host_command(&inst.waywallen_bin.to_string_lossy());
        self.apply_runtime_env(&mut cmd, inst);
        if let Some(sid) = Self::resolve_graphical_session_id() {
            cmd.env("XDG_SESSION_ID", &sid);
            trace_log(
                "WaywallenEngine",
                format!("Propagating graphical XDG_SESSION_ID={sid} to waywallen daemon"),
            );
        }
        cmd.args([
            "--no-ui",
            "--no-tray",
            "--display-backend",
            "gnome-shell",
            "--no-restore",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(err_file));

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed starting Waywallen daemon: {e}"))?;
        trace_log(
            "WaywallenEngine",
            format!("Started waywallen daemon pid={} ({})", child.id(), inst.source),
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(st) = self.query_status(inst) {
                if st.service == "waywallen" && st.state == "healthy" {
                    // Wait briefly for GNOME extension to connect to daemon display endpoint
                    let disp_deadline = Instant::now() + Duration::from_millis(2200);
                    while Instant::now() < disp_deadline {
                        if let Ok(disps) = self.query_displays(inst) {
                            if !disps.is_empty() {
                                break;
                            }
                        }
                        std::thread::sleep(Duration::from_millis(150));
                    }
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Err("Waywallen daemon did not become healthy within 5 seconds".to_string())
    }

    pub fn query_ws_port() -> Result<u16, String> {
        if let Ok(port_str) = std::env::var("WALLEX_WAYWALLEN_WS_PORT") {
            if let Ok(port) = port_str.trim().parse::<u16>() {
                if port > 0 {
                    return Ok(port);
                }
            }
        }
        let out = Command::new("busctl")
            .args([
                "--user",
                "get-property",
                DAEMON_BUS_NAME,
                DAEMON_OBJ_PATH,
                DAEMON_IFACE,
                "WsPort",
            ])
            .output()
            .map_err(|e| format!("Failed querying Waywallen D-Bus WsPort: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "Waywallen D-Bus WsPort unavailable: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        text.split_whitespace()
            .last()
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|&p| p > 0)
            .ok_or_else(|| format!("Unexpected busctl WsPort output: {text}"))
    }

    /// Stages the video inside Waywallen's auto-detected video library folder (`~/Videos/Wallpapers/Wallex`)
    /// without altering the source file, registers the library if missing, triggers `WallpaperScan`,
    /// and resolves the exact Waywallen catalog ID for subsequent `wallpaper apply` and `property set`.
    pub fn import_and_resolve_id(
        &self,
        inst: &WaywallenInstallation,
        local_video: &Path,
        wallex_id: &str,
    ) -> Result<(String, PathBuf), String> {
        if !local_video.is_file() {
            return Err(format!(
                "Local live wallpaper file missing: {}",
                local_video.display()
            ));
        }

        let staged = self.stage_into_library(local_video, wallex_id)?;

        // Fast check: already indexed in Waywallen?
        if let Some(existing) = self.find_wallpaper_id_by_path(inst, &staged)? {
            return Ok((existing, staged));
        }

        // Register library + trigger scan over WebSocket control plane
        if let Ok(port) = Self::query_ws_port() {
            // Request 1: LibraryAutoDetectRequest (field 29)
            let _ = ws_rpc(port, 1, 29, &[]);
            // Request 2: LibraryAddRequest (field 27: path=1, plugin_name=2, name=3)
            let lib_dir = self.video_library_dir();
            let lib_add = encode_fields(&[
                (1, 2, lib_dir.to_string_lossy().as_bytes()),
                (2, 2, b"video"),
                (3, 2, b"Wallex Live Wallpapers"),
            ]);
            let _ = ws_rpc(port, 2, 27, &lib_add);
            // Request 3: WallpaperScanRequest (field 20)
            let _ = ws_rpc(port, 3, 20, &[]);
        }

        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if let Some(found) = self.find_wallpaper_id_by_path(inst, &staged)? {
                return Ok((found, staged));
            }
            std::thread::sleep(Duration::from_millis(180));
        }

        Err(format!(
            "Imported {} into library but Waywallen scan did not index it in time",
            staged.display()
        ))
    }

    pub fn stage_into_library(&self, local_video: &Path, wallex_id: &str) -> Result<PathBuf, String> {
        let lib_root = self.video_library_dir();
        let canonical_src = std::fs::canonicalize(local_video).unwrap_or_else(|_| local_video.to_path_buf());
        if let Ok(canonical_lib) = std::fs::canonicalize(&lib_root) {
            if canonical_src.starts_with(&canonical_lib) {
                return Ok(canonical_src);
            }
        }

        let staging = self.staging_dir();
        std::fs::create_dir_all(&staging)
            .map_err(|e| format!("Failed creating Waywallen library dir {}: {e}", staging.display()))?;

        let ext = local_video
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("mp4");
        let safe_id: String = wallex_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let dest = staging.join(format!("{safe_id}.{ext}"));

        let src_len = std::fs::metadata(local_video).map(|m| m.len()).unwrap_or(0);
        let dest_len = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
        if dest.is_file() && dest_len == src_len && src_len > 0 {
            return Ok(dest);
        }

        // Prefer hardlink when on same filesystem to avoid duplicating video disk usage; fallback copy.
        let _ = std::fs::remove_file(&dest);
        if std::fs::hard_link(local_video, &dest).is_err() {
            std::fs::copy(local_video, &dest).map_err(|e| {
                format!(
                    "Failed staging live video {} -> {}: {e}",
                    local_video.display(),
                    dest.display()
                )
            })?;
        }
        Ok(dest)
    }

    fn find_wallpaper_id_by_path(
        &self,
        inst: &WaywallenInstallation,
        target: &Path,
    ) -> Result<Option<String>, String> {
        let raw = self.run_switch(inst, &["wallpaper", "list", "--type", "video"])?;
        let parsed = serde_json::from_str::<WallpaperListJson>(&raw)
            .map_err(|e| format!("Invalid wallpaper list JSON: {e}"))?;
        let canon_target = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
        for w in parsed.wallpapers {
            let p = Path::new(&w.resource);
            let canon_w = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            if canon_w == canon_target || w.resource == target.to_string_lossy() {
                return Ok(Some(w.id));
            }
        }
        Ok(None)
    }

    /// Synchronizes global + `waywallen-video` audio, hwdec, fps, and auto-replay policies over
    /// Waywallen's control WebSocket without interrupting playback or re-downloading.
    pub fn sync_settings_over_ws(
        &self,
        settings: &LiveWallpaperSettings,
        has_audio: bool,
        audio_allowed: bool,
    ) -> Result<(), String> {
        let port = Self::query_ws_port()?;
        let resp = ws_rpc(port, 10, 24, &[])?;
        let get_payload = extract_response_field(&resp, 24)
            .ok_or_else(|| "Waywallen SettingsGetResponse missing payload".to_string())?;

        let muted = settings.effective_muted(has_audio, audio_allowed);
        let enable_audio = !muted;
        let volume_pct = if enable_audio {
            (settings.effective_volume(has_audio, audio_allowed) * 100.0)
                .round()
                .clamp(0.0, 100.0) as u64
        } else {
            0
        };

        let render_node = Self::detect_optimal_render_node(settings.hwdec_mode);
        let set_payload = build_settings_set_payload(
            &get_payload,
            enable_audio,
            volume_pct,
            settings.hwdec_mode.as_str(),
            &render_node,
            settings.playback_quality.waywallen_fps(),
            settings.pause_on_fullscreen,
            settings.pause_on_lock,
            settings.pause_on_battery,
        )?;
        let _ = ws_rpc(port, 11, 25, &set_payload)?;
        Ok(())
    }

    /// Selects the optimal DRM render node for `waywallen-video-renderer`.
    /// On hybrid Intel + NVIDIA Linux laptops where distribution VA-API omits patented H.264/HEVC
    /// profiles, pinning NVIDIA's DRM render node enables hardware `vulkan-shared` NVDEC decoding
    /// with DMA-BUF sharing to the Wayland compositor, cutting CPU decode load dramatically.
    pub fn detect_optimal_render_node(hwdec_mode: crate::wallpaper::WaywallenHwdec) -> String {
        if let Ok(explicit) = std::env::var("WALLEX_WAYWALLEN_RENDER_NODE") {
            return explicit.trim().to_string();
        }
        if !matches!(
            hwdec_mode,
            crate::wallpaper::WaywallenHwdec::Auto | crate::wallpaper::WaywallenHwdec::Vulkan
        ) {
            return String::new();
        }
        Self::detect_hybrid_nvidia_render_node_in(Path::new("/sys/class/drm"), Path::new("/dev/dri"))
            .unwrap_or_default()
    }

    fn detect_hybrid_nvidia_render_node_in(drm_sys: &Path, dri_dev: &Path) -> Option<String> {
        let rd = std::fs::read_dir(drm_sys).ok()?;
        let mut nvidia_nodes: Vec<String> = Vec::new();
        let mut has_igpu = false;
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if !name.starts_with("renderD") {
                continue;
            }
            let vendor_path = ent.path().join("device/vendor");
            let Ok(vendor_raw) = std::fs::read_to_string(&vendor_path) else {
                continue;
            };
            let vendor = vendor_raw.trim().to_ascii_lowercase();
            if vendor == "0x10de" {
                let dev_path = dri_dev.join(&name);
                if dev_path.exists() {
                    nvidia_nodes.push(dev_path.to_string_lossy().to_string());
                }
            } else if vendor == "0x8086" || vendor == "0x1002" {
                has_igpu = true;
            }
        }
        nvidia_nodes.sort();
        if has_igpu {
            nvidia_nodes.into_iter().next()
        } else {
            None
        }
    }

    pub fn ensure_extension_patches_synced(&self) {
        let ext_dir = Self::home_dir()
            .join(".local/share/gnome-shell/extensions")
            .join(WAYWALLEN_EXTENSION_UUID);
        if !ext_dir.is_dir() {
            return;
        }
        let patch_dir = self.paths.assets_dir.join("waywallen-display-patches");
        if !patch_dir.is_dir() {
            return;
        }
        for name in [
            "gnomeShellOverride.js",
            "desktopAudio.js",
            "wallpaper.js",
            "windowManager.js",
            "pointerForwarder.js",
            "renderer/renderer.js",
        ] {
            let src = patch_dir.join(name);
            let dst = ext_dir.join(name);
            let Ok(src_bytes) = std::fs::read(&src) else {
                continue;
            };
            if let Some(parent) = dst.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let needs_copy = std::fs::read(&dst)
                .map(|cur| cur != src_bytes)
                .unwrap_or(true);
            if needs_copy {
                if let Err(e) = std::fs::write(&dst, &src_bytes) {
                    trace_log(
                        "WaywallenEngine",
                        format!("Failed syncing extension patch {name}: {e}"),
                    );
                } else {
                    trace_log(
                        "WaywallenEngine",
                        format!("Synced GNOME 51.1 actor-sync patch: {name}"),
                    );
                }
            }
        }
    }

    pub fn apply_live_wallpaper(
        &self,
        inst: &WaywallenInstallation,
        lw: &LiveWallpaper,
        local_video: &Path,
        settings: &LiveWallpaperSettings,
    ) -> Result<WaywallenApplyOutcome, String> {
        self.ensure_extension_patches_synced();
        self.ensure_extension_ready()?;
        let res = self.apply_live_wallpaper_inner(inst, lw, local_video, settings);
        if res.is_err() {
            // Rollback extension enable on failure so GNOME desktop is never left black.
            Self::disable_extension();
        }
        res
    }

    fn apply_live_wallpaper_inner(
        &self,
        inst: &WaywallenInstallation,
        lw: &LiveWallpaper,
        local_video: &Path,
        settings: &LiveWallpaperSettings,
    ) -> Result<WaywallenApplyOutcome, String> {
        self.ensure_daemon_running(inst)?;

        // Wait for extension renderer.js to connect after dynamic enable (up to 8s on login)
        let mut displays = self.query_displays(inst)?;
        let disp_deadline = Instant::now() + Duration::from_secs(8);
        while displays.is_empty() && Instant::now() < disp_deadline {
            std::thread::sleep(Duration::from_millis(200));
            if let Ok(d) = self.query_displays(inst) {
                displays = d;
            }
        }
        if displays.is_empty() {
            return Err(
                "Waywallen daemon is healthy, but GNOME Shell reported 0 registered displays. \
                 Ensure org.waywallen.gnome@waywallen.io is active (logout/login once if newly installed)."
                    .to_string(),
            );
        }

        let (ww_id, staged_path) = self.import_and_resolve_id(inst, local_video, &lw.id)?;

        // Configure audio BEFORE applying so silent mode never opens a PipeWire sink-input!
        self.apply_audio_settings(inst, &ww_id, settings, lw.has_audio, lw.audio_allowed)?;

        // Ensure global stop flag is cleared and apply the resolved Waywallen ID
        let _ = self.run_switch(inst, &["start"]);
        let raw_apply = self.run_switch(inst, &["wallpaper", "apply", &ww_id])?;
        let parsed: ApplyJson = serde_json::from_str(&raw_apply)
            .map_err(|e| format!("Invalid wallpaper apply response: {e} ({raw_apply})"))?;
        if parsed.targets.is_empty() && !parsed.deferred {
            return Err("Waywallen accepted apply request but targeted 0 displays".to_string());
        }

        // Configure audio state AFTER apply:
        // When muted/Silent/AudioDisabled -> immediately mute.
        // When WithAudio is allowed and GNOME Shell extension is ACTIVE -> keep stream muted at startup
        // so desktopAudio.js unmutes ONLY when the user is genuinely on an unobstructed GNOME desktop.
        let muted = settings.effective_muted(lw.has_audio, lw.audio_allowed);
        let ext_active = Self::gnome_extension_state(WAYWALLEN_EXTENSION_UUID) == "ACTIVE";
        let initial_mute = muted || ext_active;
        let _ = self.run_switch(inst, &[if initial_mute { "mute" } else { "unmute" }]);

        // Poll until extension + display + renderer are genuinely active on desktop (not blind sleep)
        let ready_deadline = Instant::now() + Duration::from_secs(3);
        let mut last_readiness = self.check_desktop_render_readiness(inst);
        while !last_readiness.is_rendering_on_desktop() && Instant::now() < ready_deadline {
            std::thread::sleep(Duration::from_millis(150));
            last_readiness = self.check_desktop_render_readiness(inst);
        }
        if !last_readiness.is_rendering_on_desktop() {
            return Err(format!(
                "Desktop live renderer not ready after apply (ext={}, daemon_ok={}, stopped={}, displays={}, renderer_alive={})",
                last_readiness.extension_state,
                last_readiness.daemon_healthy,
                last_readiness.daemon_stopped,
                last_readiness.registered_displays,
                last_readiness.renderer_alive,
            ));
        }

        let decoder_mode = Self::read_latest_decoder_mode(&self.daemon_log_path());

        trace_log(
            "WaywallenEngine",
            format!(
                "Applied lw={} waywallen_id={} renderer_id={} targets={} muted={} hwdec={:?} decoder={:?}",
                lw.id,
                ww_id,
                parsed.renderer_id,
                parsed.targets.len(),
                muted,
                settings.hwdec_mode.as_str(),
                decoder_mode
            ),
        );

        Ok(WaywallenApplyOutcome {
            waywallen_wallpaper_id: ww_id,
            renderer_id: parsed.renderer_id,
            target_displays: parsed.targets.len(),
            staged_path,
            decoder_mode,
        })
    }

    pub fn apply_audio_settings(
        &self,
        inst: &WaywallenInstallation,
        waywallen_id: &str,
        settings: &LiveWallpaperSettings,
        has_audio: bool,
        audio_allowed: bool,
    ) -> Result<(), String> {
        let muted = settings.effective_muted(has_audio, audio_allowed);
        let enable_str = if muted { "false" } else { "true" };

        // Per-wallpaper property actually closes/opens the renderer's PipeWire stream live!
        let _ = self.run_switch(
            inst,
            &["property", "set", waywallen_id, "waywallen.enable_audio", enable_str],
        );
        let _ = self.sync_settings_over_ws(settings, has_audio, audio_allowed);
        if muted {
            let _ = self.run_switch(inst, &["mute"]);
        } else if Self::gnome_extension_state(WAYWALLEN_EXTENSION_UUID) != "ACTIVE" {
            let _ = self.run_switch(inst, &["unmute"]);
        }
        Ok(())
    }

    pub fn stop_playback(&self, inst: Option<&WaywallenInstallation>) -> Result<(), String> {
        let stop_res = if let Some(inst) = inst {
            if self.query_status(inst).is_ok() {
                self.run_switch(inst, &["stop"]).map(|_| ())
            } else {
                Ok(())
            }
        } else {
            Ok(())
        };
        // Always disable the GNOME extension when live playback stops so GNOME static wallpaper
        // shows cleanly instead of Waywallen's black disconnected fallback overlay.
        Self::disable_extension();
        stop_res
    }

    pub fn probe_telemetry(&self) -> WaywallenTelemetry {
        let ext_state = Self::gnome_extension_state(WAYWALLEN_EXTENSION_UUID);
        let Some(inst) = self.detect_installation() else {
            return WaywallenTelemetry {
                installed: false,
                install_source: "none".to_string(),
                daemon_running: false,
                daemon_state: "not-installed".to_string(),
                extension_state: ext_state,
                ..Default::default()
            };
        };

        let status = self.query_status(&inst).ok();
        let daemon_running = status.is_some();
        let daemon_state = status
            .as_ref()
            .map(|s| s.state.clone())
            .unwrap_or_else(|| "stopped".to_string());
        let displays = if daemon_running {
            self.query_displays(&inst).unwrap_or_default()
        } else {
            Vec::new()
        };

        let (daemon_rss_kb, renderer_rss_kb, renderer_cpu_pct) = sample_waywallen_processes();
        let decoder_mode = Self::read_latest_decoder_mode(&self.daemon_log_path());
        let gpu_summary = sample_nvidia_summary();

        WaywallenTelemetry {
            installed: true,
            install_source: inst.source.to_string(),
            daemon_running,
            daemon_state,
            extension_state: ext_state,
            displays,
            decoder_mode,
            renderer_rss_kb,
            renderer_cpu_pct,
            daemon_rss_kb,
            gpu_summary,
        }
    }

    pub fn read_latest_decoder_mode(daemon_log: &Path) -> Option<String> {
        let mut candidates = vec![daemon_log.to_path_buf()];
        let daily_log = Self::home_dir().join(".local/state/waywallen/logs/daemon/waywallen-current.log");
        candidates.push(daily_log);

        for path in candidates {
            if let Ok(content) = std::fs::read_to_string(&path) {
                for line in content.lines().rev().take(250) {
                    if let Some(idx) = line.find("decoder mode = ") {
                        let rest = &line[idx + "decoder mode = ".len()..];
                        let mode = rest.split_whitespace().next().unwrap_or("").trim();
                        if !mode.is_empty() {
                            return Some(mode.to_string());
                        }
                    }
                    if let Some(idx) = line.find("decoder kind=") {
                        let rest = &line[idx + "decoder kind=".len()..];
                        let mode = rest
                            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                            .next()
                            .unwrap_or("");
                        if !mode.is_empty() {
                            return Some(mode.to_string());
                        }
                    }
                }
            }
        }
        None
    }
}

fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(bin);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn prepend_env_path(var: &str, dir: &Path) -> String {
    let d = dir.to_string_lossy();
    match std::env::var(var) {
        Ok(cur) if !cur.is_empty() => format!("{d}:{cur}"),
        _ => d.to_string(),
    }
}

fn sample_waywallen_processes() -> (Option<u64>, Option<u64>, Option<f32>) {
    let Ok(out) = Command::new("ps")
        .args(["-eo", "stat,rss,%cpu,args"])
        .output()
    else {
        return (None, None, None);
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut daemon_rss = None;
    let mut rend_rss = None;
    let mut rend_cpu = None;
    for line in text.lines() {
        let trimmed = line.trim();
        let mut parts = trimmed.split_whitespace();
        let Some(stat_s) = parts.next() else { continue };
        if stat_s.starts_with('Z') {
            continue;
        }
        let Some(rss_s) = parts.next() else { continue };
        let Some(cpu_s) = parts.next() else { continue };
        let rest_after_stat = trimmed[stat_s.len()..].trim_start();
        let rest_after_rss = rest_after_stat[rss_s.len()..].trim_start();
        let cmd = rest_after_rss[cpu_s.len()..].trim_start();
        if cmd.starts_with("bash") || cmd.starts_with("sh ") || cmd.starts_with("/bin/sh") || cmd.starts_with("/bin/bash") || cmd.starts_with("/usr/bin/bash") {
            continue;
        }
        let exe_tok = cmd.split_whitespace().next().unwrap_or("");
        let exe_base = exe_tok.rsplit('/').next().unwrap_or(exe_tok);
        let rss = rss_s.parse::<u64>().ok();
        let cpu = cpu_s.parse::<f32>().ok();
        if exe_base == "waywallen-video-renderer" || cmd.contains("waywallen-video-renderer --ipc") {
            rend_rss = rss;
            rend_cpu = cpu;
        } else if exe_base == "waywallen" {
            daemon_rss = rss;
        }
    }
    (daemon_rss, rend_rss, rend_cpu)
}

fn sample_nvidia_summary() -> Option<String> {
    let out = Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,utilization.gpu,memory.used",
            "--format=csv,noheader",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    (!line.is_empty()).then_some(line)
}

// ---------------------------------------------------------------------------
// Minimal Zero-Dependency Protobuf Wire + RFC6455 Client for Waywallen WS API
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProtoField {
    num: u32,
    wire: u8,
    bytes: Vec<u8>,
    varint: u64,
}

fn write_varint(mut n: u64, out: &mut Vec<u8>) {
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(b);
            break;
        } else {
            out.push(b | 0x80);
        }
    }
}

fn read_varint(data: &[u8], i: &mut usize) -> Result<u64, String> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while *i < data.len() {
        let b = data[*i];
        *i += 1;
        val |= ((b & 0x7f) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= 64 {
            return Err("protobuf varint overflow".to_string());
        }
    }
    Err("unexpected EOF in protobuf varint".to_string())
}

fn parse_fields(data: &[u8]) -> Result<Vec<ProtoField>, String> {
    let mut i = 0;
    let mut out = Vec::new();
    while i < data.len() {
        let tag = read_varint(data, &mut i)?;
        let num = (tag >> 3) as u32;
        let wire = (tag & 7) as u8;
        match wire {
            0 => {
                let v = read_varint(data, &mut i)?;
                out.push(ProtoField {
                    num,
                    wire,
                    bytes: Vec::new(),
                    varint: v,
                });
            }
            1 => {
                if i + 8 > data.len() {
                    return Err("EOF fixed64".to_string());
                }
                out.push(ProtoField {
                    num,
                    wire,
                    bytes: data[i..i + 8].to_vec(),
                    varint: 0,
                });
                i += 8;
            }
            2 => {
                let len = read_varint(data, &mut i)? as usize;
                if i + len > data.len() {
                    return Err("EOF length-delimited".to_string());
                }
                out.push(ProtoField {
                    num,
                    wire,
                    bytes: data[i..i + len].to_vec(),
                    varint: 0,
                });
                i += len;
            }
            5 => {
                if i + 4 > data.len() {
                    return Err("EOF fixed32".to_string());
                }
                out.push(ProtoField {
                    num,
                    wire,
                    bytes: data[i..i + 4].to_vec(),
                    varint: 0,
                });
                i += 4;
            }
            _ => return Err(format!("unsupported protobuf wire type {wire}")),
        }
    }
    Ok(out)
}

fn encode_proto(fields: &[ProtoField]) -> Vec<u8> {
    let mut out = Vec::new();
    for f in fields {
        write_varint(((f.num as u64) << 3) | (f.wire as u64), &mut out);
        match f.wire {
            0 => write_varint(f.varint, &mut out),
            2 => {
                write_varint(f.bytes.len() as u64, &mut out);
                out.extend_from_slice(&f.bytes);
            }
            _ => out.extend_from_slice(&f.bytes),
        }
    }
    out
}

fn encode_fields(items: &[(u32, u8, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (num, wire, bytes) in items {
        write_varint(((*num as u64) << 3) | (*wire as u64), &mut out);
        if *wire == 2 {
            write_varint(bytes.len() as u64, &mut out);
        }
        out.extend_from_slice(bytes);
    }
    out
}

fn f_varint(num: u32, varint: u64) -> ProtoField {
    ProtoField {
        num,
        wire: 0,
        bytes: Vec::new(),
        varint,
    }
}

fn f_bytes(num: u32, bytes: Vec<u8>) -> ProtoField {
    ProtoField {
        num,
        wire: 2,
        bytes,
        varint: 0,
    }
}

fn extract_response_field(resp_bytes: &[u8], target_field: u32) -> Option<Vec<u8>> {
    let fields = parse_fields(resp_bytes).ok()?;
    fields
        .into_iter()
        .find(|f| f.num == target_field && f.wire == 2)
        .map(|f| f.bytes)
}

fn patch_map_entry(entry_bytes: &[u8], updates: &HashMap<&str, &str>) -> Result<Vec<u8>, String> {
    // PluginSettings entry or protobuf map<string, PluginSettings>:
    // Inner PluginSettings: field 1 = repeated MapEntry { key=1, value=2 }
    let mut plugin_fields = parse_fields(entry_bytes)?;
    let mut seen_keys = std::collections::HashSet::new();
    for pf in &mut plugin_fields {
        if pf.num == 1 && pf.wire == 2 {
            let mut kv = parse_fields(&pf.bytes)?;
            let key = kv
                .iter()
                .find(|x| x.num == 1 && x.wire == 2)
                .map(|x| String::from_utf8_lossy(&x.bytes).to_string())
                .unwrap_or_default();
            if let Some(&new_val) = updates.get(key.as_str()) {
                seen_keys.insert(key);
                kv.retain(|x| x.num != 2);
                kv.push(f_bytes(2, new_val.as_bytes().to_vec()));
                pf.bytes = encode_proto(&kv);
            }
        }
    }
    for (&k, &v) in updates {
        if !seen_keys.contains(k) {
            let kv = vec![
                f_bytes(1, k.as_bytes().to_vec()),
                f_bytes(2, v.as_bytes().to_vec()),
            ];
            plugin_fields.push(f_bytes(1, encode_proto(&kv)));
        }
    }
    Ok(encode_proto(&plugin_fields))
}

#[allow(clippy::too_many_arguments)]
fn build_settings_set_payload(
    settings_get_resp: &[u8],
    enable_audio: bool,
    volume_pct: u64,
    hwdec: &str,
    render_node: &str,
    fps: &str,
    pause_fullscreen: bool,
    pause_lock: bool,
    pause_battery: bool,
) -> Result<Vec<u8>, String> {
    let sgr = parse_fields(settings_get_resp)?;
    let global_bytes = sgr
        .iter()
        .find(|f| f.num == 1 && f.wire == 2)
        .map(|f| f.bytes.clone())
        .unwrap_or_default();

    let mut gf = parse_fields(&global_bytes)?;
    // Update field 20 (GlobalRendererSettings: enable_audio=1, volume=2)
    let mut renderer_fields = gf
        .iter()
        .find(|f| f.num == 20 && f.wire == 2)
        .and_then(|f| parse_fields(&f.bytes).ok())
        .unwrap_or_default();
    renderer_fields.retain(|f| f.num != 1 && f.num != 2);
    renderer_fields.push(f_varint(1, u64::from(enable_audio)));
    renderer_fields.push(f_varint(2, volume_pct));
    gf.retain(|f| f.num != 20);
    gf.push(f_bytes(20, encode_proto(&renderer_fields)));

    // Update field 16 (AutoReplayPolicy: fullscreen=13, session_locked=14, on_battery=23)
    let mut auto_fields = gf
        .iter()
        .find(|f| f.num == 16 && f.wire == 2)
        .and_then(|f| parse_fields(&f.bytes).ok())
        .unwrap_or_default();
    auto_fields.retain(|f| !matches!(f.num, 13 | 14 | 23));
    auto_fields.push(f_varint(13, if pause_fullscreen { 2 } else { 0 }));
    auto_fields.push(f_varint(14, if pause_lock { 3 } else { 0 }));
    auto_fields.push(f_varint(23, if pause_battery { 2 } else { 0 }));
    gf.retain(|f| f.num != 16);
    gf.push(f_bytes(16, encode_proto(&auto_fields)));

    let mut out_fields = vec![f_bytes(1, encode_proto(&gf))];

    // Preserve all plugin entries (field 2 = map<string, PluginSettings>) and patch waywallen-video
    let vol_s = volume_pct.to_string();
    let en_s = if enable_audio { "true" } else { "false" };
    let mut video_updates = HashMap::new();
    video_updates.insert("enable_audio", en_s);
    video_updates.insert("volume", vol_s.as_str());
    video_updates.insert("hwdec", hwdec);
    video_updates.insert("render_node", render_node);
    video_updates.insert("fps", fps);
    video_updates.insert("loop_file", "inf");

    let mut found_video = false;
    for pf in sgr.into_iter().filter(|f| f.num == 2 && f.wire == 2) {
        let mut entry = parse_fields(&pf.bytes)?;
        let plugin_key = entry
            .iter()
            .find(|x| x.num == 1 && x.wire == 2)
            .map(|x| String::from_utf8_lossy(&x.bytes).to_string())
            .unwrap_or_default();
        if plugin_key == "waywallen-video" {
            found_video = true;
            let cur_ps = entry
                .iter()
                .find(|x| x.num == 2 && x.wire == 2)
                .map(|x| x.bytes.as_slice())
                .unwrap_or(&[]);
            let patched = patch_map_entry(cur_ps, &video_updates)?;
            entry.retain(|x| x.num != 2);
            entry.push(f_bytes(2, patched));
            out_fields.push(f_bytes(2, encode_proto(&entry)));
        } else {
            out_fields.push(f_bytes(2, pf.bytes));
        }
    }
    if !found_video {
        let patched = patch_map_entry(&[], &video_updates)?;
        let entry = vec![
            f_bytes(1, b"waywallen-video".to_vec()),
            f_bytes(2, patched),
        ];
        out_fields.push(f_bytes(2, encode_proto(&entry)));
    }

    Ok(encode_proto(&out_fields))
}

fn ws_rpc(port: u16, request_id: u64, payload_field: u32, payload_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("Failed connecting to Waywallen WS 127.0.0.1:{port}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(4)));

    let handshake = format!(
        "GET / HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );
    stream
        .write_all(handshake.as_bytes())
        .map_err(|e| e.to_string())?;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end;
    loop {
        let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("Waywallen WS closed during upgrade".to_string());
        }
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            head_end = pos + 4;
            break;
        }
    }
    let head = String::from_utf8_lossy(&raw[..head_end]);
    if !head.contains("101") {
        return Err(format!("Waywallen WS upgrade rejected: {head}"));
    }
    raw.drain(..head_end);

    let req = encode_proto(&[
        f_varint(1, request_id),
        f_bytes(payload_field, payload_bytes.to_vec()),
    ]);
    let mask = [0x37u8, 0x91, 0x5c, 0xa4];
    let mut frame = vec![0x82u8];
    if req.len() < 126 {
        frame.push(0x80 | (req.len() as u8));
    } else if req.len() <= u16::MAX as usize {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(req.len() as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(req.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (idx, b) in req.iter().enumerate() {
        frame.push(b ^ mask[idx % 4]);
    }
    stream.write_all(&frame).map_err(|e| e.to_string())?;

    // Read ServerFrame(s) until matching `response` (field 1) arrives, skipping async `event` (field 2)
    for _ in 0..32 {
        while raw.len() < 2 {
            let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("Waywallen WS closed before response".to_string());
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        let b1 = raw[1];
        let masked = (b1 & 0x80) != 0;
        let len_code = (b1 & 0x7f) as usize;
        let mut idx = 2;
        let payload_len = if len_code == 126 {
            while raw.len() < idx + 2 {
                let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
                if n == 0 {
                    return Err("EOF WS len16".to_string());
                }
                raw.extend_from_slice(&chunk[..n]);
            }
            let v = u16::from_be_bytes([raw[idx], raw[idx + 1]]) as usize;
            idx += 2;
            v
        } else if len_code == 127 {
            while raw.len() < idx + 8 {
                let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
                if n == 0 {
                    return Err("EOF WS len64".to_string());
                }
                raw.extend_from_slice(&chunk[..n]);
            }
            let v = u64::from_be_bytes(raw[idx..idx + 8].try_into().unwrap()) as usize;
            idx += 8;
            v
        } else {
            len_code
        };
        if masked {
            idx += 4;
        }
        while raw.len() < idx + payload_len {
            let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("EOF WS frame body".to_string());
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        let msg = raw[idx..idx + payload_len].to_vec();
        raw.drain(..idx + payload_len);

        if let Ok(sf) = parse_fields(&msg) {
            if let Some(resp) = sf.into_iter().find(|f| f.num == 1 && f.wire == 2) {
                let _ = stream.write_all(&[0x88, 0x80, 0x37, 0x91, 0x5c, 0xa4]);
                return Ok(resp.bytes);
            }
        }
    }
    let _ = stream.write_all(&[0x88, 0x80, 0x37, 0x91, 0x5c, 0xa4]);
    Err("Did not receive Response frame from Waywallen daemon".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn make_temp_paths(tag: &str) -> (PathBuf, AppPaths) {
        let base = std::env::temp_dir().join(format!("wallex_ww_test_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let paths = AppPaths {
            assets_dir: base.join("assets"),
            data_dir: base.join("data"),
            cache_dir: base.join("cache"),
            thumb_cache_dir: base.join("cache/thumbs"),
            config_dir: base.join("config"),
            default_downloads_dir: base.join("downloads"),
            db_path: base.join("data/wallex.db"),
            settings_path: base.join("config/settings.json"),
        };
        (base, paths)
    }

    #[test]
    fn test_protobuf_settings_roundtrip_updates_audio_hwdec_and_policy() {
        // Construct a synthetic SettingsGetResponse:
        // field 1: GlobalSettings (field 11 queue_mode="sequential")
        // field 2: map entry ("waywallen-video" -> {"hwdec": "auto", "volume": "100"})
        let global_in = encode_proto(&[f_bytes(11, b"sequential".to_vec())]);
        let ps_in = encode_proto(&[
            f_bytes(
                1,
                encode_proto(&[f_bytes(1, b"hwdec".to_vec()), f_bytes(2, b"auto".to_vec())]),
            ),
            f_bytes(
                1,
                encode_proto(&[f_bytes(1, b"volume".to_vec()), f_bytes(2, b"100".to_vec())]),
            ),
        ]);
        let plugin_entry = encode_proto(&[f_bytes(1, b"waywallen-video".to_vec()), f_bytes(2, ps_in)]);
        let sgr_bytes = encode_proto(&[f_bytes(1, global_in), f_bytes(2, plugin_entry)]);

        let out = build_settings_set_payload(
            &sgr_bytes,
            true,
            42,
            "vulkan",
            "/dev/dri/renderD129",
            "60",
            true,
            true,
            false,
        )
        .unwrap();
        let fields = parse_fields(&out).unwrap();

        let global_out = parse_fields(&fields.iter().find(|f| f.num == 1).unwrap().bytes).unwrap();
        let renderer_out = parse_fields(&global_out.iter().find(|f| f.num == 20).unwrap().bytes).unwrap();
        assert_eq!(renderer_out.iter().find(|f| f.num == 1).unwrap().varint, 1);
        assert_eq!(renderer_out.iter().find(|f| f.num == 2).unwrap().varint, 42);

        let auto_out = parse_fields(&global_out.iter().find(|f| f.num == 16).unwrap().bytes).unwrap();
        assert_eq!(auto_out.iter().find(|f| f.num == 13).unwrap().varint, 2); // fullscreen = pause
        assert_eq!(auto_out.iter().find(|f| f.num == 14).unwrap().varint, 3); // session_locked = stop
        assert_eq!(auto_out.iter().find(|f| f.num == 23).unwrap().varint, 0); // on_battery = none

        let plugin_out = parse_fields(&fields.iter().find(|f| f.num == 2).unwrap().bytes).unwrap();
        assert_eq!(plugin_out[0].bytes, b"waywallen-video");
        let kv_list = parse_fields(&plugin_out[1].bytes).unwrap();
        let mut map = HashMap::new();
        for f in kv_list {
            let kv = parse_fields(&f.bytes).unwrap();
            map.insert(
                String::from_utf8_lossy(&kv[0].bytes).to_string(),
                String::from_utf8_lossy(&kv[1].bytes).to_string(),
            );
        }
        assert_eq!(map.get("enable_audio").map(String::as_str), Some("true"));
        assert_eq!(map.get("volume").map(String::as_str), Some("42"));
        assert_eq!(map.get("hwdec").map(String::as_str), Some("vulkan"));
        assert_eq!(
            map.get("render_node").map(String::as_str),
            Some("/dev/dri/renderD129")
        );
        assert_eq!(map.get("fps").map(String::as_str), Some("60"));
    }

    #[test]
    fn test_hybrid_nvidia_render_node_detection() {
        let base = std::env::temp_dir().join(format!("wallex_drm_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let drm = base.join("drm");
        let dri = base.join("dri");
        std::fs::create_dir_all(drm.join("renderD128/device")).unwrap();
        std::fs::create_dir_all(drm.join("renderD129/device")).unwrap();
        std::fs::create_dir_all(&dri).unwrap();
        std::fs::write(drm.join("renderD128/device/vendor"), "0x8086\n").unwrap();
        std::fs::write(drm.join("renderD129/device/vendor"), "0x10de\n").unwrap();
        std::fs::write(dri.join("renderD128"), b"").unwrap();
        std::fs::write(dri.join("renderD129"), b"").unwrap();

        let detected = WaywallenEngine::detect_hybrid_nvidia_render_node_in(&drm, &dri);
        assert_eq!(detected, Some(dri.join("renderD129").to_string_lossy().to_string()));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_mock_waywallen_cli_detection_status_displays_and_decoder_log() {
        let (base, paths) = make_temp_paths("mock_cli");
        let bin_dir = base.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&paths.cache_dir).unwrap();

        let daemon_bin = bin_dir.join("waywallen");
        let switch_bin = bin_dir.join("waywallen-switch");
        std::fs::write(&daemon_bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::write(
            &switch_bin,
            "#!/bin/sh\n\
             if [ \"$1\" = \"--json\" ]; then shift; fi\n\
             case \"$1\" in\n\
               status) echo '{\"service\":\"waywallen\",\"state\":\"healthy\",\"paused\":false,\"muted\":true,\"stopped\":false}';;\n\
               display) echo '{\"displays\":[{\"id\":\"1\",\"name\":\"0x1521\",\"settings_key\":\"abc:eDP-1\",\"width\":1920,\"height\":1080,\"paused\":false}]}';;\n\
               wallpaper)\n\
                 if [ \"$2\" = \"list\" ]; then\n\
                   echo '{\"count\":1,\"wallpapers\":[{\"id\":\"38\",\"name\":\"10115-wallsflow-com\",\"resource\":\"/tmp/test.mp4\",\"type\":\"video\"}]}';\n\
                 else\n\
                   echo '{\"deferred\":false,\"name\":\"10115-wallsflow-com\",\"renderer_id\":\"rid-1\",\"wallpaper_id\":\"38\",\"targets\":[{\"display_id\":\"1\"}]}';\n\
                 fi;;\n\
               stop) echo '{\"stopped\":true}';;\n\
               *) echo '{\"ok\":true}';;\n\
             esac\n",
        )
        .unwrap();
        for p in [&daemon_bin, &switch_bin] {
            let mut perm = std::fs::metadata(p).unwrap().permissions();
            perm.set_mode(0o755);
            std::fs::set_permissions(p, perm).unwrap();
        }

        let eng = WaywallenEngine::new(paths.clone());
        let inst = WaywallenEngine::installation_from_daemon_bin(&daemon_bin, "mock").unwrap();
        let st = eng.query_status(&inst).unwrap();
        assert_eq!(st.service, "waywallen");
        assert_eq!(st.state, "healthy");
        assert!(st.muted);

        let displays = eng.query_displays(&inst).unwrap();
        assert_eq!(displays.len(), 1);
        assert_eq!(displays[0].width, 1920);
        assert_eq!(displays[0].height, 1080);

        let log_p = eng.daemon_log_path();
        std::fs::write(
            &log_p,
            "2026-12-11 INFO waywallen-video-renderer: decoder mode = sw\n",
        )
        .unwrap();
        assert_eq!(
            WaywallenEngine::read_latest_decoder_mode(&log_p).as_deref(),
            Some("sw")
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_gnome_extension_actor_sync_and_clone_lifecycle() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let test_script = manifest_dir.join("tests/gnome_extension_actor_sync_test.mjs");
        assert!(test_script.is_file(), "Missing GJS actor sync test script");

        let out = Command::new("gjs")
            .args(["-m", &test_script.to_string_lossy()])
            .env("WALLEX_REPO_ROOT", &manifest_dir)
            .output()
            .expect("gjs must be installed to run GNOME extension actor sync tests");
        assert!(
            out.status.success(),
            "GJS actor sync test failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
