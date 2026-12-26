use crate::components::top_bar::WindowControlGroup;
use crate::components::WallexMonoLogoSweep;
use crate::services::{
    compute_preview_target_bounds, CancelToken, ImageLoaderService, TextureKind,
    DEFAULT_PREVIEW_MAX_H, DEFAULT_PREVIEW_MAX_W,
};
use crate::utils::diagnostics::{format_bytes, trace_log};
use crate::utils::paths::AppPaths;
use crate::wallpaper::{Wallpaper, WindowControlStyle};
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone)]
pub struct PreviewDashboard {
    pub root: gtk4::Overlay,
    picture: gtk4::Picture,
    center_overlay: gtk4::Box,
    logo_sweep: WallexMonoLogoSweep,
    error_box: gtk4::Box,
    error_detail_lbl: gtk4::Label,
    title_lbl: gtk4::Label,
    meta_lbl: gtk4::Label,
    index_pill: gtk4::Label,
    source_lbl: gtk4::Label,
    fav_btn: gtk4::Button,
    prev_btn: gtk4::Button,
    next_btn: gtk4::Button,
    win_controls: WindowControlGroup,
    playlist: Rc<RefCell<Vec<Wallpaper>>>,
    current_idx: Rc<Cell<usize>>,
    request_gen: Rc<Cell<u64>>,
    cancel_token: Rc<RefCell<Option<CancelToken>>>,
    thumb_cancel_token: Rc<RefCell<Option<CancelToken>>>,
    prefetch_token: Rc<RefCell<Option<CancelToken>>>,
    loader: ImageLoaderService,
    paths: AppPaths,
    on_activate_wallpaper: Rc<RefCell<Option<Rc<dyn Fn(Wallpaper)>>>>,
}

impl PreviewDashboard {
    pub fn new(
        loader: ImageLoaderService,
        paths: AppPaths,
        on_close: Rc<dyn Fn()>,
        on_toggle_fav: Rc<dyn Fn(Wallpaper)>,
        on_download: Rc<dyn Fn(Wallpaper)>,
        on_apply: Rc<dyn Fn(Wallpaper)>,
        on_activate_wallpaper: Rc<dyn Fn(Wallpaper)>,
    ) -> Self {
        let root = gtk4::Overlay::new();
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.add_css_class("preview-backdrop");

        let picture = gtk4::Picture::new();
        picture.set_content_fit(gtk4::ContentFit::Contain);
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        picture.set_margin_top(54);
        picture.set_margin_bottom(88);
        picture.set_margin_start(64);
        picture.set_margin_end(64);
        root.set_child(Some(&picture));

        // Top draggable bar: Back button + index & resolution badges + WindowControls
        let top_handle = gtk4::WindowHandle::new();
        top_handle.set_valign(gtk4::Align::Start);
        top_handle.set_halign(gtk4::Align::Fill);

        let top_bar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .margin_top(10)
            .margin_start(16)
            .margin_end(14)
            .build();

        let back_btn = gtk4::Button::new();
        back_btn.add_css_class("pill-btn");
        let back_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        back_box.append(&gtk4::Image::from_icon_name("wallex-back-symbolic"));
        back_box.append(&gtk4::Label::new(Some("Back")));
        back_btn.set_child(Some(&back_box));
        let close_cb = on_close.clone();
        back_btn.connect_clicked(move |_| close_cb());

        let index_pill = gtk4::Label::new(Some("1 of 1"));
        index_pill.add_css_class("pill-glass");

        let meta_lbl = gtk4::Label::new(Some("1920 × 1080 · 16:9"));
        meta_lbl.add_css_class("pill-glass");

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let close_preview_btn = gtk4::Button::from_icon_name("wallex-close-symbolic");
        close_preview_btn.add_css_class("icon-pill-btn");
        close_preview_btn.add_css_class("preview-close-btn");
        close_preview_btn.set_tooltip_text(Some("Close Preview (Esc)"));
        close_preview_btn.connect_clicked(move |_| on_close());

        let win_controls = WindowControlGroup::new();

        top_bar.append(&back_btn);
        top_bar.append(&index_pill);
        top_bar.append(&spacer);
        top_bar.append(&meta_lbl);
        top_bar.append(&close_preview_btn);
        top_bar.append(&win_controls.container);
        top_handle.set_child(Some(&top_bar));
        root.add_overlay(&top_handle);

        // Prev / Next floating side navigation
        let prev_btn = gtk4::Button::from_icon_name("wallex-back-symbolic");
        prev_btn.add_css_class("icon-pill-btn");
        prev_btn.set_halign(gtk4::Align::Start);
        prev_btn.set_valign(gtk4::Align::Center);
        prev_btn.set_margin_start(16);
        prev_btn.set_width_request(38);
        prev_btn.set_height_request(38);
        prev_btn.set_tooltip_text(Some("Previous Wallpaper (Left Arrow)"));

        let next_btn = gtk4::Button::from_icon_name("wallex-next-symbolic");
        next_btn.add_css_class("icon-pill-btn");
        next_btn.set_halign(gtk4::Align::End);
        next_btn.set_valign(gtk4::Align::Center);
        next_btn.set_margin_end(16);
        next_btn.set_width_request(38);
        next_btn.set_height_request(38);
        next_btn.set_tooltip_text(Some("Next Wallpaper (Right Arrow)"));

        root.add_overlay(&prev_btn);
        root.add_overlay(&next_btn);

        // Bottom frosted info & action bar
        let bottom_bar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(16)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::End)
            .margin_bottom(18)
            .margin_start(20)
            .margin_end(20)
            .build();
        bottom_bar.add_css_class("preview-info-bar");

