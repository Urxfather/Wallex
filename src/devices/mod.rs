use crate::services::{
    sample_widgets_leftmost_thirds, CancelToken, ImageLoaderService, TextureKind,
};
use crate::wallpaper::DeviceInfo;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

pub type RenderedCardsCallback = Rc<dyn Fn(&[(gtk4::Widget, String, PathBuf)])>;

#[derive(Clone)]
pub struct DevicesDashboard {
    pub root: gtk4::ScrolledWindow,
    list_box: gtk4::Box,
    rendered_cards: Rc<RefCell<Vec<(gtk4::Widget, String, PathBuf)>>>,
    last_snapshot: Rc<RefCell<Option<Vec<(DeviceInfo, bool)>>>>,
    on_cards_rendered: Rc<RefCell<Option<RenderedCardsCallback>>>,
    loader: ImageLoaderService,
    on_refresh: Rc<dyn Fn()>,
    on_apply_latest: Rc<dyn Fn()>,
    on_preview_device_wallpaper: Rc<dyn Fn(PathBuf, String)>,
}

impl DevicesDashboard {
    pub fn new(
        loader: ImageLoaderService,
        on_refresh: Rc<dyn Fn()>,
        on_apply_latest: Rc<dyn Fn()>,
        on_preview_device_wallpaper: Rc<dyn Fn(PathBuf, String)>,
    ) -> Self {
        let list_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(14)
            .margin_top(14)
            .margin_bottom(28)
            .margin_start(18)
            .margin_end(18)
            .build();

        let root = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&list_box)
            .build();

