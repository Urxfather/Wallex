use crate::backend::AdminApiService;
use crate::wallpaper::AdminSessionToken;
use gtk4::prelude::*;
use std::rc::Rc;
use std::sync::Arc;

pub fn build_admin_auth_gate(
    admin_api: Arc<dyn AdminApiService>,
    on_authenticated: Rc<dyn Fn(AdminSessionToken)>,
) -> gtk4::Box {
    let root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .spacing(14)
        .margin_top(32)
        .margin_bottom(32)
        .margin_start(32)
        .margin_end(32)
        .build();

    let card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .width_request(400)
        .build();
    card.add_css_class("surface-card");

    let has_account = admin_api.has_admin_configured().unwrap_or(false);

    let icon = gtk4::Image::from_icon_name("wallex-shield-symbolic");
    icon.set_pixel_size(34);
    icon.set_halign(gtk4::Align::Center);

    let heading = gtk4::Label::new(Some(if has_account {
        "Wallex Operator Authentication"
    } else {
        "Initialize Admin Operator Account"
    }));
    heading.add_css_class("title-3");

    let subtitle = gtk4::Label::new(Some(if has_account {
        "Administrative controls are isolated from normal user navigation and independently token-verified by the backend service."
    } else {
        "No operator credentials exist yet. Create a local Admin username and passphrase (min 8 characters). Credentials are salted & hashed locally—never hardcoded."
    }));
    subtitle.set_wrap(true);
    subtitle.set_justify(gtk4::Justification::Center);
    subtitle.add_css_class("caption");
    subtitle.set_opacity(0.75);

    let username_entry = gtk4::Entry::builder()
        .placeholder_text("Operator username (e.g. admin)")
        .build();
    let pass_entry = gtk4::PasswordEntry::builder()
        .placeholder_text("Passphrase (min 8 chars)")
        .show_peek_icon(true)
        .build();
    let confirm_entry = gtk4::PasswordEntry::builder()
        .placeholder_text("Confirm passphrase")
        .show_peek_icon(true)
        .visible(!has_account)
        .build();

    let error_lbl = gtk4::Label::new(None);
    error_lbl.add_css_class("error");
    error_lbl.set_wrap(true);
    error_lbl.set_visible(false);

    let submit_btn = gtk4::Button::with_label(if has_account {
        "Authenticate & Open Console"
    } else {
        "Create Operator & Sign In"
    });
    submit_btn.add_css_class("pill-accent");

    card.append(&icon);
    card.append(&heading);
    card.append(&subtitle);
    card.append(&username_entry);
    card.append(&pass_entry);
    card.append(&confirm_entry);
    card.append(&error_lbl);
    card.append(&submit_btn);
    root.append(&card);

    let submit_action = {
        let api = admin_api.clone();
        let u_ent = username_entry.clone();
        let p_ent = pass_entry.clone();
        let c_ent = confirm_entry.clone();
        let err = error_lbl.clone();
        let cb = on_authenticated.clone();
        Rc::new(move || {
            let user = u_ent.text().to_string();
            let pass = p_ent.text().to_string();
            let configured = api.has_admin_configured().unwrap_or(false);

            if !configured {
                let conf = c_ent.text().to_string();
                if pass != conf {
                    err.set_text("Passphrases do not match.");
                    err.set_visible(true);
                    return;
                }
                match api.bootstrap_admin(&user, &pass) {
                    Ok(tok) => {
                        err.set_visible(false);
                        cb(tok);
                    }
                    Err(e) => {
                        err.set_text(&e.to_string());
                        err.set_visible(true);
                    }
                }
            } else {
                match api.sign_in(&user, &pass) {
                    Ok(tok) => {
                        err.set_visible(false);
                        cb(tok);
                    }
                    Err(e) => {
                        err.set_text(&e.to_string());
                        err.set_visible(true);
                    }
                }
            }
        })
    };

    let s1 = submit_action.clone();
    submit_btn.connect_clicked(move |_| s1());
    pass_entry.connect_activate(move |_| submit_action());

    root
}
