use crate::admin::AdminConsoleWindow;
use crate::backend::{AdminApiService, CloudflareCatalogRepository, LocalSqliteRepository, MockAdminApiService, WallpaperRepository, DEFAULT_WALLEX_API_URL};
use crate::services::{
    DesktopWallpaperService, DownloadManager, ImageLoaderService, PaletteService, ThumbnailCache,
};
use crate::storage::{SettingsStore, SqliteStorage};
use crate::theme::{apply_theme_preference, install_app_css, register_icon_theme};
use crate::ui::WallexWindow;
use crate::utils::diagnostics::DiagnosticsLog;
use crate::utils::paths::AppPaths;
use adw::prelude::*;
use gtk4::gio;
use libadwaita as adw;
use std::rc::Rc;
use std::sync::Arc;

pub struct WallexApp;

/// Prevents GStreamer's `nvh264dec` (`CUDAMemory`) from stalling GTK4's Intel/AMD Wayland
/// `gtk4paintablesink` during 4K video previews (~4 fps cross-GPU readback -> ~27+ fps smooth decode).
fn configure_gstreamer_preview_env() {
    if std::env::var_os("GST_PLUGIN_FEATURE_RANK").is_some() {
        return;
    }
    let has_nvidia = std::fs::read_dir("/sys/class/drm")
        .ok()
        .map(|rd| {
            let mut found_nv = false;
            let mut found_igpu = false;
            for ent in rd.flatten() {
                if !ent.file_name().to_string_lossy().starts_with("renderD") {
                    continue;
                }
                if let Ok(v) = std::fs::read_to_string(ent.path().join("device/vendor")) {
                    match v.trim().to_ascii_lowercase().as_str() {
                        "0x10de" => found_nv = true,
                        "0x8086" | "0x1002" => found_igpu = true,
                        _ => {}
                    }
                }
            }
            found_nv && found_igpu
        })
        .unwrap_or(false);
    if has_nvidia {
        unsafe {
            std::env::set_var(
                "GST_PLUGIN_FEATURE_RANK",
                "nvh264dec:NONE,nvh265dec:NONE,nvvp9dec:NONE,nvav1dec:NONE",
            );
        }
    }
}

impl WallexApp {
    pub fn run(admin_mode: bool) -> gtk4::glib::ExitCode {
        configure_gstreamer_preview_env();
        let app = adw::Application::builder()
            .application_id("io.wallex.Desktop")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();

        app.connect_activate(move |app| {
            let diag = DiagnosticsLog::new();
            diag.record("App", format!("Starting Wallex v{}", env!("CARGO_PKG_VERSION")));

            let paths = AppPaths::resolve();
            register_icon_theme(&paths.assets_dir);
            gtk4::Window::set_default_icon_name("io.wallex.Desktop");
            let _css_provider = install_app_css();
            let settings_store = SettingsStore::load_or_create(
                paths.settings_path.clone(),
                paths.default_downloads_dir.display().to_string(),
            );

            let storage = SqliteStorage::open(&paths.db_path)
                .expect("Failed initializing Wallex SQLite database");
            let catalog_path = paths.catalog_file();
            if catalog_path.exists() {
                if let Err(e) = storage.seed_catalog_from_file(&catalog_path) {
                    diag.record("Catalog", format!("Seed warning: {e}"));
                }
            }
            if let Err(e) = storage.seed_initial_live_test_wallpaper(&paths.data_dir) {
                diag.record("LiveWallpaper", format!("Initial test seed warning: {e}"));
            }

            let local_repo = LocalSqliteRepository::new(storage.clone());
            let api_url = std::env::var("WALLEX_API_URL").unwrap_or_else(|_| DEFAULT_WALLEX_API_URL.to_string());
            let repo: Arc<dyn WallpaperRepository> = Arc::new(CloudflareCatalogRepository::new(
                local_repo, api_url, paths.data_dir.clone(),
            ));
            let thumbs = ThumbnailCache::new(paths.thumb_cache_dir.clone());
            let loader = ImageLoaderService::new(thumbs.clone(), diag.clone());
            let palette_svc = PaletteService::new(diag.clone());
            let desktop_svc = DesktopWallpaperService::new(diag.clone());
            let download_mgr = DownloadManager::new(diag.clone());
            let admin_api: Arc<dyn AdminApiService> = Arc::new(MockAdminApiService::new(
                storage.clone(),
                paths.clone(),
                thumbs.clone(),
            ));

            if admin_mode {
                let s = settings_store.get();
                let _ = apply_theme_preference(s.theme, None);
                let console = AdminConsoleWindow::new(
                    None,
                    admin_api,
                    storage.clone(),
                    paths.clone(),
                    Rc::new(|| {}),
                    Rc::new(|| {}),
                );
                app.add_window(&console.window);
                console.present();
                return;
            }

            let win = WallexWindow::new(
                app,
                paths,
                storage,
                repo,
                admin_api,
                settings_store,
                thumbs,
                loader,
                palette_svc,
                desktop_svc,
                download_mgr,
                diag,
            );
            win.present();
        });

        // Pass empty args to GTK since CLI flags are parsed in main
        app.run_with_args::<&str>(&[])
    }
}
