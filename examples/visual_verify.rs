use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;
use wallex::admin::AdminConsoleWindow;
use wallex::backend::{AdminApiService, LocalSqliteRepository, MockAdminApiService};
use wallex::navigation::AppRoute;
use wallex::services::{
    DesktopWallpaperService, DownloadManager, ImageLoaderService, PaletteService, ThumbnailCache,
};
use wallex::storage::{SettingsStore, SqliteStorage};
use wallex::theme::{apply_theme_preference, install_app_css, register_icon_theme};
use wallex::ui::WallexWindow;
use wallex::utils::diagnostics::{read_process_rss_mb, DiagnosticsLog};
use wallex::utils::paths::AppPaths;
use wallex::wallpaper::{ExploreSourceFilter, ThemePreference, WindowControlStyle};

fn capture_window_png(win: &impl IsA<gtk4::Widget>, out_path: &Path) {
    let w = win.width().max(1);
    let h = win.height().max(1);
    let paintable = gtk4::WidgetPaintable::new(Some(win));
    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, w as f64, h as f64);
    if let Some(node) = snapshot.to_node() {
        if let Some(native) = win.native() {
            if let Some(renderer) = native.renderer() {
                let tex = renderer.render_texture(&node, None);
                let _ = tex.save_to_png(out_path);
                println!("Captured {} ({}x{})", out_path.display(), w, h);
                return;
            }
        }
        // Fallback Cairo renderer
        let renderer = gtk4::gsk::CairoRenderer::new();
        if renderer.realize(gtk4::gdk::Surface::NONE).is_ok() {
            let tex = renderer.render_texture(&node, None);
            let _ = tex.save_to_png(out_path);
            renderer.unrealize();
            println!("Captured (Cairo) {} ({}x{})", out_path.display(), w, h);
        }
    }
}

