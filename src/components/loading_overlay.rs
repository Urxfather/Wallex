use crate::utils::color::RgbaColor;
use gtk4::glib;
use gtk4::graphene;
use gtk4::gsk;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::time::Duration;

const EMBEDDED_LOGO_SVG: &[u8] =
    include_bytes!("../../assets/icons/hicolor/scalable/apps/io.wallex.Desktop.svg");

const SWEEP_CYCLE_US: i64 = 1_550_000;
const FADE_IN_MS: i64 = 240;
const FADE_OUT_MS: i64 = 280;
pub const LOADING_SHOW_DELAY_MS: u64 = 1500;
pub const LOADING_FAILSAFE_TIMEOUT_MS: u64 = 12_000;

/// Pure state machine governing delayed reveal and guaranteed dismissal of the startup loader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadingPhase {
    WaitingDelay,
    Visible,
    FadingOut,
    Dismissed,
}

#[derive(Debug, Clone)]
pub struct LoadingOverlayStateMachine {
    phase: LoadingPhase,
    first_image_ready: bool,
    network_failed: bool,
}

impl Default for LoadingOverlayStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadingOverlayStateMachine {
    pub fn new() -> Self {
        Self {
            phase: LoadingPhase::WaitingDelay,
            first_image_ready: false,
            network_failed: false,
        }
    }

    pub fn phase(&self) -> LoadingPhase {
        self.phase
    }

    /// Returns true if transitioning from waiting -> visible overlay now.
    pub fn on_delay_elapsed(&mut self) -> bool {
        if self.phase == LoadingPhase::WaitingDelay
            && !self.first_image_ready
            && !self.network_failed
        {
            self.phase = LoadingPhase::Visible;
            true
        } else {
            false
        }
    }

    /// Returns true if an active overlay should begin fading out now.
    pub fn on_first_image_ready(&mut self) -> bool {
        self.first_image_ready = true;
        self.dismiss()
    }

    /// Returns true if an active overlay should dismiss because network sync failed or timed out.
    pub fn on_network_failed(&mut self) -> bool {
        self.network_failed = true;
        self.dismiss()
    }

    fn dismiss(&mut self) -> bool {
        match self.phase {
            LoadingPhase::WaitingDelay => {
                self.phase = LoadingPhase::Dismissed;
                false
            }
            LoadingPhase::Visible => {
                self.phase = LoadingPhase::FadingOut;
                true
            }
            LoadingPhase::FadingOut | LoadingPhase::Dismissed => false,
        }
    }

    pub fn on_fade_out_finished(&mut self) {
        if self.phase == LoadingPhase::FadingOut {
            self.phase = LoadingPhase::Dismissed;
        }
    }
}

mod imp {
    use super::*;

    pub struct WallexMonoLogoSweep {
        pub active: Cell<bool>,
        pub reduced_motion: Cell<bool>,
        pub start_us: Cell<i64>,
        pub phase: Cell<f32>,
        pub tick_id: RefCell<Option<gtk4::TickCallbackId>>,
        pub logo_image: RefCell<Option<gtk4::Image>>,
    }

    impl Default for WallexMonoLogoSweep {
        fn default() -> Self {
            Self {
                active: Cell::new(false),
                reduced_motion: Cell::new(false),
                start_us: Cell::new(0),
                phase: Cell::new(0.45),
                tick_id: RefCell::new(None),
                logo_image: RefCell::new(None),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WallexMonoLogoSweep {
        const NAME: &'static str = "WallexMonoLogoSweep";
        type Type = super::WallexMonoLogoSweep;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("wallex-mono-logo-sweep");
            klass.set_layout_manager_type::<gtk4::BinLayout>();
        }
    }

    impl ObjectImpl for WallexMonoLogoSweep {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_width_request(104);
            obj.set_height_request(104);
            obj.set_halign(gtk4::Align::Center);
            obj.set_valign(gtk4::Align::Center);
            obj.set_can_target(false);
        }

        fn dispose(&self) {
            if let Some(id) = self.tick_id.borrow_mut().take() {
                id.remove();
            }
            if let Some(img) = self.logo_image.borrow_mut().take() {
                img.unparent();
            }
        }
    }