        let info_col = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(2)
            .build();
        let title_lbl = gtk4::Label::new(Some("Wallpaper"));
        title_lbl.set_xalign(0.0);
        title_lbl.add_css_class("title-4");
        let source_lbl = gtk4::Label::new(Some(""));
        source_lbl.set_xalign(0.0);
        source_lbl.add_css_class("caption");
        source_lbl.set_opacity(0.72);
        source_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        source_lbl.set_max_width_chars(46);
        info_col.append(&title_lbl);
        info_col.append(&source_lbl);

        let fav_btn = gtk4::Button::new();
        fav_btn.add_css_class("pill-btn");
        let dl_btn = gtk4::Button::new();
        dl_btn.add_css_class("pill-btn");
        let dl_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        dl_box.append(&gtk4::Image::from_icon_name("wallex-downloads-symbolic"));
        dl_box.append(&gtk4::Label::new(Some("Download")));
        dl_btn.set_child(Some(&dl_box));

        let apply_btn = gtk4::Button::new();
        apply_btn.add_css_class("pill-accent");
        let apply_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        apply_box.append(&gtk4::Image::from_icon_name("wallex-check-symbolic"));
        apply_box.append(&gtk4::Label::new(Some("Apply Wallpaper")));
        apply_btn.set_child(Some(&apply_box));

        bottom_bar.append(&info_col);
        bottom_bar.append(&fav_btn);
        bottom_bar.append(&dl_btn);
        bottom_bar.append(&apply_btn);
        root.add_overlay(&bottom_bar);

        let playlist = Rc::new(RefCell::new(Vec::new()));
        let current_idx = Rc::new(Cell::new(0));
        let request_gen = Rc::new(Cell::new(0));
        let cancel_token = Rc::new(RefCell::new(None));
        let thumb_cancel_token = Rc::new(RefCell::new(None));
        let prefetch_token = Rc::new(RefCell::new(None));
        let on_activate_cell = Rc::new(RefCell::new(Some(on_activate_wallpaper)));

        // Centered monochrome Wallex logo sweep while loading, or failure + Retry card if load fails
        let center_overlay = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .visible(false)
            .build();
        center_overlay.set_can_target(false);

        let logo_sweep = WallexMonoLogoSweep::new(&paths.assets_dir, &paths.cache_dir);
        center_overlay.append(&logo_sweep);

        let error_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .halign(gtk4::Align::Center)
            .visible(false)
            .build();
        error_box.add_css_class("preview-error-card");
        let error_title = gtk4::Label::new(Some("Unable to load full-resolution wallpaper"));
        error_title.add_css_class("title-4");
        let error_detail_lbl = gtk4::Label::new(Some(""));
        error_detail_lbl.add_css_class("caption");
        error_detail_lbl.set_opacity(0.8);
        error_detail_lbl.set_wrap(true);
        error_detail_lbl.set_max_width_chars(44);
        error_detail_lbl.set_justify(gtk4::Justification::Center);
        let retry_btn = gtk4::Button::with_label("Retry");
        retry_btn.add_css_class("pill-accent");
        retry_btn.set_halign(gtk4::Align::Center);
        error_box.append(&error_title);
        error_box.append(&error_detail_lbl);
        error_box.append(&retry_btn);
        center_overlay.append(&error_box);

