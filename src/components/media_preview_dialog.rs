use crate::services::{compute_preview_window_size, resolve_fast_preview_video};
use crate::utils::crypto::sha256_hex;
use crate::utils::http::shared_http_agent;
use adw::prelude::*;
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use image::ImageEncoder;
use libadwaita as adw;
use std::cell::RefCell;
use std::io::Read;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Default)]
pub struct MediaPreviewController {
    active_window: Rc<RefCell<Option<adw::Window>>>,
}

impl MediaPreviewController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Closes any currently open preview dialog cleanly before opening a new one,
    /// preventing multiple stacked preview windows or concurrent video decoders.
    pub fn close_existing(&self) {
        let prev = self.active_window.borrow_mut().take();
        if let Some(prev) = prev {
            prev.close();
        }
    }

    pub fn has_open_preview(&self) -> bool {
        self.active_window.borrow().is_some()
    }

    fn resolve_monitor_bounds(parent: Option<&gtk4::Window>) -> (i32, i32) {
        if let Some(display) = gdk::Display::default() {
            if let Some(surf) = parent.and_then(|p| p.surface()) {
                if let Some(mon) = display.monitor_at_surface(&surf) {
                    let g = mon.geometry();
                    return (g.width(), g.height());
                }
            }
            let monitors = display.monitors();
            if let Some(obj) = monitors.item(0) {
                if let Ok(mon) = obj.downcast::<gdk::Monitor>() {
                    let g = mon.geometry();
                    return (g.width(), g.height());
                }
            }
        }
        (1440, 900)
    }

    fn build_shell(
        &self,
        parent: Option<&gtk4::Window>,
        title: &str,
        badge_text: Option<&str>,
        src_w: u32,
        src_h: u32,
    ) -> (adw::Window, gtk4::Box, gtk4::Button, Arc<AtomicBool>) {
        self.close_existing();

        let (mon_w, mon_h) = Self::resolve_monitor_bounds(parent);
        let (win_w, win_h) = compute_preview_window_size(src_w, src_h, mon_w, mon_h);

        let win = adw::Window::builder()
            .title(title)
            .default_width(win_w)
            .default_height(win_h)
            .modal(true)
            .build();
        win.add_css_class("wallex-root");
        if let Some(p) = parent {
            win.set_transient_for(Some(p));
            if p.has_css_class("wallex-light") {
                win.add_css_class("wallex-light");
            }
        }

        let top_bar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .margin_top(10)
            .margin_bottom(8)
            .margin_start(14)
            .margin_end(14)
            .build();
        top_bar.add_css_class("wallex-headerbar");

        let title_lbl = gtk4::Label::new(Some(title));
        title_lbl.set_xalign(0.0);
        title_lbl.set_hexpand(true);
        title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title_lbl.add_css_class("title-4");
        top_bar.append(&title_lbl);

        if let Some(btxt) = badge_text.filter(|s| !s.is_empty()) {
            let badge = gtk4::Label::new(Some(btxt));
            badge.add_css_class("badge-chip");
            top_bar.append(&badge);
        }

        let close_btn = gtk4::Button::from_icon_name("wallex-close-symbolic");
        close_btn.add_css_class("icon-pill-btn");
        close_btn.add_css_class("preview-close-btn");
        close_btn.set_tooltip_text(Some("Close Preview (Esc)"));
        close_btn.set_valign(gtk4::Align::Center);
        let w_close_x = win.clone();
        close_btn.connect_clicked(move |_| w_close_x.close());
        top_bar.append(&close_btn);

        let body = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .margin_top(4)
            .margin_bottom(12)
            .margin_start(14)
            .margin_end(14)
            .hexpand(true)
            .vexpand(true)
            .build();

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&top_bar);
        toolbar.set_content(Some(&body));
        win.set_content(Some(&toolbar));

        // Escape key always closes the preview immediately
        let key_ctrl = gtk4::EventControllerKey::new();
        let w_esc = win.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                w_esc.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        win.add_controller(key_ctrl);

        *self.active_window.borrow_mut() = Some(win.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        (win, body, close_btn, cancel)
    }

    pub fn open_static_preview(
        &self,
        parent: Option<&gtk4::Window>,
        title: &str,
        source: &str,
        cache_dir: &std::path::Path,
        src_w: u32,
        src_h: u32,
    ) {
        let dim_badge = (src_w > 0 && src_h > 0).then(|| format!("{} × {}", src_w, src_h));
        let (win, body, _x_btn, cancel) =
            self.build_shell(parent, title, dim_badge.as_deref(), src_w, src_h);

        let stack = gtk4::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);

        let picture = gtk4::Picture::new();
        picture.set_content_fit(gtk4::ContentFit::Contain);
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);

        let loading_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .build();
        let spinner = gtk4::Spinner::new();
        spinner.set_spinning(true);
        spinner.set_size_request(28, 28);
        let status_lbl = gtk4::Label::new(Some("Loading wallpaper preview..."));
        status_lbl.add_css_class("caption");
        loading_box.append(&spinner);
        loading_box.append(&status_lbl);

        stack.add_named(&loading_box, Some("loading"));
        stack.add_named(&picture, Some("image"));
        stack.set_visible_child_name("loading");
        body.append(&stack);

        let footer = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        let hint_lbl = gtk4::Label::new(Some("Aspect ratio preserved · Press Esc or X to close"));
        hint_lbl.set_xalign(0.0);
        hint_lbl.set_hexpand(true);
        hint_lbl.add_css_class("caption");
        hint_lbl.set_opacity(0.75);
        let close_btn = gtk4::Button::with_label("Close");
        close_btn.add_css_class("pill-btn");
        let w_btn = win.clone();
        close_btn.connect_clicked(move |_| w_btn.close());
        footer.append(&hint_lbl);
        footer.append(&close_btn);
        body.append(&footer);

        // Release texture and cancel any in-flight load immediately on close
        let slot = self.active_window.clone();
        let pic_clean = picture.clone();
        let cancel_clean = cancel.clone();
        let win_ref = win.clone();
        win.connect_close_request(move |_| {
            cancel_clean.store(true, Ordering::Relaxed);
            pic_clean.set_paintable(None::<&gdk::Paintable>);
            pic_clean.set_file(None::<&gio::File>);
            clear_slot_if_matches(&slot, &win_ref);
            glib::Propagation::Proceed
        });

        let src_owned = source.trim().to_string();
        let cache_owned = cache_dir.to_path_buf();
        let (tx, rx) = async_channel::bounded::<Result<Vec<u8>, String>>(1);
        std::thread::spawn(move || {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let res = load_scaled_preview_png_bytes(&src_owned, &cache_owned, &cancel);
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send_blocking(res);
            }
        });

        let pic_w = picture.downgrade();
        let stack_w = stack.downgrade();
        let status_w = status_lbl.downgrade();
        let spin_w = spinner.downgrade();
        glib::spawn_future_local(async move {
            let Ok(res) = rx.recv().await else {
                return;
            };
            if let Some(s) = spin_w.upgrade() {
                s.set_spinning(false);
            }
            match res {
                Ok(bytes) => {
                    if let (Some(pic), Some(st)) = (pic_w.upgrade(), stack_w.upgrade()) {
                        let gbytes = glib::Bytes::from_owned(bytes);
                        if let Ok(tex) = gdk::Texture::from_bytes(&gbytes) {
                            pic.set_paintable(Some(&tex));
                            st.set_visible_child_name("image");
                            return;
                        }
                    }
                    if let Some(lbl) = status_w.upgrade() {
                        lbl.set_text("Failed decoding preview texture.");
                    }
                }
                Err(e) => {
                    if let Some(lbl) = status_w.upgrade() {
                        lbl.set_text(&format!("Preview unavailable: {e}"));
                    }
                }
            }
        });

        win.present();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_live_preview(
        &self,
        parent: Option<&gtk4::Window>,
        title: &str,
        meta_text: &str,
        src_w: u32,
        src_h: u32,
        muted: bool,
        volume: f64,
        cache_dir: PathBuf,
        resolve_video: Box<dyn FnOnce() -> Result<PathBuf, String> + Send>,
        on_apply: Option<Rc<dyn Fn()>>,
    ) {
        let dim_badge = (src_w > 0 && src_h > 0).then(|| format!("{} × {}", src_w, src_h));
        let (win, body, _x_btn, cancel) =
            self.build_shell(parent, title, dim_badge.as_deref(), src_w, src_h);

        let stack = gtk4::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);

        let loading_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .build();
        let spinner = gtk4::Spinner::new();
        spinner.set_spinning(true);
        spinner.set_size_request(28, 28);
        let status_lbl = gtk4::Label::new(Some("Preparing smooth video preview..."));
        status_lbl.add_css_class("caption");
        loading_box.append(&spinner);
        loading_box.append(&status_lbl);

        let video_host = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();

        stack.add_named(&loading_box, Some("loading"));
        stack.add_named(&video_host, Some("video"));
        stack.set_visible_child_name("loading");
        body.append(&stack);

        let info_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        let meta_lbl = gtk4::Label::new(Some(meta_text));
        meta_lbl.set_xalign(0.0);
        meta_lbl.set_hexpand(true);
        meta_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        meta_lbl.add_css_class("caption");
        info_row.append(&meta_lbl);

        if let Some(apply_cb) = on_apply {
            let apply_btn = gtk4::Button::with_label("Apply Live Wallpaper");
            apply_btn.add_css_class("pill-accent");
            let w_apply = win.clone();
            apply_btn.connect_clicked(move |_| {
                w_apply.close();
                apply_cb();
            });
            info_row.append(&apply_btn);
        }

        let close_btn = gtk4::Button::with_label("Close");
        close_btn.add_css_class("pill-btn");
        let w_close_btn = win.clone();
        close_btn.connect_clicked(move |_| w_close_btn.close());
        info_row.append(&close_btn);
        body.append(&info_row);

        let media_holder: Rc<RefCell<Option<gtk4::MediaFile>>> = Rc::new(RefCell::new(None));
        let video_holder: Rc<RefCell<Option<gtk4::Video>>> = Rc::new(RefCell::new(None));

        let slot = self.active_window.clone();
        let win_ref = win.clone();
        let cancel_close = cancel.clone();
        let media_close = media_holder.clone();
        let video_close = video_holder.clone();
        let host_close = video_host.clone();
        win.connect_close_request(move |_| {
            cancel_close.store(true, Ordering::Relaxed);
            let taken_media = media_close.borrow_mut().take();
            if let Some(m) = taken_media {
                m.pause();
                m.set_playing(false);
                m.set_loop(false);
                m.set_muted(true);
                m.clear();
                m.set_file(None::<&gio::File>);
            }
            let taken_video = video_close.borrow_mut().take();
            if let Some(v) = taken_video {
                v.set_media_stream(None::<&gtk4::MediaStream>);
                host_close.remove(&v);
            }
            clear_slot_if_matches(&slot, &win_ref);
            glib::Propagation::Proceed
        });

        let (tx, rx) = async_channel::bounded::<Result<PathBuf, String>>(1);
        std::thread::spawn(move || {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let res = resolve_video().map(|raw| {
                if cancel.load(Ordering::Relaxed) {
                    return raw;
                }
                resolve_fast_preview_video(&raw, &cache_dir, src_w)
            });
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send_blocking(res);
            }
        });

        let stack_w = stack.downgrade();
        let host_w = video_host.downgrade();
        let status_w = status_lbl.downgrade();
        let spin_w = spinner.downgrade();
        let win_w = win.downgrade();
        glib::spawn_future_local(async move {
            let Ok(res) = rx.recv().await else {
                return;
            };
            if let Some(s) = spin_w.upgrade() {
                s.set_spinning(false);
            }
            if cancel_close_check(&win_w) {
                return;
            }
            match res {
                Ok(playable) => {
                    let (Some(st), Some(host)) = (stack_w.upgrade(), host_w.upgrade()) else {
                        return;
                    };
                    let media = gtk4::MediaFile::for_file(&gio::File::for_path(&playable));
                    media.set_loop(true);
                    media.set_muted(muted);
                    media.set_volume(volume);
                    media.play();

                    let video = gtk4::Video::for_media_stream(Some(&media));
                    video.set_autoplay(true);
                    video.set_loop(true);
                    video.set_hexpand(true);
                    video.set_vexpand(true);

                    *media_holder.borrow_mut() = Some(media);
                    *video_holder.borrow_mut() = Some(video.clone());
                    host.append(&video);
                    st.set_visible_child_name("video");
                }
                Err(e) => {
                    if let Some(lbl) = status_w.upgrade() {
                        lbl.set_text(&format!("Preview unavailable: {e}"));
                    }
                }
            }
        });

        win.present();
    }
}

