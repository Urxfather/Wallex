use crate::services::waywallen_engine::{
    DesktopRenderReadiness, WaywallenEngine, LEGACY_EXTENSION_UUID, WAYWALLEN_EXTENSION_UUID,
};
use crate::services::DesktopWallpaperService;
use crate::storage::SqliteStorage;
use crate::utils::diagnostics::{trace_log, DiagnosticsLog};
use crate::utils::http::shared_http_agent;
use crate::utils::paths::AppPaths;
use crate::wallpaper::{
    LiveAudioMode, LiveEnginePreference, LivePlaybackQuality, LiveWallpaper, LiveWallpaperSettings,
};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MAX_CRASH_RECOVERY_ATTEMPTS: u32 = 3;
const RECOVERY_COOLDOWN: Duration = Duration::from_secs(2);
const HEALTHY_RESET_AGE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryOutcome {
    Healthy,
    NotPlaying,
    GracefulStop,
    AlreadyRecovering,
    Recovered { attempt: u32 },
    UnlockRecovered { attempt: u32 },
    RecoveryFailed { attempt: u32, error: String },
    ExhaustedRestoredStatic { last_error: String },
}

#[derive(Debug, Default)]
struct RecoveryTracker {
    active_wallpaper: Option<LiveWallpaper>,
    applied_at: Option<Instant>,
    graceful_stop: bool,
    in_flight: bool,
    was_locked: bool,
    pending_unlock_recovery: bool,
    consecutive_failures: u32,
    last_attempt_at: Option<Instant>,
}

const EXTENSION_UUID: &str = LEGACY_EXTENSION_UUID;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LiveEngineBackend {
    #[default]
    Waywallen,
    LegacyGtk,
}

impl LiveEngineBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Waywallen => "Waywallen",
            Self::LegacyGtk => "GTK4 Fallback",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LivePlaybackState {
    Stopped,
    Playing {
        wallpaper_id: String,
        title: String,
        paused_reason: Option<String>,
    },
}

#[derive(Clone)]
pub struct LivePlaybackManager {
    paths: AppPaths,
    desktop_svc: DesktopWallpaperService,
    waywallen: WaywallenEngine,
    diag: DiagnosticsLog,
    state: Arc<Mutex<LivePlaybackState>>,
    active_backend: Arc<Mutex<LiveEngineBackend>>,
    active_waywallen_id: Arc<Mutex<Option<String>>>,
    recovery: Arc<Mutex<RecoveryTracker>>,
}

impl LivePlaybackManager {
    pub fn new(paths: AppPaths, desktop_svc: DesktopWallpaperService, diag: DiagnosticsLog) -> Self {
        let waywallen = WaywallenEngine::new(paths.clone());
        let initial_backend = if waywallen.detect_installation().is_some() {
            LiveEngineBackend::Waywallen
        } else {
            LiveEngineBackend::LegacyGtk
        };
        Self {
            paths,
            desktop_svc,
            waywallen,
            diag,
            state: Arc::new(Mutex::new(LivePlaybackState::Stopped)),
            active_backend: Arc::new(Mutex::new(initial_backend)),
            active_waywallen_id: Arc::new(Mutex::new(None)),
            recovery: Arc::new(Mutex::new(RecoveryTracker::default())),
        }
    }

    pub fn waywallen(&self) -> &WaywallenEngine {
        &self.waywallen
    }

    pub fn active_backend(&self) -> LiveEngineBackend {
        self.active_backend
            .lock()
            .map(|g| *g)
            .unwrap_or(LiveEngineBackend::Waywallen)
    }

    pub fn active_waywallen_id(&self) -> Option<String> {
        self.active_waywallen_id.lock().ok().and_then(|g| g.clone())
    }

    pub fn state(&self) -> LivePlaybackState {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or(LivePlaybackState::Stopped)
    }

    pub fn pid_file(&self) -> PathBuf {
        self.paths.cache_dir.join("live_renderer.pid")
    }

    pub fn ctl_file(&self) -> PathBuf {
        self.paths.cache_dir.join("live_renderer.ctl")
    }

    pub fn audio_policy_file(&self) -> PathBuf {
        self.paths.cache_dir.join("live_audio_policy.json")
    }

    pub fn desktop_audio_state_file(&self) -> PathBuf {
        self.paths.cache_dir.join("live_desktop_audio.json")
    }

    pub fn build_audio_policy_json(
        wallpaper_id: Option<&str>,
        settings: &LiveWallpaperSettings,
        has_audio: bool,
        audio_allowed: bool,
        backend: LiveEngineBackend,
    ) -> serde_json::Value {
        let active = wallpaper_id.is_some();
        let effective_muted = settings.effective_muted(has_audio, audio_allowed);
        let allow_auto_audio = active && !effective_muted;
        let updated_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        serde_json::json!({
            "active": active,
            "wallpaperId": wallpaper_id.unwrap_or(""),
            "allowAutoAudio": allow_auto_audio,
            "hasAudio": has_audio,
            "audioAllowed": audio_allowed,
            "userMuted": settings.muted,
            "audioMode": match settings.audio_mode {
                LiveAudioMode::WithoutAudio => "without_audio",
                LiveAudioMode::WithAudio => "with_audio",
            },
            "volume": settings.effective_volume(has_audio, audio_allowed),
            "desktopOnlyAudio": true,
            "backend": match backend {
                LiveEngineBackend::Waywallen => "waywallen",
                LiveEngineBackend::LegacyGtk => "legacy_gtk",
            },
            "updatedAt": updated_at,
        })
    }

