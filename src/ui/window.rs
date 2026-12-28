use crate::admin::AdminConsoleWindow;
use crate::backend::{AdminApiService, WallpaperRepository};
use crate::categories::CategoriesDashboard;
use crate::community::CommunityDashboard;
use crate::components::{
    WallexLoadingOverlay, WallexSidebar, WallexTopBar, WindowRimOverlay,
    LOADING_FAILSAFE_TIMEOUT_MS, LOADING_SHOW_DELAY_MS,
};
use crate::devices::DevicesDashboard;
use crate::downloads::DownloadsDashboard;
use crate::favorites::FavoritesDashboard;
use crate::gallery::ExploreDashboard;
use crate::live::LiveWallpapersDashboard;
use crate::navigation::AppRoute;
use crate::preview::PreviewDashboard;
use crate::services::{
    DesktopWallpaperService, DownloadManager, ImageLoaderService, LivePlaybackManager,
    PaletteService, SidebarTintController, ThumbnailCache,
};
use crate::settings::SettingsDashboard;
use crate::storage::{SettingsStore, SqliteStorage};
use crate::theme::apply_theme_preference;
use crate::utils::diagnostics::{
    read_process_rss_mb, trace_enabled, trace_log, DiagnosticsLog, RuntimeMetrics,
};
use crate::utils::paths::AppPaths;
use crate::wallpaper::{
    reconcile_categories_with_wallpapers, AppSettings, DownloadRecord, ExploreSourceFilter,
    ThemePreference, Wallpaper, WindowControlStyle,
};
use adw::prelude::*;
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
struct CachedRouteCounts {
    explore: usize,
    categories: usize,
    live: usize,
    community: usize,
    my_media: usize,
    favorites: usize,
    downloads: usize,
}

#[derive(Clone)]
pub struct WallexWindow {
    pub window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    sidebar: WallexSidebar,
    top_bar: WallexTopBar,
    content_stack: gtk4::Stack,
    outer_stack: gtk4::Stack,
    explore: ExploreDashboard,
    categories: CategoriesDashboard,
    live_dash: LiveWallpapersDashboard,
    community: CommunityDashboard,
    devices: DevicesDashboard,
    favorites: FavoritesDashboard,
    downloads: DownloadsDashboard,
    settings_dash: SettingsDashboard,
    preview: PreviewDashboard,
    repo: Arc<dyn WallpaperRepository>,
    admin_api: Arc<dyn AdminApiService>,
    storage: SqliteStorage,
    settings_store: SettingsStore,
    paths: AppPaths,
    loader: ImageLoaderService,
    thumbs: ThumbnailCache,
    palette_svc: PaletteService,
    desktop_svc: DesktopWallpaperService,
    live_mgr: LivePlaybackManager,
    download_mgr: DownloadManager,
    diag: DiagnosticsLog,
    active_route: Rc<RefCell<AppRoute>>,
    nav_gen: Rc<Cell<u64>>,
    route_initialized: Rc<Cell<bool>>,
    cached_counts: Rc<RefCell<CachedRouteCounts>>,
    explore_right_controls: (gtk4::Button, gtk4::Button),
    right_controls_explore: Rc<Cell<bool>>,
    selected_wallpaper: Rc<RefCell<Option<Wallpaper>>>,
    tint_ctrl: SidebarTintController,
    light_mode: Rc<RefCell<bool>>,
    admin_window: Rc<RefCell<Option<AdminConsoleWindow>>>,
    last_toast: Rc<RefCell<Option<adw::Toast>>>,
    loading_overlay: WallexLoadingOverlay,
    apply_gen: Rc<Cell<u64>>,
    offline_mode: Rc<Cell<bool>>,
    startup_offline_prompt_shown: Rc<Cell<bool>>,
    offline_banner: gtk4::Box,
}

