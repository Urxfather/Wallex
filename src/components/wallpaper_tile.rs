use crate::services::{CancelToken, ImageLoaderService, TextureKind};
use crate::utils::diagnostics::trace_log;
use crate::utils::color::{RgbaColor, SidebarPalette};
use crate::wallpaper::Wallpaper;
use gtk4::gdk;
use gtk4::glib;
use gtk4::graphene;
use gtk4::gsk;
use gtk4::pango;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

const HOVER_DURATION_US: i64 = 180_000; // 180ms smooth GPU hover transition
const HOVER_SCALE_MAX: f64 = 1.055; // Subtle 1.055x enlargement over neighbours

mod imp {
    use super::*;

    pub struct WallpaperTile {
        pub wallpaper: RefCell<Option<Wallpaper>>,
        pub image_path: RefCell<Option<PathBuf>>,
        pub texture: RefCell<Option<gdk::Texture>>,
        pub cancel_token: RefCell<Option<CancelToken>>,
        pub hover_progress: Cell<f64>,
        pub hover_start_val: Cell<f64>,
        pub hover_target_val: Cell<f64>,
        pub hover_start_us: Cell<i64>,
        pub tick_id: RefCell<Option<gtk4::TickCallbackId>>,
        pub reduced_motion: Cell<bool>,
        pub selected: Cell<bool>,
        pub show_new_badge: Cell<bool>,
        pub fav_btn: RefCell<Option<gtk4::Button>>,
        pub fav_icon: RefCell<Option<gtk4::Image>>,
        pub fav_count_lbl: RefCell<Option<gtk4::Label>>,
        pub on_open: RefCell<Option<Rc<dyn Fn(Wallpaper)>>>,
        pub on_select: RefCell<Option<Rc<dyn Fn(Wallpaper)>>>,
        pub on_toggle_fav: RefCell<Option<Rc<dyn Fn(String)>>>,
        pub on_hover_enter: RefCell<Option<Rc<dyn Fn(String, PathBuf)>>>,
        pub on_hover_leave: RefCell<Option<Rc<dyn Fn(String)>>>,
        pub on_texture_ready: RefCell<Option<Rc<dyn Fn()>>>,
    }

    impl Default for WallpaperTile {
        fn default() -> Self {
            Self {
                wallpaper: RefCell::new(None),
                image_path: RefCell::new(None),
                texture: RefCell::new(None),
                cancel_token: RefCell::new(None),
                hover_progress: Cell::new(0.0),
                hover_start_val: Cell::new(0.0),
                hover_target_val: Cell::new(0.0),
                hover_start_us: Cell::new(0),
                tick_id: RefCell::new(None),
                reduced_motion: Cell::new(false),
                selected: Cell::new(false),
                show_new_badge: Cell::new(false),
                fav_btn: RefCell::new(None),
                fav_icon: RefCell::new(None),
                fav_count_lbl: RefCell::new(None),
                on_open: RefCell::new(None),
                on_select: RefCell::new(None),
                on_toggle_fav: RefCell::new(None),
                on_hover_enter: RefCell::new(None),
                on_hover_leave: RefCell::new(None),
                on_texture_ready: RefCell::new(None),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WallpaperTile {
        const NAME: &'static str = "WallexWallpaperTile";
        type Type = super::WallpaperTile;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("wallex-tile");
        }
    }

    impl ObjectImpl for WallpaperTile {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            // Essential: allow scaled hover card & shadow to draw cleanly above neighbouring tiles!
            obj.set_overflow(gtk4::Overflow::Visible);
            obj.set_cursor_from_name(Some("pointer"));
            obj.set_focusable(true);
            obj.setup_overlay_controls();
            obj.setup_controllers();
        }

        fn dispose(&self) {
            if let Some(id) = self.tick_id.borrow_mut().take() {
                id.remove();
            }
            if let Some(tok) = self.cancel_token.borrow_mut().take() {
                tok.cancel();
            }
            if let Some(btn) = self.fav_btn.borrow_mut().take() {
                btn.unparent();
            }
        }
    }