        root.add_overlay(&center_overlay);
        root.set_measure_overlay(&center_overlay, false);

        let dash = Self {
            root,
            picture,
            center_overlay,
            logo_sweep,
            error_box,
            error_detail_lbl,
            title_lbl,
            meta_lbl,
            index_pill,
            source_lbl,
            fav_btn: fav_btn.clone(),
            prev_btn: prev_btn.clone(),
            next_btn: next_btn.clone(),
            win_controls,
            playlist,
            current_idx,
            request_gen,
            cancel_token,
            thumb_cancel_token,
            prefetch_token,
            loader,
            paths,
            on_activate_wallpaper: on_activate_cell,
        };

        let d_retry = dash.clone();
        retry_btn.connect_clicked(move |_| d_retry.load_current());

        let d_prev = dash.clone();
        prev_btn.connect_clicked(move |_| d_prev.step(-1));
        let d_next = dash.clone();
        next_btn.connect_clicked(move |_| d_next.step(1));

        let d_fav = dash.clone();
        fav_btn.connect_clicked(move |_| {
            if let Some(wp) = d_fav.current_wallpaper() {
                on_toggle_fav(wp);
            }
        });

        let d_dl = dash.clone();
        dl_btn.connect_clicked(move |_| {
            if let Some(wp) = d_dl.current_wallpaper() {
                on_download(wp);
            }
        });

        let d_apply = dash.clone();
        apply_btn.connect_clicked(move |_| {
            if let Some(wp) = d_apply.current_wallpaper() {
                on_apply(wp);
            }
        });

