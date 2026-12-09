use crate::navigation::AppRoute;
use crate::utils::color::{oklab_multi_stops, RgbaColor, SidebarPalette};
use gtk4::gdk;
use gtk4::glib;
use gtk4::graphene;
use gtk4::gsk;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;

const SIDEBAR_WIDTH: i32 = 188;

mod imp {
    use super::*;

    pub struct WallexSidebar {
        pub content_box: RefCell<Option<gtk4::Box>>,
        pub nav_buttons: RefCell<HashMap<AppRoute, gtk4::Button>>,
        pub current_palette: Cell<SidebarPalette>,
        pub start_palette: Cell<SidebarPalette>,
        pub target_palette: Cell<SidebarPalette>,
        pub prev_backdrop: RefCell<Option<gdk::Texture>>,
        pub target_backdrop: RefCell<Option<gdk::Texture>>,
        pub backdrop_start_mix: Cell<f32>,
        pub backdrop_mix: Cell<f32>,
        pub anim_start_us: Cell<i64>,
        pub anim_duration_us: Cell<i64>,
        pub animating: Cell<bool>,
        pub tick_id: RefCell<Option<gtk4::TickCallbackId>>,
        pub dynamic_enabled: Cell<bool>,
        pub reduced_motion: Cell<bool>,
        pub light_mode: Cell<bool>,
    }