impl WallexWindow {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: &adw::Application,
        paths: AppPaths,
        storage: SqliteStorage,
        repo: Arc<dyn WallpaperRepository>,
        admin_api: Arc<dyn AdminApiService>,
        settings_store: SettingsStore,
        thumbs: ThumbnailCache,
        loader: ImageLoaderService,
        palette_svc: PaletteService,
        desktop_svc: DesktopWallpaperService,
        download_mgr: DownloadManager,
        diag: DiagnosticsLog,
    ) -> Self {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Wallex")
            .default_width(1260)
            .default_height(800)
            .width_request(860)
            .height_request(580)
            .build();
        window.add_css_class("wallex-root");

        let cur_settings = settings_store.get();
        let is_light = apply_theme_preference(cur_settings.theme, Some(window.upcast_ref()));
        let light_mode = Rc::new(RefCell::new(is_light));

        let toast_overlay = adw::ToastOverlay::new();
        let outer_stack = gtk4::Stack::new();
        outer_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        outer_stack.set_transition_duration(if cur_settings.reduced_motion { 0 } else { 180 });

        let split_root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(0)
            .hexpand(true)
            .vexpand(true)
            .build();

        let win_cell: Rc<RefCell<Option<WallexWindow>>> = Rc::new(RefCell::new(None));

        // Sidebar
        let w_nav = win_cell.clone();
        let logo_path = paths.logo_file();
        let sidebar = WallexSidebar::new(
            Some(logo_path.as_path()),
            Box::new(move |route| {
                if let Some(w) = w_nav.borrow().as_ref() {
                    w.navigate_to(route);
                }
            }),
        );
        sidebar.set_preferences(
            cur_settings.dynamic_sidebar_colors,
            cur_settings.reduced_motion,
            is_light,
        );
        let tint_ctrl = SidebarTintController::new(
            sidebar.clone(),
            palette_svc.clone(),
            loader.clone(),
            thumbs.clone(),
            is_light,
        );

        // Main content column (right of sidebar)
        let right_col = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(0)
            .hexpand(true)
            .vexpand(true)
            .build();

        let top_bar = WallexTopBar::new();
        top_bar.set_window_control_style(cur_settings.window_control_style);

        let content_stack = gtk4::Stack::new();
        content_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        content_stack.set_transition_duration(if cur_settings.reduced_motion { 0 } else { 160 });
        content_stack.set_hexpand(true);
        content_stack.set_vexpand(true);

        // Shared callbacks into WallexWindow
        let w_open = win_cell.clone();
        let on_open_preview: Rc<dyn Fn(Wallpaper, Vec<Wallpaper>)> = Rc::new(move |wp, list| {
            if let Some(w) = w_open.borrow().as_ref() {
                w.open_preview(wp, list);
            }
        });

        let w_sel = win_cell.clone();
        let on_select: Rc<dyn Fn(Wallpaper)> = Rc::new(move |wp| {
            if let Some(w) = w_sel.borrow().as_ref() {
                w.select_wallpaper(wp);
            }
        });

        let w_fav = win_cell.clone();
        let on_toggle_fav: Rc<dyn Fn(String)> = Rc::new(move |id| {
            if let Some(w) = w_fav.borrow().as_ref() {
                w.toggle_favorite_by_id(&id);
            }
        });

        let on_visible_changed: Rc<dyn Fn(Vec<(String, f32)>)> = Rc::new(move |_weights| {
            // Single global sidebar theme tracks only the last selected/applied wallpaper, not scroll tiles.
        });

        let w_apply_sel = win_cell.clone();
        let on_apply_selected: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(w) = w_apply_sel.borrow().as_ref() {
                w.apply_selected_wallpaper();
            }
        });

        let w_prev_sel = win_cell.clone();
        let on_preview_selected: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(w) = w_prev_sel.borrow().as_ref() {
                w.preview_selected_wallpaper();
            }
        });

        let w_layout = win_cell.clone();
        let on_layout_pref: Rc<dyn Fn(_, _)> = Rc::new(move |mode, dens| {
            if let Some(w) = w_layout.borrow().as_ref() {
                w.update_settings(Box::new(move |s| {
                    s.grid_layout = mode;
                    s.grid_density = dens;
                }));
            }
        });

        // 1. Explore Dashboard
        let explore = ExploreDashboard::new(
            loader.clone(),
            paths.clone(),
            on_open_preview.clone(),
            on_select,
            on_toggle_fav.clone(),
            on_apply_selected.clone(),
            on_preview_selected,
            on_layout_pref,
            on_visible_changed.clone(),
        );
        explore.grid.set_layout_preferences(
            cur_settings.grid_layout,
            cur_settings.grid_density,
            cur_settings.reduced_motion,
        );

        let w_exp_cnt = win_cell.clone();
        explore.set_on_count_changed(Rc::new(move |count, cat| {
            if let Some(w) = w_exp_cnt.borrow().as_ref() {
                if *w.active_route.borrow() == AppRoute::Explore {
                    let badge = match cat {
                        Some(c) => format!("{c} · {count} wallpapers"),
                        None => format!("{count} wallpapers"),
                    };
                    w.top_bar
                        .set_header(AppRoute::Explore.icon_name(), AppRoute::Explore.label(), &badge);
                }
            }
        }));

        // 2. Categories Dashboard
        let w_cat = win_cell.clone();
        let categories = CategoriesDashboard::new(
            loader.clone(),
            paths.clone(),
            Rc::new(move |cat_name| {
                if let Some(w) = w_cat.borrow().as_ref() {
                    w.navigate_to(AppRoute::Explore);
                    w.explore.filter_by_category(Some(cat_name));
                }
            }),
        );

        // 3. Community Dashboard (with integrated My Media)
        let w_comm_imp = win_cell.clone();
        let w_comm_rem = win_cell.clone();
        let community = CommunityDashboard::new(
            loader.clone(),
            paths.clone(),
            on_open_preview.clone(),
            on_toggle_fav.clone(),
            on_visible_changed.clone(),
            Rc::new(move |import_paths| {
                if let Some(w) = w_comm_imp.borrow().as_ref() {
                    w.import_my_media_paths(import_paths);
                }
            }),
            Rc::new(move |id| {
                if let Some(w) = w_comm_rem.borrow().as_ref() {
                    w.remove_my_media_by_id(&id);
                }
            }),
        );
        community.set_layout_preferences(
            cur_settings.grid_layout,
            cur_settings.grid_density,
            cur_settings.reduced_motion,
        );

        // 4. My Devices Dashboard
        let w_dev_ref = win_cell.clone();
        let w_dev_app = win_cell.clone();
        let w_dev_prev = win_cell.clone();
        let devices = DevicesDashboard::new(
            loader.clone(),
            Rc::new(move || {
                if let Some(w) = w_dev_ref.borrow().as_ref() {
                    w.refresh_devices_async(w.nav_gen.get());
                    w.show_toast("Refreshed device and monitor status");
                }
            }),
            Rc::new(move || {
                if let Some(w) = w_dev_app.borrow().as_ref() {
                    w.apply_selected_wallpaper();
                }
            }),
            Rc::new(move |path, title| {
                if let Some(w) = w_dev_prev.borrow().as_ref() {
                    w.open_path_in_preview(&path, &title);
                }
            }),
        );

        // 5. Favorites Dashboard
        let w_fav_browse = win_cell.clone();
        let favorites = FavoritesDashboard::new(
            loader.clone(),
            paths.clone(),
            on_open_preview,
            on_toggle_fav,
            Rc::new(move || {
                if let Some(w) = w_fav_browse.borrow().as_ref() {
                    w.navigate_to(AppRoute::Explore);
                }
            }),
            on_visible_changed,
        );
        favorites.set_layout_preferences(
            cur_settings.grid_layout,
            cur_settings.grid_density,
            cur_settings.reduced_motion,
        );

        // 6. Downloads Dashboard
        let w_dl_rem = win_cell.clone();
        let w_dl_app = win_cell.clone();
        let w_dl_prev = win_cell.clone();
        let w_dl_exp = win_cell.clone();
        let downloads = DownloadsDashboard::new(
            loader.clone(),
            Rc::new(move |id| {
                if let Some(w) = w_dl_rem.borrow().as_ref() {
                    if let Err(e) = w.repo.remove_download(&id) {
                        w.show_toast(&format!("Error removing download: {e}"));
                    } else {
                        w.refresh_downloads();
                        w.show_toast("Removed download entry");
                    }
                }
            }),
            Rc::new(move |path, title| {
                if let Some(w) = w_dl_app.borrow().as_ref() {
                    w.apply_path(&path, &title);
                }
            }),
            Rc::new(move |rec| {
                if let Some(w) = w_dl_prev.borrow().as_ref() {
                    w.open_download_in_preview(&rec);
                }
            }),
            Rc::new(move || {
                if let Some(w) = w_dl_exp.borrow().as_ref() {
                    w.navigate_to(AppRoute::Explore);
                }
            }),
        );

        let live_mgr = LivePlaybackManager::new(paths.clone(), desktop_svc.clone(), diag.clone());
        let w_live_toast = win_cell.clone();
        let w_live_count = win_cell.clone();
        let live_dash = LiveWallpapersDashboard::new(
            storage.clone(),
            settings_store.clone(),
            live_mgr.clone(),
            paths.clone(),
            Rc::new(move |msg| {
                if let Some(w) = w_live_toast.borrow().as_ref() {
                    w.show_toast(msg);
                }
            }),
        );
        live_dash.set_on_count_changed(Rc::new(move |count| {
            if let Some(w) = w_live_count.borrow().as_ref() {
                w.cached_counts.borrow_mut().live = count;
                if w.route_initialized.get()
                    && *w.active_route.borrow() == AppRoute::LiveWallpapers
                    && w.content_stack.visible_child_name().as_deref() != Some("preview")
                {
                    w.update_top_bar_header_for(AppRoute::LiveWallpapers);
                }
            }
        }));

        // 7. Settings Dashboard
        let w_set_chg = win_cell.clone();
        let w_set_clr = win_cell.clone();
        let w_set_met = win_cell.clone();
        let settings_dash = SettingsDashboard::new(
            cur_settings.clone(),
            Rc::new(move |mutator| {
                if let Some(w) = w_set_chg.borrow().as_ref() {
                    w.update_settings(mutator);
                }
            }),
            Rc::new(move || {
                if let Some(w) = w_set_clr.borrow().as_ref() {
                    let _ = w.thumbs.clear();
                    w.loader.clear_memory_caches();
                    w.show_toast("Cleared disk & memory thumbnail caches");
                }
            }),
            Rc::new(move || {
                if let Some(w) = w_set_met.borrow().as_ref() {
                    w.collect_metrics()
                } else {
                    RuntimeMetrics {
                        rss_mb: read_process_rss_mb(),
                        texture_cache_entries: 0,
                        disk_thumb_count: 0,
                        disk_thumb_bytes: 0,
                        palette_cache_entries: 0,
                        db_size_bytes: 0,
                        active_loader_jobs: 0,
                        desktop_session: DesktopWallpaperService::detect_desktop_session(),
                        display_backend: DesktopWallpaperService::detect_display_backend(),
                        recent_logs: Vec::new(),
                    }
                }
            }),
        );

        content_stack.add_named(&explore.root, Some(AppRoute::Explore.id()));
        content_stack.add_named(&categories.root, Some(AppRoute::Categories.id()));
        content_stack.add_named(&live_dash.root, Some(AppRoute::LiveWallpapers.id()));
        content_stack.add_named(&community.root, Some(AppRoute::Community.id()));
        content_stack.add_named(&devices.root, Some(AppRoute::MyDevices.id()));
        content_stack.add_named(&favorites.root, Some(AppRoute::Favorites.id()));
        content_stack.add_named(&downloads.root, Some(AppRoute::Downloads.id()));
        content_stack.add_named(&settings_dash.root, Some(AppRoute::Settings.id()));

        // Register all wallpaper dashboards with the single shared SidebarTintController
        tint_ctrl.register_grid(AppRoute::Explore, &explore.grid, &explore.scrolled);
        tint_ctrl.register_categories(&categories);
        tint_ctrl.register_grid(AppRoute::Community, &community.grid, &community.scrolled);
        tint_ctrl.register_devices(&devices);
        tint_ctrl.register_grid(AppRoute::Favorites, &favorites.grid, &favorites.scrolled);
        tint_ctrl.register_downloads(&downloads);

        right_col.append(&top_bar.root);

        let offline_banner = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .margin_start(16)
            .margin_end(16)
            .margin_top(6)
            .margin_bottom(2)
            .visible(false)
            .build();
        offline_banner.add_css_class("admin-banner");
        let off_icon = gtk4::Image::from_icon_name("network-offline-symbolic");
        off_icon.set_pixel_size(16);
        let off_lbl = gtk4::Label::new(Some(
            "Offline mode — showing locally cached and downloaded wallpapers only.",
        ));
        off_lbl.set_xalign(0.0);
        off_lbl.set_hexpand(true);
        off_lbl.add_css_class("caption-heading");
        let off_downloads_btn = gtk4::Button::with_label("Downloads");
        off_downloads_btn.add_css_class("pill-btn");
        let w_od = win_cell.clone();
        off_downloads_btn.connect_clicked(move |_| {
            if let Some(w) = w_od.borrow().as_ref() {
                w.navigate_to(AppRoute::Downloads);
            }
        });
        let off_retry_btn = gtk4::Button::with_label("Retry Connection");
        off_retry_btn.add_css_class("pill-accent");
        let w_or = win_cell.clone();
        off_retry_btn.connect_clicked(move |_| {
            if let Some(w) = w_or.borrow().as_ref() {
                w.retry_connectivity();
            }
        });
        offline_banner.append(&off_icon);
        offline_banner.append(&off_lbl);
        offline_banner.append(&off_downloads_btn);
        offline_banner.append(&off_retry_btn);
        right_col.append(&offline_banner);

        let loading_overlay = WallexLoadingOverlay::new(
            &paths.assets_dir,
            &paths.cache_dir,
            cur_settings.reduced_motion,
        );
        let dash_overlay = gtk4::Overlay::new();
        dash_overlay.set_hexpand(true);
        dash_overlay.set_vexpand(true);
        dash_overlay.set_child(Some(&content_stack));
        dash_overlay.add_overlay(&loading_overlay.root);
        dash_overlay.set_measure_overlay(&loading_overlay.root, false);
        dash_overlay.set_clip_overlay(&loading_overlay.root, false);
        right_col.append(&dash_overlay);

        split_root.append(&sidebar);
        split_root.append(&right_col);

        // Fullscreen Preview Layer (keeps sidebar visible for dynamic palette adaptation!)
        let preview_split = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(0)
            .hexpand(true)
            .vexpand(true)
            .build();
        // We place Preview inside content_stack (or right side of sidebar!) so sidebar stays visible and smoothly adapts to the opened wallpaper!
        let w_pr_close = win_cell.clone();
        let w_pr_fav = win_cell.clone();
        let w_pr_dl = win_cell.clone();
        let w_pr_app = win_cell.clone();
        let w_pr_act = win_cell.clone();
        let preview = PreviewDashboard::new(
            loader.clone(),
            paths.clone(),
            Rc::new(move || {
                if let Some(w) = w_pr_close.borrow().as_ref() {
                    w.close_preview();
                }
            }),
            Rc::new(move |wp| {
                if let Some(w) = w_pr_fav.borrow().as_ref() {
                    w.toggle_favorite_by_id(&wp.id);
                }
            }),
            Rc::new(move |wp| {
                if let Some(w) = w_pr_dl.borrow().as_ref() {
                    w.download_wallpaper(&wp);
                }
            }),
            Rc::new(move |wp| {
                if let Some(w) = w_pr_app.borrow().as_ref() {
                    let p = w.paths.wallpaper_file(&wp.filename);
                    w.apply_path(&p, &wp.title);
                }
            }),
            Rc::new(move |wp| {
                if let Some(w) = w_pr_act.borrow().as_ref() {
                    let path = w.paths.wallpaper_file(&wp.filename);
                    w.tint_ctrl.set_preview(Some((wp.id.clone(), path)));
                    w.mark_wallpaper_viewed(&wp.id, wp.is_viewed);
                }
            }),
        );
        content_stack.add_named(&preview.root, Some("preview"));
        preview.set_window_control_style(cur_settings.window_control_style);
        preview.set_reduced_motion(cur_settings.reduced_motion);
        let _ = preview_split;

        outer_stack.add_named(&split_root, Some("main"));
        toast_overlay.set_child(Some(&outer_stack));

        let window_overlay = gtk4::Overlay::new();
        window_overlay.set_child(Some(&toast_overlay));
        let rim_overlay = WindowRimOverlay::new();
        window_overlay.add_overlay(&rim_overlay);
        window_overlay.set_measure_overlay(&rim_overlay, false);
        window_overlay.set_clip_overlay(&rim_overlay, false);

        window.set_content(Some(&window_overlay));

        let rim_max = rim_overlay.clone();
        let sb_max = sidebar.clone();
        window.connect_maximized_notify(move |_| {
            rim_max.queue_draw();
            sb_max.queue_draw();
        });
        let rim_fs = rim_overlay;
        let sb_fs = sidebar.clone();
        window.connect_fullscreened_notify(move |_| {
            rim_fs.queue_draw();
            sb_fs.queue_draw();
        });

        let explore_q_btn = gtk4::Button::with_label("All Sources");
        explore_q_btn.add_css_class("pill-btn");
        let w_eq = win_cell.clone();
        explore_q_btn.connect_clicked(move |_| {
            if let Some(w) = w_eq.borrow().as_ref() {
                w.explore.filter_by_source(ExploreSourceFilter::All);
                w.explore.filter_by_category(None);
                w.show_toast("Showing integrated Curated, Community & My Media gallery");
            }
        });
        let explore_apply_btn = gtk4::Button::with_label("Apply Selected");
        explore_apply_btn.add_css_class("pill-accent");
        let w_ea = win_cell.clone();
        explore_apply_btn.connect_clicked(move |_| {
            if let Some(w) = w_ea.borrow().as_ref() {
                w.apply_selected_wallpaper();
            }
        });

        let inst = Self {
            window: window.clone(),
            toast_overlay,
            sidebar,
            top_bar,
            content_stack,
            outer_stack,
            explore,
            categories,
            live_dash,
            community,
            devices,
            favorites,
            downloads,
            settings_dash,
            preview,
            repo,
            admin_api,
            storage,
            settings_store,
            paths,
            loader,
            thumbs,
            palette_svc,
            desktop_svc,
            live_mgr,
            download_mgr,
            diag,
            active_route: Rc::new(RefCell::new(AppRoute::Explore)),
            nav_gen: Rc::new(Cell::new(0)),
            route_initialized: Rc::new(Cell::new(false)),
            cached_counts: Rc::new(RefCell::new(CachedRouteCounts::default())),
            explore_right_controls: (explore_q_btn, explore_apply_btn),
            right_controls_explore: Rc::new(Cell::new(false)),
            selected_wallpaper: Rc::new(RefCell::new(None)),
            tint_ctrl,
            light_mode,
            admin_window: Rc::new(RefCell::new(None)),
            last_toast: Rc::new(RefCell::new(None)),
            loading_overlay: loading_overlay.clone(),
            apply_gen: Rc::new(Cell::new(0)),
            offline_mode: Rc::new(Cell::new(false)),
            startup_offline_prompt_shown: Rc::new(Cell::new(false)),
            offline_banner,
        };

        *win_cell.borrow_mut() = Some(inst.clone());

        let ov_ready = loading_overlay.clone();
        inst.explore
            .grid
            .set_on_first_image_ready(Rc::new(move || {
                ov_ready.notify_first_image_ready();
            }));

        inst.setup_shortcuts();
        inst.reload_all_data();
        inst.navigate_to(AppRoute::Explore);
        inst.trigger_remote_sync();
        inst.schedule_startup_loading_timers();
        inst.start_connectivity_monitor();
        inst.reconcile_live_startup_async();
        inst.start_live_performance_monitor();
        inst.enforce_cache_limit_async(cur_settings.cache_limit_mb);
        inst.refresh_settings_diagnostics_async(0);

        // Listen for system dark/light changes when ThemePreference::System is active
        let inst_theme = inst.clone();
        adw::StyleManager::default().connect_dark_notify(move |_| {
            let s = inst_theme.settings_store.get();
            if s.theme == crate::wallpaper::ThemePreference::System {
                let light = apply_theme_preference(s.theme, Some(inst_theme.window.upcast_ref()));
                *inst_theme.light_mode.borrow_mut() = light;
                inst_theme
                    .sidebar
                    .set_preferences(s.dynamic_sidebar_colors, s.reduced_motion, light);
                inst_theme.tint_ctrl.set_light_mode(light);
            }
        });

        inst
    }

    pub fn open_first_preview(&self) {
        let curated = self.repo.list_explore_wallpapers().unwrap_or_default();
        if let Some(first) = curated.first().cloned() {
            self.open_preview(first, curated);
        }
    }

    pub fn scroll_explore_fraction(&self, frac: f64) {
        self.explore.scroll_to_fraction(frac);
    }

    pub fn set_explore_hover(&self, idx: usize, progress: f64) {
        self.explore.grid.set_hover_for_index(idx, progress);
    }

    pub fn toggle_favorite_first(&self) {
        if let Some(first) = self.repo.list_explore_wallpapers().unwrap_or_default().first() {
            self.toggle_favorite_by_id(&first.id);
        }
    }

    pub fn download_first(&self) {
        if let Some(first) = self.repo.list_explore_wallpapers().unwrap_or_default().first() {
            self.download_wallpaper(first);
        }
    }

    pub fn select_community_my_media(&self) {
        self.navigate_to(AppRoute::Community);
        self.community.select_my_media_tab();
    }

    pub fn import_my_media_paths_now(&self, input_paths: &[PathBuf]) -> crate::wallpaper::MyMediaImportSummary {
        let summary = self.repo.import_my_media(input_paths);
        for item in &summary.added_items {
            if let Some(pal) = item.palette {
                self.palette_svc.insert_cached(&item.id, pal);
            }
        }
        self.reload_all_data();
        summary
    }

    pub fn set_explore_source(&self, source: ExploreSourceFilter) {
        self.explore.filter_by_source(source);
    }

    pub fn set_window_control_style(&self, style: WindowControlStyle) {
        self.update_settings(Box::new(move |s| s.window_control_style = style));
    }

    pub fn set_theme_preference(&self, theme: ThemePreference) {
        self.update_settings(Box::new(move |s| s.theme = theme));
    }

    pub fn open_first_download_preview(&self) {
        if let Some(first) = self.repo.list_downloads().unwrap_or_default().first() {
            self.open_download_in_preview(first);
        }
    }

    pub fn present(&self) {
        self.window.present();
    }

    fn setup_shortcuts(&self) {
        let key_ctrl = gtk4::EventControllerKey::new();
        let w = self.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);

            if ctrl && shift && (key == gdk::Key::A || key == gdk::Key::a) {
                w.open_admin_console();
                return glib::Propagation::Stop;
            }
            if ctrl && (key == gdk::Key::f || key == gdk::Key::F) {
                w.navigate_to(AppRoute::Explore);
                w.explore.toolbar.search_entry.grab_focus();
                return glib::Propagation::Stop;
            }
            if w.content_stack.visible_child_name().as_deref() == Some("preview") {
                if key == gdk::Key::Escape {
                    w.close_preview();
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::Left {
                    w.preview.step(-1);
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::Right {
                    w.preview.step(1);
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(key_ctrl);
    }

    pub fn open_admin_console(&self) {
        let mut slot = self.admin_window.borrow_mut();
        if let Some(existing) = slot.as_ref() {
            existing.present();
            return;
        }
        let w_mut = self.clone();
        let w_cloud = self.clone();
        let console = AdminConsoleWindow::new(
            Some(&self.window),
            self.admin_api.clone(),
            self.storage.clone(),
            self.paths.clone(),
            Rc::new(move || {
                w_mut.live_dash.refresh_remote();
                w_mut.reload_all_data();
            }),
            Rc::new(move || w_cloud.force_remote_sync()),
        );
        let slot_clear = self.admin_window.clone();
        console.window.connect_close_request(move |_| {
            *slot_clear.borrow_mut() = None;
            glib::Propagation::Proceed
        });
        console.present();
        *slot = Some(console);
    }

    pub fn reload_all_data(&self) {
        let offline = self.offline_mode.get();
        let downloaded_ids: HashSet<String> = if offline {
            self.repo
                .list_downloads()
                .unwrap_or_default()
                .into_iter()
                .map(|d| d.wallpaper_id)
                .collect()
        } else {
            HashSet::new()
        };

        let mut all_pub = self.repo.list_all_published().unwrap_or_default();
        let mut cats = self.repo.list_categories().unwrap_or_default();
        let mut explore_items = self.repo.list_explore_wallpapers().unwrap_or_default();
        let mut comm = self.repo.list_community_wallpapers().unwrap_or_default();
        let my_media = self.repo.list_my_media_wallpapers().unwrap_or_default();
        let mut favs = self.repo.list_favorites().unwrap_or_default();

        if offline {
            all_pub = filter_wallpapers_for_offline(all_pub, &self.paths, &self.thumbs, &downloaded_ids);
            explore_items =
                filter_wallpapers_for_offline(explore_items, &self.paths, &self.thumbs, &downloaded_ids);
            comm = filter_wallpapers_for_offline(comm, &self.paths, &self.thumbs, &downloaded_ids);
            favs = filter_wallpapers_for_offline(favs, &self.paths, &self.thumbs, &downloaded_ids);
            reconcile_categories_with_wallpapers(&mut cats, &all_pub);
        }

        self.palette_svc
            .warm_from_wallpapers(&all_pub, &self.paths, self.repo.clone());

        let local_uploads: Vec<_> = explore_items
            .iter()
            .filter(|w| w.source_name == "Local Upload")
            .map(|w| format!("{} ({})", w.title, w.category))
            .collect();
        trace_log(
            "Catalog",
            format!(
                "UI feed has {} wallpaper(s) (offline={}); local uploads={local_uploads:?}",
                explore_items.len(),
                offline
            ),
        );

        {
            let mut counts = self.cached_counts.borrow_mut();
            counts.explore = explore_items.len();
            counts.categories = cats.len();
            counts.live = self
                .live_dash
                .item_count()
                .max(self.storage.list_live_wallpapers(true).map(|v| v.len()).unwrap_or(0));
            counts.community = comm.len();
            counts.my_media = my_media.len();
            counts.favorites = favs.len();
        }

        if self.selected_wallpaper.borrow().is_none() {
            if let Some(first) = explore_items.first().cloned() {
                self.set_selected_ui_only(first);
            }
        }

        self.explore.set_catalog(explore_items, &cats);
        self.live_dash.set_categories(&cats);
        self.live_dash.reload();
        self.categories.set_categories(cats);
        self.community.set_items(comm, my_media);
        self.favorites.set_favorites(favs);
        self.refresh_downloads();
        self.refresh_devices_async(self.nav_gen.get());

        // Keep active non-preview route header synchronized cleanly when catalog updates asynchronously
        if self.route_initialized.get()
            && self.content_stack.visible_child_name().as_deref() != Some("preview")
        {
            self.update_top_bar_header_for(*self.active_route.borrow());
        }
    }

    fn schedule_startup_loading_timers(&self) {
        let ov_show = self.loading_overlay.clone();
        glib::timeout_add_local_once(
            std::time::Duration::from_millis(LOADING_SHOW_DELAY_MS),
            move || {
                ov_show.on_delay_elapsed();
            },
        );
        let ov_fail = self.loading_overlay.clone();
        glib::timeout_add_local_once(
            std::time::Duration::from_millis(LOADING_FAILSAFE_TIMEOUT_MS),
            move || {
                ov_fail.notify_network_failed_or_settled();
            },
        );
    }

    fn trigger_remote_sync(&self) {
        if let Some(rx) = self.repo.trigger_remote_refresh(false) {
            let w = self.clone();
            glib::spawn_future_local(async move {
                match rx.recv().await {
                    Ok(true) => {
                        trace_log("Catalog", "cloud sync completed; reloading UI");
                        w.offline_mode.set(false);
                        w.offline_banner.set_visible(false);
                        w.reload_all_data();
                        if w.cached_counts.borrow().explore == 0 {
                            w.loading_overlay.notify_network_failed_or_settled();
                        }
                    }
                    Ok(false) | Err(_) => {
                        trace_log("Catalog", "cloud sync failed or offline; dismissing loader");
                        w.loading_overlay.notify_network_failed_or_settled();
                        if !w.startup_offline_prompt_shown.get() {
                            w.startup_offline_prompt_shown.set(true);
                            w.present_offline_startup_choice();
                        } else {
                            w.enter_offline_mode();
                        }
                    }
                }
            });
        } else {
            trace_log("Catalog", "cloud sync already completed; applying cached catalog");
            self.reload_all_data();
            if self.cached_counts.borrow().explore == 0 {
                self.loading_overlay.notify_network_failed_or_settled();
            }
        }
    }

    fn present_offline_startup_choice(&self) {
        let dialog = adw::AlertDialog::builder()
            .heading("No Network Connection")
            .body("Wallex could not reach the wallpaper catalog. Open your Downloads or continue offline using only cached wallpapers.")
            .build();
        dialog.add_response("downloads", "Downloads");
        dialog.add_response("offline", "Continue Offline");
        dialog.set_response_appearance("downloads", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("downloads"));
        dialog.set_close_response("offline");
        let w = self.clone();
        dialog.connect_response(None, move |_, response| {
            w.enter_offline_mode();
            if response == "downloads" {
                w.navigate_to(AppRoute::Downloads);
            }
        });
        dialog.present(Some(&self.window));
    }

    fn enter_offline_mode(&self) {
        if !self.offline_mode.get() {
            trace_log("Network", "entering offline mode (cached/local wallpapers only)");
        }
        self.offline_mode.set(true);
        self.offline_banner.set_visible(true);
        self.reload_all_data();
    }

    fn exit_offline_mode_and_sync(&self) {
        if self.offline_mode.get() {
            trace_log("Network", "connectivity restored; returning online and syncing catalog");
        }
        self.offline_mode.set(false);
        self.offline_banner.set_visible(false);
        self.force_remote_sync();
    }

    fn retry_connectivity(&self) {
        let Some(rx) = self.repo.check_connectivity() else {
            self.exit_offline_mode_and_sync();
            return;
        };
        let w = self.clone();
        glib::spawn_future_local(async move {
            let online = rx.recv().await.unwrap_or(false);
            if online {
                w.exit_offline_mode_and_sync();
                w.show_toast("Back online — catalog synced");
            } else {
                w.enter_offline_mode();
                w.show_toast("Still offline — check your network connection");
            }
        });
    }

    fn start_connectivity_monitor(&self) {
        let w = self.clone();
        glib::timeout_add_local(Duration::from_secs(15), move || {
            let Some(rx) = w.repo.check_connectivity() else {
                return glib::ControlFlow::Continue;
            };
            let w2 = w.clone();
            glib::spawn_future_local(async move {
                if let Ok(online) = rx.recv().await {
                    if online && w2.offline_mode.get() {
                        w2.exit_offline_mode_and_sync();
                        w2.show_toast("Connection restored — catalog updated");
                    } else if !online && !w2.offline_mode.get() {
                        w2.enter_offline_mode();
                        w2.show_toast("Connection lost — switched to offline cache");
                    }
                }
            });
            glib::ControlFlow::Continue
        });
    }

    fn reconcile_live_startup_async(&self) {
        let w = self.clone();
        let mgr = self.live_mgr.clone();
        let storage = self.storage.clone();
        let ss = self.settings_store.clone();
        let (tx, rx) = async_channel::bounded::<(bool, Option<String>)>(1);
        std::thread::spawn(move || {
            let mut s_mut = ss.get().live_wallpaper;
            let (modified, notice) = mgr.reconcile_startup_state(&storage, &mut s_mut);
            if modified {
                let s_clone = s_mut;
                let _ = ss.update(Box::new(move |s: &mut AppSettings| {
                    s.live_wallpaper = s_clone;
                }));
            }
            let _ = tx.send_blocking((modified, notice));
        });
        glib::spawn_future_local(async move {
            if let Ok((modified, notice)) = rx.recv().await {
                if modified {
                    w.live_dash.refresh_status_badge();
                }
                if let Some(msg) = notice {
                    w.show_toast(&msg);
                }
            }
        });
    }

    fn trigger_live_health_check_async(&self) {
        let w = self.clone();
        let lw_settings = self.settings_store.get().live_wallpaper;
        let Some(active_id) = lw_settings.active_live_wallpaper_id.clone() else {
            return;
        };
        let mgr = self.live_mgr.clone();
        let storage = self.storage.clone();
        let (tx, rx) = async_channel::bounded::<Option<crate::services::RecoveryOutcome>>(1);
        let ss_bg = self.settings_store.clone();
        std::thread::spawn(move || {
            let mut outcome = None;
            match mgr.active_backend() {
                crate::services::LiveEngineBackend::Waywallen => {
                    let mut s_mut = lw_settings;
                    let rec = mgr.check_and_recover_if_crashed(&mut s_mut);
                    if matches!(
                        rec,
                        crate::services::RecoveryOutcome::Recovered { .. }
                            | crate::services::RecoveryOutcome::UnlockRecovered { .. }
                            | crate::services::RecoveryOutcome::ExhaustedRestoredStatic { .. }
                    ) {
                        let s_clone = s_mut;
                        let _ = ss_bg.update(Box::new(move |s: &mut AppSettings| {
                            s.live_wallpaper = s_clone;
                        }));
                        outcome = Some(rec);
                    }
                }
                crate::services::LiveEngineBackend::LegacyGtk => {
                    let reason = mgr.evaluate_auto_pause(&lw_settings);
                    if let Ok(list) = storage.list_live_wallpapers(false) {
                        if let Some(lw) = list.into_iter().find(|x| x.id == active_id) {
                            mgr.write_ctl_state(
                                &lw_settings,
                                lw.has_audio,
                                lw.audio_allowed,
                                reason.is_some(),
                                false,
                            );
                        }
                    }
                }
            }
            let _ = tx.send_blocking(outcome);
        });
        let ld = w.live_dash.clone();
        let w2 = w.clone();
        glib::spawn_future_local(async move {
            if let Ok(maybe_rec) = rx.recv().await {
                if let Some(rec) = maybe_rec {
                    match rec {
                        crate::services::RecoveryOutcome::Recovered { attempt } => {
                            w2.show_toast(&format!(
                                "Live wallpaper renderer recovered (attempt {attempt})."
                            ));
                        }
                        crate::services::RecoveryOutcome::UnlockRecovered { attempt } => {
                            w2.show_toast(&format!(
                                "Live wallpaper reattached after unlock (attempt {attempt})."
                            ));
                        }
                        crate::services::RecoveryOutcome::ExhaustedRestoredStatic { .. } => {
                            w2.show_toast(
                                "Live renderer failed to recover; restored static desktop wallpaper.",
                            );
                        }
                        _ => {}
                    }
                }
                ld.refresh_status_badge();
                ld.refresh_telemetry_async();
            }
        });
    }

    fn start_live_performance_monitor(&self) {
        let mut dbus_subs: Vec<gio::SignalSubscription> = Vec::new();
        if let Ok(session_bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
            let mgr_ss = self.live_mgr.clone();
            let w_ss = self.clone();
            let sub_ss = session_bus.subscribe_to_signal(
                Some("org.gnome.ScreenSaver"),
                Some("org.gnome.ScreenSaver"),
                Some("ActiveChanged"),
                Some("/org/gnome/ScreenSaver"),
                None,
                gio::DBusSignalFlags::NONE,
                move |sig| {
                    if let Some(locked) = sig.parameters.child_value(0).get::<bool>() {
                        mgr_ss.notify_lock_state(locked);
                        if !locked {
                            let w_trig = w_ss.clone();
                            glib::timeout_add_local_once(
                                Duration::from_millis(400),
                                move || {
                                    w_trig.trigger_live_health_check_async();
                                },
                            );
                        }
                    }
                },
            );
            dbus_subs.push(sub_ss);
        }
        if let Ok(sys_bus) = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) {
            let mgr_logind = self.live_mgr.clone();
            let w_logind = self.clone();
            let sub_logind = sys_bus.subscribe_to_signal(
                Some("org.freedesktop.login1"),
                Some("org.freedesktop.DBus.Properties"),
                Some("PropertiesChanged"),
                None,
                Some("org.freedesktop.login1.Session"),
                gio::DBusSignalFlags::NONE,
                move |sig| {
                    let changed = sig.parameters.child_value(1);
                    let dict = glib::VariantDict::new(Some(&changed));
                    if let Ok(Some(locked)) = dict.lookup::<bool>("LockedHint") {
                        mgr_logind.notify_lock_state(locked);
                        if !locked {
                            let w_trig = w_logind.clone();
                            glib::timeout_add_local_once(
                                Duration::from_millis(400),
                                move || {
                                    w_trig.trigger_live_health_check_async();
                                },
                            );
                        }
                    }
                },
            );
            dbus_subs.push(sub_logind);
        }

        let w = self.clone();
        glib::timeout_add_local(Duration::from_secs(12), move || {
            let _keep_subs = &dbus_subs;
            w.trigger_live_health_check_async();
            glib::ControlFlow::Continue
        });
    }

    fn force_remote_sync(&self) {
        if let Some(rx) = self.repo.trigger_remote_refresh(true) {
            let w = self.clone();
            glib::spawn_future_local(async move {
                if let Ok(true) = rx.recv().await {
                    trace_log("Catalog", "forced cloud sync completed; reloading UI");
                    w.reload_all_data();
                }
            });
        } else {
            self.reload_all_data();
        }
    }

    fn update_top_bar_header_for(&self, route: AppRoute) {
        let counts = self.cached_counts.borrow();
        match route {
            AppRoute::Explore => {
                self.top_bar.set_header(
                    route.icon_name(),
                    route.label(),
                    &format!("{} wallpapers", counts.explore),
                );
            }
            AppRoute::Categories => {
                self.top_bar.set_header(
                    route.icon_name(),
                    route.label(),
                    &format!("{} themes", counts.categories),
                );
            }
            AppRoute::LiveWallpapers => {
                self.top_bar.set_header(
                    route.icon_name(),
                    route.label(),
                    &format!("{} live", counts.live),
                );
            }
            AppRoute::Community => {
                self.top_bar.set_header(
                    route.icon_name(),
                    route.label(),
                    &format!("{} community · {} my media", counts.community, counts.my_media),
                );
            }
            AppRoute::MyDevices => {
                self.top_bar
                    .set_header(route.icon_name(), route.label(), "1 live + 2 demo");
            }
            AppRoute::Favorites => {
                self.top_bar.set_header(
                    route.icon_name(),
                    route.label(),
                    &format!("{} saved", counts.favorites),
                );
            }
            AppRoute::Downloads => {
                self.top_bar.set_header(
                    route.icon_name(),
                    route.label(),
                    &format!("{} files", counts.downloads),
                );
            }
            AppRoute::Settings => {
                self.top_bar
                    .set_header(route.icon_name(), route.label(), "");
            }
        }
    }

    pub fn navigate_to(&self, route: AppRoute) {
        if self.route_initialized.get()
            && *self.active_route.borrow() == route
            && self.content_stack.visible_child_name().as_deref() == Some(route.id())
        {
            trace_log("Nav", format!("ignored already-active route={}", route.id()));
            return;
        }
        let t0 = if trace_enabled() { Some(Instant::now()) } else { None };
        self.route_initialized.set(true);
        let gen = self.nav_gen.get().wrapping_add(1);
        self.nav_gen.set(gen);

        *self.active_route.borrow_mut() = route;
        self.sidebar.set_active_route(route);
        self.top_bar.root.set_visible(true);
        self.content_stack.set_visible_child_name(route.id());

        self.update_top_bar_header_for(route);
        if route == AppRoute::Explore {
            if !self.right_controls_explore.replace(true) {
                self.top_bar.set_right_controls(&[
                    self.explore_right_controls.0.upcast_ref(),
                    self.explore_right_controls.1.upcast_ref(),
                ]);
            }
        } else if self.right_controls_explore.replace(false) {
            self.top_bar.set_right_controls(&[]);
        }

        match route {
            AppRoute::LiveWallpapers => self.live_dash.reload(),
            AppRoute::MyDevices => self.refresh_devices_async(gen),
            AppRoute::Downloads => self.refresh_downloads(),
            AppRoute::Settings => self.refresh_settings_diagnostics_async(gen),
            _ => {}
        }

        self.tint_ctrl.on_navigate_to(route);

        if let Some(start) = t0 {
            trace_log(
                "Nav",
                format!(
                    "switched route={} gen={gen} elapsed_ms={:.2}",
                    route.id(),
                    start.elapsed().as_secs_f64() * 1000.0
                ),
            );
        }
    }

    fn open_preview(&self, wp: Wallpaper, list: Vec<Wallpaper>) {
        if let Some(t) = self.last_toast.borrow_mut().take() {
            t.dismiss();
        }
        self.top_bar.root.set_visible(false);
        self.content_stack.set_visible_child_name("preview");
        self.preview.open(wp, list);
    }

    fn close_preview(&self) {
        self.preview.cancel_pending();
        let route = *self.active_route.borrow();
        self.navigate_to(route);
    }

    fn set_selected_ui_only(&self, wp: Wallpaper) {
        self.explore
            .grid
            .set_selected_id(Some(wp.id.clone()));
        self.explore
            .toolbar
            .set_selected_wallpaper(Some(&format!("{} ({})", wp.title, wp.resolution_label())));
        *self.selected_wallpaper.borrow_mut() = Some(wp);
    }

    fn select_wallpaper(&self, wp: Wallpaper) {
        self.set_selected_ui_only(wp);
    }

    fn preview_selected_wallpaper(&self) {
        if let Some(wp) = self.selected_wallpaper.borrow().clone() {
            let list = self.repo.list_explore_wallpapers().unwrap_or_default();
            self.open_preview(wp, list);
        }
    }

    fn apply_selected_wallpaper(&self) {
        let Some(wp) = self.selected_wallpaper.borrow().clone() else {
            self.show_toast("Select a wallpaper first");
            return;
        };
        let path = self.paths.wallpaper_file(&wp.filename);
        self.apply_path(&path, &wp.title);
    }

    fn apply_path(&self, path: &std::path::Path, title: &str) {
        if self.settings_store.get().live_wallpaper.active_live_wallpaper_id.is_some() {
            self.live_mgr.kill_existing_renderer();
            let _ = self.settings_store.update(Box::new(|s: &mut AppSettings| {
                s.live_wallpaper.active_live_wallpaper_id = None;
                s.live_wallpaper.previous_static_wallpaper_uri = None;
            }));
            self.live_dash.refresh_status_badge();
        }
        let gen = self.apply_gen.get().wrapping_add(1);
        self.apply_gen.set(gen);

        let w = self.clone();
        let src_path = path.to_path_buf();
        let title_owned = title.to_string();
        export_portal_parent_window(&self.window, move |parent_handle| {
            let needs_prep = DesktopWallpaperService::needs_apply_preparation(&src_path);
            let apply_cache_dir = w.paths.cache_dir.join("applied");
            let desktop_svc = w.desktop_svc.clone();
            let s = w.settings_store.get();
            if needs_prep {
                w.show_toast(&format!("Preparing \"{title_owned}\" wallpaper…"));
            }

            let src_bg = src_path.clone();
            let (tx, rx) = async_channel::bounded(1);
            std::thread::Builder::new()
                .name("wallex-apply-prep".into())
                .spawn(move || {
                    let res = if needs_prep {
                        desktop_svc
                            .prepare_apply_path(&src_bg, &apply_cache_dir)
                            .and_then(|local_path| {
                                desktop_svc.apply_wallpaper_with_parent(
                                    &local_path,
                                    s.default_fit_mode,
                                    s.sync_dark_and_light_uri,
                                    &parent_handle,
                                )
                            })
                    } else {
                        desktop_svc.apply_wallpaper_with_parent(
                            &src_bg,
                            s.default_fit_mode,
                            s.sync_dark_and_light_uri,
                            &parent_handle,
                        )
                    };
                    let _ = tx.send_blocking(res);
                })
                .ok();

            let w_done = w.clone();
            let title_done = title_owned.clone();
            glib::spawn_future_local(async move {
                match rx.recv().await {
                    Ok(Ok(msg)) => {
                        if w_done.apply_gen.get() != gen {
                            return;
                        }
                        w_done.refresh_devices_async(w_done.nav_gen.get());
                        w_done.show_toast(&format!("Applied \"{title_done}\" · {msg}"));
                    }
                    Ok(Err(e)) => {
                        if w_done.apply_gen.get() == gen {
                            w_done.show_toast(&format!("Could not set wallpaper: {e}"));
                        }
                    }
                    Err(_) => {
                        if w_done.apply_gen.get() == gen {
                            w_done.show_toast("Could not set wallpaper: apply task interrupted");
                        }
                    }
                }
            });
        });
    }

    fn download_wallpaper(&self, wp: &Wallpaper) {
        let s = self.settings_store.get();
        let src = self.paths.wallpaper_file(&wp.filename);
        let dest = PathBuf::from(&s.download_dir);
        let rx = self.download_mgr.download_wallpaper(
            wp,
            &src,
            &dest,
            s.image_quality,
            self.repo.clone(),
        );
        let w = self.clone();
        let title = wp.title.clone();
        glib::spawn_future_local(async move {
            match rx.recv().await {
                Ok(Ok(rec)) => {
                    w.refresh_downloads();
                    w.show_toast(&format!("Saved \"{title}\" -> {}", rec.filename));
                }
                Ok(Err(e)) => w.show_toast(&format!("Download failed: {e}")),
                Err(_) => {}
            }
        });
    }

    fn mark_wallpaper_viewed(&self, id: &str, already_viewed: bool) {
        if id.is_empty() {
            return;
        }
        if !already_viewed {
            let _ = self.repo.mark_wallpaper_viewed(id);
        }
        self.explore.mark_viewed(id);
        self.community.mark_viewed(id);
        self.favorites.mark_viewed(id);
        if let Some(sel) = self.selected_wallpaper.borrow_mut().as_mut() {
            if sel.id == id {
                sel.is_viewed = true;
            }
        }
    }

    fn toggle_favorite_by_id(&self, id: &str) {
        match self.repo.toggle_favorite(id) {
            Ok(is_fav) => {
                self.explore.grid.update_single_favorite(id, is_fav);
                self.community.grid.update_single_favorite(id, is_fav);
                self.preview.sync_favorite_state(id, is_fav);
                let favs = self.repo.list_favorites().unwrap_or_default();
                self.cached_counts.borrow_mut().favorites = favs.len();
                let cnt = favs.len();
                self.favorites.set_favorites(favs);
                if *self.active_route.borrow() == AppRoute::Favorites
                    && self.content_stack.visible_child_name().as_deref() != Some("preview")
                {
                    self.top_bar.set_header(
                        AppRoute::Favorites.icon_name(),
                        AppRoute::Favorites.label(),
                        &format!("{cnt} saved"),
                    );
                }
                self.show_toast(if is_fav {
                    "Added to Favorites"
                } else {
                    "Removed from Favorites"
                });
            }
            Err(e) => self.show_toast(&format!("Favorite error: {e}")),
        }
    }

    fn open_download_in_preview(&self, rec: &DownloadRecord) {
        let wp = self.wallpaper_for_download(rec);
        self.open_preview(wp.clone(), vec![wp]);
    }

    fn open_path_in_preview(&self, path: &std::path::Path, title: &str) {
        let wp = self.build_transient_wallpaper(path, title);
        self.open_preview(wp.clone(), vec![wp]);
    }

    fn wallpaper_for_download(&self, rec: &DownloadRecord) -> Wallpaper {
        if let Ok(all) = self.repo.list_all_published() {
            if let Some(mut found) = all.into_iter().find(|w| w.id == rec.wallpaper_id) {
                found.filename = rec.file_path.clone();
                return found;
            }
        }
        self.build_transient_wallpaper(std::path::Path::new(&rec.file_path), &rec.title)
    }

    fn build_transient_wallpaper(&self, path: &std::path::Path, title: &str) -> Wallpaper {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let (w, h) = image::ImageReader::open(path)
            .ok()
            .and_then(|r| r.with_guessed_format().ok())
            .and_then(|r| r.into_dimensions().ok())
            .unwrap_or((1920, 1080));
        let clean_title = if title.trim().is_empty() {
            path.file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "Wallpaper".into())
        } else {
            title.to_string()
        };
        Wallpaper {
            id: format!("local-{}", crate::utils::crypto::sha256_hex(path.display().to_string().as_bytes())),
            title: clean_title,
            category: "Local".to_string(),
            tags: vec!["local".to_string()],
            filename: path.display().to_string(),
            width: w,
            height: h,
            aspect_ratio: format!("{w}:{h}"),
            collection: "my_media".to_string(),
            author: "Local System".to_string(),
            source_name: "Local File".to_string(),
            source_url: format!("file://{}", path.display()),
            license: "Local".to_string(),
            likes_count: 0,
            file_size_bytes: size,
            sort_order: 0,
            is_favorite: false,
            published: true,
            palette: None,
            content_hash: None,
            ingested_at: None,
            is_viewed: false,
            thumbnail_url: None,
        }
    }

    fn import_my_media_paths(&self, input_paths: Vec<PathBuf>) {
        let repo = self.repo.clone();
        let (tx, rx) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("wallex-mymedia-import".into())
            .spawn(move || {
                let summary = repo.import_my_media(&input_paths);
                let _ = tx.send_blocking(summary);
            })
            .ok();

        let w = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(summary) = rx.recv().await {
                for item in &summary.added_items {
                    if let Some(pal) = item.palette {
                        w.palette_svc.insert_cached(&item.id, pal);
                    }
                }
                w.reload_all_data();
                if *w.active_route.borrow() == AppRoute::Community {
                    let comm_cnt = w.repo.list_community_wallpapers().map(|v| v.len()).unwrap_or(0);
                    let mm_cnt = w.repo.list_my_media_wallpapers().map(|v| v.len()).unwrap_or(0);
                    w.top_bar.set_header(
                        AppRoute::Community.icon_name(),
                        AppRoute::Community.label(),
                        &format!("{comm_cnt} community · {mm_cnt} my media"),
                    );
                }
                let mut msg = format!(
                    "My Media: added {} wallpaper{}",
                    summary.added,
                    if summary.added == 1 { "" } else { "s" }
                );
                if summary.skipped_duplicate > 0 {
                    msg.push_str(&format!(", {} duplicate skipped", summary.skipped_duplicate));
                }
                if summary.skipped_invalid > 0 {
                    msg.push_str(&format!(", {} unsupported/invalid skipped", summary.skipped_invalid));
                }
                w.show_toast(&msg);
            }
        });
    }

    fn remove_my_media_by_id(&self, id: &str) {
        match self.repo.remove_my_media(id) {
            Ok(true) => {
                self.reload_all_data();
                if *self.active_route.borrow() == AppRoute::Community {
                    let comm_cnt = self.repo.list_community_wallpapers().map(|v| v.len()).unwrap_or(0);
                    let mm_cnt = self.repo.list_my_media_wallpapers().map(|v| v.len()).unwrap_or(0);
                    self.top_bar.set_header(
                        AppRoute::Community.icon_name(),
                        AppRoute::Community.label(),
                        &format!("{comm_cnt} community · {mm_cnt} my media"),
                    );
                }
                self.show_toast("Removed wallpaper from My Media");
            }
            Ok(false) => self.show_toast("Wallpaper not found in My Media"),
            Err(e) => self.show_toast(&format!("Remove error: {e}")),
        }
    }

    fn refresh_downloads(&self) {
        let t0 = if trace_enabled() { Some(Instant::now()) } else { None };
        let expected_gen = self.nav_gen.get();
        let repo = self.repo.clone();
        let (tx, rx) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("wallex-downloads-refresh".into())
            .spawn(move || {
                let list = repo.list_downloads().unwrap_or_default();
                let checked: Vec<(DownloadRecord, bool)> = list
                    .into_iter()
                    .map(|rec| {
                        let exists = std::path::Path::new(&rec.file_path).exists();
                        (rec, exists)
                    })
                    .collect();
                let _ = tx.send_blocking(checked);
            })
            .ok();

        let w = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(checked) = rx.recv().await {
                if w.nav_gen.get() != expected_gen && *w.active_route.borrow() == AppRoute::Downloads {
                    return;
                }
                let len = checked.len();
                w.cached_counts.borrow_mut().downloads = len;
                w.downloads.set_downloads_checked(checked);
                if *w.active_route.borrow() == AppRoute::Downloads
                    && w.content_stack.visible_child_name().as_deref() != Some("preview")
                {
                    w.top_bar.set_header(
                        AppRoute::Downloads.icon_name(),
                        AppRoute::Downloads.label(),
                        &format!("{len} files"),
                    );
                }
                if let Some(start) = t0 {
                    trace_log(
                        "Downloads",
                        format!("refreshed count={len} elapsed_ms={:.2}", start.elapsed().as_secs_f64() * 1000.0),
                    );
                }
            }
        });
    }

    fn refresh_devices_async(&self, expected_gen: u64) {
        let t0 = if trace_enabled() { Some(Instant::now()) } else { None };
        let d1 = self.paths.wallpaper_file("fuji_dawn_gt.jpg");
        let d2 = self.paths.wallpaper_file("nebula_velvet.jpg");
        let (tx, rx) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("wallex-devices-probe".into())
            .spawn(move || {
                let p1 = d1.exists().then(|| d1.display().to_string());
                let p2 = d2.exists().then(|| d2.display().to_string());
                let _ = tx.send_blocking((p1, p2));
            })
            .ok();

        let w = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(demo_paths) = rx.recv().await {
                if w.nav_gen.get() != expected_gen {
                    return;
                }
                let mon_label = detect_primary_monitor_label();
                let devs = w.desktop_svc.build_devices_overview(&mon_label, demo_paths);
                let checked: Vec<_> = devs
                    .into_iter()
                    .map(|dev| {
                        let exists = dev
                            .current_wallpaper_path
                            .as_deref()
                            .map(|p| std::path::Path::new(p).exists())
                            .unwrap_or(false);
                        (dev, exists)
                    })
                    .collect();
                let len = checked.len();
                w.devices.set_devices_checked(checked);
                if let Some(start) = t0 {
                    trace_log(
                        "Devices",
                        format!("refreshed count={len} gen={expected_gen} elapsed_ms={:.2}", start.elapsed().as_secs_f64() * 1000.0),
                    );
                }
            }
        });
    }

    fn refresh_settings_diagnostics_async(&self, expected_gen: u64) {
        let thumbs = self.thumbs.clone();
        let storage = self.storage.clone();
        let palette_len = self.palette_svc.cache_len();
        let diag = self.diag.clone();
        let tex_cnt = self.loader.cached_count();
        let active_jobs = self.loader.active_jobs();
        let (tx, rx) = async_channel::bounded(1);

        std::thread::Builder::new()
            .name("wallex-settings-metrics".into())
            .spawn(move || {
                let (thumb_count, thumb_bytes) = thumbs.disk_stats();
                let m = RuntimeMetrics {
                    rss_mb: read_process_rss_mb(),
                    texture_cache_entries: tex_cnt,
                    disk_thumb_count: thumb_count,
                    disk_thumb_bytes: thumb_bytes,
                    palette_cache_entries: palette_len,
                    db_size_bytes: storage.db_size_bytes(),
                    active_loader_jobs: active_jobs,
                    desktop_session: DesktopWallpaperService::detect_desktop_session(),
                    display_backend: DesktopWallpaperService::detect_display_backend(),
                    recent_logs: diag.snapshot(),
                };
                let _ = tx.send_blocking(m);
            })
            .ok();

        let w = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(m) = rx.recv().await {
                if w.nav_gen.get() == expected_gen || expected_gen == 0 {
                    w.settings_dash.apply_metrics(&m);
                }
            }
        });
    }

    fn update_settings(&self, mutator: Box<dyn FnOnce(&mut AppSettings)>) {
        match self.settings_store.update(mutator) {
            Ok(updated) => {
                let is_light =
                    apply_theme_preference(updated.theme, Some(self.window.upcast_ref()));
                *self.light_mode.borrow_mut() = is_light;
                self.sidebar.set_preferences(
                    updated.dynamic_sidebar_colors,
                    updated.reduced_motion,
                    is_light,
                );
                self.explore.grid.set_layout_preferences(
                    updated.grid_layout,
                    updated.grid_density,
                    updated.reduced_motion,
                );
                self.community.set_layout_preferences(
                    updated.grid_layout,
                    updated.grid_density,
                    updated.reduced_motion,
                );
                self.favorites.set_layout_preferences(
                    updated.grid_layout,
                    updated.grid_density,
                    updated.reduced_motion,
                );
                self.top_bar
                    .set_window_control_style(updated.window_control_style);
                self.preview
                    .set_window_control_style(updated.window_control_style);
                self.preview.set_reduced_motion(updated.reduced_motion);
                let dur = if updated.reduced_motion { 0 } else { 160 };
                self.content_stack.set_transition_duration(dur);
                self.outer_stack.set_transition_duration(dur);
                self.settings_dash.sync_from_settings(&updated);
                self.loading_overlay.set_reduced_motion(updated.reduced_motion);
                self.tint_ctrl.set_light_mode(is_light);
                self.tint_ctrl.notify_dashboard_shown(*self.active_route.borrow());
                self.enforce_cache_limit_async(updated.cache_limit_mb);
            }
            Err(e) => self.show_toast(&format!("Failed saving settings: {e}")),
        }
    }

    fn enforce_cache_limit_async(&self, limit_mb: u32) {
        let thumbs = self.thumbs.clone();
        let applied_dir = self.paths.cache_dir.join("applied");
        std::thread::Builder::new()
            .name("wallex-cache-lru".into())
            .spawn(move || {
                let (removed, remaining) = thumbs.enforce_for_paths(&applied_dir, limit_mb);
                if removed > 0 {
                    trace_log(
                        "Cache",
                        format!(
                            "LRU eviction removed {} file(s); remaining={} bytes (limit={} MB)",
                            removed, remaining, limit_mb
                        ),
                    );
                }
            })
            .ok();
    }

    fn collect_metrics(&self) -> RuntimeMetrics {
        let (thumb_count, thumb_bytes) = self.thumbs.disk_stats();
        RuntimeMetrics {
            rss_mb: read_process_rss_mb(),
            texture_cache_entries: self.loader.cached_count(),
            disk_thumb_count: thumb_count,
            disk_thumb_bytes: thumb_bytes,
            palette_cache_entries: self.palette_svc.cache_len(),
            db_size_bytes: self.storage.db_size_bytes(),
            active_loader_jobs: self.loader.active_jobs(),
            desktop_session: DesktopWallpaperService::detect_desktop_session(),
            display_backend: DesktopWallpaperService::detect_display_backend(),
            recent_logs: self.diag.snapshot(),
        }
    }

    pub fn show_toast(&self, msg: &str) {
        let toast = adw::Toast::builder().title(msg).timeout(2).build();
        *self.last_toast.borrow_mut() = Some(toast.clone());
        self.toast_overlay.add_toast(toast);
    }
}