fn main() -> glib::ExitCode {
    let out_dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/home/uxf01/.gemini/antigravity/brain/cbde2790-01dd-4831-a622-f9f2d1a2747a/scratch/ui_shots".to_string());
    std::fs::create_dir_all(&out_dir).unwrap();

    let app = adw::Application::builder()
        .application_id("io.wallex.VisualVerify")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    let out_dir_c = out_dir.clone();
    app.connect_activate(move |app| {
        let t0 = Instant::now();
        let diag = DiagnosticsLog::new();
        let _css = install_app_css();
        let paths = AppPaths::resolve();
        register_icon_theme(&paths.assets_dir);

        // Isolated temp profile so visual verification doesn't pollute user's real DB/settings
        let temp_root = Path::new(&out_dir_c).join("verify_profile");
        let _ = std::fs::remove_dir_all(&temp_root);
        std::fs::create_dir_all(&temp_root).unwrap();

        // Synthetic local My Media test collection folder
        let sample_media_dir = temp_root.join("personal_media");
        std::fs::create_dir_all(&sample_media_dir).unwrap();
        let sample_one = sample_media_dir.join("personal_nord_aurora.png");
        let img1 = image::RgbImage::from_fn(480, 300, |x, y| {
            let r = (22.0 + 95.0 * (x as f32 / 480.0)) as u8;
            let g = (110.0 + 115.0 * (y as f32 / 300.0)) as u8;
            let b = (145.0 + 80.0 * ((x + y) as f32 / 780.0)) as u8;
            image::Rgb([r, g, b])
        });
        let _ = img1.save(&sample_one);
        let sample_two = sample_media_dir.join("personal_sunset_ridge.png");
        let img2 = image::RgbImage::from_fn(480, 300, |x, y| {
            let r = (180.0 + 65.0 * (x as f32 / 480.0)) as u8;
            let g = (75.0 + 90.0 * (1.0 - y as f32 / 300.0)) as u8;
            let b = (45.0 + 85.0 * (y as f32 / 300.0)) as u8;
            image::Rgb([r, g, b])
        });
        let _ = img2.save(&sample_two);

        let settings_store = SettingsStore::load_or_create(
            temp_root.join("settings.json"),
            temp_root.join("Downloads").display().to_string(),
        );
        let storage = SqliteStorage::open(&temp_root.join("wallex.db")).unwrap();
        storage.seed_catalog_from_file(&paths.catalog_file()).unwrap();
        let _ = storage.seed_initial_live_test_wallpaper(&temp_root);

        let repo = Arc::new(LocalSqliteRepository::new(storage.clone()));
        let thumbs = ThumbnailCache::new(temp_root.join("thumbs"));
        let loader = ImageLoaderService::new(thumbs.clone(), diag.clone());
        let palette_svc = PaletteService::new(diag.clone());
        let desktop_svc = DesktopWallpaperService::new(diag.clone());
        let download_mgr = DownloadManager::new(diag.clone());
        let admin_api: Arc<dyn AdminApiService> = Arc::new(MockAdminApiService::new(
            storage.clone(),
            paths.clone(),
            thumbs.clone(),
        ));
        let adm_storage = storage.clone();
        let adm_paths = paths.clone();

        let win = WallexWindow::new(
            app,
            paths,
            storage,
            repo,
            admin_api.clone(),
            settings_store.clone(),
            thumbs,
            loader,
            palette_svc,
            desktop_svc,
            download_mgr,
            diag,
        );
        win.present();
        println!("Window presented in {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);

        let out = Path::new(&out_dir_c).to_path_buf();
        let step = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let win_c = win.clone();
        let app_c = app.clone();
        let admin_ref: Rc<std::cell::RefCell<Option<AdminConsoleWindow>>> =
            Rc::new(std::cell::RefCell::new(None));

        let admin_api_verify = admin_api.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(650), move || {
            let s = step.get();
            step.set(s + 1);
            match s {
                0 => {
                    // Wait initial frame + thumbs + palette
                }
                1 => {
                    capture_window_png(&win_c.window, &out.join("01_explore_amber.png"));
                    win_c.set_explore_hover(1, 1.0);
                }
                2 => {
                    capture_window_png(&win_c.window, &out.join("11_explore_hover.png"));
                    win_c.set_explore_hover(1, 0.0);
                    win_c.scroll_explore_fraction(0.82);
                }
                3 => {
                    capture_window_png(&win_c.window, &out.join("02_explore_scrolled_green_blue.png"));
                    win_c.scroll_explore_fraction(0.0);
                    win_c.navigate_to(AppRoute::Categories);
                }
                4 => {
                    capture_window_png(&win_c.window, &out.join("03_categories.png"));
                    win_c.navigate_to(AppRoute::Community);
                }
                5 => {
                    capture_window_png(&win_c.window, &out.join("04_community.png"));
                    let summary = win_c.import_my_media_paths_now(&[sample_media_dir.clone()]);
                    println!("My Media verification import: added={}", summary.added);
                    win_c.select_community_my_media();
                }
                6 => {
                    capture_window_png(&win_c.window, &out.join("04b_community_mymedia.png"));
                    win_c.navigate_to(AppRoute::Explore);
                    win_c.set_explore_source(ExploreSourceFilter::MyMedia);
                }
                7 => {
                    capture_window_png(&win_c.window, &out.join("01b_explore_mymedia.png"));
                    win_c.set_explore_source(ExploreSourceFilter::All);
                    win_c.navigate_to(AppRoute::MyDevices);
                }
                8 => {
                    capture_window_png(&win_c.window, &out.join("05_devices.png"));
                    win_c.toggle_favorite_first();
                    win_c.download_first();
                    win_c.navigate_to(AppRoute::Favorites);
                }
                9 => {
                    capture_window_png(&win_c.window, &out.join("06_favorites.png"));
                    win_c.navigate_to(AppRoute::Downloads);
                }
                10 => {
                    capture_window_png(&win_c.window, &out.join("07_downloads.png"));
                    win_c.open_first_download_preview();
                }
                11 => {
                    capture_window_png(&win_c.window, &out.join("09b_preview_downloads.png"));
                    win_c.navigate_to(AppRoute::Settings);
                }
                12 => {
                    capture_window_png(&win_c.window, &out.join("08_settings.png"));
                    win_c.open_first_preview();
                }
                13 => {
                    capture_window_png(&win_c.window, &out.join("09_preview.png"));
                    win_c.set_window_control_style(WindowControlStyle::MacOS);
                }
                14 => {
                    capture_window_png(&win_c.window, &out.join("12_macos_controls_preview.png"));
                    win_c.navigate_to(AppRoute::Explore);
                }
                15 => {
                    capture_window_png(&win_c.window, &out.join("12b_macos_controls_explore.png"));
                    win_c.set_window_control_style(WindowControlStyle::Default);
                    win_c.set_theme_preference(ThemePreference::Light);
                }
                16 => {
                    capture_window_png(&win_c.window, &out.join("13_explore_light_glass.png"));
                    win_c.set_theme_preference(ThemePreference::Dark);
                    win_c.window.set_default_size(940, 620);
                }
                17 => {
                    capture_window_png(&win_c.window, &out.join("14_resized_compact.png"));
                    win_c.window.maximize();
                }
                18 => {
                    capture_window_png(&win_c.window, &out.join("15_maximized.png"));
                    win_c.window.unmaximize();
                    win_c.window.set_default_size(1260, 800);
                    win_c.navigate_to(AppRoute::LiveWallpapers);
                }
                19 | 20 => {
                    // Allow async telemetry probe and remote live thumbnails to settle
                }
                21 => {
                    capture_window_png(&win_c.window, &out.join("16_live_wallpapers.png"));
                    let st = settings_store.get();
                    let _ = apply_theme_preference(st.theme, None);
                    let adm = AdminConsoleWindow::new(
                        None,
                        admin_api_verify.clone(),
                        adm_storage.clone(),
                        adm_paths.clone(),
                        Rc::new(|| {}),
                        Rc::new(|| {}),
                    );
                    adm.present();
                    *admin_ref.borrow_mut() = Some(adm);
                }
                22 => {
                    if let Some(adm) = admin_ref.borrow().as_ref() {
                        capture_window_png(&adm.window, &out.join("10_admin_auth.png"));
                    }
                    println!("Visual verification complete. RSS: {:.1} MB", read_process_rss_mb());
                    app_c.quit();
                    return glib::ControlFlow::Break;
                }
                _ => {
                    app_c.quit();
                    return glib::ControlFlow::Break;
                }
            }
            glib::ControlFlow::Continue
        });
    });

    app.run_with_args::<&str>(&[])
}
