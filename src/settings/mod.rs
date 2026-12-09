use crate::utils::diagnostics::{format_bytes, RuntimeMetrics};
use crate::wallpaper::{
    clamp_cache_limit_mb, format_cache_limit_label, AppSettings, GridDensity, GridLayoutMode,
    ImageQuality, ThemePreference, WallpaperFitMode, WindowControlStyle, MAX_CACHE_LIMIT_MB,
    MIN_CACHE_LIMIT_MB,
};
use adw::prelude::*;
use gtk4::gio;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Clone)]
pub struct SettingsDashboard {
    pub root: gtk4::ScrolledWindow,
    download_dir_row: adw::ActionRow,
    diag_summary_row: adw::ActionRow,
    diag_cache_row: adw::ActionRow,
    diag_log_view: gtk4::TextView,
    updating_ui: Rc<Cell<bool>>,
    theme_row: adw::ComboRow,
    dynamic_sidebar_row: adw::SwitchRow,
    reduced_motion_row: adw::SwitchRow,
    grid_layout_row: adw::ComboRow,
    grid_density_row: adw::ComboRow,
    win_ctrl_row: adw::ComboRow,
    quality_row: adw::ComboRow,
    fit_mode_row: adw::ComboRow,
    sync_uri_row: adw::SwitchRow,
    cache_limit_scale: gtk4::Scale,
    cache_limit_value_lbl: gtk4::Label,
    on_refresh_metrics: Rc<dyn Fn() -> RuntimeMetrics>,
}

