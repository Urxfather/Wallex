use crate::utils::color::RgbaColor;
use gtk4::glib;
use gtk4::graphene;
use gtk4::gsk;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct WindowRimOverlay;

    #[glib::object_subclass]
    impl ObjectSubclass for WindowRimOverlay {
        const NAME: &'static str = "WallexWindowRimOverlay";
        type Type = super::WindowRimOverlay;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("wallex-window-rim");
        }
    }

    impl ObjectImpl for WindowRimOverlay {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_can_target(false);
            obj.set_can_focus(false);
            obj.set_focusable(false);
            obj.set_hexpand(true);
            obj.set_vexpand(true);
            obj.set_halign(gtk4::Align::Fill);
            obj.set_valign(gtk4::Align::Fill);
        }
    }

    impl WidgetImpl for WindowRimOverlay {
        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let w = obj.width() as f32;
            let h = obj.height() as f32;
            if w <= 2.0 || h <= 2.0 {
                return;
            }

            let is_tiled = obj
                .root()
                .and_downcast::<gtk4::Window>()
                .map(|win| win.is_maximized() || win.is_fullscreen())
                .unwrap_or(false);
            if is_tiled {
                return;
            }

            let bounds = graphene::Rect::new(0.0, 0.0, w, h);
            let outer_rr = gsk::RoundedRect::from_rect(bounds, 8.0);
            let white_solid = RgbaColor::new(1.0, 1.0, 1.0, 1.0).to_gdk();

            // Continuous 1px outer ring masked along all 4 edges + 8px corners
            snapshot.push_mask(gsk::MaskMode::Alpha);
            snapshot.append_border(&outer_rr, &[1.0; 4], &[white_solid; 4]);
            snapshot.pop();

            let corner = 8.0f32.min(w * 0.5).min(h * 0.5);
            // Top edge: 0.35 top-left -> 0.18 top-right
            snapshot.append_linear_gradient(
                &graphene::Rect::new(0.0, 0.0, w, corner),
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(w, 0.0),
                &[
                    gsk::ColorStop::new(0.0, RgbaColor::new(1.0, 1.0, 1.0, 0.35).to_gdk()),
                    gsk::ColorStop::new(1.0, RgbaColor::new(1.0, 1.0, 1.0, 0.18).to_gdk()),
                ],
            );

            let mid_h = (h - corner * 2.0).max(0.0);
            if mid_h > 0.0 {
                // Left edge: 0.35 top -> 0.10 bottom
                snapshot.append_linear_gradient(
                    &graphene::Rect::new(0.0, corner, corner, mid_h),
                    &graphene::Point::new(0.0, corner),
                    &graphene::Point::new(0.0, h - corner),
                    &[
                        gsk::ColorStop::new(0.0, RgbaColor::new(1.0, 1.0, 1.0, 0.34).to_gdk()),
                        gsk::ColorStop::new(1.0, RgbaColor::new(1.0, 1.0, 1.0, 0.10).to_gdk()),
                    ],
                );

                // Right edge: 0.16 top -> 0.10 bottom
                snapshot.append_linear_gradient(
                    &graphene::Rect::new((w - corner).max(0.0), corner, corner, mid_h),
                    &graphene::Point::new(w, corner),
                    &graphene::Point::new(w, h - corner),
                    &[
                        gsk::ColorStop::new(0.0, RgbaColor::new(1.0, 1.0, 1.0, 0.16).to_gdk()),
                        gsk::ColorStop::new(1.0, RgbaColor::new(1.0, 1.0, 1.0, 0.10).to_gdk()),
                    ],
                );
            }

            // Bottom edge: 0.10 left -> 0.08 right
            snapshot.append_linear_gradient(
                &graphene::Rect::new(0.0, (h - corner).max(0.0), w, corner),
                &graphene::Point::new(0.0, h),
                &graphene::Point::new(w, h),
                &[
                    gsk::ColorStop::new(0.0, RgbaColor::new(1.0, 1.0, 1.0, 0.10).to_gdk()),
                    gsk::ColorStop::new(1.0, RgbaColor::new(1.0, 1.0, 1.0, 0.08).to_gdk()),
                ],
            );

            snapshot.pop(); // finish masked 1px ring

            // Subtle top-left ~60px corner highlight inside outer radius
            snapshot.push_rounded_clip(&outer_rr);
            snapshot.append_radial_gradient(
                &bounds,
                &graphene::Point::new(0.0, 0.0),
                60.0,
                60.0,
                0.0,
                1.0,
                &[
                    gsk::ColorStop::new(0.0, RgbaColor::new(1.0, 1.0, 1.0, 0.14).to_gdk()),
                    gsk::ColorStop::new(1.0, RgbaColor::new(1.0, 1.0, 1.0, 0.0).to_gdk()),
                ],
            );
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct WindowRimOverlay(ObjectSubclass<imp::WindowRimOverlay>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl WindowRimOverlay {
    pub fn new() -> Self {
        glib::Object::new()
    }
}

impl Default for WindowRimOverlay {
    fn default() -> Self {
        Self::new()
    }
}
