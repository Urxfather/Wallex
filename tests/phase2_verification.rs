use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};
use wallex::services::{
    DesktopWallpaperService, LiveEngineBackend, LivePlaybackManager, LivePlaybackState,
    RecoveryOutcome, WaywallenEngine, WAYWALLEN_EXTENSION_UUID,
};
use wallex::utils::diagnostics::DiagnosticsLog;
use wallex::utils::paths::AppPaths;
use wallex::wallpaper::{LiveAudioMode, LiveWallpaper, LiveWallpaperSettings, WallpaperFitMode};

fn scratch_dir() -> PathBuf {
    PathBuf::from(
        "/home/uxf01/.gemini/antigravity/brain/cbde2790-01dd-4831-a622-f9f2d1a2747a/scratch/phase2",
    )
}

fn isolated_paths(name: &str) -> AppPaths {
    let base = scratch_dir().join(name);
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("cache/thumbs")).unwrap();
    std::fs::create_dir_all(base.join("data")).unwrap();
    std::fs::create_dir_all(base.join("config")).unwrap();
    std::fs::create_dir_all(base.join("downloads")).unwrap();
    let repo_assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    AppPaths {
        assets_dir: repo_assets,
        data_dir: base.join("data"),
        cache_dir: base.join("cache"),
        thumb_cache_dir: base.join("cache/thumbs"),
        config_dir: base.join("config"),
        default_downloads_dir: base.join("downloads"),
        db_path: base.join("data/wallex.db"),
        settings_path: base.join("config/settings.json"),
    }
}