    impl WidgetImpl for WallexMonoLogoSweep {
        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let w = obj.width() as f32;
            let h = obj.height() as f32;
            if w <= 2.0 || h <= 2.0 {
                return;
            }

            if let Some(img) = self.logo_image.borrow().as_ref() {
                // Render the existing project Wallex logo asset in monochrome B&W (GSK color_matrix * pixel).
                let luma_matrix = graphene::Matrix::from_float([
                    0.2126, 0.2126, 0.2126, 0.0,
                    0.7152, 0.7152, 0.7152, 0.0,
                    0.0722, 0.0722, 0.0722, 0.0,
                    0.0,    0.0,    0.0,    1.0,
                ]);
                snapshot.push_color_matrix(&luma_matrix, &graphene::Vec4::zero());
                obj.snapshot_child(img, snapshot);
                snapshot.pop();
            }

            // Clip sweeping narrow bright white glow line strictly to the logo's rounded squircle (`8..120`, rx `26`).
            let scale = w.min(h) / 128.0;
            let inset = 8.0 * scale;
            let side = 112.0 * scale;
            let corner = 26.0 * scale;
            let squircle = graphene::Rect::new(
                (w - 128.0 * scale) * 0.5 + inset,
                (h - 128.0 * scale) * 0.5 + inset,
                side,
                side,
            );
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(squircle, corner));

            let phase = if self.reduced_motion.get() {
                0.50
            } else {
                self.phase.get().clamp(0.0, 1.0)
            };

            let cx = squircle.x() + squircle.width() * 0.5;
            let cy = squircle.y() + squircle.height() * 0.5;
            let travel = side * 1.45;
            let beam_x = -travel + (travel * 2.0) * phase;
            let beam_half_w = 10.0 * scale.max(0.5);
            let beam_h = side * 1.9;