fn detect_primary_monitor_label() -> String {
    if let Some(disp) = gdk::Display::default() {
        let monitors = disp.monitors();
        if let Some(obj) = monitors.item(0) {
            if let Ok(mon) = obj.downcast::<gdk::Monitor>() {
                let geo = mon.geometry();
                let sf = mon.scale_factor();
                return format!("{} × {} (@{}x)", geo.width() * sf, geo.height() * sf, sf);
            }
        }
    }
    "1920 × 1080".to_string()
}

pub fn is_remote_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

pub fn is_wallpaper_locally_cached(
    wp: &Wallpaper,
    paths: &AppPaths,
    thumbs: &ThumbnailCache,
    downloaded_ids: &HashSet<String>,
) -> bool {
    if !is_remote_url(&wp.filename) {
        return paths.wallpaper_file(&wp.filename).is_file();
    }
    if downloaded_ids.contains(&wp.id) {
        return true;
    }
    let key_path = paths.wallpaper_file(&wp.filename);
    if thumbs.thumb_path(&key_path, 580).is_file() {
        return true;
    }
    if thumbs
        .preview_path(
            &key_path,
            crate::services::DEFAULT_PREVIEW_MAX_W,
            crate::services::DEFAULT_PREVIEW_MAX_H,
        )
        .is_file()
    {
        return true;
    }
    false
}

