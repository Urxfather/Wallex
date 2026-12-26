use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use std::path::PathBuf;
use std::time::Duration;

pub struct RendererArgs {
    pub video_path: PathBuf,
    pub ctl_path: Option<PathBuf>,
    pub pid_file: Option<PathBuf>,
    pub muted: bool,
    pub volume: f64,
}

pub fn parse_renderer_args(args: &[String]) -> Option<RendererArgs> {
    let pos = args.iter().position(|a| a == "--live-renderer")?;
    let video_raw = args.get(pos + 1)?;
    let mut ctl_path = None;
    let mut pid_file = None;
    let mut muted = false;
    let mut volume = 0.75;

    let mut i = pos + 2;
    while i < args.len() {
        match args[i].as_str() {
            "--ctl" if i + 1 < args.len() => {
                ctl_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--pid-file" if i + 1 < args.len() => {
                pid_file = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--volume" if i + 1 < args.len() => {
                volume = args[i + 1].parse::<f64>().unwrap_or(0.75).clamp(0.0, 1.0);
                i += 2;
            }
            "--muted" => {
                muted = true;
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    Some(RendererArgs {
        video_path: PathBuf::from(video_raw),
        ctl_path,
        pid_file,
        muted,
        volume,
    })
}

pub fn run_live_renderer(cfg: RendererArgs) -> glib::ExitCode {
    let app = gtk4::Application::builder()
        .application_id("io.wallex.LiveWallpaper")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    let video_path = cfg.video_path.clone();
    let ctl_path = cfg.ctl_path.clone();
    let pid_file = cfg.pid_file.clone();
    let init_muted = cfg.muted;
    let init_vol = cfg.volume;

    app.connect_activate(move |app| {
        if let Some(pf) = pid_file.as_ref() {
            let _ = std::fs::write(pf, format!("{}\n", std::process::id()));
        }

        let win = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("Wallex Live Wallpaper")
            .decorated(false)
            .fullscreened(true)
            .can_focus(false)
            .build();

        let file = gio::File::for_path(&video_path);
        let media = gtk4::MediaFile::for_file(&file);
        media.set_loop(true);
        media.set_muted(init_muted);
        media.set_volume(if init_muted { 0.0 } else { init_vol });
        media.play();

        let pic = gtk4::Picture::for_paintable(&media);
        pic.set_content_fit(gtk4::ContentFit::Cover);
        pic.set_can_shrink(true);
        pic.set_hexpand(true);
        pic.set_vexpand(true);
        win.set_child(Some(&pic));

        if let Some(ctl) = ctl_path.clone() {
            let media_c = media.clone();
            let app_c = app.clone();
            let pf_c = pid_file.clone();
            glib::timeout_add_local(Duration::from_millis(250), move || {
                let Ok(raw) = std::fs::read_to_string(&ctl) else {
                    return glib::ControlFlow::Continue;
                };
                let mut mute = init_muted;
                let mut vol = init_vol;
                let mut pause = false;
                let mut stop = false;
                for line in raw.lines() {
                    if let Some(v) = line.strip_prefix("MUTE=") {
                        mute = v.trim() == "1";
                    } else if let Some(v) = line.strip_prefix("VOLUME=") {
                        vol = v.trim().parse::<f64>().unwrap_or(vol).clamp(0.0, 1.0);
                    } else if let Some(v) = line.strip_prefix("PAUSE=") {
                        pause = v.trim() == "1";
                    } else if let Some(v) = line.strip_prefix("STOP=") {
                        stop = v.trim() == "1";
                    }
                }
                if stop {
                    media_c.pause();
                    if let Some(pf) = pf_c.as_ref() {
                        let _ = std::fs::remove_file(pf);
                    }
                    app_c.quit();
                    return glib::ControlFlow::Break;
                }
                if !mute {
                    if let Some(desktop_state) = ctl.parent().map(|p| p.join("live_desktop_audio.json")) {
                        if let Ok(raw_ds) = std::fs::read_to_string(desktop_state) {
                            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_ds) {
                                if val.get("muted").and_then(|v| v.as_bool()) == Some(true) {
                                    mute = true;
                                }
                            }
                        }
                    }
                }
                media_c.set_muted(mute);
                media_c.set_volume(if mute { 0.0 } else { vol });
                if pause && media_c.is_playing() {
                    media_c.pause();
                } else if !pause && !media_c.is_playing() {
                    media_c.play();
                }
                glib::ControlFlow::Continue
            });
        }

        win.present();
    });

    app.run_with_args::<&str>(&[])
}