impl SettingsDashboard {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        initial: AppSettings,
        on_change: Rc<dyn Fn(Box<dyn FnOnce(&mut AppSettings)>)>,
        on_clear_cache: Rc<dyn Fn()>,
        on_refresh_metrics: Rc<dyn Fn() -> RuntimeMetrics>,
    ) -> Self {
        let updating_ui = Rc::new(Cell::new(false));
        let pref_page = adw::PreferencesPage::new();
        pref_page.set_hexpand(true);
        pref_page.set_vexpand(true);

        // --- 1. Appearance ---
        let appearance_group = adw::PreferencesGroup::builder()
            .title("Appearance")
            .description("Theme mode, adaptive frosted sidebar, motion, and gallery layout")
            .build();

        let theme_row = adw::ComboRow::builder()
            .title("Color Theme")
            .subtitle("Primary design uses dark charcoal with frosted glass")
            .model(&gtk4::StringList::new(&["Dark Mode", "Light Mode", "System Default"]))
            .build();
        theme_row.set_selected(initial.theme.index());

        let dynamic_sidebar_row = adw::SwitchRow::builder()
            .title("Dynamic Adaptive Sidebar Colors")
            .subtitle("Smoothly tint the frosted sidebar from visible wallpapers")
            .active(initial.dynamic_sidebar_colors)
            .build();

        let reduced_motion_row = adw::SwitchRow::builder()
            .title("Reduced Motion")
            .subtitle("Disable hover enlargement &amp; crossfade animations")
            .active(initial.reduced_motion)
            .build();

        let grid_layout_row = adw::ComboRow::builder()
            .title("Wallpaper Grid Layout")
            .subtitle("Preserve mixed image aspect ratios or use uniform 16:10 tiles")
            .model(&gtk4::StringList::new(&["Adaptive Aspect", "Uniform 16:10"]))
            .build();
        grid_layout_row.set_selected(match initial.grid_layout {
            GridLayoutMode::AdaptiveAspect => 0,
            GridLayoutMode::UniformGrid => 1,
        });

        let grid_density_row = adw::ComboRow::builder()
            .title("Tile Size")
            .model(&gtk4::StringList::new(&["Compact", "Balanced", "Large"]))
            .build();
        grid_density_row.set_selected(match initial.grid_density {
            GridDensity::Compact => 0,
            GridDensity::Balanced => 1,
            GridDensity::Large => 2,
        });

        let win_ctrl_row = adw::ComboRow::builder()
            .title("Window Control Style")
            .subtitle("Choose default native controls or circular macOS-style buttons on the right")
            .model(&gtk4::StringList::new(&["Default / Existing Style", "macOS Style"]))
            .build();
        win_ctrl_row.set_selected(initial.window_control_style.index());

        appearance_group.add(&theme_row);
        appearance_group.add(&dynamic_sidebar_row);
        appearance_group.add(&reduced_motion_row);
        appearance_group.add(&grid_layout_row);
        appearance_group.add(&grid_density_row);
        appearance_group.add(&win_ctrl_row);

        // --- 2. Downloads ---
        let downloads_group = adw::PreferencesGroup::builder()
            .title("Downloads")
            .description("Destination folder and export quality")
            .build();

        let download_dir_row = adw::ActionRow::builder()
            .title("Default Download Location")
            .subtitle(&initial.download_dir)
            .activatable(true)
            .build();
        let choose_btn = gtk4::Button::with_label("Choose Folder");
        choose_btn.add_css_class("pill-btn");
        choose_btn.set_valign(gtk4::Align::Center);
        download_dir_row.add_suffix(&choose_btn);

        let quality_row = adw::ComboRow::builder()
            .title("Download Image Quality")
            .subtitle("Choose original files or resized balanced exports")
            .model(&gtk4::StringList::new(&[
                "Original Resolution",
                "High (92% JPEG)",
                "Balanced (1080p Max)",
            ]))
            .build();
        quality_row.set_selected(initial.image_quality.index());

        downloads_group.add(&download_dir_row);
        downloads_group.add(&quality_row);

        // --- 3. Wallpaper ---
        let wallpaper_group = adw::PreferencesGroup::builder()
            .title("Wallpaper")
            .description("Desktop background fit and native GNOME integration")
            .build();

        let fit_mode_row = adw::ComboRow::builder()
            .title("Default Wallpaper Fit Mode")
            .model(&gtk4::StringList::new(&[
                "Fill (Zoom)",
                "Fit (Scaled)",
                "Centered",
                "Stretched",
                "Spanned Across Displays",
            ]))
            .build();
        fit_mode_row.set_selected(initial.default_fit_mode.index());

        let sync_uri_row = adw::SwitchRow::builder()
            .title("Sync Light &amp; Dark Desktop Wallpaper")
            .subtitle("Apply wallpaper to both GNOME picture-uri and picture-uri-dark")
            .active(initial.sync_dark_and_light_uri)
            .build();

        wallpaper_group.add(&fit_mode_row);
        wallpaper_group.add(&sync_uri_row);

        // --- 4. Application & Diagnostics ---
        let app_group = adw::PreferencesGroup::builder()
            .title("Application &amp; Diagnostics")
            .description("Version details, open-source notices, cache health, and runtime profiling")
            .build();

        let pkg_version = env!("CARGO_PKG_VERSION");
        let version_row = adw::ActionRow::builder()
            .title("Wallex")
            .subtitle(&format!("Version {pkg_version} · Native Rust + GTK4 + Libadwaita"))
            .build();
        let github_btn = gtk4::Button::with_label("GitHub");
        github_btn.add_css_class("pill-btn");
        github_btn.set_valign(gtk4::Align::Center);
        github_btn.set_tooltip_text(Some("https://github.com/Urxfather/Wallex"));
        let about_btn = gtk4::Button::with_label("About Wallex");
        about_btn.add_css_class("pill-btn");
        about_btn.set_valign(gtk4::Align::Center);
        version_row.add_suffix(&github_btn);
        version_row.add_suffix(&about_btn);

        let licenses_row = adw::ActionRow::builder()
            .title("Open-Source Licenses")
            .subtitle("GTK4, Libadwaita, rusqlite, image, sha2, serde")
            .activatable(true)
            .build();
        let lic_btn = gtk4::Button::with_label("View Licenses");
        lic_btn.add_css_class("pill-btn");
        lic_btn.set_valign(gtk4::Align::Center);
        licenses_row.add_suffix(&lic_btn);

        let diag_summary_row = adw::ActionRow::builder()
            .title("Runtime Process &amp; Display")
            .subtitle("Click Refresh to inspect live RSS memory and backend telemetry")
            .build();
        let refresh_diag_btn = gtk4::Button::with_label("Refresh");
        refresh_diag_btn.add_css_class("pill-btn");
        refresh_diag_btn.set_valign(gtk4::Align::Center);
        diag_summary_row.add_suffix(&refresh_diag_btn);

        let cache_limit_row = adw::ActionRow::builder()
            .title("Wallpaper Cache Limit")
            .subtitle("Maximum disk space for cached thumbnails and previews (downloads are never deleted)")
            .build();
        let cache_limit_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .valign(gtk4::Align::Center)
            .build();
        let initial_cache_mb = clamp_cache_limit_mb(initial.cache_limit_mb);
        let cache_limit_scale = gtk4::Scale::with_range(
            gtk4::Orientation::Horizontal,
            MIN_CACHE_LIMIT_MB as f64,
            MAX_CACHE_LIMIT_MB as f64,
            50.0,
        );
        cache_limit_scale.set_size_request(180, -1);
        cache_limit_scale.set_draw_value(false);
        cache_limit_scale.set_value(initial_cache_mb as f64);
        let cache_limit_value_lbl =
            gtk4::Label::new(Some(&format_cache_limit_label(initial_cache_mb)));
        cache_limit_value_lbl.add_css_class("badge-chip");
        cache_limit_value_lbl.set_width_chars(7);
        cache_limit_box.append(&cache_limit_scale);
        cache_limit_box.append(&cache_limit_value_lbl);
        cache_limit_row.add_suffix(&cache_limit_box);

        let diag_cache_row = adw::ActionRow::builder()
            .title("Thumbnail, Texture &amp; Palette Caches")
            .subtitle("Inspect cache footprint")
            .build();
        let clear_cache_btn = gtk4::Button::with_label("Clear Cache");
        clear_cache_btn.add_css_class("pill-btn");
        clear_cache_btn.set_valign(gtk4::Align::Center);
        diag_cache_row.add_suffix(&clear_cache_btn);

        let diag_expander = adw::ExpanderRow::builder()
            .title("Diagnostic Event Log")
            .subtitle("Recent background decoding, palette quantization, and wallpaper actions")
            .build();
        let diag_log_view = gtk4::TextView::builder()
            .editable(false)
            .monospace(true)
            .wrap_mode(gtk4::WrapMode::WordChar)
            .top_margin(8)
            .bottom_margin(8)
            .left_margin(10)
            .right_margin(10)
            .build();
        diag_log_view.set_size_request(-1, 150);
        let log_scroll = gtk4::ScrolledWindow::builder()
            .max_content_height(180)
            .min_content_height(130)
            .child(&diag_log_view)
            .build();
        let log_row = adw::PreferencesRow::builder()
            .activatable(false)
            .child(&log_scroll)
            .build();
        diag_expander.add_row(&log_row);

        app_group.add(&version_row);
        app_group.add(&licenses_row);
        app_group.add(&diag_summary_row);
        app_group.add(&cache_limit_row);
        app_group.add(&diag_cache_row);
        app_group.add(&diag_expander);

        pref_page.add(&appearance_group);
        pref_page.add(&downloads_group);
        pref_page.add(&wallpaper_group);
        pref_page.add(&app_group);

        let root = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&pref_page)
            .build();

        // Connect change handlers guarded by updating_ui
        let oc = on_change.clone();
        let uu = updating_ui.clone();
        win_ctrl_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let style = WindowControlStyle::from_index(row.selected());
            oc(Box::new(move |s| s.window_control_style = style));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        theme_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let pref = ThemePreference::from_index(row.selected());
            oc(Box::new(move |s| s.theme = pref));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        win_ctrl_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let style = WindowControlStyle::from_index(row.selected());
            oc(Box::new(move |s| s.window_control_style = style));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        dynamic_sidebar_row.connect_active_notify(move |row| {
            if uu.get() {
                return;
            }
            let val = row.is_active();
            oc(Box::new(move |s| s.dynamic_sidebar_colors = val));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        win_ctrl_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let style = WindowControlStyle::from_index(row.selected());
            oc(Box::new(move |s| s.window_control_style = style));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        reduced_motion_row.connect_active_notify(move |row| {
            if uu.get() {
                return;
            }
            let val = row.is_active();
            oc(Box::new(move |s| s.reduced_motion = val));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        win_ctrl_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let style = WindowControlStyle::from_index(row.selected());
            oc(Box::new(move |s| s.window_control_style = style));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        grid_layout_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let mode = if row.selected() == 1 {
                GridLayoutMode::UniformGrid
            } else {
                GridLayoutMode::AdaptiveAspect
            };
            oc(Box::new(move |s| s.grid_layout = mode));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        win_ctrl_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let style = WindowControlStyle::from_index(row.selected());
            oc(Box::new(move |s| s.window_control_style = style));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        grid_density_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let dens = match row.selected() {
                0 => GridDensity::Compact,
                2 => GridDensity::Large,
                _ => GridDensity::Balanced,
            };
            oc(Box::new(move |s| s.grid_density = dens));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        win_ctrl_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let style = WindowControlStyle::from_index(row.selected());
            oc(Box::new(move |s| s.window_control_style = style));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        quality_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let q = ImageQuality::from_index(row.selected());
            oc(Box::new(move |s| s.image_quality = q));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        win_ctrl_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let style = WindowControlStyle::from_index(row.selected());
            oc(Box::new(move |s| s.window_control_style = style));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        fit_mode_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let fit = WallpaperFitMode::from_index(row.selected());
            oc(Box::new(move |s| s.default_fit_mode = fit));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        win_ctrl_row.connect_selected_notify(move |row| {
            if uu.get() {
                return;
            }
            let style = WindowControlStyle::from_index(row.selected());
            oc(Box::new(move |s| s.window_control_style = style));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        sync_uri_row.connect_active_notify(move |row| {
            if uu.get() {
                return;
            }
            let val = row.is_active();
            oc(Box::new(move |s| s.sync_dark_and_light_uri = val));
        });

        let oc = on_change.clone();
        let uu = updating_ui.clone();
        let cl_lbl = cache_limit_value_lbl.clone();
        cache_limit_scale.connect_value_changed(move |scale| {
            let raw = scale.value().round() as u32;
            let snapped = if raw >= 1000 {
                MAX_CACHE_LIMIT_MB
            } else {
                let step = 50u32;
                let offset = raw.saturating_sub(MIN_CACHE_LIMIT_MB);
                let rounded = MIN_CACHE_LIMIT_MB + ((offset + step / 2) / step) * step;
                clamp_cache_limit_mb(rounded)
            };
            cl_lbl.set_text(&format_cache_limit_label(snapped));
            if uu.get() {
                return;
            }
            oc(Box::new(move |s| s.cache_limit_mb = snapped));
        });

        // Folder Picker Dialog
        let oc_dir = on_change;
        let dir_row_weak = download_dir_row.downgrade();
        choose_btn.connect_clicked(move |btn| {
            let dlg = gtk4::FileDialog::builder()
                .title("Select Default Download Directory")
                .modal(true)
                .build();
            if let Some(cur_sub) = dir_row_weak.upgrade().and_then(|r| r.subtitle()) {
                let p = PathBuf::from(cur_sub.as_str());
                if p.exists() {
                    dlg.set_initial_folder(Some(&gio::File::for_path(&p)));
                }
            }
            let win = btn
                .root()
                .and_then(|r| r.downcast::<gtk4::Window>().ok());
            let oc_inner = oc_dir.clone();
            let row_w = dir_row_weak.clone();
            dlg.select_folder(win.as_ref(), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res {
                    if let Some(path) = file.path() {
                        let s = path.display().to_string();
                        if let Some(r) = row_w.upgrade() {
                            r.set_subtitle(&s);
                        }
                        oc_inner(Box::new(move |cfg| cfg.download_dir = s));
                    }
                }
            });
        });

        // GitHub Repository link in default browser
        github_btn.connect_clicked(|btn| {
            let win = btn
                .root()
                .and_then(|r| r.downcast::<gtk4::Window>().ok());
            let launcher = gtk4::UriLauncher::new("https://github.com/Urxfather/Wallex");
            launcher.launch(win.as_ref(), gio::Cancellable::NONE, |_| {});
        });

        // About Dialog (correct Wallex GitHub repository URL)
        let page_weak = pref_page.downgrade();
        about_btn.connect_clicked(move |_| {
            if let Some(p) = page_weak.upgrade() {
                let about = adw::AboutDialog::builder()
                    .application_name("Wallex")
                    .version(env!("CARGO_PKG_VERSION"))
                    .developer_name("Wallex Contributors")
                    .license_type(gtk4::License::MitX11)
                    .comments("A native Rust, GTK4 & Libadwaita desktop wallpaper platform featuring frosted glassmorphism, dynamic wallpaper theme matching, GPU-accelerated hover interactions, and local SQLite persistence.")
                    .website("https://github.com/Urxfather/Wallex")
                    .issue_url("https://github.com/Urxfather/Wallex/issues")
                    .build();
                about.present(Some(&p));
            }
        });

        // Open-Source Licenses Dialog
        let page_weak2 = pref_page.downgrade();
        lic_btn.connect_clicked(move |_| {
            if let Some(p) = page_weak2.upgrade() {
                let dlg = adw::AlertDialog::builder()
                    .heading("Open-Source Licenses")
                    .body("Wallex is built with open-source components:\n\n• GTK4 & Libadwaita (LGPL-2.1+)\n• gtk4-rs & libadwaita-rs (MIT)\n• rusqlite & SQLite3 (MIT / Public Domain)\n• image-rs (MIT / Apache-2.0)\n• serde & serde_json (MIT / Apache-2.0)\n• sha2 & directories (MIT / Apache-2.0)\n\nSample wallpaper artwork included in assets/wallpapers is procedurally generated under MIT. Future remote sources (such as DharmX Walls) maintain per-asset upstream attribution and license verification.")
                    .build();
                dlg.add_response("close", "Close");
                dlg.present(Some(&p));
            }
        });

        let dash = Self {
            root,
            download_dir_row,
            diag_summary_row,
            diag_cache_row,
            diag_log_view,
            updating_ui,
            theme_row,
            dynamic_sidebar_row,
            reduced_motion_row,
            grid_layout_row,
            grid_density_row,
            win_ctrl_row,
            quality_row,
            fit_mode_row,
            sync_uri_row,
            cache_limit_scale,
            cache_limit_value_lbl,
            on_refresh_metrics,
        };

        let d_ref = dash.clone();
        refresh_diag_btn.connect_clicked(move |_| d_ref.refresh_diagnostics());

        let d_clr = dash.clone();
        clear_cache_btn.connect_clicked(move |_| {
            on_clear_cache();
            d_clr.refresh_diagnostics();
        });

        dash
    }

    pub fn sync_from_settings(&self, s: &AppSettings) {
        self.updating_ui.set(true);
        self.theme_row.set_selected(s.theme.index());
        self.dynamic_sidebar_row.set_active(s.dynamic_sidebar_colors);
        self.reduced_motion_row.set_active(s.reduced_motion);
        self.grid_layout_row.set_selected(match s.grid_layout {
            GridLayoutMode::AdaptiveAspect => 0,
            GridLayoutMode::UniformGrid => 1,
        });
        self.grid_density_row.set_selected(match s.grid_density {
            GridDensity::Compact => 0,
            GridDensity::Balanced => 1,
            GridDensity::Large => 2,
        });
        self.win_ctrl_row.set_selected(s.window_control_style.index());
        self.download_dir_row.set_subtitle(&s.download_dir);
        self.quality_row.set_selected(s.image_quality.index());
        self.fit_mode_row.set_selected(s.default_fit_mode.index());
        self.sync_uri_row.set_active(s.sync_dark_and_light_uri);
        let clamped_cache = clamp_cache_limit_mb(s.cache_limit_mb);
        self.cache_limit_scale.set_value(clamped_cache as f64);
        self.cache_limit_value_lbl
            .set_text(&format_cache_limit_label(clamped_cache));
        self.updating_ui.set(false);
    }

    pub fn refresh_diagnostics(&self) {
        let m = (self.on_refresh_metrics)();
        self.apply_metrics(&m);
    }

    pub fn apply_metrics(&self, m: &RuntimeMetrics) {
        self.diag_summary_row.set_subtitle(&gtk4::glib::markup_escape_text(&format!(
            "RSS Memory: {:.1} MB · Session: {} ({}) · Active Decode Jobs: {}",
            m.rss_mb, m.desktop_session, m.display_backend, m.active_loader_jobs
        )));
        self.diag_cache_row.set_subtitle(&gtk4::glib::markup_escape_text(&format!(
            "RAM Textures: {} · Disk Thumbnails: {} ({}) · Palettes: {} · SQLite DB: {}",
            m.texture_cache_entries,
            m.disk_thumb_count,
            format_bytes(m.disk_thumb_bytes),
            m.palette_cache_entries,
            format_bytes(m.db_size_bytes),
        )));
        let buf = self.diag_log_view.buffer();
        if m.recent_logs.is_empty() {
            buf.set_text("No diagnostic events logged yet.");
        } else {
            buf.set_text(&m.recent_logs.join("\n"));
        }
    }
}
