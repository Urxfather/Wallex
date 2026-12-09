use crate::wallpaper::WindowControlStyle;
use gtk4::cairo;
use gtk4::prelude::*;

#[derive(Clone, Copy)]
enum TrafficGlyphKind {
    Close,
    Minimize,
    Maximize,
}

fn make_traffic_glyph(kind: TrafficGlyphKind) -> gtk4::DrawingArea {
    let area = gtk4::DrawingArea::new();
    area.set_content_width(10);
    area.set_content_height(10);
    area.set_halign(gtk4::Align::Center);
    area.set_valign(gtk4::Align::Center);
    area.add_css_class("macos-glyph");
    area.set_draw_func(move |_, cr: &cairo::Context, w, h| {
        let wf = w as f64;
        let hf = h as f64;
        let cx = wf * 0.5;
        let cy = hf * 0.5;
        cr.set_source_rgba(0.18, 0.05, 0.02, 0.72);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        cr.set_line_width(1.15);

        match kind {
            TrafficGlyphKind::Close => {
                let d = 2.4;
                cr.move_to(cx - d, cy - d);
                cr.line_to(cx + d, cy + d);
                cr.move_to(cx + d, cy - d);
                cr.line_to(cx - d, cy + d);
                let _ = cr.stroke();
            }
            TrafficGlyphKind::Minimize => {
                let d = 2.8;
                cr.move_to(cx - d, cy);
                cr.line_to(cx + d, cy);
                let _ = cr.stroke();
            }
            TrafficGlyphKind::Maximize => {
                // Thin opposing diagonal arrows (macOS zoom/maximize look)
                let r = 2.65;
                let h_len = 1.75;
                // Diagonal shaft
                cr.move_to(cx - r, cy + r);
                cr.line_to(cx + r, cy - r);
                // Top-right arrowhead
                cr.move_to(cx + r - h_len, cy - r);
                cr.line_to(cx + r, cy - r);
                cr.line_to(cx + r, cy - r + h_len);
                // Bottom-left arrowhead
                cr.move_to(cx - r + h_len, cy + r);
                cr.line_to(cx - r, cy + r);
                cr.line_to(cx - r, cy + r - h_len);
                let _ = cr.stroke();
            }
        }
    });
    area
}

#[derive(Clone)]
pub struct WindowControlGroup {
    pub container: gtk4::Box,
}

impl WindowControlGroup {
    pub fn new() -> Self {
        let container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(0)
            .valign(gtk4::Align::Center)
            .margin_start(8)
            .build();

        // macOS-style traffic lights always on the right end: Red (close), Yellow (min), Green (max)
        let macos_controls = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .valign(gtk4::Align::Center)
            .build();
        macos_controls.add_css_class("macos-win-controls");

        let close_btn = gtk4::Button::new();
        close_btn.set_child(Some(&make_traffic_glyph(TrafficGlyphKind::Close)));
        close_btn.add_css_class("macos-ctrl-btn");
        close_btn.add_css_class("macos-btn-close");
        close_btn.set_tooltip_text(Some("Close"));
        close_btn.set_has_frame(false);
        close_btn.set_can_focus(false);
        close_btn.set_valign(gtk4::Align::Center);
        close_btn.connect_clicked(|b| {
            if let Some(win) = b.root().and_then(|r| r.downcast::<gtk4::Window>().ok()) {
                win.close();
            }
        });

        let min_btn = gtk4::Button::new();
        min_btn.set_child(Some(&make_traffic_glyph(TrafficGlyphKind::Minimize)));
        min_btn.add_css_class("macos-ctrl-btn");
        min_btn.add_css_class("macos-btn-min");
        min_btn.set_tooltip_text(Some("Minimize"));
        min_btn.set_has_frame(false);
        min_btn.set_can_focus(false);
        min_btn.set_valign(gtk4::Align::Center);
        min_btn.connect_clicked(|b| {
            if let Some(win) = b.root().and_then(|r| r.downcast::<gtk4::Window>().ok()) {
                win.minimize();
            }
        });

        let max_btn = gtk4::Button::new();
        max_btn.set_child(Some(&make_traffic_glyph(TrafficGlyphKind::Maximize)));
        max_btn.add_css_class("macos-ctrl-btn");
        max_btn.add_css_class("macos-btn-max");
        max_btn.set_tooltip_text(Some("Maximize / Restore"));
        max_btn.set_has_frame(false);
        max_btn.set_can_focus(false);
        max_btn.set_valign(gtk4::Align::Center);
        max_btn.connect_clicked(|b| {
            if let Some(win) = b.root().and_then(|r| r.downcast::<gtk4::Window>().ok()) {
                if win.is_maximized() {
                    win.unmaximize();
                } else {
                    win.maximize();
                }
            }
        });

        macos_controls.append(&close_btn);
        macos_controls.append(&min_btn);
        macos_controls.append(&max_btn);

        container.append(&macos_controls);

        Self { container }
    }

    pub fn set_style(&self, _style: WindowControlStyle) {
        // Unified macOS traffic lights stay cleanly visible on the right end without default Libadwaita buttons.
    }
}

impl Default for WindowControlGroup {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
pub struct WallexTopBar {
    pub root: gtk4::WindowHandle,
    bar: gtk4::Box,
    title_icon: gtk4::Image,
    title_label: gtk4::Label,
    subtitle_pill: gtk4::Label,
    right_slot: gtk4::Box,
    win_controls: WindowControlGroup,
}

impl WallexTopBar {
    pub fn new() -> Self {
        let handle = gtk4::WindowHandle::new();
        let bar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        bar.add_css_class("wallex-headerbar");

        let title_icon = gtk4::Image::from_icon_name("wallex-explore-symbolic");
        title_icon.set_pixel_size(16);
        title_icon.set_opacity(0.90);

        let title_label = gtk4::Label::new(Some("Explore"));
        title_label.add_css_class("wallex-title");

        let subtitle_pill = gtk4::Label::new(Some("36 wallpapers"));
        subtitle_pill.add_css_class("pill-glass");
        subtitle_pill.set_margin_start(4);

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let right_slot = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .valign(gtk4::Align::Center)
            .build();

        let win_controls = WindowControlGroup::new();

        bar.append(&title_icon);
        bar.append(&title_label);
        bar.append(&subtitle_pill);
        bar.append(&spacer);
        bar.append(&right_slot);
        bar.append(&win_controls.container);

        handle.set_child(Some(&bar));

        Self {
            root: handle,
            bar,
            title_icon,
            title_label,
            subtitle_pill,
            right_slot,
            win_controls,
        }
    }

    pub fn set_header(&self, icon_name: &str, title: &str, badge_text: &str) {
        self.title_icon.set_icon_name(Some(icon_name));
        self.title_label.set_text(title);
        if badge_text.trim().is_empty() {
            self.subtitle_pill.set_visible(false);
        } else {
            self.subtitle_pill.set_text(badge_text);
            self.subtitle_pill.set_visible(true);
        }
    }

    pub fn set_right_controls(&self, widgets: &[&gtk4::Widget]) {
        while let Some(child) = self.right_slot.first_child() {
            self.right_slot.remove(&child);
        }
        for w in widgets {
            self.right_slot.append(*w);
        }
        self.bar
            .reorder_child_after(&self.win_controls.container, Some(&self.right_slot));
    }

    pub fn set_window_control_style(&self, style: WindowControlStyle) {
        self.win_controls.set_style(style);
        self.bar
            .reorder_child_after(&self.win_controls.container, Some(&self.right_slot));
    }
}

impl Default for WallexTopBar {
    fn default() -> Self {
        Self::new()
    }
}