            snapshot.save();
            snapshot.translate(&graphene::Point::new(cx, cy));
            snapshot.rotate(-26.0);
            let rect = graphene::Rect::new(beam_x - beam_half_w, -beam_h * 0.5, beam_half_w * 2.0, beam_h);
            let stops = [
                gsk::ColorStop::new(0.0, RgbaColor::new(1.0, 1.0, 1.0, 0.0).to_gdk()),
                gsk::ColorStop::new(0.38, RgbaColor::new(1.0, 1.0, 1.0, 0.16).to_gdk()),
                gsk::ColorStop::new(0.50, RgbaColor::new(1.0, 1.0, 1.0, 0.96).to_gdk()),
                gsk::ColorStop::new(0.62, RgbaColor::new(1.0, 1.0, 1.0, 0.16).to_gdk()),
                gsk::ColorStop::new(1.0, RgbaColor::new(1.0, 1.0, 1.0, 0.0).to_gdk()),
            ];
            snapshot.append_linear_gradient(
                &rect,
                &graphene::Point::new(beam_x - beam_half_w, 0.0),
                &graphene::Point::new(beam_x + beam_half_w, 0.0),
                &stops,
            );
            snapshot.restore();
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct WallexMonoLogoSweep(ObjectSubclass<imp::WallexMonoLogoSweep>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl WallexMonoLogoSweep {
    pub fn new(assets_dir: &Path, cache_dir: &Path) -> Self {
        let obj: Self = glib::Object::new();
        let app_logo_path = assets_dir.join("icons/hicolor/scalable/apps/io.wallex.Desktop.svg");
        let fallback_path = cache_dir.join("io.wallex.Desktop.svg");

        let img = if app_logo_path.exists() {
            gtk4::Image::from_file(&app_logo_path)
        } else {
            if !fallback_path.exists() {
                let _ = std::fs::write(&fallback_path, EMBEDDED_LOGO_SVG);
            }
            if fallback_path.exists() {
                gtk4::Image::from_file(&fallback_path)
            } else {
                gtk4::Image::from_icon_name("io.wallex.Desktop")
            }
        };
        img.set_pixel_size(104);
        img.set_size_request(104, 104);
        img.set_halign(gtk4::Align::Center);
        img.set_valign(gtk4::Align::Center);
        img.set_parent(&obj);
        *obj.imp().logo_image.borrow_mut() = Some(img);
        obj
    }

    pub fn set_reduced_motion(&self, reduced: bool) {
        self.imp().reduced_motion.set(reduced);
        if reduced {
            self.stop_animation();
        }
        self.queue_draw();
    }

    pub fn start_animation(&self) {
        let imp = self.imp();
        imp.active.set(true);
        if imp.reduced_motion.get() {
            imp.phase.set(0.50);
            self.queue_draw();
            return;
        }
        if imp.tick_id.borrow().is_some() {
            return;
        }
        imp.start_us.set(0);
        let id = self.add_tick_callback(|widget, clock| {
            let imp = widget.imp();
            if !imp.active.get() || imp.reduced_motion.get() {
                return glib::ControlFlow::Break;
            }
            let now = clock.frame_time();
            if imp.start_us.get() == 0 {
                imp.start_us.set(now);
            }
            let elapsed = (now - imp.start_us.get()).max(0) % SWEEP_CYCLE_US;
            let raw = (elapsed as f64) / (SWEEP_CYCLE_US as f64);
            let eased = 0.5 - 0.5 * (raw * std::f64::consts::PI).cos();
            imp.phase.set(eased as f32);
            widget.queue_draw();
            glib::ControlFlow::Continue
        });
        *imp.tick_id.borrow_mut() = Some(id);
    }

    pub fn stop_animation(&self) {
        let imp = self.imp();
        imp.active.set(false);
        if let Some(id) = imp.tick_id.borrow_mut().take() {
            id.remove();
        }
    }
}

#[derive(Clone)]
pub struct WallexLoadingOverlay {
    pub root: gtk4::Box,
    logo: WallexMonoLogoSweep,
    status_lbl: gtk4::Label,
    state: std::rc::Rc<RefCell<LoadingOverlayStateMachine>>,
    fade_source: std::rc::Rc<RefCell<Option<glib::SourceId>>>,
    reduced_motion: std::rc::Rc<Cell<bool>>,
}

impl WallexLoadingOverlay {
    pub fn new(assets_dir: &Path, cache_dir: &Path, reduced_motion: bool) -> Self {
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(0)
            .hexpand(true)
            .vexpand(true)
            .halign(gtk4::Align::Fill)
            .valign(gtk4::Align::Fill)
            .visible(false)
            .opacity(0.0)
            .build();
        root.add_css_class("wallex-loading-overlay");
        root.set_can_target(false);

        let center_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(14)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .vexpand(true)
            .build();
        center_box.add_css_class("wallex-loading-card");

        let logo = WallexMonoLogoSweep::new(assets_dir, cache_dir);
        logo.set_reduced_motion(reduced_motion);

        let status_lbl = gtk4::Label::new(Some("Loading wallpapers…"));
        status_lbl.add_css_class("wallex-loading-label");

        center_box.append(&logo);
        center_box.append(&status_lbl);
        root.append(&center_box);

        Self {
            root,
            logo,
            status_lbl,
            state: std::rc::Rc::new(RefCell::new(LoadingOverlayStateMachine::new())),
            fade_source: std::rc::Rc::new(RefCell::new(None)),
            reduced_motion: std::rc::Rc::new(Cell::new(reduced_motion)),
        }
    }

    pub fn set_reduced_motion(&self, reduced: bool) {
        self.reduced_motion.set(reduced);
        self.logo.set_reduced_motion(reduced);
    }

    pub fn on_delay_elapsed(&self) {
        if self.state.borrow_mut().on_delay_elapsed() {
            self.show_fade_in();
        }
    }

    pub fn notify_first_image_ready(&self) {
        if self.state.borrow_mut().on_first_image_ready() {
            self.dismiss_fade_out();
        }
    }

    pub fn notify_network_failed_or_settled(&self) {
        if self.state.borrow_mut().on_network_failed() {
            self.dismiss_fade_out();
        }
    }

    fn cancel_fade(&self) {
        if let Some(id) = self.fade_source.borrow_mut().take() {
            id.remove();
        }
    }

    fn show_fade_in(&self) {
        self.cancel_fade();
        self.status_lbl.set_text("Loading wallpapers…");
        self.root.set_visible(true);
        self.logo.start_animation();

        if self.reduced_motion.get() {
            self.root.set_opacity(1.0);
            return;
        }

        let start_opacity = self.root.opacity().clamp(0.0, 1.0);
        let root = self.root.clone();
        let fade_slot = self.fade_source.clone();
        let started_at = std::time::Instant::now();
        let id = glib::timeout_add_local(Duration::from_millis(16), move || {
            let t = (started_at.elapsed().as_secs_f64() * 1000.0 / (FADE_IN_MS as f64)).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            root.set_opacity(start_opacity + (1.0 - start_opacity) * eased);
            if t >= 1.0 {
                *fade_slot.borrow_mut() = None;
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        *self.fade_source.borrow_mut() = Some(id);
    }

    fn dismiss_fade_out(&self) {
        self.cancel_fade();
        if self.reduced_motion.get() || !self.root.is_visible() {
            self.root.set_opacity(0.0);
            self.root.set_visible(false);
            self.logo.stop_animation();
            self.state.borrow_mut().on_fade_out_finished();
            return;
        }

        let start_opacity = self.root.opacity().clamp(0.0, 1.0);
        let root = self.root.clone();
        let logo = self.logo.clone();
        let state = self.state.clone();
        let fade_slot = self.fade_source.clone();
        let started_at = std::time::Instant::now();
        let id = glib::timeout_add_local(Duration::from_millis(16), move || {
            let t = (started_at.elapsed().as_secs_f64() * 1000.0 / (FADE_OUT_MS as f64)).clamp(0.0, 1.0);
            let eased = t * t;
            root.set_opacity(start_opacity * (1.0 - eased));
            if t >= 1.0 {
                root.set_opacity(0.0);
                root.set_visible(false);
                logo.stop_animation();
                state.borrow_mut().on_fade_out_finished();
                *fade_slot.borrow_mut() = None;
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        *self.fade_source.borrow_mut() = Some(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_loading_overlay_delay_and_no_stuck_transitions() {
        // Fast load: first real wallpaper arrives before 1.5s delay -> never shows!
        let mut fast = LoadingOverlayStateMachine::new();
        assert_eq!(fast.phase(), LoadingPhase::WaitingDelay);
        assert!(!fast.on_first_image_ready());
        assert_eq!(fast.phase(), LoadingPhase::Dismissed);
        assert!(!fast.on_delay_elapsed());
        assert_eq!(fast.phase(), LoadingPhase::Dismissed);

        // Slow load: 1.5s elapses -> becomes visible; first real image triggers fade out -> dismissed
        let mut slow = LoadingOverlayStateMachine::new();
        assert!(slow.on_delay_elapsed());
        assert_eq!(slow.phase(), LoadingPhase::Visible);
        assert!(slow.on_first_image_ready());
        assert_eq!(slow.phase(), LoadingPhase::FadingOut);
        slow.on_fade_out_finished();
        assert_eq!(slow.phase(), LoadingPhase::Dismissed);

        // Network failure: either before delay or while visible, never gets stuck
        let mut net_fail_early = LoadingOverlayStateMachine::new();
        assert!(!net_fail_early.on_network_failed());
        assert_eq!(net_fail_early.phase(), LoadingPhase::Dismissed);
        assert!(!net_fail_early.on_delay_elapsed());

        let mut net_fail_visible = LoadingOverlayStateMachine::new();
        assert!(net_fail_visible.on_delay_elapsed());
        assert!(net_fail_visible.on_network_failed());
        assert_eq!(net_fail_visible.phase(), LoadingPhase::FadingOut);
        net_fail_visible.on_fade_out_finished();
        assert_eq!(net_fail_visible.phase(), LoadingPhase::Dismissed);
    }
}