    impl WidgetImpl for WallpaperTile {
        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(btn) = self.fav_btn.borrow().as_ref() {
                let (_, nat_w, _, _) = btn.measure(gtk4::Orientation::Horizontal, -1);
                let (_, nat_h, _, _) = btn.measure(gtk4::Orientation::Vertical, -1);
                let bw = nat_w.max(50);
                let bh = nat_h.max(24);
                let margin = 8;
                let x = (width - bw - margin).max(4);
                let y = (height - bh - margin).max(4);
                btn.allocate(bw, bh, baseline, Some(gsk::Transform::new().translate(&graphene::Point::new(x as f32, y as f32))));
            }
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let w = obj.width() as f32;
            let h = obj.height() as f32;
            if w <= 2.0 || h <= 2.0 {
                return;
            }

            let hp = self.hover_progress.get();
            let scale = if self.reduced_motion.get() {
                1.0
            } else {
                1.0 + (HOVER_SCALE_MAX - 1.0) * hp
            } as f32;

            snapshot.save();
            if (scale - 1.0).abs() > 0.0005 {
                snapshot.translate(&graphene::Point::new(w * 0.5, h * 0.5));
                snapshot.scale(scale, scale);
                snapshot.translate(&graphene::Point::new(-w * 0.5, -h * 0.5));
            }

            let rect = graphene::Rect::new(0.0, 0.0, w, h);
            let corner_radius = 12.0;
            let rounded = gsk::RoundedRect::from_rect(rect, corner_radius);

            // Soft elevation drop shadow on hover (GPU outset shadow)
            if hp > 0.01 {
                let shadow_col = RgbaColor::new(0.0, 0.0, 0.0, (0.48 * hp) as f32).to_gdk();
                snapshot.append_outset_shadow(
                    &rounded,
                    &shadow_col,
                    0.0,
                    (10.0 * hp) as f32,
                    (2.0 * hp) as f32,
                    (22.0 * hp) as f32,
                );
            }

            snapshot.push_rounded_clip(&rounded);

            // Wallpaper Texture or Palette Placeholder
            if let Some(tex) = self.texture.borrow().as_ref() {
                let tw = tex.width() as f32;
                let th = tex.height() as f32;
                if tw > 0.0 && th > 0.0 {
                    // Aspect-fill cover crop cleanly inside rounded bounds
                    let scale_cover = (w / tw).max(h / th);
                    let dw = tw * scale_cover;
                    let dh = th * scale_cover;
                    let dx = (w - dw) * 0.5;
                    let dy = (h - dh) * 0.5;
                    snapshot.append_texture(tex, &graphene::Rect::new(dx, dy, dw, dh));
                }
            } else {
                let pal = self
                    .wallpaper
                    .borrow()
                    .as_ref()
                    .and_then(|wp| wp.palette)
                    .unwrap_or_else(SidebarPalette::neutral_dark);
                let stops = [
                    gsk::ColorStop::new(0.0, pal.top.to_gdk()),
                    gsk::ColorStop::new(1.0, pal.bottom.to_gdk()),
                ];
                snapshot.append_linear_gradient(
                    &rect,
                    &graphene::Point::new(0.0, 0.0),
                    &graphene::Point::new(w, h),
                    &stops,
                );
            }

            // Subtle bottom gradient scrim so favorite pill & hover metadata stay legible
            let scrim_h = (h * 0.42).min(90.0);
            let scrim_rect = graphene::Rect::new(0.0, h - scrim_h, w, scrim_h);
            let scrim_alpha = 0.38 + (0.24 * hp as f32);
            let scrim_stops = [
                gsk::ColorStop::new(0.0, RgbaColor::new(0.0, 0.0, 0.0, 0.0).to_gdk()),
                gsk::ColorStop::new(1.0, RgbaColor::new(0.0, 0.0, 0.0, scrim_alpha).to_gdk()),
            ];
            snapshot.append_linear_gradient(
                &scrim_rect,
                &graphene::Point::new(0.0, h - scrim_h),
                &graphene::Point::new(0.0, h),
                &scrim_stops,
            );