        Self {
            root,
            list_box,
            rendered_cards: Rc::new(RefCell::new(Vec::new())),
            last_snapshot: Rc::new(RefCell::new(None)),
            on_cards_rendered: Rc::new(RefCell::new(None)),
            loader,
            on_refresh,
            on_apply_latest,
            on_preview_device_wallpaper,
        }
    }

    pub fn set_on_cards_rendered(&self, cb: RenderedCardsCallback) {
        *self.on_cards_rendered.borrow_mut() = Some(cb);
    }

    pub fn sample_leftmost_thirds(&self) -> Vec<(String, PathBuf)> {
        let cards = self.rendered_cards.borrow();
        sample_widgets_leftmost_thirds(&cards, &self.list_box, &self.root)
    }

    pub fn set_devices(&self, devices: Vec<DeviceInfo>) {
        let checked: Vec<(DeviceInfo, bool)> = devices
            .into_iter()
            .map(|dev| {
                let exists = dev
                    .current_wallpaper_path
                    .as_deref()
                    .map(|p| PathBuf::from(p).exists())
                    .unwrap_or(false);
                (dev, exists)
            })
            .collect();
        self.set_devices_checked(checked);
    }

    pub fn set_devices_checked(&self, devices: Vec<(DeviceInfo, bool)>) {
        if self.last_snapshot.borrow().as_ref() == Some(&devices) {
            return;
        }
        *self.last_snapshot.borrow_mut() = Some(devices.clone());

        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        // Overview Header
        let hdr = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(12)
            .build();
        hdr.add_css_class("surface-card");

        let info = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(3)
            .hexpand(true)
            .build();
        let h_title = gtk4::Label::new(Some("Connected Displays & Device Sync"));
        h_title.set_xalign(0.0);
        h_title.add_css_class("title-4");
        let h_sub = gtk4::Label::new(Some(
            "Your primary Linux desktop reflects live system wallpaper state via GIO. Secondary entries below are clearly marked demonstration devices until multi-device sync is connected.",
        ));
        h_sub.set_xalign(0.0);
        h_sub.set_wrap(true);
        h_sub.add_css_class("caption");
        h_sub.set_opacity(0.75);
        info.append(&h_title);
        info.append(&h_sub);

        let refresh_btn = gtk4::Button::with_label("Refresh Status");
        refresh_btn.add_css_class("pill-btn");
        refresh_btn.set_valign(gtk4::Align::Center);
        let cb_ref = self.on_refresh.clone();
        refresh_btn.connect_clicked(move |_| cb_ref());

        hdr.append(&info);
        hdr.append(&refresh_btn);
        self.list_box.append(&hdr);

        let mut cards = Vec::new();
        for (dev, path_exists) in devices {
            let card = self.build_device_card(&dev, path_exists);
            if path_exists {
                if let Some(p_str) = &dev.current_wallpaper_path {
                    let p = PathBuf::from(p_str);
                    let key = format!("devimg:{}", crate::utils::crypto::sha256_hex(p_str.as_bytes()));
                    cards.push((card.clone().upcast::<gtk4::Widget>(), key, p));
                }
            }
            self.list_box.append(&card);
        }
        *self.rendered_cards.borrow_mut() = cards.clone();
        if let Some(cb) = self.on_cards_rendered.borrow().as_ref().cloned() {
            cb(&cards);
        }
    }

    fn build_device_card(&self, dev: &DeviceInfo, path_exists: bool) -> gtk4::Box {
        let card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(16)
            .tooltip_text(&format!("Device ID: {}", dev.id))
            .build();
        card.add_css_class("surface-card");

        // Wallpaper thumbnail preview
        let frame = gtk4::Frame::new(None);
        frame.set_size_request(184, 108);
        let pic = gtk4::Picture::new();
        pic.set_content_fit(gtk4::ContentFit::Cover);
        pic.set_size_request(184, 108);
        pic.set_can_shrink(true);
        frame.set_child(Some(&pic));

        if path_exists {
            if let Some(p) = &dev.current_wallpaper_path {
                let pb = PathBuf::from(p);
                if let Some(tex) = self.loader.get_cached(&pb, TextureKind::Thumbnail) {
                    pic.set_paintable(Some(&tex));
                } else {
                    let tok = CancelToken::new();
                    let rx = self
                        .loader
                        .request_texture(pb.clone(), TextureKind::Thumbnail, tok);
                    let loader = self.loader.clone();
                    let pic_c = pic.clone();
                    glib::spawn_future_local(async move {
                        if let Ok(Ok(tex)) = rx.recv().await {
                            loader.store_cached(&pb, TextureKind::Thumbnail, tex.clone());
                            pic_c.set_paintable(Some(&tex));
                        }
                    });
                }
            }
        }

        let col = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .hexpand(true)
            .valign(gtk4::Align::Center)
            .build();

        let top_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();

        let icon = gtk4::Image::from_icon_name("wallex-devices-symbolic");
        icon.set_pixel_size(17);
        let name_lbl = gtk4::Label::new(Some(&dev.name));
        name_lbl.add_css_class("title-4");
        name_lbl.set_xalign(0.0);

        let kind_badge = gtk4::Label::new(Some(if dev.is_live_local {
            "LIVE LOCAL"
        } else {
            "DEMO DATA"
        }));
        kind_badge.add_css_class(if dev.is_live_local {
            "badge-chip-live"
        } else {
            "badge-chip-demo"
        });

        let status_badge = gtk4::Label::new(Some(if dev.is_connected {
            "Online"
        } else {
            "Offline"
        }));
        status_badge.add_css_class("badge-chip");

        top_row.append(&icon);
        top_row.append(&name_lbl);
        top_row.append(&kind_badge);
        top_row.append(&status_badge);

        let meta_lbl = gtk4::Label::new(Some(&format!(
            "{} · {} · Output: {}",
            dev.device_type, dev.os_label, dev.display_resolution
        )));
        meta_lbl.set_xalign(0.0);
        meta_lbl.add_css_class("caption");
        meta_lbl.set_opacity(0.75);

        let wall_lbl = gtk4::Label::new(Some(&format!(
            "Current Wallpaper: {} · {}",
            dev.current_wallpaper_title, dev.sync_status
        )));
        wall_lbl.set_xalign(0.0);
        wall_lbl.set_wrap(true);
        wall_lbl.add_css_class("caption");

        col.append(&top_row);
        col.append(&meta_lbl);
        col.append(&wall_lbl);

        card.append(&frame);
        card.append(&col);

        if path_exists {
            if let Some(p_str) = dev.current_wallpaper_path.as_ref() {
                let act_col = gtk4::Box::builder()
                    .orientation(gtk4::Orientation::Vertical)
                    .spacing(6)
                    .valign(gtk4::Align::Center)
                    .build();
                let prev_btn = gtk4::Button::with_label("Preview");
                prev_btn.add_css_class("pill-btn");
                let pb = PathBuf::from(p_str);
                let title = dev.current_wallpaper_title.clone();
                let cb_prev = self.on_preview_device_wallpaper.clone();
                prev_btn.connect_clicked(move |_| cb_prev(pb.clone(), title.clone()));
                act_col.append(&prev_btn);

                if dev.is_live_local {
                    let apply_btn = gtk4::Button::with_label("Apply Selected");
                    apply_btn.add_css_class("pill-accent");
                    let cb = self.on_apply_latest.clone();
                    apply_btn.connect_clicked(move |_| cb());
                    act_col.append(&apply_btn);
                }
                card.append(&act_col);
            }
        } else if dev.is_live_local {
            let apply_btn = gtk4::Button::with_label("Apply Selected");
            apply_btn.add_css_class("pill-accent");
            apply_btn.set_valign(gtk4::Align::Center);
            let cb = self.on_apply_latest.clone();
            apply_btn.connect_clicked(move |_| cb());
            card.append(&apply_btn);
        }

        card
    }
}
