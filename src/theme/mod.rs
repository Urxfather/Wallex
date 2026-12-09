pub mod css;

use crate::wallpaper::ThemePreference;
use gtk4::gdk;
use gtk4::prelude::WidgetExt;
use libadwaita as adw;
use std::path::Path;

pub fn register_icon_theme(assets_dir: &Path) {
    let icons_root = assets_dir.join("icons");
    if !icons_root.exists() {
        return;
    }
    if let Some(display) = gdk::Display::default() {
        let theme = gtk4::IconTheme::for_display(&display);
        theme.add_search_path(&icons_root);
    }
}

pub fn install_app_css() -> gtk4::CssProvider {
    let provider = gtk4::CssProvider::new();
    provider.load_from_string(css::WALLEX_CSS);
    if let Some(display) = gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_USER + 1,
        );
    }
    provider
}

pub fn apply_theme_preference(pref: ThemePreference, root_widget: Option<&gtk4::Widget>) -> bool {
    let manager = adw::StyleManager::default();
    match pref {
        ThemePreference::Dark => manager.set_color_scheme(adw::ColorScheme::ForceDark),
        ThemePreference::Light => manager.set_color_scheme(adw::ColorScheme::ForceLight),
        ThemePreference::System => manager.set_color_scheme(adw::ColorScheme::Default),
    }

    let is_light = !manager.is_dark();
    if let Some(w) = root_widget {
        if is_light {
            w.add_css_class("wallex-light");
            w.remove_css_class("wallex-dark");
        } else {
            w.add_css_class("wallex-dark");
            w.remove_css_class("wallex-light");
        }
    }
    is_light
}