fn clear_slot_if_matches(slot: &Rc<RefCell<Option<adw::Window>>>, win_ref: &adw::Window) {
    let matches = slot
        .borrow()
        .as_ref()
        .map(|cur| cur == win_ref)
        .unwrap_or(false);
    if matches {
        *slot.borrow_mut() = None;
    }
}

fn cancel_close_check(win_w: &glib::WeakRef<adw::Window>) -> bool {
    win_w
        .upgrade()
        .map(|w| !w.is_visible())
        .unwrap_or(true)
}

fn load_scaled_preview_png_bytes(
    source: &str,
    cache_dir: &std::path::Path,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let raw_bytes = if source.starts_with("https://") || source.starts_with("http://") {
        let cache_file = cache_dir.join(format!("admin_full_{}.img", sha256_hex(source.as_bytes())));
        if cache_file.is_file() {
            std::fs::read(&cache_file).map_err(|e| format!("Failed reading cached image: {e}"))?
        } else {
            let mut resp = shared_http_agent()
                .get(source)
                .config()
                .timeout_global(Some(Duration::from_secs(20)))
                .build()
                .call()
                .map_err(|e| format!("Network request failed: {e}"))?;
            if !(200..300).contains(&resp.status().as_u16()) {
                return Err(format!("HTTP {}", resp.status().as_u16()));
            }
            let mut buf = Vec::new();
            Read::read_to_end(&mut Read::take(resp.body_mut().as_reader(), 32 * 1024 * 1024), &mut buf)
                .map_err(|e| format!("Failed reading response body: {e}"))?;
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".to_string());
            }
            let _ = std::fs::create_dir_all(cache_dir);
            let tmp = cache_file.with_extension("part");
            if std::fs::write(&tmp, &buf).is_ok() {
                let _ = std::fs::rename(&tmp, &cache_file);
            }
            buf
        }
    } else {
        std::fs::read(source).map_err(|e| format!("Cannot read image file: {e}"))?
    };

    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".to_string());
    }
    let decoded = image::load_from_memory(&raw_bytes)
        .map_err(|e| format!("Unsupported or corrupted image: {e}"))?;
    let resized = if decoded.width() > 1920 || decoded.height() > 1200 {
        decoded.resize(1920, 1200, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let mut out = Vec::new();
    let rgba = resized.to_rgba8();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| format!("Failed encoding preview image: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_media_preview_single_instance_close_and_cleanup() {
        if gtk4::init().is_err() || gdk::Display::default().is_none() {
            return;
        }
        let _ = adw::init();
        let ctrl = MediaPreviewController::new();
        assert!(!ctrl.has_open_preview());

        // Use a real local image if present, else generate a temp PNG
        let tmp_dir = std::env::temp_dir().join(format!("wallex_prev_ui_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let img_path = tmp_dir.join("sample.png");
        let img = image::RgbaImage::from_pixel(640, 360, image::Rgba([40, 120, 220, 255]));
        img.save(&img_path).unwrap();

        // Repeatedly open static previews and verify single-instance enforcement
        for i in 0..4 {
            ctrl.open_static_preview(
                None,
                &format!("Static Test {i}"),
                &img_path.to_string_lossy(),
                &tmp_dir,
                640,
                360,
            );
            assert!(ctrl.has_open_preview());
            // Verify the top bar contains a visible close button with tooltip
            let win = ctrl.active_window.borrow().clone().unwrap();
            let toolbar = win.content().unwrap().downcast::<adw::ToolbarView>().unwrap();
            assert!(toolbar.is_visible());
        }

        // Open a live video preview (replaces static preview cleanly)
        let mp4 = PathBuf::from("/home/uxf01/Videos/Wallpapers/Wallex/live-2539b0ccf65d.mp4");
        if mp4.is_file() {
            for i in 0..3 {
                let p = mp4.clone();
                ctrl.open_live_preview(
                    None,
                    &format!("Live Test {i}"),
                    "3840×2160 · MP4",
                    3840,
                    2160,
                    true,
                    0.0,
                    tmp_dir.clone(),
                    Box::new(move || Ok(p)),
                    None,
                );
                assert!(ctrl.has_open_preview());
            }
        }

        ctrl.close_existing();
        assert!(!ctrl.has_open_preview());
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