        dash
    }

    pub fn set_window_control_style(&self, style: WindowControlStyle) {
        self.win_controls.set_style(style);
    }

    pub fn set_reduced_motion(&self, reduced: bool) {
        self.logo_sweep.set_reduced_motion(reduced);
    }

    pub fn cancel_pending(&self) {
        self.request_gen.set(self.request_gen.get().wrapping_add(1));
        if let Some(tok) = self.cancel_token.borrow_mut().take() {
            tok.cancel();
        }
        if let Some(tok) = self.thumb_cancel_token.borrow_mut().take() {
            tok.cancel();
        }
        if let Some(tok) = self.prefetch_token.borrow_mut().take() {
            tok.cancel();
        }
        self.logo_sweep.stop_animation();
        self.center_overlay.set_visible(false);
    }

    pub fn open(&self, item: Wallpaper, list: Vec<Wallpaper>) {
        let effective_list = if list.is_empty() {
            vec![item.clone()]
        } else {
            list
        };
        let idx = effective_list
            .iter()
            .position(|w| w.id == item.id)
            .unwrap_or(0);
        *self.playlist.borrow_mut() = effective_list;
        self.current_idx.set(idx);
        self.load_current();
    }

    pub fn step(&self, delta: isize) {
        let len = self.playlist.borrow().len();
        if len <= 1 {
            return;
        }
        let cur = self.current_idx.get() as isize;
        let next = (cur + delta).rem_euclid(len as isize) as usize;
        self.current_idx.set(next);
        self.load_current();
    }

    pub fn current_wallpaper(&self) -> Option<Wallpaper> {
        let list = self.playlist.borrow();
        list.get(self.current_idx.get()).cloned()
    }

    pub fn sync_favorite_state(&self, wallpaper_id: &str, is_fav: bool) {
        let mut list = self.playlist.borrow_mut();
        for w in list.iter_mut() {
            if w.id == wallpaper_id {
                w.is_favorite = is_fav;
            }
        }
        let cur_matches = list
            .get(self.current_idx.get())
            .map(|w| w.id == wallpaper_id)
            .unwrap_or(false);
        drop(list);
        if cur_matches {
            self.update_fav_button(is_fav);
        }
    }

    fn update_fav_button(&self, is_fav: bool) {
        let box_w = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        let icon = gtk4::Image::from_icon_name(if is_fav {
            "wallex-heart-filled-symbolic"
        } else {
            "wallex-heart-symbolic"
        });
        let lbl = gtk4::Label::new(Some(if is_fav { "Favorited" } else { "Favorite" }));
        box_w.append(&icon);
        box_w.append(&lbl);
        self.fav_btn.set_child(Some(&box_w));
        if is_fav {
            self.fav_btn.add_css_class("pill-active");
        } else {
            self.fav_btn.remove_css_class("pill-active");
        }
    }

    fn target_preview_bounds(&self) -> (u32, u32) {
        let surface = self.root.native().and_then(|n| n.surface());
        let monitor = surface
            .as_ref()
            .and_then(|s| s.display().monitor_at_surface(s))
            .or_else(|| {
                gdk::Display::default()
                    .and_then(|d| d.monitors().item(0))
                    .and_then(|obj| obj.downcast::<gdk::Monitor>().ok())
            });
        if let Some(mon) = monitor {
            let geom = mon.geometry();
            let scale = mon.scale_factor().max(self.root.scale_factor()).max(1);
            compute_preview_target_bounds(geom.width(), geom.height(), scale)
        } else {
            (DEFAULT_PREVIEW_MAX_W, DEFAULT_PREVIEW_MAX_H)
        }
    }

    fn schedule_next_prefetch(&self, max_w: u32, max_h: u32) {
        if let Some(tok) = self.prefetch_token.borrow_mut().take() {
            tok.cancel();
        }
        let next_wp = {
            let list = self.playlist.borrow();
            if list.len() <= 1 {
                None
            } else {
                let next_idx = (self.current_idx.get() + 1) % list.len();
                list.get(next_idx).cloned()
            }
        };
        let Some(next_wp) = next_wp else {
            return;
        };
        let next_path = self.paths.wallpaper_file(&next_wp.filename);
        if self.loader.get_cached_preview(&next_path, max_w, max_h).is_some() {
            return;
        }
        let tok = CancelToken::new();
        *self.prefetch_token.borrow_mut() = Some(tok.clone());
        let rx = self
            .loader
            .request_preview(next_path.clone(), max_w, max_h, tok.clone());
        let loader = self.loader.clone();
        glib::spawn_future_local(async move {
            if let Ok(Ok(tex)) = rx.recv().await {
                if !tok.is_cancelled() {
                    loader.store_cached_preview(&next_path, max_w, max_h, tex);
                }
            }
        });
    }

    fn show_loading_overlay(&self) {
        self.error_box.set_visible(false);
        self.center_overlay.set_can_target(false);
        self.logo_sweep.set_visible(true);
        self.logo_sweep.start_animation();
        self.center_overlay.set_visible(true);
    }

    fn show_error_overlay(&self, err_msg: &str) {
        self.logo_sweep.stop_animation();
        self.logo_sweep.set_visible(false);
        let short_err: String = err_msg.chars().take(120).collect();
        self.error_detail_lbl.set_text(&short_err);
        self.error_box.set_visible(true);
        self.center_overlay.set_can_target(true);
        self.center_overlay.set_visible(true);
    }

    fn hide_center_overlay(&self) {
        self.logo_sweep.stop_animation();
        self.error_box.set_visible(false);
        self.center_overlay.set_can_target(false);
        self.center_overlay.set_visible(false);
    }

    fn load_current(&self) {
        let Some(wp) = self.current_wallpaper() else {
            return;
        };
        let total = self.playlist.borrow().len();
        let pos = self.current_idx.get() + 1;

        self.prev_btn.set_sensitive(total > 1);
        self.next_btn.set_sensitive(total > 1);
        self.index_pill.set_text(&format!("{pos} of {total}"));
        self.title_lbl.set_text(&wp.title);
        self.meta_lbl.set_text(&format!(
            "{} · {} · {} · {} · {}",
            wp.source_badge(),
            wp.dimensions_label(),
            wp.aspect_ratio,
            wp.category,
            format_bytes(wp.file_size_bytes)
        ));
        self.source_lbl
            .set_text(&format!("By {} · {} ({})", wp.author, wp.source_name, wp.license));
        self.update_fav_button(wp.is_favorite);

        if let Some(cb) = self.on_activate_wallpaper.borrow().as_ref() {
            cb(wp.clone());
        }
        if let Some(cur_item) = self.playlist.borrow_mut().get_mut(self.current_idx.get()) {
            cur_item.is_viewed = true;
        }

        // Advance request generation and cancel all previous requests cleanly
        let gen = self.request_gen.get().wrapping_add(1);
        self.request_gen.set(gen);
        if let Some(tok) = self.cancel_token.borrow_mut().take() {
            tok.cancel();
        }
        if let Some(tok) = self.thumb_cancel_token.borrow_mut().take() {
            tok.cancel();
        }
        if let Some(tok) = self.prefetch_token.borrow_mut().take() {
            tok.cancel();
        }

        let path = self.paths.wallpaper_file(&wp.filename);
        let (max_w, max_h) = self.target_preview_bounds();

        if let Some(full) = self.loader.get_cached_preview(&path, max_w, max_h) {
            self.picture.set_paintable(Some(&full));
            trace_log(
                "Preview",
                format!(
                    "attached cached full texture id={} dim={}x{} path={}",
                    wp.id,
                    full.width(),
                    full.height(),
                    path.display()
                ),
            );
            self.hide_center_overlay();
            self.schedule_next_prefetch(max_w, max_h);
            return;
        }

        let full_attached = Rc::new(Cell::new(false));
        let thumb_token = CancelToken::new();
        *self.thumb_cancel_token.borrow_mut() = Some(thumb_token.clone());

        // Keep cached thumbnail visible behind logo when available; otherwise show preview background
        if let Some(thumb) = self.loader.get_cached(&path, TextureKind::Thumbnail) {
            self.picture.set_paintable(Some(&thumb));
        } else {
            self.picture.set_paintable(None::<&gdk::Texture>);
            // Fetch disk/remote thumbnail asynchronously strictly as backdrop while waiting on full-res
            let thumb_rx =
                self.loader
                    .request_texture(path.clone(), TextureKind::Thumbnail, thumb_token.clone());
            let dash_t = self.clone();
            let path_t = path.clone();
            let attached_t = full_attached.clone();
            let tok_t = thumb_token.clone();
            glib::spawn_future_local(async move {
                if let Ok(Ok(thumb)) = thumb_rx.recv().await {
                    if !tok_t.is_cancelled()
                        && dash_t.request_gen.get() == gen
                        && !attached_t.get()
                    {
                        dash_t
                            .loader
                            .store_cached(&path_t, TextureKind::Thumbnail, thumb.clone());
                        dash_t.picture.set_paintable(Some(&thumb));
                    }
                }
            });
        }

        self.show_loading_overlay();

        let token = CancelToken::new();
        *self.cancel_token.borrow_mut() = Some(token.clone());
        let rx = self
            .loader
            .request_preview(path.clone(), max_w, max_h, token.clone());
        let dash = self.clone();
        let wp_for_meta = wp;

        glib::spawn_future_local(async move {
            match rx.recv().await {
                Ok(Ok(tex)) => {
                    if !token.is_cancelled() && dash.request_gen.get() == gen {
                        full_attached.set(true);
                        thumb_token.cancel();
                        dash.loader
                            .store_cached_preview(&path, max_w, max_h, tex.clone());
                        dash.picture.set_paintable(Some(&tex));
                        if wp_for_meta.width == 0 || wp_for_meta.height == 0 {
                            let tw = tex.width();
                            let th = tex.height();
                            dash.meta_lbl.set_text(&format!(
                                "{} · {} × {} · {} · {} · {}",
                                wp_for_meta.source_badge(),
                                tw,
                                th,
                                wp_for_meta.aspect_ratio,
                                wp_for_meta.category,
                                format_bytes(wp_for_meta.file_size_bytes)
                            ));
                        }
                        trace_log(
                            "Preview",
                            format!(
                                "attached full texture id={} dim={}x{} path={}",
                                wp_for_meta.id,
                                tex.width(),
                                tex.height(),
                                path.display()
                            ),
                        );
                        // Hide centered monochrome logo + animation ONLY after full-res image attaches
                        dash.hide_center_overlay();
                        dash.schedule_next_prefetch(max_w, max_h);
                    }
                }
                Ok(Err(err)) => {
                    if !token.is_cancelled() && dash.request_gen.get() == gen {
                        thumb_token.cancel();
                        trace_log(
                            "Preview",
                            format!("full-res preview failed path={}: {err}", path.display()),
                        );
                        dash.show_error_overlay(&err);
                    }
                }
                Err(_) => {
                    if !token.is_cancelled() && dash.request_gen.get() == gen {
                        thumb_token.cancel();
                        dash.show_error_overlay("Preview load interrupted");
                    }
                }
            }
        });
    }
}
