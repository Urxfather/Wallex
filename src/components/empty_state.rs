use gtk4::prelude::*;

pub fn build_empty_state(
    icon_name: &str,
    title: &str,
    description: &str,
    action_label: Option<&str>,
    on_action: Option<Box<dyn Fn() + 'static>>,
) -> gtk4::Box {
    let root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .spacing(12)
        .margin_top(48)
        .margin_bottom(48)
        .margin_start(24)
        .margin_end(24)
        .build();

    let icon_wrap = gtk4::Box::builder()
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .width_request(64)
        .height_request(64)
        .build();
    icon_wrap.add_css_class("surface-card");

    let icon = gtk4::Image::from_icon_name(icon_name);
    icon.set_pixel_size(28);
    icon.set_opacity(0.75);
    icon.set_hexpand(true);
    icon.set_vexpand(true);
    icon_wrap.append(&icon);

    let title_lbl = gtk4::Label::new(Some(title));
    title_lbl.add_css_class("title-3");
    title_lbl.set_justify(gtk4::Justification::Center);

    let desc_lbl = gtk4::Label::new(Some(description));
    desc_lbl.add_css_class("dim-label");
    desc_lbl.set_wrap(true);
    desc_lbl.set_max_width_chars(46);
    desc_lbl.set_justify(gtk4::Justification::Center);

    root.append(&icon_wrap);
    root.append(&title_lbl);
    root.append(&desc_lbl);

    if let (Some(label), Some(cb)) = (action_label, on_action) {
        let btn = gtk4::Button::with_label(label);
        btn.add_css_class("pill-accent");
        btn.set_halign(gtk4::Align::Center);
        btn.set_margin_top(6);
        btn.connect_clicked(move |_| cb());
        root.append(&btn);
    }

    root
}