    impl Default for WallexSidebar {
        fn default() -> Self {
            Self {
                content_box: RefCell::new(None),
                nav_buttons: RefCell::new(HashMap::new()),
                current_palette: Cell::new(SidebarPalette::neutral_dark()),
                start_palette: Cell::new(SidebarPalette::neutral_dark()),
                target_palette: Cell::new(SidebarPalette::neutral_dark()),
                prev_backdrop: RefCell::new(None),
                target_backdrop: RefCell::new(None),
                backdrop_start_mix: Cell::new(0.0),
                backdrop_mix: Cell::new(1.0),
                anim_start_us: Cell::new(0),
                anim_duration_us: Cell::new(250_000),
                animating: Cell::new(false),
                tick_id: RefCell::new(None),
                dynamic_enabled: Cell::new(true),
                reduced_motion: Cell::new(false),
                light_mode: Cell::new(false),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WallexSidebar {
        const NAME: &'static str = "WallexSidebar";
        type Type = super::WallexSidebar;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk4::BinLayout>();
            klass.set_css_name("wallex-sidebar");
        }
    }

    impl ObjectImpl for WallexSidebar {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            // Fixed constant sidebar width (~188px) that never shrinks or expands across pages
            obj.set_width_request(SIDEBAR_WIDTH);
            obj.set_hexpand(false);
            obj.set_halign(gtk4::Align::Start);
            obj.set_vexpand(true);
            obj.set_overflow(gtk4::Overflow::Hidden);
        }

        fn dispose(&self) {
            if let Some(id) = self.tick_id.borrow_mut().take() {
                id.remove();
            }
            if let Some(child) = self.content_box.borrow_mut().take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for WallexSidebar {
        fn measure(&self, orientation: gtk4::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk4::Orientation::Horizontal {
                (SIDEBAR_WIDTH, SIDEBAR_WIDTH, -1, -1)
            } else if let Some(child) = self.content_box.borrow().as_ref() {
                child.measure(orientation, for_size)
            } else {
                (0, 0, -1, -1)
            }
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let w = obj.width() as f32;
            let h = obj.height() as f32;
            if w <= 1.0 || h <= 1.0 {
                return;
            }

            let is_tiled = obj
                .root()
                .and_downcast::<gtk4::Window>()
                .map(|win| win.is_maximized() || win.is_fullscreen())
                .unwrap_or(false);
            let corner_r = if is_tiled { 0.0f32 } else { 8.0f32 };

            let bounds = graphene::Rect::new(0.0, 0.0, w, h);
            let sidebar_rr = gsk::RoundedRect::new(
                bounds,
                graphene::Size::new(corner_r, corner_r),
                graphene::Size::new(0.0, 0.0),
                graphene::Size::new(0.0, 0.0),
                graphene::Size::new(corner_r, corner_r),
            );
            snapshot.push_rounded_clip(&sidebar_rr);

            let pal = self.current_palette.get();
            let light = self.light_mode.get();

            // Layer 1: Vertical base gradient interpolated in OKLab (dark tinted charcoal top -> deeper bottom tint)
            let base_gsk_stops: Vec<gsk::ColorStop> = if light {
                oklab_multi_stops(
                    &[
                        (0.0, pal.top),
                        (0.50, pal.mid),
                        (1.0, pal.bottom),
                    ],
                    10,
                )
                .into_iter()
                .map(|(t, c)| gsk::ColorStop::new(t, c.to_gdk()))
                .collect()
            } else {
                let base_top = pal.top.oklab_shape(0.12, 0.16, 0.60, 0.99);
                let base_mid = pal.mid.oklab_shape(0.15, 0.21, 0.72, 0.99);
                let base_bot = pal.bottom.oklab_shape(0.19, 0.27, 0.85, 0.99);
                oklab_multi_stops(
                    &[
                        (0.0, base_top),
                        (0.52, base_mid),
                        (1.0, base_bot),
                    ],
                    10,
                )
                .into_iter()
                .map(|(t, c)| gsk::ColorStop::new(t, c.to_gdk()))
                .collect()
            };
            snapshot.append_linear_gradient(
                &bounds,
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(0.0, h),
                &base_gsk_stops,
            );

            // Subtle crossfaded pre-blurred wallpaper texture behind ambient glow blobs
            if self.dynamic_enabled.get() {
                let mix = self.backdrop_mix.get().clamp(0.0, 1.0);
                let refraction_alpha = if light { 0.12 } else { 0.18 };
                if let Some(prev) = self.prev_backdrop.borrow().as_ref() {
                    if mix < 0.995 {
                        snapshot.push_opacity((refraction_alpha * (1.0 - mix)) as f64);
                        snapshot.append_scaled_texture(
                            prev,
                            gsk::ScalingFilter::Linear,
                            &bounds,
                        );
                        snapshot.pop();
                    }
                }
                if let Some(target) = self.target_backdrop.borrow().as_ref() {
                    if mix > 0.005 {
                        snapshot.push_opacity((refraction_alpha * mix) as f64);
                        snapshot.append_scaled_texture(
                            target,
                            gsk::ScalingFilter::Linear,
                            &bounds,
                        );
                        snapshot.pop();
                    }
                }
            }

            let (_, ma, mb) = pal.mid.to_oklab();
            let (_, ba, bb) = pal.bottom.to_oklab();
            let is_neutral_pal = !light
                && (ma * ma + mb * mb).sqrt() < 0.036
                && (ba * ba + bb * bb).sqrt() < 0.036;

            // Layer 2: Glow blob 1 — luminous middle-lower radial glow (35% w, 62% h; OKLab L ~0.45..0.55)
            let blob1_core = if light {
                pal.glow_primary
            } else if is_neutral_pal {
                pal.mid.oklab_shape(0.34, 0.44, 0.90, 0.56)
            } else {
                pal.mid.oklab_shape(0.45, 0.55, 1.40, 0.72)
            };
            let blob1_edge = RgbaColor::new(blob1_core.r, blob1_core.g, blob1_core.b, 0.0);
            let glow1_stops: Vec<gsk::ColorStop> = oklab_multi_stops(
                &[
                    (0.0, blob1_core),
                    (0.45, RgbaColor::new(blob1_core.r, blob1_core.g, blob1_core.b, blob1_core.a * 0.48)),
                    (1.0, blob1_edge),
                ],
                10,
            )
            .into_iter()
            .map(|(t, c)| gsk::ColorStop::new(t, c.to_gdk()))
            .collect();
            snapshot.append_radial_gradient(
                &bounds,
                &graphene::Point::new(w * 0.35, h * 0.62),
                w * 1.0,
                h * 0.45,
                0.0,
                1.0,
                &glow1_stops,
            );

            // Layer 3: Glow blob 2 — deep rich bottom accent glow (70% w, 100% h; OKLab L ~0.30..0.38)
            let blob2_core = if light {
                pal.glow_secondary
            } else if is_neutral_pal {
                pal.bottom.oklab_shape(0.20, 0.26, 0.85, 0.54)
            } else {
                pal.bottom.oklab_shape(0.30, 0.38, 1.15, 0.74)
            };
            let blob2_edge = RgbaColor::new(blob2_core.r, blob2_core.g, blob2_core.b, 0.0);
            let glow2_stops: Vec<gsk::ColorStop> = oklab_multi_stops(
                &[
                    (0.0, blob2_core),
                    (0.50, RgbaColor::new(blob2_core.r, blob2_core.g, blob2_core.b, blob2_core.a * 0.45)),
                    (1.0, blob2_edge),
                ],
                10,
            )
            .into_iter()
            .map(|(t, c)| gsk::ColorStop::new(t, c.to_gdk()))
            .collect();
            snapshot.append_radial_gradient(
                &bounds,
                &graphene::Point::new(w * 0.70, h),
                w * 0.90,
                h * 0.48,
                0.0,
                1.0,
                &glow2_stops,
            );

            // Layer 4: Top dark fade — rgba(10,8,12,0.55) at top fading smoothly to 0 at 35% height
            if !light {
                let top_fade_rect = graphene::Rect::new(0.0, 0.0, w, h * 0.35);
                let top_fade_stops = [
                    gsk::ColorStop::new(0.0, RgbaColor::from_u8(10, 8, 12, 140).to_gdk()),
                    gsk::ColorStop::new(0.60, RgbaColor::from_u8(10, 8, 12, 58).to_gdk()),
                    gsk::ColorStop::new(1.0, RgbaColor::from_u8(10, 8, 12, 0).to_gdk()),
                ];
                snapshot.append_linear_gradient(
                    &top_fade_rect,
                    &graphene::Point::new(0.0, 0.0),
                    &graphene::Point::new(0.0, h * 0.35),
                    &top_fade_stops,
                );
            }

            // Per-band luminance contrast veil (interpolated in OKLab across 10 stops so white labels keep >= 4.5:1 contrast)
            let v_top = SidebarPalette::band_veil_alpha(pal.top) * 0.75;
            let v_mid = SidebarPalette::band_veil_alpha(blob1_core);
            let v_bot = SidebarPalette::band_veil_alpha(blob2_core);
            let veil_stops: Vec<gsk::ColorStop> = if light {
                oklab_multi_stops(
                    &[
                        (0.0, RgbaColor::new(1.0, 1.0, 1.0, 0.36)),
                        (0.50, RgbaColor::new(0.96, 0.97, 1.0, 0.22)),
                        (1.0, RgbaColor::new(0.92, 0.94, 0.98, 0.28)),
                    ],
                    10,
                )
                .into_iter()
                .map(|(t, c)| gsk::ColorStop::new(t, c.to_gdk()))
                .collect()
            } else {
                oklab_multi_stops(
                    &[
                        (0.0, RgbaColor::new(0.04, 0.03, 0.06, v_top)),
                        (0.55, RgbaColor::new(0.04, 0.03, 0.06, v_mid)),
                        (1.0, RgbaColor::new(0.03, 0.03, 0.05, v_bot)),
                    ],
                    10,
                )
                .into_iter()
                .map(|(t, c)| gsk::ColorStop::new(t, c.to_gdk()))
                .collect()
            };
            snapshot.append_linear_gradient(
                &bounds,
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(0.0, h),
                &veil_stops,
            );

            // Soft top-left diagonal glass sheen (outer ~60px corner highlight & 1px rim live in WindowRimOverlay)
            let sheen_stops = if light {
                [
                    gsk::ColorStop::new(0.0, RgbaColor::new(1.0, 1.0, 1.0, 0.30).to_gdk()),
                    gsk::ColorStop::new(0.38, RgbaColor::new(1.0, 1.0, 1.0, 0.07).to_gdk()),
                    gsk::ColorStop::new(1.0, RgbaColor::new(1.0, 1.0, 1.0, 0.0).to_gdk()),
                ]
            } else {
                [
                    gsk::ColorStop::new(0.0, RgbaColor::new(1.0, 1.0, 1.0, 0.10).to_gdk()),
                    gsk::ColorStop::new(0.38, RgbaColor::new(1.0, 1.0, 1.0, 0.025).to_gdk()),
                    gsk::ColorStop::new(1.0, RgbaColor::new(1.0, 1.0, 1.0, 0.0).to_gdk()),
                ]
            };
            snapshot.append_linear_gradient(
                &bounds,
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(w * 0.90, h * 0.50),
                &sheen_stops,
            );

            // Soft 12px inner glow inside LEFT and TOP edges (rgba(255,255,255,0.07) -> 0)
            let glow_alpha = if light { 0.22 } else { 0.07 };
            let left_glow_rect = graphene::Rect::new(0.0, 0.0, 12.0f32.min(w), h);
            let inner_glow_stops = [
                gsk::ColorStop::new(0.0, RgbaColor::new(1.0, 1.0, 1.0, glow_alpha).to_gdk()),
                gsk::ColorStop::new(1.0, RgbaColor::new(1.0, 1.0, 1.0, 0.0).to_gdk()),
            ];
            snapshot.append_linear_gradient(
                &left_glow_rect,
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(12.0, 0.0),
                &inner_glow_stops,
            );
            let top_glow_rect = graphene::Rect::new(0.0, 0.0, w, 12.0f32.min(h));
            snapshot.append_linear_gradient(
                &top_glow_rect,
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(0.0, 12.0),
                &inner_glow_stops,
            );

            // 1px right divider border rgba(255,255,255,0.06)
            let right_sep = if light {
                RgbaColor::new(0.06, 0.09, 0.16, 0.10)
            } else {
                RgbaColor::new(1.0, 1.0, 1.0, 0.06)
            };
            snapshot.append_color(
                &right_sep.to_gdk(),
                &graphene::Rect::new(w - 1.0, 0.0, 1.0, h),
            );

            // Sharp unblurred header, navigation rows, and footer above glass
            if let Some(child) = self.content_box.borrow().as_ref() {
                obj.snapshot_child(child, snapshot);
            }

            snapshot.pop(); // clip to sidebar window rounded corners
        }
    }
}

glib::wrapper! {
    pub struct WallexSidebar(ObjectSubclass<imp::WallexSidebar>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl WallexSidebar {
    pub fn new(logo_path: Option<&Path>, on_navigate: Box<dyn Fn(AppRoute) + 'static>) -> Self {
        let obj: Self = glib::Object::new();
        obj.build_ui(logo_path, on_navigate);
        obj
    }

    fn build_ui(&self, logo_path: Option<&Path>, on_navigate: Box<dyn Fn(AppRoute) + 'static>) {
        let imp = self.imp();
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(0)
            .margin_top(26)
            .margin_bottom(12)
            .margin_start(0)
            .margin_end(0)
            .hexpand(true)
            .vexpand(true)
            .build();

        // Centered header group: [26px icon] + "Wallex" + "HD" pill (~26px top space, 24px gap below)
        let handle = gtk4::WindowHandle::new();
        handle.set_hexpand(true);
        handle.set_margin_bottom(24);
        let brand_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .build();

        let brand_icon = if let Some(path) = logo_path.filter(|p| p.exists()) {
            gtk4::Image::from_file(path)
        } else {
            gtk4::Image::from_icon_name("io.wallex.Desktop")
        };
        brand_icon.set_pixel_size(26);
        brand_icon.set_size_request(26, 26);
        brand_icon.set_halign(gtk4::Align::Center);
        brand_icon.set_valign(gtk4::Align::Center);
        brand_row.append(&brand_icon);

        let brand_lbl = gtk4::Label::new(Some("Wallex"));
        brand_lbl.add_css_class("wallex-brand-title");
        brand_lbl.set_valign(gtk4::Align::Center);
        brand_row.append(&brand_lbl);

        let badge = gtk4::Label::new(Some("HD"));
        badge.add_css_class("wallex-brand-badge");
        badge.set_valign(gtk4::Align::Center);
        brand_row.append(&badge);

        handle.set_child(Some(&brand_row));
        root.append(&handle);

        // Left-aligned nav rows: full width minus 9px side margins, 38px height, 4px gap (42px pitch), 20px icons
        let nav_cb = std::rc::Rc::new(on_navigate);
        let nav_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(4)
            .margin_start(9)
            .margin_end(9)
            .vexpand(false)
            .build();

        let mut btn_map = HashMap::new();
        for &route in &AppRoute::ALL_USER_ROUTES {
            let btn = gtk4::Button::new();
            btn.add_css_class("nav-item");
            btn.set_has_frame(false);
            btn.set_focus_on_click(false);
            btn.set_can_focus(false);

            let row = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(12)
                .halign(gtk4::Align::Fill)
                .valign(gtk4::Align::Center)
                .build();

            let icon = gtk4::Image::from_icon_name(route.icon_name());
            icon.set_pixel_size(20);
            icon.set_size_request(20, 20);
            icon.set_halign(gtk4::Align::Center);
            icon.set_valign(gtk4::Align::Center);
            icon.add_css_class("nav-row-icon");

            let lbl = gtk4::Label::new(Some(route.label()));
            lbl.set_xalign(0.0);
            lbl.set_valign(gtk4::Align::Center);
            lbl.set_hexpand(true);
            row.append(&icon);
            row.append(&lbl);
            btn.set_child(Some(&row));

            let cb = nav_cb.clone();
            btn.connect_clicked(move |_| cb(route));

            nav_box.append(&btn);
            btn_map.insert(route, btn);
        }
        *imp.nav_buttons.borrow_mut() = btn_map;
        root.append(&nav_box);

        // Spacer pushes footer to bottom without stretching nav rows
        let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        spacer.set_vexpand(true);
        root.append(&spacer);

        // Footer with copyright & version at bottom left
        let footer_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(1)
            .margin_start(14)
            .margin_end(12)
            .margin_bottom(2)
            .build();

        let copy_lbl = gtk4::Label::new(Some("© 2026 Wallex"));
        copy_lbl.set_xalign(0.0);
        copy_lbl.add_css_class("sidebar-version-text");

        let ver_lbl = gtk4::Label::new(Some(&format!("Version {}", env!("CARGO_PKG_VERSION"))));
        ver_lbl.set_xalign(0.0);
        ver_lbl.add_css_class("sidebar-version-text");

        footer_box.append(&copy_lbl);
        footer_box.append(&ver_lbl);
        root.append(&footer_box);

        root.set_parent(self);
        *imp.content_box.borrow_mut() = Some(root);
        self.set_active_route(AppRoute::Explore);
    }

    pub fn set_active_route(&self, active: AppRoute) {
        let map = self.imp().nav_buttons.borrow();
        for (route, btn) in map.iter() {
            if *route == active {
                btn.add_css_class("nav-active");
            } else {
                btn.remove_css_class("nav-active");
            }
        }
    }

    pub fn set_status_info(&self, _title: &str, _subtitle: &str) {
        // Status labels removed - footer only shows copyright & version
    }

    pub fn set_preferences(&self, dynamic_enabled: bool, reduced_motion: bool, light_mode: bool) {
        let imp = self.imp();
        imp.dynamic_enabled.set(dynamic_enabled);
        imp.reduced_motion.set(reduced_motion);
        imp.light_mode.set(light_mode);
        if !dynamic_enabled {
            let neutral = if light_mode {
                SidebarPalette::neutral_light()
            } else {
                SidebarPalette::neutral_dark()
            };
            self.set_target_glass(neutral, None);
        } else {
            self.queue_draw();
        }
    }

    pub fn set_target_palette(&self, palette: SidebarPalette) {
        self.set_target_glass(palette, None);
    }

    pub fn set_target_glass(&self, palette: SidebarPalette, backdrop: Option<gdk::Texture>) {
        let imp = self.imp();
        let effective = if imp.dynamic_enabled.get() {
            palette
        } else if imp.light_mode.get() {
            SidebarPalette::neutral_light()
        } else {
            SidebarPalette::neutral_dark()
        };

        let effective_tex = if imp.dynamic_enabled.get() {
            backdrop
        } else {
            None
        };

        let cur = imp.current_palette.get();
        let same_tex = match (imp.target_backdrop.borrow().as_ref(), effective_tex.as_ref()) {
            (None, None) => true,
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
        if !imp.animating.get() && cur.max_delta(effective) < 0.008 && same_tex {
            return;
        }
        if imp.animating.get()
            && imp.target_palette.get().max_delta(effective) < 0.006
            && same_tex
        {
            return;
        }

        if imp.reduced_motion.get() {
            if let Some(id) = imp.tick_id.borrow_mut().take() {
                id.remove();
            }
            imp.animating.set(false);
            imp.current_palette.set(effective);
            imp.target_palette.set(effective);
            *imp.prev_backdrop.borrow_mut() = None;
            *imp.target_backdrop.borrow_mut() = effective_tex;
            imp.backdrop_mix.set(1.0);
            self.queue_draw();
            return;
        }

        // Smoothly retarget mid-animation without resetting `backdrop_mix` when the backdrop
        // texture didn't change, keeping one tick callback alive across rapid switches.
        let was_animating = imp.animating.get();
        let cur_mix = imp.backdrop_mix.get().clamp(0.0, 1.0);
        if same_tex && was_animating {
            imp.backdrop_start_mix.set(cur_mix);
        } else {
            if !was_animating || cur_mix >= 0.45 || imp.prev_backdrop.borrow().is_none() {
                let cur_tex = imp.target_backdrop.borrow().clone();
                *imp.prev_backdrop.borrow_mut() = cur_tex;
            }
            *imp.target_backdrop.borrow_mut() = effective_tex;
            imp.backdrop_start_mix.set(0.0);
            imp.backdrop_mix.set(0.0);
        }

        imp.start_palette.set(cur);
        imp.target_palette.set(effective);
        imp.anim_start_us.set(-1);
        imp.animating.set(true);

        if imp.tick_id.borrow().is_none() {
            let id = self.add_tick_callback(|widget, frame_clock| {
                let imp = widget.imp();
                if !imp.animating.get() {
                    *imp.tick_id.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                }
                let now = frame_clock.frame_time();
                let mut start = imp.anim_start_us.get();
                if start < 0 {
                    start = now;
                    imp.anim_start_us.set(start);
                }
                let dur = imp.anim_duration_us.get().max(1);
                let linear = ((now - start) as f64 / dur as f64).clamp(0.0, 1.0);
                let eased = (1.0 - (1.0 - linear).powi(3)) as f32;
                let next = imp
                    .start_palette
                    .get()
                    .lerp(imp.target_palette.get(), eased);
                let start_mix = imp.backdrop_start_mix.get().clamp(0.0, 1.0);
                let mix = start_mix + (1.0 - start_mix) * eased;
                imp.current_palette.set(next);
                imp.backdrop_mix.set(mix);
                widget.queue_draw();

                if linear >= 1.0 {
                    imp.animating.set(false);
                    *imp.prev_backdrop.borrow_mut() = None;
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