            // Persistent "New" pill badge top-left when newly ingested (<7d) and unviewed
            let mut new_pill_end_x = 10.0_f32;
            if self.show_new_badge.get() {
                let pango_ctx = obj.pango_context();
                let new_layout = pango::Layout::new(&pango_ctx);
                new_layout.set_text("New");
                let mut nfd = pango::FontDescription::new();
                nfd.set_size(9 * pango::SCALE);
                nfd.set_weight(pango::Weight::Bold);
                new_layout.set_font_description(Some(&nfd));
                let (ntw, nth) = new_layout.pixel_size();
                let nw = ntw as f32 + 14.0;
                let nh = nth as f32 + 8.0;
                if 10.0 + nw <= w - 10.0 {
                    let n_rect = graphene::Rect::new(10.0, 10.0, nw, nh);
                    let n_rr = gsk::RoundedRect::from_rect(n_rect, nh * 0.5);
                    snapshot.push_rounded_clip(&n_rr);
                    snapshot.append_color(
                        &RgbaColor::new(0.24, 0.44, 0.94, 0.88).to_gdk(),
                        &n_rect,
                    );
                    snapshot.pop();
                    snapshot.append_border(
                        &n_rr,
                        &[1.0; 4],
                        &[RgbaColor::new(1.0, 1.0, 1.0, 0.26).to_gdk(); 4],
                    );
                    snapshot.save();
                    snapshot.translate(&graphene::Point::new(17.0, 14.0));
                    snapshot.append_layout(
                        &new_layout,
                        &RgbaColor::new(1.0, 1.0, 1.0, 0.98).to_gdk(),
                    );
                    snapshot.restore();
                    new_pill_end_x = 10.0 + nw;
                }
            }

