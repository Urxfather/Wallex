use crate::services::DesktopWallpaperService;
use crate::utils::diagnostics::{trace_log, DiagnosticsLog};
use crate::utils::http::shared_http_agent;
use crate::utils::paths::AppPaths;
use crate::wallpaper::{LiveAudioMode, LivePlaybackQuality, LiveWallpaper, LiveWallpaperSettings};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const EXTENSION_UUID: &str = "wallex-live-wallpaper@wallex.io";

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
    diag: DiagnosticsLog,
    state: Arc<Mutex<LivePlaybackState>>,
}

impl LivePlaybackManager {
    pub fn new(paths: AppPaths, desktop_svc: DesktopWallpaperService, diag: DiagnosticsLog) -> Self {
        Self {
            paths,
            desktop_svc,
            diag,
            state: Arc::new(Mutex::new(LivePlaybackState::Stopped)),
        }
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

    pub fn live_storage_dir(&self) -> PathBuf {
        self.paths.data_dir.join("live_wallpapers")
    }

    /// Installs and enables the GNOME Wayland background helper extension if needed.
    /// Returns `Ok(true)` if newly installed/enabled (may require GNOME Shell session reload if not active yet).
    pub fn ensure_gnome_extension(&self) -> Result<bool, String> {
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

        let _ = Command::new("gnome-extensions")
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

    /// Kills any existing live wallpaper renderer process so multiple audio/video processes never run.
    pub fn kill_existing_renderer(&self) {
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
        let ext_newly_installed = self.ensure_gnome_extension().unwrap_or(false);

        // Save previous static wallpaper URI so Stop restores it cleanly
        if settings.previous_static_wallpaper_uri.is_none() {
            if let Some(prev) = self.desktop_svc.current_gnome_wallpaper_path() {
                settings.previous_static_wallpaper_uri = Some(prev.to_string_lossy().to_string());
            }
        }

        self.kill_existing_renderer();
        self.write_ctl_state(settings, lw.has_audio, lw.audio_allowed, false, false);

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
                "Applied '{}' ({}, muted={}, vol={:.2})",
                lw.title, lw.video_format, muted, vol
            ),
        );
        trace_log(
            "LiveWallpaper",
            format!("Started renderer pid={} video={}", child.id(), local_video.display()),
        );
        Ok(ext_newly_installed)
    }

    pub fn update_live_audio(
        &self,
        settings: &LiveWallpaperSettings,
        has_audio: bool,
        audio_allowed: bool,
    ) {
        self.write_ctl_state(settings, has_audio, audio_allowed, false, false);
    }

    pub fn stop_live_wallpaper(&self, settings: &mut LiveWallpaperSettings) -> Result<(), String> {
        self.kill_existing_renderer();
        settings.active_live_wallpaper_id = None;
        self.sync_autostart(settings);

        if let Ok(mut st) = self.state.lock() {
            *st = LivePlaybackState::Stopped;
        }

        if let Some(prev_path) = settings.previous_static_wallpaper_uri.take() {
            let p = Path::new(&prev_path);
            if p.is_file() {
                let _ = self.desktop_svc.apply_wallpaper(
                    p,
                    crate::wallpaper::WallpaperFitMode::Zoom,
                    true,
                );
            }
        }
        self.diag.record("LiveWallpaper", "Stopped live wallpaper playback and restored static background");
        Ok(())
    }

    pub fn sync_autostart(&self, settings: &LiveWallpaperSettings) {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let desktop_file = home.join(".config/autostart/io.wallex.LiveRestore.desktop");
        if settings.restore_on_login && settings.active_live_wallpaper_id.is_some() {
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::fs::create_dir_all(desktop_file.parent().unwrap_or(Path::new("/tmp")));
                let content = format!(
                    "[Desktop Entry]\nType=Application\nName=Wallex Live Wallpaper Restore\nExec={} --restore-live\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
                    exe.display()
                );
                let _ = std::fs::write(&desktop_file, content);
            }
        } else {
            let _ = std::fs::remove_file(&desktop_file);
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
}