pub fn filter_wallpapers_for_offline(
    items: Vec<Wallpaper>,
    paths: &AppPaths,
    thumbs: &ThumbnailCache,
    downloaded_ids: &HashSet<String>,
) -> Vec<Wallpaper> {
    items
        .into_iter()
        .filter(|w| is_wallpaper_locally_cached(w, paths, thumbs, downloaded_ids))
        .collect()
}

#[cfg(test)]
mod offline_tests {
    use super::*;
    use crate::wallpaper::Wallpaper;

    fn sample_wp(id: &str, filename: &str) -> Wallpaper {
        Wallpaper {
            id: id.to_string(),
            title: id.to_string(),
            category: "Other".to_string(),
            tags: vec![],
            filename: filename.to_string(),
            width: 1920,
            height: 1080,
            aspect_ratio: "16:9".to_string(),
            collection: "curated".to_string(),
            author: "Test".to_string(),
            source_name: "Test".to_string(),
            source_url: String::new(),
            license: String::new(),
            likes_count: 0,
            file_size_bytes: 1024,
            sort_order: 0,
            is_favorite: false,
            published: true,
            palette: None,
            content_hash: None,
            ingested_at: None,
            is_viewed: false,
            thumbnail_url: None,
        }
    }

    #[test]
    fn offline_filter_keeps_cached_and_downloaded_excludes_uncached_remote() {
        let base = std::env::temp_dir().join(format!("wallex_offline_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let wallpapers_dir = base.join("assets/wallpapers");
        let paths = AppPaths {
            assets_dir: base.join("assets"),
            data_dir: base.join("data"),
            cache_dir: base.join("cache"),
            thumb_cache_dir: base.join("cache/thumbs"),
            config_dir: base.join("config"),
            default_downloads_dir: base.join("downloads"),
            db_path: base.join("data/wallex.db"),
            settings_path: base.join("config/settings.json"),
        };
        std::fs::create_dir_all(&paths.thumb_cache_dir).unwrap();
        std::fs::create_dir_all(&wallpapers_dir).unwrap();
        let thumbs = ThumbnailCache::new(paths.thumb_cache_dir.clone());

        let local_ok = sample_wp("local_1", "local_ok.png");
        std::fs::write(wallpapers_dir.join("local_ok.png"), b"png").unwrap();

        let remote_uncached = sample_wp("rem_uncached", "https://ik.imagekit.io/wallex/uncached.jpg");
        let remote_cached = sample_wp("rem_cached", "https://ik.imagekit.io/wallex/cached.jpg");
        let cached_thumb = thumbs.thumb_path(&paths.wallpaper_file(&remote_cached.filename), 580);
        std::fs::write(&cached_thumb, b"thumb").unwrap();

        let remote_dl = sample_wp("rem_dl", "https://ik.imagekit.io/wallex/dl.jpg");
        let mut dl_ids = HashSet::new();
        dl_ids.insert("rem_dl".to_string());

        let filtered = filter_wallpapers_for_offline(
            vec![local_ok, remote_uncached, remote_cached, remote_dl],
            &paths,
            &thumbs,
            &dl_ids,
        );
        let ids: Vec<&str> = filtered.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, vec!["local_1", "rem_cached", "rem_dl"]);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_portal_export_normal_then_destroy_runs_once_without_panic() {
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let calls_cb = calls.clone();
        let ptr = PortalExportState::into_raw(move |h| calls_cb.borrow_mut().push(h));

        let c_handle = std::ffi::CString::new("abc123").unwrap();
        unsafe {
            PortalExportState::on_exported_raw(c_handle.as_ptr(), ptr);
            PortalExportState::destroy_raw(ptr);
        }

        assert_eq!(&*calls.borrow(), &["wayland:abc123".to_string()]);
    }

    #[test]
    fn test_portal_export_destroy_before_exported_invokes_empty_fallback() {
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let calls_cb = calls.clone();
        let ptr = PortalExportState::into_raw(move |h| calls_cb.borrow_mut().push(h));

        unsafe {
            PortalExportState::destroy_raw(ptr);
            PortalExportState::destroy_raw(std::ptr::null_mut());
        }

        assert_eq!(&*calls.borrow(), &[String::new()]);
    }

    #[test]
    fn test_portal_export_reentrant_destroy_inside_callback_is_safe() {
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let slot: std::rc::Rc<std::cell::Cell<*mut std::ffi::c_void>> =
            std::rc::Rc::new(std::cell::Cell::new(std::ptr::null_mut()));

        let calls_cb = calls.clone();
        let slot_cb = slot.clone();
        let ptr = PortalExportState::into_raw(move |h| {
            calls_cb.borrow_mut().push(h);
            // Simulate GTK destroying the surface/export synchronously inside the callback.
            let raw = slot_cb.replace(std::ptr::null_mut());
            if !raw.is_null() {
                unsafe { PortalExportState::destroy_raw(raw) };
            }
        });
        slot.set(ptr);

        let c_handle = std::ffi::CString::new("reentrant99").unwrap();
        unsafe {
            PortalExportState::on_exported_raw(c_handle.as_ptr(), ptr);
        }

        assert_eq!(&*calls.borrow(), &["wayland:reentrant99".to_string()]);
        assert!(slot.get().is_null());
    }

    #[test]
    fn test_portal_export_null_or_empty_handle_returns_empty_string() {
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let calls_cb = calls.clone();
        let ptr = PortalExportState::into_raw(move |h| calls_cb.borrow_mut().push(h));

        unsafe {
            PortalExportState::on_exported_raw(std::ptr::null(), ptr);
            PortalExportState::destroy_raw(ptr);
        }

        assert_eq!(&*calls.borrow(), &[String::new()]);
    }
}

struct PortalExportState {
    cb: std::cell::Cell<Option<Box<dyn FnOnce(String)>>>,
}

impl PortalExportState {
    fn into_raw<F>(on_ready: F) -> *mut std::ffi::c_void
    where
        F: FnOnce(String) + 'static,
    {
        let boxed = Box::new(Self {
            cb: std::cell::Cell::new(Some(Box::new(on_ready))),
        });
        Box::into_raw(boxed) as *mut std::ffi::c_void
    }

    /// Invoked by GDK when the Wayland toplevel handle is exported.
    /// Does NOT free `user_data`; `destroy_raw` (registered as `GDestroyNotify`) owns the `Box`.
    unsafe fn on_exported_raw(handle: *const std::ffi::c_char, user_data: *mut std::ffi::c_void) {
        if user_data.is_null() {
            return;
        }
        let s = if handle.is_null() {
            String::new()
        } else {
            let raw = std::ffi::CStr::from_ptr(handle).to_string_lossy();
            if raw.is_empty() {
                String::new()
            } else {
                format!("wayland:{raw}")
            }
        };
        let taken = {
            let state = &*(user_data as *const Self);
            state.cb.take()
        };
        if let Some(f) = taken {
            f(s);
        }
    }

    /// `GDestroyNotify` handler: sole owner that reclaims and frees `user_data`.
    unsafe fn destroy_raw(user_data: *mut std::ffi::c_void) {
        if user_data.is_null() {
            return;
        }
        let state = Box::from_raw(user_data as *mut Self);
        let taken = state.cb.take();
        if let Some(f) = taken {
            f(String::new());
        }
    }
}

/// Exports an XDG Desktop Portal `parent_window` identifier (`wayland:<handle>` or `x11:0x<xid>`)
/// from a GTK4 `ApplicationWindow` when running under Wayland or X11 so GNOME Shell / portal
/// dialogs associate cleanly with the Wallex window.
fn export_portal_parent_window<F>(win: &adw::ApplicationWindow, on_ready: F)
where
    F: FnOnce(String) + 'static,
{
    use gtk4::glib::translate::ToGlibPtr;
    let Some(surface) = win.surface() else {
        on_ready(String::new());
        return;
    };
    let type_name = surface.type_().name();
    if type_name == "GdkWaylandToplevel" {
        extern "C" {
            fn gdk_wayland_toplevel_export_handle(
                toplevel: *mut std::ffi::c_void,
                callback: extern "C" fn(*mut std::ffi::c_void, *const std::ffi::c_char, *mut std::ffi::c_void),
                user_data: *mut std::ffi::c_void,
                destroy_func: Option<extern "C" fn(*mut std::ffi::c_void)>,
            ) -> gtk4::glib::ffi::gboolean;
        }
        extern "C" fn on_exported(
            _toplevel: *mut std::ffi::c_void,
            handle: *const std::ffi::c_char,
            user_data: *mut std::ffi::c_void,
        ) {
            unsafe { PortalExportState::on_exported_raw(handle, user_data) };
        }
        extern "C" fn destroy_cb(user_data: *mut std::ffi::c_void) {
            unsafe { PortalExportState::destroy_raw(user_data) };
        }
        let ptr = PortalExportState::into_raw(on_ready);
        let surf_ptr: *mut gtk4::gdk::ffi::GdkSurface = surface.to_glib_none().0;
        let ok = unsafe {
            gdk_wayland_toplevel_export_handle(
                surf_ptr as *mut std::ffi::c_void,
                on_exported,
                ptr,
                Some(destroy_cb),
            )
        };
        if ok == 0 {
            unsafe { PortalExportState::destroy_raw(ptr) };
        }
        return;
    }
    if type_name == "GdkX11Surface" {
        extern "C" {
            fn gdk_x11_surface_get_xid(surface: *mut std::ffi::c_void) -> std::os::raw::c_ulong;
        }
        let surf_ptr: *mut gtk4::gdk::ffi::GdkSurface = surface.to_glib_none().0;
        let xid = unsafe { gdk_x11_surface_get_xid(surf_ptr as *mut std::ffi::c_void) };
        if xid != 0 {
            on_ready(format!("x11:0x{xid:x}"));
            return;
        }
    }
    on_ready(String::new());
}