            // Hover-only subtle top-left resolution & bottom-left title badge (clean, minimal clutter!)
            if hp > 0.04 {
                if let Some(wp) = self.wallpaper.borrow().as_ref() {
                    let alpha = hp as f32;
                    let res_label = wp.resolution_label();
                    let pango_ctx = obj.pango_context();

                    // Resolution pill top-left (offset beside "New" badge if present) + Source pill top-right
                    let res_layout = pango::Layout::new(&pango_ctx);
                    res_layout.set_text(&res_label);
                    let mut fd = pango::FontDescription::new();
                    fd.set_size(9 * pango::SCALE);
                    fd.set_weight(pango::Weight::Bold);
                    res_layout.set_font_description(Some(&fd));
                    let (tw, th) = res_layout.pixel_size();
                    let pill_w = tw as f32 + 16.0;
                    let pill_h = th as f32 + 8.0;
                    let res_x = if new_pill_end_x > 10.0 {
                        new_pill_end_x + 6.0
                    } else {
                        10.0
                    };
                    let mut left_end_x = new_pill_end_x;
                    if res_x + pill_w <= w - 10.0 {
                        let pill_rect = graphene::Rect::new(res_x, 10.0, pill_w, pill_h);
                        let pill_rr = gsk::RoundedRect::from_rect(pill_rect, pill_h * 0.5);
                        snapshot.push_rounded_clip(&pill_rr);
                        snapshot.append_color(
                            &RgbaColor::new(0.06, 0.06, 0.09, 0.68 * alpha).to_gdk(),
                            &pill_rect,
                        );
                        snapshot.pop();
                        snapshot.save();
                        snapshot.translate(&graphene::Point::new(res_x + 8.0, 14.0));
                        snapshot.append_layout(
                            &res_layout,
                            &RgbaColor::new(1.0, 1.0, 1.0, 0.94 * alpha).to_gdk(),
                        );
                        snapshot.restore();
                        left_end_x = res_x + pill_w;
                    }

                    // Source identification badge top-right
                    let src_label = wp.source_badge();
                    let src_layout = pango::Layout::new(&pango_ctx);
                    src_layout.set_text(src_label);
                    src_layout.set_font_description(Some(&fd));
                    let (stw, sth) = src_layout.pixel_size();
                    let sp_w = stw as f32 + 16.0;
                    let sp_h = sth as f32 + 8.0;
                    let sp_x = (w - sp_w - 10.0).max(left_end_x + 8.0);
                    if sp_x + sp_w <= w - 4.0 {
                        let sp_rect = graphene::Rect::new(sp_x, 10.0, sp_w, sp_h);
                        let sp_rr = gsk::RoundedRect::from_rect(sp_rect, sp_h * 0.5);
                        let sp_bg = match wp.collection.as_str() {
                            "my_media" => RgbaColor::new(0.10, 0.45, 0.34, 0.78 * alpha),
                            "community" => RgbaColor::new(0.45, 0.22, 0.72, 0.76 * alpha),
                            _ => RgbaColor::new(0.06, 0.06, 0.09, 0.68 * alpha),
                        };
                        snapshot.push_rounded_clip(&sp_rr);
                        snapshot.append_color(&sp_bg.to_gdk(), &sp_rect);
                        snapshot.pop();
                        snapshot.save();
                        snapshot.translate(&graphene::Point::new(sp_x + 8.0, 14.0));
                        snapshot.append_layout(
                            &src_layout,
                            &RgbaColor::new(1.0, 1.0, 1.0, 0.94 * alpha).to_gdk(),
                        );
                        snapshot.restore();
                    }

                    // Title caption bottom-left
                    let title_layout = pango::Layout::new(&pango_ctx);
                    title_layout.set_text(&wp.title);
                    title_layout.set_ellipsize(pango::EllipsizeMode::End);
                    title_layout.set_width(((w - 86.0).max(40.0) * pango::SCALE as f32) as i32);
                    let mut tfd = pango::FontDescription::new();
                    tfd.set_size(11 * pango::SCALE);
                    tfd.set_weight(pango::Weight::Semibold);
                    title_layout.set_font_description(Some(&tfd));
                    let (_, l_h) = title_layout.pixel_size();
                    snapshot.save();
                    snapshot.translate(&graphene::Point::new(12.0, h - l_h as f32 - 12.0));
                    snapshot.append_layout(
                        &title_layout,
                        &RgbaColor::new(1.0, 1.0, 1.0, 0.95 * alpha).to_gdk(),
                    );
                    snapshot.restore();
                }
            }

            // Crisp border highlight on hover or active selection
            if self.selected.get() || hp > 0.02 {
                let border_col = if self.selected.get() {
                    RgbaColor::new(0.32, 0.56, 1.0, 0.92)
                } else {
                    RgbaColor::new(1.0, 1.0, 1.0, (0.28 * hp) as f32)
                };
                let widths = [if self.selected.get() { 2.2 } else { 1.2 }; 4];
                snapshot.append_border(&rounded, &widths, &[border_col.to_gdk(); 4]);
            }

            snapshot.pop(); // rounded clip

            // Draw favorite pill button child scaled along with the tile
            if let Some(btn) = self.fav_btn.borrow().as_ref() {
                obj.snapshot_child(btn, snapshot);
            }

            snapshot.restore();
        }
    }
}