    pub fn write_audio_policy(
        &self,
        wallpaper_id: Option<&str>,
        settings: &LiveWallpaperSettings,
        has_audio: bool,
        audio_allowed: bool,
        backend: LiveEngineBackend,
    ) {
        let payload = Self::build_audio_policy_json(
            wallpaper_id,
            settings,
            has_audio,
            audio_allowed,
            backend,
        );
        let Ok(raw) = serde_json::to_string(&payload) else {
            return;
        };
        let path = self.audio_policy_file();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, raw.as_bytes()).is_ok() {
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::write(&path, raw.as_bytes());
                let _ = std::fs::remove_file(&tmp);
            }
        }
        // Inside Flatpak, mirror audio policy to host ~/.cache/wallex/ so GNOME Shell sees it.
        if crate::utils::paths::is_flatpak() {
            if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
                let host_dir = home.join(".cache/wallex");
                let _ = std::fs::create_dir_all(&host_dir);
                let host_path = host_dir.join("live_audio_policy.json");
                let host_tmp = host_dir.join("live_audio_policy.json.tmp");
                if std::fs::write(&host_tmp, raw.as_bytes()).is_ok() {
                    if std::fs::rename(&host_tmp, &host_path).is_err() {
                        let _ = std::fs::write(&host_path, raw.as_bytes());
                        let _ = std::fs::remove_file(&host_tmp);
                    }
                }
            }
        }
    }

    pub fn live_storage_dir(&self) -> PathBuf {
        self.paths.data_dir.join("live_wallpapers")
    }

    /// Ensures the fallback extension is ready only when running the legacy GTK4 renderer,
    /// while disabling Waywallen's GNOME extension so both never race over desktop backgrounds.
    pub fn ensure_gnome_extension(&self) -> Result<bool, String> {
        let _ = Command::new("gnome-extensions")
            .args(["disable", WAYWALLEN_EXTENSION_UUID])
            .output();
        let ext_src = self
            .paths
            .assets_dir
            .join("gnome-shell-extension")
            .join(EXTENSION_UUID);
        if !ext_src.is_dir() {
            return Ok(false);
        }

        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let ext_dest = home
            .join(".local/share/gnome-shell/extensions")
            .join(EXTENSION_UUID);

        let mut newly_installed = false;
        if !ext_dest.join("extension.js").is_file() {
            std::fs::create_dir_all(&ext_dest).map_err(|e| e.to_string())?;
            for name in ["metadata.json", "extension.js"] {
                let src = ext_src.join(name);
                if src.is_file() {
                    std::fs::copy(&src, ext_dest.join(name)).map_err(|e| e.to_string())?;
                }
            }
            newly_installed = true;
        }

        let _ = crate::utils::paths::host_command("gnome-extensions")
            .args(["enable", EXTENSION_UUID])
            .output();
        Ok(newly_installed)
    }

    /// Resolves a local video path, downloading remote MP4/WebM cleanly into `<data_dir>/live_wallpapers/`.
    pub fn ensure_local_video(&self, lw: &LiveWallpaper) -> Result<PathBuf, String> {
        let raw = lw.video_url.trim();
        if !raw.starts_with("http://") && !raw.starts_with("https://") {
            let p = PathBuf::from(raw);
            if p.is_file() {
                return Ok(p);
            }
            return Err(format!("Local live wallpaper file not found: {}", p.display()));
        }

        let dir = self.live_storage_dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let ext = if lw.video_format.eq_ignore_ascii_case("WEBM") {
            "webm"
        } else {
            "mp4"
        };
        let dest = dir.join(format!("{}.{ext}", lw.id));
        if dest.is_file() && std::fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
            return Ok(dest);
        }

        let tmp = dir.join(format!("{}.{ext}.part", lw.id));
        let mut resp = shared_http_agent()
            .get(raw)
            .config()
            .timeout_global(Some(Duration::from_secs(120)))
            .build()
            .call()
            .map_err(|e| format!("Failed downloading live wallpaper: {e}"))?;

        let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let mut reader = resp.body_mut().as_reader();
        let mut buf = [0u8; 65536];
        loop {
            let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
        out.flush().map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
        Ok(dest)
    }

    /// Kills any existing live wallpaper renderer (both Waywallen and legacy GTK4 fallback)
    /// so multiple audio/video processes can never run simultaneously.
    pub fn kill_existing_renderer(&self) {
        if let Ok(mut rec) = self.recovery.lock() {
            rec.graceful_stop = true;
            rec.in_flight = false;
        }
        if let Some(inst) = self.waywallen.detect_installation() {
            let _ = self.waywallen.stop_playback(Some(&inst));
        } else {
            WaywallenEngine::disable_extension();
        }
        if let Ok(mut id) = self.active_waywallen_id.lock() {
            *id = None;
        }
        self.write_audio_policy(
            None,
            &LiveWallpaperSettings::default(),
            false,
            false,
            self.active_backend(),
        );
        self.kill_legacy_renderer_only();
    }

    pub fn kill_legacy_renderer_only(&self) {
        let ctl = self.ctl_file();
        let _ = std::fs::write(&ctl, "STOP=1\n");

        let pid_path = self.pid_file();
        if let Ok(raw) = std::fs::read_to_string(&pid_path) {
            if let Ok(pid) = raw.trim().parse::<u32>() {
                let _ = Command::new("kill")
                    .args(["-TERM", &pid.to_string()])
                    .status();
            }
        }
        let _ = std::fs::remove_file(&pid_path);
    }

    pub fn write_ctl_state(
        &self,
        settings: &LiveWallpaperSettings,
        has_audio: bool,
        audio_allowed: bool,
        paused: bool,
        stop: bool,
    ) {
        let muted = settings.effective_muted(has_audio, audio_allowed);
        let vol = settings.effective_volume(has_audio, audio_allowed);
        let payload = format!(
            "MUTE={}\nVOLUME={:.3}\nPAUSE={}\nSTOP={}\n",
            if muted { 1 } else { 0 },
            vol,
            if paused { 1 } else { 0 },
            if stop { 1 } else { 0 },
        );
        let _ = std::fs::create_dir_all(&self.paths.cache_dir);
        let _ = std::fs::write(self.ctl_file(), payload);
    }

    pub fn apply_live_wallpaper(
        &self,
        lw: &LiveWallpaper,
        settings: &mut LiveWallpaperSettings,
    ) -> Result<bool, String> {
        let local_video = self.ensure_local_video(lw)?;

        // Save previous static wallpaper URI so Stop restores it cleanly
        if settings.previous_static_wallpaper_uri.is_none() {
            if let Some(prev) = self.desktop_svc.current_gnome_wallpaper_path() {
                settings.previous_static_wallpaper_uri = Some(prev.to_string_lossy().to_string());
            }
        }

        // Stop legacy GTK4 renderer before starting anything to prevent dual-engine conflicts
        self.kill_legacy_renderer_only();

        if settings.engine_preference != LiveEnginePreference::LegacyGtk {
            match self.waywallen.detect_installation() {
                Some(inst) => {
                    self.write_audio_policy(
                        Some(&lw.id),
                        settings,
                        lw.has_audio,
                        lw.audio_allowed,
                        LiveEngineBackend::Waywallen,
                    );
                    match self
                        .waywallen
                        .apply_live_wallpaper(&inst, lw, &local_video, settings)
                    {
                        Ok(outcome) => {
                            if let Ok(mut b) = self.active_backend.lock() {
                                *b = LiveEngineBackend::Waywallen;
                            }
                            if let Ok(mut wid) = self.active_waywallen_id.lock() {
                                *wid = Some(outcome.waywallen_wallpaper_id.clone());
                            }
                            settings.active_live_wallpaper_id = Some(lw.id.clone());
                            self.sync_autostart(settings);
                            if let Ok(mut st) = self.state.lock() {
                                *st = LivePlaybackState::Playing {
                                    wallpaper_id: lw.id.clone(),
                                    title: lw.title.clone(),
                                    paused_reason: None,
                                };
                            }
                            if let Ok(mut rec) = self.recovery.lock() {
                                rec.active_wallpaper = Some(lw.clone());
                                rec.applied_at = Some(Instant::now());
                                rec.graceful_stop = false;
                                rec.was_locked = false;
                                rec.pending_unlock_recovery = false;
                            }
                            let muted = settings.effective_muted(lw.has_audio, lw.audio_allowed);
                            self.diag.record(
                                "LiveWallpaper",
                                format!(
                                    "Applied '{}' via Waywallen (id={}, renderer={}, displays={}, muted={}, decoder={})",
                                    lw.title,
                                    outcome.waywallen_wallpaper_id,
                                    outcome.renderer_id,
                                    outcome.target_displays,
                                    muted,
                                    outcome.decoder_mode.as_deref().unwrap_or("pending"),
                                ),
                            );
                            return Ok(false);
                        }
                        Err(err) => {
                            self.write_audio_policy(
                                None,
                                settings,
                                false,
                                false,
                                LiveEngineBackend::Waywallen,
                            );
                            self.diag.record(
                                "LiveWallpaper",
                                format!("Waywallen engine error: {err}"),
                            );
                            // Never silently fall back to LegacyGtk (io.wallex.LiveWallpaper) when
                            // Waywallen is installed: on GNOME Wayland without the legacy extension,
                            // LegacyGtk opens a laggy fullscreen application window in Overview/top bar.
                            return Err(err);
                        }
                    }
                }
                None => {
                    let msg = "Waywallen binary is not installed; install Waywallen or use Legacy GTK4 fallback.".to_string();
                    if settings.engine_preference == LiveEnginePreference::Waywallen {
                        return Err(msg);
                    }
                    self.diag.record("LiveWallpaper", msg);
                }
            }
        }

        // Legacy GTK4 fallback renderer (with Waywallen extension disabled cleanly)
        let _ = self.waywallen.stop_playback(self.waywallen.detect_installation().as_ref());
        let ext_newly_installed = self.ensure_gnome_extension().unwrap_or(false);
        self.write_ctl_state(settings, lw.has_audio, lw.audio_allowed, false, false);
        self.write_audio_policy(
            Some(&lw.id),
            settings,
            lw.has_audio,
            lw.audio_allowed,
            LiveEngineBackend::LegacyGtk,
        );

        let exe = std::env::current_exe().map_err(|e| format!("Cannot locate wallex binary: {e}"))?;
        let muted = settings.effective_muted(lw.has_audio, lw.audio_allowed);
        let vol = settings.effective_volume(lw.has_audio, lw.audio_allowed);

        let mut cmd = Command::new(exe);
        cmd.arg("--live-renderer")
            .arg(&local_video)
            .arg("--ctl")
            .arg(self.ctl_file())
            .arg("--pid-file")
            .arg(self.pid_file())
            .arg("--volume")
            .arg(format!("{vol:.3}"))
            .arg("--quality")
            .arg(match settings.playback_quality {
                LivePlaybackQuality::PowerSaver => "power_saver",
                LivePlaybackQuality::Balanced => "balanced",
                LivePlaybackQuality::High => "high",
                LivePlaybackQuality::Auto => "auto",
            });
        if muted || settings.audio_mode == LiveAudioMode::WithoutAudio {
            cmd.arg("--muted");
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed launching live wallpaper renderer: {e}"))?;
        let _ = std::fs::write(self.pid_file(), format!("{}\n", child.id()));

        if let Ok(mut b) = self.active_backend.lock() {
            *b = LiveEngineBackend::LegacyGtk;
        }
        if let Ok(mut wid) = self.active_waywallen_id.lock() {
            *wid = None;
        }
        settings.active_live_wallpaper_id = Some(lw.id.clone());
        self.sync_autostart(settings);

        if let Ok(mut st) = self.state.lock() {
            *st = LivePlaybackState::Playing {
                wallpaper_id: lw.id.clone(),
                title: lw.title.clone(),
                paused_reason: None,
            };
        }

        self.diag.record(
            "LiveWallpaper",
            format!(
                "Applied '{}' via GTK4 Fallback ({}, muted={}, vol={:.2})",
                lw.title, lw.video_format, muted, vol
            ),
        );
        trace_log(
            "LiveWallpaper",
            format!("Started legacy renderer pid={} video={}", child.id(), local_video.display()),
        );
        Ok(ext_newly_installed)
    }

    pub fn update_live_audio(
        &self,
        settings: &LiveWallpaperSettings,
        has_audio: bool,
        audio_allowed: bool,
    ) {
        let backend = self.active_backend();
        let active_id = settings.active_live_wallpaper_id.as_deref();
        self.write_audio_policy(active_id, settings, has_audio, audio_allowed, backend);
        if backend == LiveEngineBackend::Waywallen {
            if let Some(inst) = self.waywallen.detect_installation() {
                if let Some(ww_id) = self.active_waywallen_id() {
                    let _ = self.waywallen.apply_audio_settings(
                        &inst,
                        &ww_id,
                        settings,
                        has_audio,
                        audio_allowed,
                    );
                    return;
                }
            }
        }
        self.write_ctl_state(settings, has_audio, audio_allowed, false, false);
    }

    pub fn sync_performance_policy(
        &self,
        settings: &LiveWallpaperSettings,
        has_audio: bool,
        audio_allowed: bool,
    ) {
        let backend = self.active_backend();
        self.write_audio_policy(
            settings.active_live_wallpaper_id.as_deref(),
            settings,
            has_audio,
            audio_allowed,
            backend,
        );
        if backend == LiveEngineBackend::Waywallen {
            let _ = self
                .waywallen
                .sync_settings_over_ws(settings, has_audio, audio_allowed);
        }
    }

    pub fn stop_live_wallpaper(&self, settings: &mut LiveWallpaperSettings) -> Result<(), String> {
        if let Ok(mut rec) = self.recovery.lock() {
            rec.graceful_stop = true;
            rec.in_flight = false;
            rec.was_locked = false;
            rec.pending_unlock_recovery = false;
            rec.consecutive_failures = 0;
            rec.active_wallpaper = None;
        }
        self.write_audio_policy(None, settings, false, false, self.active_backend());
        self.kill_existing_renderer();
        settings.active_live_wallpaper_id = None;
        self.sync_autostart(settings);

        if let Ok(mut st) = self.state.lock() {
            *st = LivePlaybackState::Stopped;
        }

        self.restore_previous_static_wallpaper(settings);
        self.diag.record("LiveWallpaper", "Stopped live wallpaper playback and restored static background");
        Ok(())
    }

    fn restore_previous_static_wallpaper(&self, settings: &mut LiveWallpaperSettings) {
        DesktopWallpaperService::disable_live_extensions_for_static();
        if let Some(prev_path) = settings.previous_static_wallpaper_uri.take() {
            let trimmed = prev_path.strip_prefix("file://").unwrap_or(&prev_path);
            let p = Path::new(trimmed);
            if p.is_file() {
                let _ = self.desktop_svc.apply_wallpaper(
                    p,
                    crate::wallpaper::WallpaperFitMode::Zoom,
                    true,
                );
            }
        }
    }

    /// Receives real-time session lock/unlock events (from GNOME ScreenSaver / logind DBus signals)
    /// so rapid Super+L lock->unlock transitions are reliably captured even between timer ticks.
    pub fn notify_lock_state(&self, locked: bool) {
        let Ok(mut rec) = self.recovery.lock() else {
            return;
        };
        if rec.graceful_stop || rec.active_wallpaper.is_none() {
            rec.was_locked = locked;
            if !locked {
                rec.pending_unlock_recovery = false;
            }
            return;
        }
        if locked {
            if !rec.was_locked {
                rec.was_locked = true;
                rec.pending_unlock_recovery = false;
                trace_log("LiveWallpaper", "lock_state=LOCKED while live playback active");
            }
        } else if rec.was_locked {
            rec.was_locked = false;
            rec.pending_unlock_recovery = true;
            // Clear cooldown so unlock reattachment starts immediately on first tick.
            rec.last_attempt_at = None;
            trace_log(
                "LiveWallpaper",
                "lock_state=UNLOCKED detected; scheduled desktop renderer reattachment",
            );
        }
    }

    /// Controlled health-monitoring check checking BOTH renderer process presence and actual
    /// desktop rendering readiness (GNOME extension `ACTIVE` + Waywallen display registration).
    /// Also triggers clean reattachment after GNOME lock -> unlock transitions.
    pub fn check_and_recover_if_crashed(&self, settings: &mut LiveWallpaperSettings) -> RecoveryOutcome {
        let Some(inst) = self.waywallen.detect_installation() else {
            return RecoveryOutcome::NotPlaying;
        };
        let readiness = self.waywallen.check_desktop_render_readiness(&inst);
        let screen_locked = Self::is_screen_locked();
        self.check_and_recover_with_readiness(settings, &readiness, screen_locked)
    }

    pub fn check_and_recover_with_probe(
        &self,
        settings: &mut LiveWallpaperSettings,
        renderer_alive: bool,
        daemon_stopped: bool,
        screen_locked: bool,
    ) -> RecoveryOutcome {
        let readiness = DesktopRenderReadiness {
            extension_state: if renderer_alive {
                "ACTIVE".to_string()
            } else {
                "INACTIVE".to_string()
            },
            extension_active: renderer_alive,
            daemon_healthy: !daemon_stopped,
            daemon_stopped,
            registered_displays: if renderer_alive { 1 } else { 0 },
            renderer_alive,
        };
        self.check_and_recover_with_readiness(settings, &readiness, screen_locked)
    }

    pub fn check_and_recover_with_readiness(
        &self,
        settings: &mut LiveWallpaperSettings,
        readiness: &DesktopRenderReadiness,
        screen_locked: bool,
    ) -> RecoveryOutcome {
        if self.active_backend() != LiveEngineBackend::Waywallen {
            return RecoveryOutcome::NotPlaying;
        }
        let now = Instant::now();
        let lw_to_recover = {
            let Ok(mut rec) = self.recovery.lock() else {
                return RecoveryOutcome::NotPlaying;
            };
            if rec.graceful_stop {
                return RecoveryOutcome::GracefulStop;
            }
            let Some(lw) = rec.active_wallpaper.clone() else {
                return RecoveryOutcome::NotPlaying;
            };
            if rec.in_flight {
                return RecoveryOutcome::AlreadyRecovering;
            }
            if screen_locked {
                if !rec.was_locked {
                    rec.was_locked = true;
                    trace_log(
                        "LiveWallpaper",
                        "screen_locked=true; deferring desktop readiness check until unlock",
                    );
                }
                return RecoveryOutcome::Healthy;
            }

            if rec.was_locked {
                rec.was_locked = false;
                rec.pending_unlock_recovery = true;
                rec.last_attempt_at = None;
            }

            // Respect Waywallen's intentional pauses (lock/fullscreen/battery) while preserving
            // `pending_unlock_recovery` until the daemon resumes from pause.
            if readiness.daemon_stopped {
                return RecoveryOutcome::Healthy;
            }

            let unlock_transition = rec.pending_unlock_recovery;
            let first_unlock_tick = unlock_transition && rec.last_attempt_at.is_none();
            if unlock_transition {
                trace_log(
                    "LiveWallpaper",
                    format!(
                        "Unlock transition readiness check: ext={} daemon_healthy={} displays={} renderer={}",
                        readiness.extension_state,
                        readiness.daemon_healthy,
                        readiness.registered_displays,
                        readiness.renderer_alive
                    ),
                );
            } else if readiness.is_rendering_on_desktop() {
                if let Some(t) = rec.applied_at {
                    if now.duration_since(t) >= HEALTHY_RESET_AGE {
                        rec.consecutive_failures = 0;
                    }
                }
                return RecoveryOutcome::Healthy;
            } else {
                // Wait past initial launch warmup window before declaring a crash/detach
                if let Some(t) = rec.applied_at {
                    if now.duration_since(t) < Duration::from_secs(3) {
                        return RecoveryOutcome::Healthy;
                    }
                }
            }

            if !first_unlock_tick {
                if let Some(last) = rec.last_attempt_at {
                    if now.duration_since(last) < RECOVERY_COOLDOWN {
                        return RecoveryOutcome::AlreadyRecovering;
                    }
                }
            }
            if rec.consecutive_failures >= MAX_CRASH_RECOVERY_ATTEMPTS {
                rec.graceful_stop = true;
                rec.pending_unlock_recovery = false;
                drop(rec);
                let _ = self.stop_live_wallpaper(settings);
                return RecoveryOutcome::ExhaustedRestoredStatic {
                    last_error: format!(
                        "Renderer/desktop attachment failed more than {MAX_CRASH_RECOVERY_ATTEMPTS} times; restored static wallpaper"
                    ),
                };
            }
            rec.in_flight = true;
            rec.consecutive_failures += 1;
            rec.last_attempt_at = Some(now);
            (lw, rec.consecutive_failures, unlock_transition)
        };

        let (lw, attempt, unlock_transition) = lw_to_recover;
        if unlock_transition {
            trace_log(
                "LiveWallpaper",
                format!(
                    "Unlock recovery for '{}': rebuilding Waywallen + desktop attachment (attempt {}/{})",
                    lw.id, attempt, MAX_CRASH_RECOVERY_ATTEMPTS
                ),
            );
            self.diag.record(
                "LiveWallpaper",
                format!(
                    "Session unlocked; reattaching desktop live wallpaper ({attempt}/{MAX_CRASH_RECOVERY_ATTEMPTS})"
                ),
            );
        } else {
            trace_log(
                "LiveWallpaper",
                format!(
                    "Desktop renderer detached/unhealthy for '{}' (ext={}, active={}, displays={}, renderer={}); recovery attempt {}/{}",
                    lw.id,
                    readiness.extension_state,
                    readiness.extension_active,
                    readiness.registered_displays,
                    readiness.renderer_alive,
                    attempt,
                    MAX_CRASH_RECOVERY_ATTEMPTS
                ),
            );
            self.diag.record(
                "LiveWallpaper",
                format!(
                    "Desktop live wallpaper detached; retrying playback ({attempt}/{MAX_CRASH_RECOVERY_ATTEMPTS})"
                ),
            );
        }

        // Tear down any detached renderer/overview-only extension state cleanly first so
        // GNOME Shell recreates Meta.BackgroundActor in 'user' mode with zero duplicates.
        if let Some(inst) = self.waywallen.detect_installation() {
            let _ = self.waywallen.stop_playback(Some(&inst));
        }

        let res = self.apply_live_wallpaper(&lw, settings);
        if let Ok(mut rec) = self.recovery.lock() {
            rec.in_flight = false;
            if res.is_ok() {
                rec.was_locked = false;
                rec.pending_unlock_recovery = false;
            }
        }
        match res {
            Ok(_) => {
                if unlock_transition {
                    RecoveryOutcome::UnlockRecovered { attempt }
                } else {
                    RecoveryOutcome::Recovered { attempt }
                }
            }
            Err(err) => {
                let exhausted = {
                    let Ok(mut rec) = self.recovery.lock() else {
                        return RecoveryOutcome::ExhaustedRestoredStatic { last_error: err };
                    };
                    if rec.consecutive_failures >= MAX_CRASH_RECOVERY_ATTEMPTS {
                        rec.graceful_stop = true;
                        rec.pending_unlock_recovery = false;
                        true
                    } else {
                        false
                    }
                };
                if exhausted {
                    let _ = self.stop_live_wallpaper(settings);
                    RecoveryOutcome::ExhaustedRestoredStatic { last_error: err }
                } else {
                    RecoveryOutcome::RecoveryFailed { attempt, error: err }
                }
            }
        }
    }

    fn is_test_binary() -> bool {
        if cfg!(test) || std::env::var_os("WALLEX_DISABLE_SYSTEMD_SYNC").is_some() {
            return true;
        }
        std::env::current_exe()
            .map(|p| {
                p.file_name().and_then(|n| n.to_str()) != Some("wallex")
                    || p.components().any(|c| c.as_os_str() == "deps")
            })
            .unwrap_or(true)
    }

    pub fn sync_autostart(&self, settings: &LiveWallpaperSettings) {
        if Self::is_test_binary() {
            return;
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        self.sync_autostart_in_home(&home, &exe, settings, true);
    }

    pub fn sync_autostart_in_home(
        &self,
        home: &Path,
        exe: &Path,
        settings: &LiveWallpaperSettings,
        manage_systemd: bool,
    ) {
        let desktop_file = home.join(".config/autostart/io.wallex.LiveRestore.desktop");
        if settings.restore_on_login && settings.active_live_wallpaper_id.is_some() {
            let _ = std::fs::create_dir_all(desktop_file.parent().unwrap_or(Path::new("/tmp")));
            let content = format!(
                "[Desktop Entry]\nType=Application\nName=Wallex Live Wallpaper Restore\nExec={} --restore-live\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
                exe.display()
            );
            let _ = std::fs::write(&desktop_file, content);
        } else {
            let _ = std::fs::remove_file(&desktop_file);
        }

        // Pre-GNOME-Shell sanitizer unit: guarantees Waywallen extension is DISABLED
        // before gnome-shell reads dconf enabled-extensions on login so logout/login
        // can NEVER render an unattached black desktop overlay.
        let unit_dir = home.join(".config/systemd/user");
        let unit_path = unit_dir.join("wallex-login-sanitize.service");
        if settings.active_live_wallpaper_id.is_some() || settings.restore_on_login {
            let _ = std::fs::create_dir_all(&unit_dir);
            let unit = format!(
                "[Unit]\n\
                 Description=Wallex Login Extension Sanitizer (prevents black desktop on login)\n\
                 ConditionFileIsExecutable={exe}\n\
                 Before=org.gnome.Shell@wayland.service org.gnome.Shell@x11.service gnome-session-manager.target\n\
                 DefaultDependencies=no\n\n\
                 [Service]\n\
                 Type=oneshot\n\
                 ExecStart={exe} --login-sanitize\n\n\
                 [Install]\n\
                 WantedBy=default.target\n",
                exe = exe.display()
            );
            let _ = std::fs::write(&unit_path, unit);
            if manage_systemd {
                let _ = Command::new("systemctl")
                    .args(["--user", "daemon-reload"])
                    .status();
                let _ = Command::new("systemctl")
                    .args(["--user", "enable", "wallex-login-sanitize.service"])
                    .status();
            }
        } else if unit_path.exists() {
            if manage_systemd {
                let _ = Command::new("systemctl")
                    .args(["--user", "disable", "wallex-login-sanitize.service"])
                    .status();
            }
            let _ = std::fs::remove_file(&unit_path);
            if manage_systemd {
                let _ = Command::new("systemctl")
                    .args(["--user", "daemon-reload"])
                    .status();
            }
        }
    }

    /// Runs before GNOME Shell starts (via `wallex --login-sanitize`) or at startup/restore:
    /// guarantees both live extensions are disabled so static wallpaper is always visible first,
    /// and clears stale `active_live_wallpaper_id` when `restore_on_login` is disabled.
    /// Returns `true` if `settings` was modified and should be persisted.
    pub fn sanitize_login_state(&self, settings: &mut LiveWallpaperSettings) -> bool {
        trace_log(
            "LiveWallpaper",
            format!(
                "login_sanitize start (restore_on_login={}, active_id={:?})",
                settings.restore_on_login, settings.active_live_wallpaper_id
            ),
        );
        if let Ok(mut rec) = self.recovery.lock() {
            rec.graceful_stop = true;
            rec.in_flight = false;
            rec.was_locked = false;
            rec.pending_unlock_recovery = false;
            rec.active_wallpaper = None;
        }
        self.write_audio_policy(None, settings, false, false, self.active_backend());
        self.kill_existing_renderer();
        if let Ok(mut st) = self.state.lock() {
            *st = LivePlaybackState::Stopped;
        }
        let mut modified = false;
        if !settings.restore_on_login && settings.active_live_wallpaper_id.is_some() {
            settings.active_live_wallpaper_id = None;
            modified = true;
        }
        self.sync_autostart(settings);
        self.restore_previous_static_wallpaper(settings);
        trace_log(
            "LiveWallpaper",
            format!(
                "login_sanitize complete (ext_state={}, settings_modified={modified})",
                WaywallenEngine::gnome_extension_state(WAYWALLEN_EXTENSION_UUID)
            ),
        );
        modified
    }

    /// Safe 7-step startup state machine executed on login (`--restore-live`):
    /// 1. Ensure extension starts disabled (static baseline).
    /// 2. If `restore_on_login` is false, keep static mode and return `Ok(false)`.
    /// 3. Wait until GNOME graphical session is ready.
    /// 4. Start Waywallen daemon + initialize renderer.
    /// 5. Verify actual desktop rendering / display registration.
    /// 6. Only then consider live wallpaper restored (`Ok(true)`).
    /// 7. On any failure, stop incomplete live session, disable extension, clear stale ID,
    ///    and restore previous static wallpaper so the desktop is never black.
    pub fn execute_restore_on_login(
        &self,
        storage: &SqliteStorage,
        settings: &mut LiveWallpaperSettings,
    ) -> Result<bool, String> {
        self.execute_restore_on_login_with(
            settings,
            || WaywallenEngine::wait_for_gnome_session_ready(Duration::from_secs(20)),
            |id| {
                let list = storage.list_live_wallpapers(false).map_err(|e| e.to_string())?;
                list.into_iter()
                    .find(|x| x.id == id)
                    .ok_or_else(|| format!("Saved live wallpaper '{id}' no longer exists"))
            },
            |lw, s| {
                self.apply_live_wallpaper(lw, s)?;
                if self.active_backend() == LiveEngineBackend::Waywallen {
                    if let Some(inst) = self.waywallen.detect_installation() {
                        let r = self.waywallen.check_desktop_render_readiness(&inst);
                        if !r.is_rendering_on_desktop() {
                            return Err(format!(
                                "Desktop rendering not verified after login restore (ext={}, displays={}, renderer={})",
                                r.extension_state, r.registered_displays, r.renderer_alive
                            ));
                        }
                    }
                }
                Ok(())
            },
        )
    }

    pub fn execute_restore_on_login_with<FReady, FLookup, FApply>(
        &self,
        settings: &mut LiveWallpaperSettings,
        wait_session_ready: FReady,
        lookup_wallpaper: FLookup,
        apply_and_verify: FApply,
    ) -> Result<bool, String>
    where
        FReady: FnOnce() -> Result<(), String>,
        FLookup: FnOnce(&str) -> Result<LiveWallpaper, String>,
        FApply: FnOnce(&LiveWallpaper, &mut LiveWallpaperSettings) -> Result<(), String>,
    {
        // Step 1: guarantee clean static extension state first
        WaywallenEngine::disable_extension();
        DesktopWallpaperService::disable_live_extensions_for_static();

        // Step 2: only restore when explicitly enabled + active ID recorded
        if !settings.restore_on_login {
            if settings.active_live_wallpaper_id.is_some() {
                settings.active_live_wallpaper_id = None;
                self.sync_autostart(settings);
            }
            self.restore_previous_static_wallpaper(settings);
            trace_log(
                "LiveWallpaper",
                "login_restore skipped: restore_on_login=false (static baseline preserved)",
            );
            return Ok(false);
        }
        let Some(active_id) = settings.active_live_wallpaper_id.clone() else {
            self.restore_previous_static_wallpaper(settings);
            trace_log(
                "LiveWallpaper",
                "login_restore skipped: no active_live_wallpaper_id",
            );
            return Ok(false);
        };

        // Step 3: wait until GNOME graphical session is ready
        if let Err(err) = wait_session_ready() {
            trace_log(
                "LiveWallpaper",
                format!("login_restore rollback (session not ready): {err}"),
            );
            let _ = self.stop_live_wallpaper(settings);
            return Err(err);
        }

        // Lookup persisted live wallpaper entry
        let lw = match lookup_wallpaper(&active_id) {
            Ok(w) => w,
            Err(err) => {
                trace_log(
                    "LiveWallpaper",
                    format!("login_restore rollback (lookup failed): {err}"),
                );
                let _ = self.stop_live_wallpaper(settings);
                return Err(err);
            }
        };

        // Steps 4 & 5: start daemon + renderer + verify desktop rendering
        if let Err(err) = apply_and_verify(&lw, settings) {
            trace_log(
                "LiveWallpaper",
                format!("login_restore rollback (apply/verify failed): {err}"),
            );
            let _ = self.stop_live_wallpaper(settings);
            return Err(err);
        }

        trace_log(
            "LiveWallpaper",
            format!("login_restore verified successfully for '{}'", lw.id),
        );
        self.diag.record(
            "LiveWallpaper",
            format!("Restored live wallpaper '{}' after login verification", lw.title),
        );
        Ok(true)
    }

    /// Reconciles desktop extension/renderer state when the Wallex UI opens:
    /// - If Waywallen extension is active without a verified desktop live renderer -> disables it
    ///   and restores static wallpaper so the desktop cannot remain black.
    /// - If a verified login-restored live wallpaper IS already rendering on the desktop ->
    ///   adopts it into `self.recovery` so crash/unlock recovery monitors it seamlessly.
    /// Returns `(settings_modified, optional_user_notice)`.
    pub fn reconcile_startup_state(
        &self,
        storage: &SqliteStorage,
        settings: &mut LiveWallpaperSettings,
    ) -> (bool, Option<String>) {
        let Some(inst) = self.waywallen.detect_installation() else {
            return (false, None);
        };
        let readiness = self.waywallen.check_desktop_render_readiness(&inst);
        trace_log(
            "LiveWallpaper",
            format!(
                "startup_reconcile: active_id={:?} restore_on_login={} ext={} daemon_healthy={} displays={} renderer={}",
                settings.active_live_wallpaper_id,
                settings.restore_on_login,
                readiness.extension_state,
                readiness.daemon_healthy,
                readiness.registered_displays,
                readiness.renderer_alive
            ),
        );

        match settings.active_live_wallpaper_id.clone() {
            None => {
                if readiness.extension_active
                    || readiness.extension_state.eq_ignore_ascii_case("INITIALIZED")
                {
                    let _ = self.waywallen.stop_playback(Some(&inst));
                    self.restore_previous_static_wallpaper(settings);
                    return (
                        false,
                        Some("Disabled leftover live extension to keep desktop static wallpaper visible.".to_string()),
                    );
                }
                (false, None)
            }
            Some(active_id) => {
                if readiness.is_rendering_on_desktop() {
                    if let Ok(list) = storage.list_live_wallpapers(false) {
                        if let Some(lw) = list.into_iter().find(|x| x.id == active_id) {
                            if let Ok(mut b) = self.active_backend.lock() {
                                *b = LiveEngineBackend::Waywallen;
                            }
                            if let Ok(mut st) = self.state.lock() {
                                *st = LivePlaybackState::Playing {
                                    wallpaper_id: lw.id.clone(),
                                    title: lw.title.clone(),
                                    paused_reason: None,
                                };
                            }
                            if let Ok(mut rec) = self.recovery.lock() {
                                rec.active_wallpaper = Some(lw);
                                rec.applied_at = Some(Instant::now());
                                rec.graceful_stop = false;
                            }
                            return (false, None);
                        }
                    }
                }
                // Live state was persisted (e.g. from crash/logout) without a live desktop renderer.
                let _ = self.stop_live_wallpaper(settings);
                (
                    true,
                    Some("Cleared inactive live wallpaper session and restored static wallpaper.".to_string()),
                )
            }
        }
    }

    /// Checks whether the laptop is currently discharging on battery power.
    pub fn is_on_battery() -> bool {
        let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else {
            return false;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("BAT") {
                if let Ok(status) = std::fs::read_to_string(entry.path().join("status")) {
                    if status.trim().eq_ignore_ascii_case("Discharging") {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Checks GNOME Shell fullscreen flag written by the Wallex GNOME extension.
    pub fn is_gnome_fullscreen(&self) -> bool {
        let p = self.paths.cache_dir.join("gnome_fullscreen_state");
        std::fs::read_to_string(p)
            .map(|s| s.trim() == "1")
            .unwrap_or(false)
    }

    /// Checks GNOME ScreenSaver lock state via `gdbus`.
    pub fn is_screen_locked() -> bool {
        let Ok(out) = Command::new("gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.gnome.ScreenSaver",
                "--object-path",
                "/org/gnome/ScreenSaver",
                "--method",
                "org.gnome.ScreenSaver.GetActive",
            ])
            .output()
        else {
            return false;
        };
        String::from_utf8_lossy(&out.stdout).contains("true")
    }

    pub fn evaluate_auto_pause(&self, settings: &LiveWallpaperSettings) -> Option<&'static str> {
        if settings.pause_on_lock && Self::is_screen_locked() {
            return Some("Paused (Screen Locked)");
        }
        if settings.pause_on_fullscreen && self.is_gnome_fullscreen() {
            return Some("Paused (Fullscreen App)");
        }
        if settings.pause_on_battery && Self::is_on_battery() {
            return Some("Paused (On Battery)");
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_audio_mode_silent_default_and_effective_volume() {
        let s = LiveWallpaperSettings::default();
        assert_eq!(s.audio_mode, LiveAudioMode::WithoutAudio);
        assert!(s.effective_muted(true, true));
        assert_eq!(s.effective_volume(true, true), 0.0);

        let mut with_audio = s.clone();
        with_audio.audio_mode = LiveAudioMode::WithAudio;
        with_audio.muted = false;
        with_audio.volume = 0.6;
        assert!(!with_audio.effective_muted(true, true));
        assert!((with_audio.effective_volume(true, true) - 0.6).abs() < 1e-6);

        // Video without audio track or admin audio disabled must stay muted
        assert!(with_audio.effective_muted(false, true));
        assert!(with_audio.effective_muted(true, false));
    }

    #[test]
    fn test_ctl_file_update_without_restart() {
        let base = std::env::temp_dir().join(format!("wallex_live_ctl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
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
        let diag = DiagnosticsLog::new();
        let mgr = LivePlaybackManager::new(paths, DesktopWallpaperService::new(diag.clone()), diag);

        let mut s = LiveWallpaperSettings::default();
        mgr.write_ctl_state(&s, true, true, false, false);
        let text1 = std::fs::read_to_string(mgr.ctl_file()).unwrap();
        assert!(text1.contains("MUTE=1"));
        assert!(text1.contains("VOLUME=0.000"));

        s.audio_mode = LiveAudioMode::WithAudio;
        s.muted = false;
        s.volume = 0.85;
        mgr.write_ctl_state(&s, true, true, false, false);
        let text2 = std::fs::read_to_string(mgr.ctl_file()).unwrap();
        assert!(text2.contains("MUTE=0"));
        assert!(text2.contains("VOLUME=0.850"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_engine_and_hwdec_preferences_roundtrip() {
        use crate::wallpaper::{LiveEnginePreference, WaywallenHwdec};

        let def = LiveWallpaperSettings::default();
        assert_eq!(def.engine_preference, LiveEnginePreference::Auto);
        assert_eq!(def.hwdec_mode, WaywallenHwdec::Auto);
        assert_eq!(def.hwdec_mode.as_str(), "auto");

        // Legacy JSON without new fields must deserialize cleanly via #[serde(default)]
        let legacy_json = r#"{"audio_mode":"WithAudio","volume":0.5,"muted":false}"#;
        let parsed: LiveWallpaperSettings = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.engine_preference, LiveEnginePreference::Auto);
        assert_eq!(parsed.hwdec_mode, WaywallenHwdec::Auto);
        assert_eq!(parsed.audio_mode, LiveAudioMode::WithAudio);
    }

    #[test]
    fn test_kill_legacy_renderer_writes_stop_and_cleans_pid() {
        let base = std::env::temp_dir().join(format!("wallex_live_kill_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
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
        std::fs::create_dir_all(&paths.cache_dir).unwrap();
        let diag = DiagnosticsLog::new();
        let mgr = LivePlaybackManager::new(paths, DesktopWallpaperService::new(diag.clone()), diag);

        std::fs::write(mgr.pid_file(), "99999999\n").unwrap();
        mgr.kill_legacy_renderer_only();
        assert!(!mgr.pid_file().exists());
        assert_eq!(std::fs::read_to_string(mgr.ctl_file()).unwrap(), "STOP=1\n");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_crash_recovery_guards_against_graceful_stop_duplicates_lock_and_loops() {
        let base = std::env::temp_dir().join(format!("wallex_rec_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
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
        std::fs::create_dir_all(&paths.cache_dir).unwrap();
        let diag = DiagnosticsLog::new();
        let mgr = LivePlaybackManager::new(paths, DesktopWallpaperService::new(diag.clone()), diag);

        let lw = LiveWallpaper {
            id: "rec-test".to_string(),
            title: "Recovery Test".to_string(),
            description: String::new(),
            video_url: "/tmp/nonexistent.mp4".to_string(),
            thumbnail_url: String::new(),
            category_slug: "abstract".to_string(),
            duration_secs: 5.0,
            width: 1920,
            height: 1080,
            file_size_bytes: 1000,
            video_format: "MP4".to_string(),
            has_audio: false,
            audio_allowed: true,
            published: true,
            is_favorite: false,
            last_used_at: None,
            created_at: "2026-12-11T00:00:00Z".to_string(),
            is_test_entry: true,
            is_viewed: false,
        };
        let mut settings = LiveWallpaperSettings {
            active_live_wallpaper_id: Some("rec-test".to_string()),
            ..Default::default()
        };

        // Ensure Waywallen backend selected for unit probe
        *mgr.active_backend.lock().unwrap() = LiveEngineBackend::Waywallen;

        // 1. Not playing initially
        assert_eq!(
            mgr.check_and_recover_with_probe(&mut settings, false, false, false),
            RecoveryOutcome::NotPlaying
        );

        // 2. Seed active tracking past 3s warmup
        {
            let mut rec = mgr.recovery.lock().unwrap();
            rec.active_wallpaper = Some(lw.clone());
            rec.applied_at = Some(Instant::now() - Duration::from_secs(10));
            rec.graceful_stop = false;
        }

        // 3. Screen lock or intentional daemon stop must NOT trigger recovery
        assert_eq!(
            mgr.check_and_recover_with_probe(&mut settings, false, false, true),
            RecoveryOutcome::Healthy
        );
        assert_eq!(
            mgr.check_and_recover_with_probe(&mut settings, false, true, false),
            RecoveryOutcome::Healthy
        );

        // 4. Duplicate attempt while in_flight is blocked
        {
            mgr.recovery.lock().unwrap().in_flight = true;
        }
        assert_eq!(
            mgr.check_and_recover_with_probe(&mut settings, false, false, false),
            RecoveryOutcome::AlreadyRecovering
        );
        {
            mgr.recovery.lock().unwrap().in_flight = false;
        }

        // 5. Reaching MAX_CRASH_RECOVERY_ATTEMPTS restores static and stops infinite retries
        {
            mgr.recovery.lock().unwrap().consecutive_failures = MAX_CRASH_RECOVERY_ATTEMPTS;
        }
        let exhausted = mgr.check_and_recover_with_probe(&mut settings, false, false, false);
        assert!(matches!(
            exhausted,
            RecoveryOutcome::ExhaustedRestoredStatic { .. }
        ));
        assert!(settings.active_live_wallpaper_id.is_none());
        assert_eq!(
            mgr.check_and_recover_with_probe(&mut settings, false, false, false),
            RecoveryOutcome::GracefulStop
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[ignore = "Requires live Fedora GNOME Wayland session with Waywallen + org.waywallen.gnome"]
    fn test_real_desktop_waywallen_apply_audio_and_stop() {
        let paths = AppPaths::resolve();
        let diag = DiagnosticsLog::new();
        let desktop_svc = DesktopWallpaperService::new(diag.clone());
        let mgr = LivePlaybackManager::new(paths.clone(), desktop_svc, diag);
        assert!(
            mgr.waywallen().detect_installation().is_some(),
            "Waywallen must be installed"
        );

        let sample = PathBuf::from("/home/uxf01/Downloads/10115-wallsflow-com.mp4");
        assert!(sample.is_file(), "Test MP4 missing");

        let lw = LiveWallpaper {
            id: "e2e-test-10115".to_string(),
            title: "Wallsflow Motion E2E".to_string(),
            description: "E2E test".to_string(),
            video_url: sample.to_string_lossy().to_string(),
            thumbnail_url: String::new(),
            category_slug: "abstract".to_string(),
            duration_secs: 10.08,
            width: 1920,
            height: 1080,
            file_size_bytes: 2_745_381,
            video_format: "MP4".to_string(),
            has_audio: false,
            audio_allowed: true,
            published: true,
            is_favorite: false,
            last_used_at: None,
            created_at: "2026-12-11T00:00:00Z".to_string(),
            is_test_entry: true,
            is_viewed: false,
        };

        let mut settings = LiveWallpaperSettings::default();
        let ext_new = mgr.apply_live_wallpaper(&lw, &mut settings).unwrap();
        assert!(!ext_new);
        assert_eq!(mgr.active_backend(), LiveEngineBackend::Waywallen);
        assert!(mgr.active_waywallen_id().is_some());

        std::thread::sleep(Duration::from_secs(2));
        let tele = mgr.waywallen().probe_telemetry();
        println!("Live telemetry: {tele:?}");
        assert!(tele.daemon_running);
        assert!(!tele.displays.is_empty());

        mgr.update_live_audio(&settings, lw.has_audio, lw.audio_allowed);
        mgr.stop_live_wallpaper(&mut settings).unwrap();
        assert!(settings.active_live_wallpaper_id.is_none());
        assert_eq!(mgr.state(), LivePlaybackState::Stopped);
    }

    fn make_test_paths_and_lw(tag: &str) -> (PathBuf, AppPaths, LiveWallpaper) {
        let base = std::env::temp_dir().join(format!("wallex_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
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
        std::fs::create_dir_all(&paths.cache_dir).unwrap();
        let lw = LiveWallpaper {
            id: format!("lw-{tag}"),
            title: "Lifecycle Test".to_string(),
            description: String::new(),
            video_url: "/tmp/nonexistent.mp4".to_string(),
            thumbnail_url: String::new(),
            category_slug: "abstract".to_string(),
            duration_secs: 5.0,
            width: 1920,
            height: 1080,
            file_size_bytes: 1000,
            video_format: "MP4".to_string(),
            has_audio: false,
            audio_allowed: true,
            published: true,
            is_favorite: false,
            last_used_at: None,
            created_at: "2026-12-11T00:00:00Z".to_string(),
            is_test_entry: true,
            is_viewed: false,
        };
        (base, paths, lw)
    }

    #[test]
    fn test_detached_renderer_and_unlock_transition_trigger_recovery_and_bound_retries() {
        let (base, paths, lw) = make_test_paths_and_lw("bug1_unlock_detach");
        let diag = DiagnosticsLog::new();
        let mgr = LivePlaybackManager::new(paths, DesktopWallpaperService::new(diag.clone()), diag);
        *mgr.active_backend.lock().unwrap() = LiveEngineBackend::Waywallen;

        let mut settings = LiveWallpaperSettings {
            active_live_wallpaper_id: Some(lw.id.clone()),
            ..Default::default()
        };

        {
            let mut rec = mgr.recovery.lock().unwrap();
            rec.active_wallpaper = Some(lw.clone());
            rec.applied_at = Some(Instant::now() - Duration::from_secs(10));
            rec.graceful_stop = false;
        }

        // Case A (Bug 1 symptom): renderer_alive=true (panel preview works), daemon healthy,
        // BUT registered_displays == 0 (detached from actual desktop) -> NOT Healthy!
        let detached = DesktopRenderReadiness {
            extension_state: "ACTIVE".to_string(),
            extension_active: true,
            daemon_healthy: true,
            daemon_stopped: false,
            registered_displays: 0,
            renderer_alive: true,
        };
        assert!(!detached.is_rendering_on_desktop());
        let r1 = mgr.check_and_recover_with_readiness(&mut settings, &detached, false);
        assert!(
            matches!(r1, RecoveryOutcome::RecoveryFailed { attempt: 1, .. }),
            "detached desktop must trigger recovery attempt, got {r1:?}"
        );

        // Case B: fast lock -> unlock D-Bus notification schedules immediate unlock recovery
        // even if cooldown hasn't elapsed, and exhausts cleanly back to static after MAX attempts.
        {
            let mut rec = mgr.recovery.lock().unwrap();
            rec.consecutive_failures = 0;
        }
        mgr.notify_lock_state(true);
        let locked_res = mgr.check_and_recover_with_readiness(&mut settings, &detached, true);
        assert_eq!(locked_res, RecoveryOutcome::Healthy);

        mgr.notify_lock_state(false);
        assert!(mgr.recovery.lock().unwrap().pending_unlock_recovery);

        let attached_or_overview_only = DesktopRenderReadiness {
            extension_state: "ACTIVE".to_string(),
            extension_active: true,
            daemon_healthy: true,
            daemon_stopped: false,
            registered_displays: 1,
            renderer_alive: true,
        };
        // Even if readiness claims attached right after unlock, unlock recovery must run to reattach desktop actor cleanly
        let r_unlock = mgr.check_and_recover_with_readiness(
            &mut settings,
            &attached_or_overview_only,
            false,
        );
        assert!(
            matches!(r_unlock, RecoveryOutcome::RecoveryFailed { attempt: 1, .. }),
            "unlock transition must force clean reattach attempt 1, got {r_unlock:?}"
        );

        // Reaching MAX_CRASH_RECOVERY_ATTEMPTS restores static and clears active_live_wallpaper_id
        {
            let mut rec = mgr.recovery.lock().unwrap();
            rec.consecutive_failures = MAX_CRASH_RECOVERY_ATTEMPTS;
            rec.last_attempt_at = None;
        }
        let exhausted = mgr.check_and_recover_with_readiness(&mut settings, &detached, false);
        assert!(matches!(
            exhausted,
            RecoveryOutcome::ExhaustedRestoredStatic { .. }
        ));
        assert!(settings.active_live_wallpaper_id.is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_login_state_machine_stays_static_unless_verified_and_rolls_back_on_failure() {
        let (base, paths, lw) = make_test_paths_and_lw("bug2_login_sm");
        let diag = DiagnosticsLog::new();
        let mgr = LivePlaybackManager::new(paths, DesktopWallpaperService::new(diag.clone()), diag);

        // 1. Stale active_live_wallpaper_id with restore_on_login=false -> stay static & clear ID
        let mut settings_off = LiveWallpaperSettings {
            restore_on_login: false,
            active_live_wallpaper_id: Some(lw.id.clone()),
            ..Default::default()
        };
        let res_off = mgr
            .execute_restore_on_login_with(
                &mut settings_off,
                || panic!("session wait must not run when restore_on_login=false"),
                |_| panic!("lookup must not run when restore_on_login=false"),
                |_, _| panic!("apply must not run when restore_on_login=false"),
            )
            .unwrap();
        assert!(!res_off);
        assert!(settings_off.active_live_wallpaper_id.is_none());

        // 2. restore_on_login=true, session readiness times out -> rollback + static restored
        let mut settings_timeout = LiveWallpaperSettings {
            restore_on_login: true,
            active_live_wallpaper_id: Some(lw.id.clone()),
            ..Default::default()
        };
        let err_timeout = mgr
            .execute_restore_on_login_with(
                &mut settings_timeout,
                || Err("GNOME graphical session timed out".to_string()),
                |_| panic!("lookup must not run when session failed"),
                |_, _| panic!("apply must not run when session failed"),
            )
            .unwrap_err();
        assert!(err_timeout.contains("timed out"));
        assert!(settings_timeout.active_live_wallpaper_id.is_none());
        assert_eq!(mgr.state(), LivePlaybackState::Stopped);

        // 3. restore_on_login=true, session ready, apply/desktop verification fails -> rollback
        let mut settings_verify_fail = LiveWallpaperSettings {
            restore_on_login: true,
            active_live_wallpaper_id: Some(lw.id.clone()),
            ..Default::default()
        };
        let lw_clone = lw.clone();
        let err_verify = mgr
            .execute_restore_on_login_with(
                &mut settings_verify_fail,
                || Ok(()),
                move |_| Ok(lw_clone),
                |_, _| Err("Desktop rendering not verified".to_string()),
            )
            .unwrap_err();
        assert!(err_verify.contains("not verified"));
        assert!(settings_verify_fail.active_live_wallpaper_id.is_none());

        // 4. restore_on_login=true, session ready + apply/desktop verified -> succeeds
        let mut settings_ok = LiveWallpaperSettings {
            restore_on_login: true,
            active_live_wallpaper_id: Some(lw.id.clone()),
            ..Default::default()
        };
        let lw_clone2 = lw.clone();
        let res_ok = mgr
            .execute_restore_on_login_with(
                &mut settings_ok,
                || Ok(()),
                move |_| Ok(lw_clone2),
                |w, s| {
                    s.active_live_wallpaper_id = Some(w.id.clone());
                    Ok(())
                },
            )
            .unwrap();
        assert!(res_ok);
        assert_eq!(settings_ok.active_live_wallpaper_id.as_deref(), Some(lw.id.as_str()));

        // 5. Autostart + pre-Shell login sanitize unit generation inside temp home
        let fake_exe = PathBuf::from("/usr/bin/wallex");
        mgr.sync_autostart_in_home(&base, &fake_exe, &settings_ok, false);
        let autostart = base.join(".config/autostart/io.wallex.LiveRestore.desktop");
        let unit = base.join(".config/systemd/user/wallex-login-sanitize.service");
        assert!(autostart.is_file());
        assert!(unit.is_file());
        let unit_text = std::fs::read_to_string(&unit).unwrap();
        assert!(unit_text.contains("Before=org.gnome.Shell@wayland.service"));
        assert!(unit_text.contains("--login-sanitize"));

        mgr.sync_autostart_in_home(&base, &fake_exe, &LiveWallpaperSettings::default(), false);
        assert!(!autostart.exists());
        assert!(!unit.exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_audio_policy_file_respects_user_and_admin_settings() {
        let (base, paths, lw) = make_test_paths_and_lw("audio_policy");
        let diag = DiagnosticsLog::new();
        let mgr = LivePlaybackManager::new(paths, DesktopWallpaperService::new(diag.clone()), diag);

        // 1. Default WithoutAudio -> never allows auto desktop audio
        let s_silent = LiveWallpaperSettings::default();
        mgr.write_audio_policy(Some(&lw.id), &s_silent, true, true, LiveEngineBackend::Waywallen);
        let p_silent: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(mgr.audio_policy_file()).unwrap(),
        )
        .unwrap();
        assert_eq!(p_silent["active"], true);
        assert_eq!(p_silent["allowAutoAudio"], false);
        assert_eq!(p_silent["desktopOnlyAudio"], true);

        // 2. WithAudio + unmuted + track exists + admin allows -> auto desktop audio allowed
        let s_with = LiveWallpaperSettings {
            audio_mode: LiveAudioMode::WithAudio,
            muted: false,
            volume: 0.8,
            ..Default::default()
        };
        mgr.write_audio_policy(Some(&lw.id), &s_with, true, true, LiveEngineBackend::Waywallen);
        let p_with: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(mgr.audio_policy_file()).unwrap(),
        )
        .unwrap();
        assert_eq!(p_with["allowAutoAudio"], true);
        assert_eq!(p_with["userMuted"], false);

        // 3. Per-wallpaper admin audio_allowed=false or manual muted=true must block auto audio
        mgr.write_audio_policy(Some(&lw.id), &s_with, true, false, LiveEngineBackend::Waywallen);
        let p_disallowed: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(mgr.audio_policy_file()).unwrap(),
        )
        .unwrap();
        assert_eq!(p_disallowed["allowAutoAudio"], false);

        // 4. Stop clears active state
        mgr.write_audio_policy(None, &s_with, false, false, LiveEngineBackend::Waywallen);
        let p_stopped: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(mgr.audio_policy_file()).unwrap(),
        )
        .unwrap();
        assert_eq!(p_stopped["active"], false);
        assert_eq!(p_stopped["allowAutoAudio"], false);

        let _ = std::fs::remove_dir_all(&base);
    }
}