fn renderer_pids() -> Vec<String> {
    let Ok(out) = Command::new("ps").args(["-eo", "pid=,args="]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let mut it = trimmed.splitn(2, char::is_whitespace);
            let pid = it.next()?.trim();
            let cmd = it.next()?.trim();
            if cmd.contains("waywallen-video-renderer --ipc") && !cmd.starts_with("bash") {
                Some(pid.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn waywallen_sink_inputs() -> Vec<String> {
    let Ok(out) = Command::new("pactl").args(["list", "sink-inputs"]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut matches = Vec::new();
    let mut cur = String::new();
    for line in text.lines() {
        if line.starts_with("Sink Input #") {
            if cur.contains("Waywallen Renderer") || cur.contains("waywallen-video-renderer") {
                matches.push(cur.clone());
            }
            cur.clear();
        }
        cur.push_str(line);
        cur.push('\n');
    }
    if cur.contains("Waywallen Renderer") || cur.contains("waywallen-video-renderer") {
        matches.push(cur);
    }
    matches
}

fn measure_monitor_volume_db(secs: u32) -> (String, String) {
    let out = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "MON=$(pactl get-default-sink).monitor; ffmpeg -y -f pulse -i \"$MON\" -t {secs} -af volumedetect -f null - 2>&1 | grep -E 'mean_volume|max_volume'"
        ))
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let mut mean = String::from("n/a");
    let mut max = String::from("n/a");
    for line in s.lines() {
        if let Some(idx) = line.find("mean_volume:") {
            mean = line[idx + "mean_volume:".len()..].trim().to_string();
        }
        if let Some(idx) = line.find("max_volume:") {
            max = line[idx + "max_volume:".len()..].trim().to_string();
        }
    }
    (mean, max)
}

#[test]
#[ignore = "Requires live Wayland audio + Waywallen desktop session"]
fn phase2_real_audio_controls_and_stream_verification() {
    let mp4 = scratch_dir().join("test_with_audio.mp4");
    assert!(mp4.is_file(), "Missing generated test_with_audio.mp4");

    let paths = isolated_paths("profile_audio");
    let diag = DiagnosticsLog::new();
    let desktop_svc = DesktopWallpaperService::new(diag.clone());
    let mgr = LivePlaybackManager::new(paths.clone(), desktop_svc, diag.clone());

    let lw = LiveWallpaper {
        id: "phase2-audio-test".to_string(),
        title: "Phase 2 Audio Test".to_string(),
        description: "720p 440Hz AAC test video".to_string(),
        video_url: mp4.to_string_lossy().to_string(),
        thumbnail_url: String::new(),
        category_slug: "abstract".to_string(),
        duration_secs: 12.0,
        width: 1280,
        height: 720,
        file_size_bytes: 4_896_074,
        video_format: "MP4".to_string(),
        has_audio: true,
        audio_allowed: true,
        published: true,
        is_favorite: false,
        last_used_at: None,
        created_at: "2026-12-11T00:00:00Z".to_string(),
        is_test_entry: true,
        is_viewed: false,
    };

    // 1A: Without Audio (Silent default)
    let mut settings = LiveWallpaperSettings::default();
    assert_eq!(settings.audio_mode, LiveAudioMode::WithoutAudio);
    mgr.apply_live_wallpaper(&lw, &mut settings).unwrap();
    assert_eq!(mgr.active_backend(), LiveEngineBackend::Waywallen);
    std::thread::sleep(Duration::from_millis(1200));

    let silent_streams = waywallen_sink_inputs();
    let (mean_silent, max_silent) = measure_monitor_volume_db(2);
    println!("[1A SILENT] sink_inputs={} mean_vol={} max_vol={}", silent_streams.len(), mean_silent, max_silent);
    assert_eq!(silent_streams.len(), 0, "Silent mode must open zero PipeWire streams");

    // 1B: Switch live to With Audio (volume = 80%) WITHOUT re-download or stop
    settings.audio_mode = LiveAudioMode::WithAudio;
    settings.muted = false;
    settings.volume = 0.80;
    mgr.update_live_audio(&settings, lw.has_audio, lw.audio_allowed);
    std::thread::sleep(Duration::from_millis(1200));

    let active_streams = waywallen_sink_inputs();
    let (mean_80, max_80) = measure_monitor_volume_db(2);
    println!("[1B WITH_AUDIO_80] sink_inputs={} mean_vol={} max_vol={}", active_streams.len(), mean_80, max_80);
    assert!(!active_streams.is_empty(), "With Audio must open Waywallen Renderer audio stream");
    assert!(!mean_80.contains("-inf"), "With Audio must output audible non-silent PCM: {mean_80}");

    // 1C: Adjust volume live to 20%
    settings.volume = 0.20;
    mgr.update_live_audio(&settings, lw.has_audio, lw.audio_allowed);
    std::thread::sleep(Duration::from_millis(1000));
    let (mean_20, max_20) = measure_monitor_volume_db(2);
    println!("[1C VOL_20] mean_vol={} max_vol={}", mean_20, max_20);

    // 1D: Mute live -> must silence immediately, then Unmute -> must restore audio live
    settings.muted = true;
    mgr.update_live_audio(&settings, lw.has_audio, lw.audio_allowed);
    std::thread::sleep(Duration::from_millis(900));
    let muted_streams = waywallen_sink_inputs();
    let (mean_muted, max_muted) = measure_monitor_volume_db(2);
    println!("[1D MUTED] sink_inputs={} mean_vol={} max_vol={}", muted_streams.len(), mean_muted, max_muted);
    assert_eq!(muted_streams.len(), 0, "Muted state must close/silence PipeWire stream");

    settings.muted = false;
    settings.volume = 0.60;
    mgr.update_live_audio(&settings, lw.has_audio, lw.audio_allowed);
    std::thread::sleep(Duration::from_millis(1000));
    let unmuted_streams = waywallen_sink_inputs();
    let (mean_unmuted, max_unmuted) = measure_monitor_volume_db(2);
    println!("[1D UNMUTED] sink_inputs={} mean_vol={} max_vol={}", unmuted_streams.len(), mean_unmuted, max_unmuted);
    assert!(!unmuted_streams.is_empty(), "Unmute must restore audio stream without restart");

    // 1E: Stop & cleanup staged test artifact
    mgr.stop_live_wallpaper(&mut settings).unwrap();
    assert_eq!(mgr.state(), LivePlaybackState::Stopped);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(waywallen_sink_inputs().len(), 0, "Stop must terminate audio stream");
    let _ = std::fs::remove_file(mgr.waywallen().staging_dir().join("phase2-audio-test.mp4"));
}

#[test]
#[ignore = "Requires live Wayland + Waywallen session for crash recovery & restart"]
fn phase2_renderer_crash_recovery_and_restore_live() {
    let paths = isolated_paths("profile_recovery");
    let diag = DiagnosticsLog::new();
    let desktop_svc = DesktopWallpaperService::new(diag.clone());
    let mgr = LivePlaybackManager::new(paths.clone(), desktop_svc, diag);

    let sample = PathBuf::from("/home/uxf01/Downloads/10115-wallsflow-com.mp4");
    let lw = LiveWallpaper {
        id: "phase2-crash-test".to_string(),
        title: "Phase 2 Crash Test".to_string(),
        description: "Crash recovery test".to_string(),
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
    mgr.apply_live_wallpaper(&lw, &mut settings).unwrap();
    // Wait past 3s recovery warmup grace period
    std::thread::sleep(Duration::from_millis(3500));

    let pids_before = renderer_pids();
    println!("Renderer PIDs before SIGKILL: {:?}", pids_before);
    assert!(!pids_before.is_empty(), "Renderer must be running");

    // Simulate sudden renderer crash with SIGKILL on exact renderer process
    let _ = Command::new("kill").args(["-9", &pids_before[0]]).status();
    std::thread::sleep(Duration::from_secs(2));

    let t0 = Instant::now();
    let rec = mgr.check_and_recover_if_crashed(&mut settings);
    println!(
        "Wallex controlled recovery outcome in {:.2}s: {:?}",
        t0.elapsed().as_secs_f32(),
        rec
    );
    assert!(matches!(rec, RecoveryOutcome::Recovered { attempt: 1 }));

    std::thread::sleep(Duration::from_secs(1));
    let pids_recovered = renderer_pids();
    println!("Recovered renderer PIDs: {:?}", pids_recovered);
    assert!(!pids_recovered.is_empty(), "Controlled health monitor must respawn renderer cleanly");

    // Graceful stop must mark extension INACTIVE/disabled and NOT trigger recovery
    mgr.stop_live_wallpaper(&mut settings).unwrap();
    assert_eq!(mgr.state(), LivePlaybackState::Stopped);
    let post_stop_check = mgr.check_and_recover_if_crashed(&mut settings);
    println!("Post-graceful-stop check: {:?}", post_stop_check);
    assert_eq!(post_stop_check, RecoveryOutcome::GracefulStop);
    let ext_state = WaywallenEngine::gnome_extension_state(WAYWALLEN_EXTENSION_UUID);
    println!("Extension state after graceful stop: {ext_state}");
    assert_ne!(ext_state, "ACTIVE", "Stopping live wallpaper must disable black fallback extension");

    let _ = std::fs::remove_file(mgr.waywallen().staging_dir().join("phase2-crash-test.mp4"));
}

#[test]
#[ignore = "Requires live Fedora 45 GNOME Wayland session with user JPEG"]
fn phase3_static_wallpaper_black_screen_fix_and_dark_light_verification() {
    let user_jpg = PathBuf::from(
        "/home/uxf01/.local/share/backgrounds/2026-12-04-18-54-11-a_group_of_tall_buildings_with_cartoon_characters_on_them.jpg",
    );
    assert!(user_jpg.is_file(), "User JPEG missing");

    let _paths = isolated_paths("profile_static_fix");
    let diag = DiagnosticsLog::new();
    let desktop_svc = DesktopWallpaperService::new(diag.clone());

    // Create a second distinct valid local JPEG to verify switching between static wallpapers
    let alt_jpg = scratch_dir().join("phase3_alt_wallpaper.jpg");
    let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(320, 180, |x, y| {
        image::Rgb([((x * 2) % 255) as u8, ((y * 2) % 255) as u8, 180])
    }));
    img.save(&alt_jpg).unwrap();

    // 1. Apply alternate static wallpaper with dark+light sync
    let msg1 = desktop_svc
        .apply_wallpaper(&alt_jpg, WallpaperFitMode::Zoom, true)
        .unwrap();
    println!("Applied alt static wallpaper: {msg1}");
    assert_ne!(
        WaywallenEngine::gnome_extension_state(WAYWALLEN_EXTENSION_UUID),
        "ACTIVE",
        "Static apply must disable Waywallen GNOME extension"
    );
    let uri1 = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.background", "picture-uri"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&uri1.stdout).contains("phase3_alt_wallpaper.jpg"));

    // 2. Apply user's actual 2880x1440 JPEG wallpaper cleanly (preserving both light & dark URIs)
    let msg2 = desktop_svc
        .apply_wallpaper(&user_jpg, WallpaperFitMode::Zoom, true)
        .unwrap();
    println!("Applied user 2880x1440 JPEG: {msg2}");
    let uri_light = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.background", "picture-uri"])
        .output()
        .unwrap();
    let uri_dark = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.background", "picture-uri-dark"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&uri_light.stdout).contains("2026-12-04-18-54-11"));
    assert!(String::from_utf8_lossy(&uri_dark.stdout).contains("2026-12-04-18-54-11"));
    assert_ne!(
        WaywallenEngine::gnome_extension_state(WAYWALLEN_EXTENSION_UUID),
        "ACTIVE"
    );
    let _ = std::fs::remove_file(&alt_jpg);
}

#[test]
#[ignore = "Requires live Fedora 45 GNOME Wayland session with Waywallen"]
fn phase3_bug1_unlock_recovery_reattaches_desktop_without_duplicates() {
    let sample = PathBuf::from("/home/uxf01/Downloads/10115-wallsflow-com.mp4");
    assert!(sample.is_file(), "Test MP4 missing");

    let paths = isolated_paths("profile_bug1_unlock");
    let diag = DiagnosticsLog::new();
    let desktop_svc = DesktopWallpaperService::new(diag.clone());
    let mgr = LivePlaybackManager::new(paths, desktop_svc, diag);
    let inst = mgr.waywallen().detect_installation().expect("Waywallen missing");

    let lw = LiveWallpaper {
        id: "phase3-unlock-test".to_string(),
        title: "Unlock Reattach Test".to_string(),
        description: String::new(),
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
    mgr.apply_live_wallpaper(&lw, &mut settings).unwrap();
    let r_initial = mgr.waywallen().check_desktop_render_readiness(&inst);
    println!("Initial desktop readiness: {r_initial:?}");
    assert!(r_initial.is_rendering_on_desktop());

    // Simulate GNOME Shell lock -> unlock transition signal (Super+L -> Unlock)
    mgr.notify_lock_state(true);
    mgr.notify_lock_state(false);
    let outcome = mgr.check_and_recover_if_crashed(&mut settings);
    println!("Unlock recovery outcome: {outcome:?}");
    assert!(matches!(outcome, RecoveryOutcome::UnlockRecovered { attempt: 1 }));

    std::thread::sleep(Duration::from_millis(800));
    let r_after = mgr.waywallen().check_desktop_render_readiness(&inst);
    println!("Post-unlock desktop readiness: {r_after:?}");
    assert!(r_after.is_rendering_on_desktop());

    let pids = renderer_pids();
    println!("Renderer PIDs after unlock recovery: {pids:?}");
    assert_eq!(pids.len(), 1, "Must never spawn duplicate renderer processes");

    mgr.stop_live_wallpaper(&mut settings).unwrap();
    let r_stopped = mgr.waywallen().check_desktop_render_readiness(&inst);
    assert!(!r_stopped.is_rendering_on_desktop());
    assert_ne!(WaywallenEngine::gnome_extension_state(WAYWALLEN_EXTENSION_UUID), "ACTIVE");
    let _ = std::fs::remove_file(mgr.waywallen().staging_dir().join("phase3-unlock-test.mp4"));
}

#[test]
#[ignore = "Requires live Fedora 45 GNOME Wayland session with Waywallen"]
fn phase3_bug2_login_sanitize_and_safe_restore_never_leave_black_desktop() {
    let paths = isolated_paths("profile_bug2_login");
    let diag = DiagnosticsLog::new();
    let desktop_svc = DesktopWallpaperService::new(diag.clone());
    let mgr = LivePlaybackManager::new(paths.clone(), desktop_svc, diag);
    let storage = wallex::storage::SqliteStorage::open(&paths.db_path).unwrap();

    // 1. Force Waywallen extension active with NO live renderer (simulates stale dconf persistence
    // across GNOME logout/login, which previously caused the black desktop screen).
    let _ = Command::new("gnome-extensions")
        .args(["enable", WAYWALLEN_EXTENSION_UUID])
        .status();
    std::thread::sleep(Duration::from_millis(300));

    let mut settings = LiveWallpaperSettings {
        restore_on_login: false,
        active_live_wallpaper_id: Some("stale-uninstalled-wallpaper".to_string()),
        ..Default::default()
    };

    // 2. Startup sanitize cleans the extension and clears stale active ID
    let changed = mgr.sanitize_login_state(&mut settings);
    assert!(changed);
    assert!(settings.active_live_wallpaper_id.is_none());
    assert_ne!(
        WaywallenEngine::gnome_extension_state(WAYWALLEN_EXTENSION_UUID),
        "ACTIVE",
        "sanitize_login_state must disable Waywallen extension so desktop is never black"
    );

    // 3. Even if restore_on_login=true with an invalid/missing wallpaper ID, execute_restore_on_login
    // fails cleanly, rolls back extension state, and keeps static wallpaper visible.
    let mut bad_restore = LiveWallpaperSettings {
        restore_on_login: true,
        active_live_wallpaper_id: Some("missing-wallpaper-id".to_string()),
        ..Default::default()
    };
    let err = mgr
        .execute_restore_on_login(&storage, &mut bad_restore)
        .unwrap_err();
    println!("Expected rollback error on missing login wallpaper: {err}");
    assert!(bad_restore.active_live_wallpaper_id.is_none());
    assert_ne!(
        WaywallenEngine::gnome_extension_state(WAYWALLEN_EXTENSION_UUID),
        "ACTIVE"
    );
}