glib::wrapper! {
    pub struct WallpaperTile(ObjectSubclass<imp::WallpaperTile>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl WallpaperTile {
    pub fn new() -> Self {
        glib::Object::new()
    }

    fn setup_overlay_controls(&self) {
        let imp = self.imp();
        let btn = gtk4::Button::new();
        btn.set_has_frame(false);
        btn.set_can_focus(false);
        btn.add_css_class("tile-fav-pill");

        let inner = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .valign(gtk4::Align::Center)
            .build();
        let icon = gtk4::Image::from_icon_name("wallex-heart-filled-symbolic");
        icon.set_pixel_size(12);
        let count_lbl = gtk4::Label::new(Some("0"));

        inner.append(&icon);
        inner.append(&count_lbl);
        btn.set_child(Some(&inner));

        let tile_weak = self.downgrade();
        btn.connect_clicked(move |_| {
            if let Some(tile) = tile_weak.upgrade() {
                let id_opt = tile.imp().wallpaper.borrow().as_ref().map(|w| w.id.clone());
                if let Some(id) = id_opt {
                    if let Some(cb) = tile.imp().on_toggle_fav.borrow().as_ref() {
                        cb(id);
                    }
                }
            }
        });

        btn.set_parent(self);
        *imp.fav_btn.borrow_mut() = Some(btn);
        *imp.fav_icon.borrow_mut() = Some(icon);
        *imp.fav_count_lbl.borrow_mut() = Some(count_lbl);
    }

    fn setup_controllers(&self) {
        let motion = gtk4::EventControllerMotion::new();
        let tile_weak_enter = self.downgrade();
        motion.connect_enter(move |_, _, _| {
            if let Some(t) = tile_weak_enter.upgrade() {
                t.set_hovered(true);
                let imp = t.imp();
                if let (Some(wp), Some(path), Some(cb)) = (
                    imp.wallpaper.borrow().as_ref(),
                    imp.image_path.borrow().as_ref(),
                    imp.on_hover_enter.borrow().as_ref(),
                ) {
                    cb(wp.id.clone(), path.clone());
                }
            }
        });
        let tile_weak_leave = self.downgrade();
        motion.connect_leave(move |_| {
            if let Some(t) = tile_weak_leave.upgrade() {
                t.set_hovered(false);
                let imp = t.imp();
                if let (Some(wp), Some(cb)) = (
                    imp.wallpaper.borrow().as_ref(),
                    imp.on_hover_leave.borrow().as_ref(),
                ) {
                    cb(wp.id.clone());
                }
            }
        });
        self.add_controller(motion);

        // Single click selects + opens Preview; secondary click selects without opening
        let click = gtk4::GestureClick::new();
        click.set_button(0);
        let tile_weak_click = self.downgrade();
        click.connect_released(move |gesture, n_press, x, y| {
            let Some(tile) = tile_weak_click.upgrade() else {
                return;
            };
            // Ignore clicks that landed inside the favorite pill button
            if let Some(fav_btn) = tile.imp().fav_btn.borrow().as_ref() {
                if let Some(picked) = tile.pick(x, y, gtk4::PickFlags::DEFAULT) {
                    if picked == *fav_btn || picked.is_ancestor(fav_btn) {
                        return;
                    }
                }
            }
            let btn = gesture.current_button();
            let wp_opt = tile.imp().wallpaper.borrow().clone();
            let Some(wp) = wp_opt else {
                return;
            };
            if let Some(sel_cb) = tile.imp().on_select.borrow().as_ref() {
                sel_cb(wp.clone());
            }
            if btn == gtk4::gdk::BUTTON_PRIMARY && n_press >= 1 {
                if let Some(open_cb) = tile.imp().on_open.borrow().as_ref() {
                    open_cb(wp);
                }
            }
        });
        self.add_controller(click);
    }

    pub fn set_callbacks(
        &self,
        on_open: Rc<dyn Fn(Wallpaper)>,
        on_select: Rc<dyn Fn(Wallpaper)>,
        on_toggle_fav: Rc<dyn Fn(String)>,
    ) {
        let imp = self.imp();
        *imp.on_open.borrow_mut() = Some(on_open);
        *imp.on_select.borrow_mut() = Some(on_select);
        *imp.on_toggle_fav.borrow_mut() = Some(on_toggle_fav);
    }

    pub fn set_hover_callbacks(
        &self,
        on_hover_enter: Rc<dyn Fn(String, PathBuf)>,
        on_hover_leave: Rc<dyn Fn(String)>,
    ) {
        let imp = self.imp();
        *imp.on_hover_enter.borrow_mut() = Some(on_hover_enter);
        *imp.on_hover_leave.borrow_mut() = Some(on_hover_leave);
    }

    pub fn set_on_texture_ready(&self, cb: Rc<dyn Fn()>) {
        *self.imp().on_texture_ready.borrow_mut() = Some(cb);
    }

    pub fn bind(
        &self,
        wallpaper: Wallpaper,
        image_path: PathBuf,
        loader: &ImageLoaderService,
        selected: bool,
        reduced_motion: bool,
    ) {
        let imp = self.imp();
        let wallpaper_id = wallpaper.id.clone();
        imp.reduced_motion.set(reduced_motion);
        imp.selected.set(selected);

        // Cancel any previous pending async decode for recycled tile
        if let Some(old_tok) = imp.cancel_token.borrow_mut().take() {
            old_tok.cancel();
        }

        let same_id = imp
            .wallpaper
            .borrow()
            .as_ref()
            .map(|w| w.id == wallpaper.id)
            .unwrap_or(false);

        if !same_id {
            *imp.texture.borrow_mut() = None;
            imp.hover_progress.set(0.0);
            imp.hover_target_val.set(0.0);
        }

        if let Some(lbl) = imp.fav_count_lbl.borrow().as_ref() {
            let display_count = wallpaper.likes_count + if wallpaper.is_favorite { 1 } else { 0 };
            lbl.set_text(&display_count.to_string());
        }
        if let Some(btn) = imp.fav_btn.borrow().as_ref() {
            if wallpaper.is_favorite {
                btn.add_css_class("is-fav");
            } else {
                btn.remove_css_class("is-fav");
            }
        }
        if let Some(icon) = imp.fav_icon.borrow().as_ref() {
            icon.set_icon_name(Some("wallex-heart-filled-symbolic"));
        }

        imp.show_new_badge.set(wallpaper.is_new());
        *imp.image_path.borrow_mut() = Some(image_path.clone());
        *imp.wallpaper.borrow_mut() = Some(wallpaper);

        if let Some(cached) = loader.get_cached(&image_path, TextureKind::Thumbnail) {
            *imp.texture.borrow_mut() = Some(cached);
            self.queue_draw();
            if let Some(cb) = imp.on_texture_ready.borrow().as_ref() {
                cb();
            }
            return;
        }

        let token = CancelToken::new();
        *imp.cancel_token.borrow_mut() = Some(token.clone());
        let rx = loader.request_texture(image_path.clone(), TextureKind::Thumbnail, token.clone());
        let loader_clone = loader.clone();
        let tile_weak = self.downgrade();
        let remote_image = image_path.to_string_lossy().starts_with("https://");

        glib::spawn_future_local(async move {
            match rx.recv().await {
                Ok(Ok(tex)) => {
                    if !token.is_cancelled() {
                        loader_clone.store_cached(&image_path, TextureKind::Thumbnail, tex.clone());
                        if let Some(tile) = tile_weak.upgrade() {
                            if remote_image {
                                trace_log(
                                    "ImageLoader",
                                    format!(
                                        "tile texture attached id={wallpaper_id} tex={}x{} fmt={:?}",
                                        tex.width(),
                                        tex.height(),
                                        tex.format()
                                    ),
                                );
                            }
                            *tile.imp().texture.borrow_mut() = Some(tex);
                            tile.queue_draw();
                            if let Some(cb) = tile.imp().on_texture_ready.borrow().as_ref() {
                                cb();
                            }
                        }
                    } else if remote_image {
                        trace_log(
                            "ImageLoader",
                            format!("tile texture dropped (cancelled) id={wallpaper_id}"),
                        );
                    }
                }
                Ok(Err(error)) if remote_image => {
                    trace_log(
                        "ImageLoader",
                        format!("remote thumbnail failed id={wallpaper_id}: {error}"),
                    );
                }
                Err(error) if remote_image => {
                    trace_log(
                        "ImageLoader",
                        format!("remote thumbnail channel failed id={wallpaper_id}: {error}"),
                    );
                }
                _ => {}
            }
        });

        self.queue_draw();
    }

    pub fn unbind(&self) {
        let imp = self.imp();
        if let Some(old_tok) = imp.cancel_token.borrow_mut().take() {
            old_tok.cancel();
        }
        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }
        if imp.hover_target_val.get() > 0.5 {
            if let (Some(wp), Some(cb)) = (
                imp.wallpaper.borrow().as_ref(),
                imp.on_hover_leave.borrow().as_ref(),
            ) {
                cb(wp.id.clone());
            }
        }
        imp.hover_progress.set(0.0);
        imp.hover_target_val.set(0.0);
        imp.show_new_badge.set(false);
        *imp.texture.borrow_mut() = None;
        *imp.image_path.borrow_mut() = None;
        *imp.wallpaper.borrow_mut() = None;
    }

    pub fn set_viewed(&self, viewed: bool) {
        let imp = self.imp();
        if let Some(wp) = imp.wallpaper.borrow_mut().as_mut() {
            wp.is_viewed = viewed;
        }
        if viewed && imp.show_new_badge.replace(false) {
            self.queue_draw();
        }
    }

    pub fn set_selected(&self, selected: bool) {
        if self.imp().selected.get() != selected {
            self.imp().selected.set(selected);
            self.queue_draw();
        }
    }

    pub fn hover_progress(&self) -> f64 {
        self.imp().hover_progress.get()
    }

    pub fn set_hover_immediate(&self, progress: f64) {
        let imp = self.imp();
        let p = progress.clamp(0.0, 1.0);
        imp.hover_progress.set(p);
        imp.hover_target_val.set(p);
        self.queue_draw();
        if let Some(parent) = self.parent() {
            parent.queue_draw();
        }
    }

    pub fn wallpaper_id(&self) -> Option<String> {
        self.imp().wallpaper.borrow().as_ref().map(|w| w.id.clone())
    }

    fn set_hovered(&self, hovered: bool) {
        let imp = self.imp();
        let target = if hovered { 1.0 } else { 0.0 };
        if (imp.hover_target_val.get() - target).abs() < 0.001 {
            return;
        }

        if imp.reduced_motion.get() {
            imp.hover_target_val.set(target);
            imp.hover_progress.set(target);
            self.queue_draw();
            if let Some(parent) = self.parent() {
                parent.queue_draw();
            }
            return;
        }

        imp.hover_start_val.set(imp.hover_progress.get());
        imp.hover_target_val.set(target);
        imp.hover_start_us.set(-1);

        if imp.tick_id.borrow().is_none() {
            let id = self.add_tick_callback(|tile, clock| {
                let imp = tile.imp();
                let now = clock.frame_time();
                let mut start = imp.hover_start_us.get();
                if start < 0 {
                    start = now;
                    imp.hover_start_us.set(start);
                }
                let elapsed = (now - start).max(0);
                let frac = (elapsed as f64 / HOVER_DURATION_US as f64).clamp(0.0, 1.0);
                // Smooth cubic ease-out
                let eased = 1.0 - (1.0 - frac).powi(3);
                let s = imp.hover_start_val.get();
                let t = imp.hover_target_val.get();
                let val = s + (t - s) * eased;
                imp.hover_progress.set(val);

                // Redraw both tile and parent grid so z-order pass paints hovered tile on top
                tile.queue_draw();
                if let Some(parent) = tile.parent() {
                    parent.queue_draw();
                }

                if frac >= 1.0 {
                    *imp.tick_id.borrow_mut() = None;
                    glib::ControlFlow::Break
                } else {
                    glib::ControlFlow::Continue
                }
            });
            *imp.tick_id.borrow_mut() = Some(id);
        }
    }
}

impl Default for WallpaperTile {
    fn default() -> Self {
        Self::new()
    }
}
