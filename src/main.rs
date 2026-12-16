fn main() -> gtk4::glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if let Some(cfg) = wallex::live::renderer::parse_renderer_args(&args) {
        return wallex::live::renderer::run_live_renderer(cfg);
    }
    if args.iter().any(|a| a == "--login-sanitize") {
        let paths = wallex::utils::paths::AppPaths::resolve();
        let settings_store = wallex::storage::SettingsStore::load_or_create(
            paths.settings_path.clone(),
            paths.default_downloads_dir.display().to_string(),
        );
        let diag = wallex::utils::diagnostics::DiagnosticsLog::new();
        let desktop_svc = wallex::services::DesktopWallpaperService::new(diag.clone());
        let mgr = wallex::services::LivePlaybackManager::new(paths, desktop_svc, diag);
        let mut s_mut = settings_store.get().live_wallpaper;
        if mgr.sanitize_login_state(&mut s_mut) {
            let s_clone = s_mut;
            let _ = settings_store.update(Box::new(move |s: &mut wallex::wallpaper::AppSettings| {
                s.live_wallpaper = s_clone;
            }));
        }
        return gtk4::glib::ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--restore-live") {
        let paths = wallex::utils::paths::AppPaths::resolve();
        let settings_store = wallex::storage::SettingsStore::load_or_create(
            paths.settings_path.clone(),
            paths.default_downloads_dir.display().to_string(),
        );
        let diag = wallex::utils::diagnostics::DiagnosticsLog::new();
        let desktop_svc = wallex::services::DesktopWallpaperService::new(diag.clone());
        let mgr = wallex::services::LivePlaybackManager::new(paths.clone(), desktop_svc, diag);
        let mut s_mut = settings_store.get().live_wallpaper;
        match wallex::storage::SqliteStorage::open(&paths.db_path) {
            Ok(storage) => {
                if let Err(err) = mgr.execute_restore_on_login(&storage, &mut s_mut) {
                    wallex::utils::diagnostics::trace_log(
                        "LiveWallpaper",
                        format!("--restore-live rolled back cleanly: {err}"),
                    );
                }
            }
            Err(err) => {
                wallex::utils::diagnostics::trace_log(
                    "LiveWallpaper",
                    format!("--restore-live DB open failed ({err}); sanitizing static state"),
                );
                let _ = mgr.sanitize_login_state(&mut s_mut);
            }
        }
        let s_clone = s_mut;
        let _ = settings_store.update(Box::new(move |s: &mut wallex::wallpaper::AppSettings| {
            s.live_wallpaper = s_clone;
        }));
        return gtk4::glib::ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "Wallex v{} — Native Linux Wallpaper Platform\n\
             Usage:\n  \
               wallex           Launch main Wallex desktop application\n  \
               wallex --admin   Launch isolated Admin Authentication & Console window\n  \
               wallex --help    Show this help",
            env!("CARGO_PKG_VERSION")
        );
        return gtk4::glib::ExitCode::SUCCESS;
    }

    let admin_mode = args.iter().any(|a| a == "--admin");
    wallex::app::WallexApp::run(admin_mode)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};
    use wallex::backend::{
        AdminApiService, DharmxSourceAdapter, DharmxUpstreamEntry, LicenseAuditStatus,
        LocalSqliteRepository, MockAdminApiService, WallpaperRepository,
    };
    use wallex::services::ThumbnailCache;
    use wallex::storage::{SettingsStore, SqliteStorage};
    use wallex::utils::color::{extract_glass_backdrop_rgba, extract_palette_from_file, SidebarPalette};
    use wallex::utils::paths::AppPaths;
    use wallex::wallpaper::{
        AdminSessionToken, AuthError, Role, ThemePreference, WindowControlStyle,
    };

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("wallex_test_{name}_{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_sqlite_seeding_favorites_and_persistence() {
        let dir = temp_dir("sqlite");
        let db_path = dir.join("wallex.db");
        let catalog = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/catalog.json");

        {
            let storage = SqliteStorage::open(&db_path).unwrap();
            let inserted = storage.seed_catalog_from_file(&catalog).unwrap();
            assert_eq!(inserted, 36);
            let repo = LocalSqliteRepository::new(storage);
            let cats = repo.list_categories().unwrap();
            assert_eq!(cats.len(), 13);
            let fav = repo.toggle_favorite("amber-horizon").unwrap();
            assert!(fav);
        }

        // Reopen database to verify persistence across restarts
        {
            let storage = SqliteStorage::open(&db_path).unwrap();
            let repo = LocalSqliteRepository::new(storage);
            let favs = repo.list_favorites().unwrap();
            assert_eq!(favs.len(), 1);
            assert_eq!(favs[0].id, "amber-horizon");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_settings_persistence() {
        let dir = temp_dir("settings");
        let cfg_path = dir.join("settings.json");

        {
            let store = SettingsStore::load_or_create(cfg_path.clone(), "/tmp/Wallex".into());
            store
                .update(|s| {
                    s.theme = ThemePreference::Light;
                    s.dynamic_sidebar_colors = false;
                    s.reduced_motion = true;
                })
                .unwrap();
        }

        let reloaded = SettingsStore::load_or_create(cfg_path, "/tmp/Wallex".into());
        let s = reloaded.get();
        assert_eq!(s.theme, ThemePreference::Light);
        assert!(!s.dynamic_sidebar_colors);
        assert!(s.reduced_motion);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_admin_api_independent_authorization() {
        let dir = temp_dir("admin_auth");
        let db_path = dir.join("wallex.db");
        let storage = SqliteStorage::open(&db_path).unwrap();
        let paths = AppPaths::resolve();
        let thumbs = ThumbnailCache::new(dir.join("thumbs"));
        let api = MockAdminApiService::new(storage, paths, thumbs);

        // 1. Unauthenticated requests MUST fail regardless of UI state
        assert!(matches!(
            api.get_overview(None),
            Err(AuthError::Unauthenticated(_))
        ));
        assert!(matches!(
            api.list_sources(None),
            Err(AuthError::Unauthenticated(_))
        ));

        // 2. Non-admin role tokens MUST be rejected
        let fake_user_tok = AdminSessionToken {
            token: "forged".into(),
            username: "user".into(),
            role: Role::User,
            expires_at: i64::MAX,
        };
        assert!(matches!(
            api.start_processing(Some(&fake_user_tok)),
            Err(AuthError::Forbidden(_))
        ));

        // 3. Bootstrap admin account (non-hardcoded credentials) & verify authorized access
        let tok = api
            .bootstrap_admin("operator", "correct-horse-battery-staple")
            .unwrap();
        assert_eq!(tok.role, Role::Admin);
        let ov = api.get_overview(Some(&tok)).unwrap();
        assert!(ov.total_categories >= 13);

        // 4. Sign out invalidates session token
        api.sign_out(&tok).unwrap();
        assert!(matches!(
            api.get_overview(Some(&tok)),
            Err(AuthError::Unauthenticated(_))
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_palette_extraction_and_blending() {
        let img = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("assets/wallpapers/amber_horizon.jpg");
        let pal = extract_palette_from_file(&img).expect("palette extraction succeeds");
        let blended =
            SidebarPalette::blend_weighted(&[(pal, 0.7), (SidebarPalette::neutral_dark(), 0.3)])
                .expect("blend succeeds");
        assert!(blended.mid.r > 0.05);
    }

    #[test]
    fn test_dharmx_category_normalization() {
        assert_eq!(
            DharmxSourceAdapter::normalize_category("minimalist"),
            "Minimal"
        );
        assert_eq!(DharmxSourceAdapter::normalize_category("amoled"), "Dark");
        assert_eq!(
            DharmxSourceAdapter::normalize_category("unknown-folder"),
            "Other"
        );

        let entry = DharmxUpstreamEntry {
            relative_path: "minimal/sample.png".into(),
            category_hint: "minimal".into(),
            repository_url: DharmxSourceAdapter::REPO_URL.into(),
            preview_site_url: DharmxSourceAdapter::SITE_URL.into(),
            detected_author: Some("@dharmx".into()),
            license_status: LicenseAuditStatus::RequiresAttributionReview,
        };
        let label = DharmxSourceAdapter::build_attribution_label(&entry);
        assert!(label.contains("@dharmx"));
        assert!(label.contains("dharmx.is-a.dev"));
        assert_eq!(
            entry.license_status,
            LicenseAuditStatus::RequiresAttributionReview
        );
    }

    #[test]
    fn test_my_media_import_validation_dedup_persistence_and_explore() {
        let dir = temp_dir("my_media");
        let db_path = dir.join("wallex.db");
        let media_dir = dir.join("personal_collection");
        let nested_dir = media_dir.join("2024_trips");
        std::fs::create_dir_all(&nested_dir).unwrap();
        let catalog = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/catalog.json");

        // 1. Unique synthetic PNG image inside nested folder
        let custom_png = nested_dir.join("custom_aurora_sky.png");
        let img = image::RgbImage::from_fn(240, 150, |x, y| {
            image::Rgb([(x % 255) as u8, ((y * 2) % 255) as u8, 180])
        });
        img.save(&custom_png).unwrap();

        // 2. Duplicate copy of a catalog wallpaper (identical bytes -> same content_hash)
        let src_catalog_img =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/wallpapers/amber_horizon.jpg");
        let dup_img = media_dir.join("copied_amber.jpg");
        std::fs::copy(&src_catalog_img, &dup_img).unwrap();

        // 3. Corrupted invalid image file (unsupported/corrupt)
        let broken_img = media_dir.join("corrupted.jpg");
        std::fs::write(&broken_img, b"not a real jpeg file at all").unwrap();

        {
            let storage = SqliteStorage::open(&db_path).unwrap();
            let inserted = storage.seed_catalog_from_file(&catalog).unwrap();
            assert_eq!(inserted, 36);
            let repo = LocalSqliteRepository::new(storage);
            assert_eq!(repo.list_explore_wallpapers().unwrap().len(), 36);

            let summary = repo.import_my_media(&[media_dir.clone()]);
            assert_eq!(summary.added, 1);
            assert_eq!(summary.skipped_duplicate, 1);
            assert_eq!(summary.skipped_invalid, 1);

            // Re-importing the exact same unique image skips as duplicate
            let reimport = repo.import_my_media(&[custom_png.clone()]);
            assert_eq!(reimport.added, 0);
            assert_eq!(reimport.skipped_duplicate, 1);

            // Explore integrates curated + community + my_media without duplicates
            let explore = repo.list_explore_wallpapers().unwrap();
            assert_eq!(explore.len(), 37);
            assert!(explore.iter().any(|w| w.collection == "my_media"));
        }

        // Verify persistence after reopening DB, then remove from My Media without deleting local file
        {
            let storage = SqliteStorage::open(&db_path).unwrap();
            let repo = LocalSqliteRepository::new(storage);
            let mm = repo.list_my_media_wallpapers().unwrap();
            assert_eq!(mm.len(), 1);
            assert_eq!(mm[0].title, "Custom Aurora Sky");
            assert_eq!(mm[0].width, 240);
            assert_eq!(mm[0].height, 150);

            assert!(repo.remove_my_media(&mm[0].id).unwrap());
            assert!(repo.list_my_media_wallpapers().unwrap().is_empty());
            assert_eq!(repo.list_explore_wallpapers().unwrap().len(), 36);
            // Local file MUST still exist on disk
            assert!(custom_png.exists());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_window_control_style_default_and_persistence() {
        let dir = temp_dir("win_ctrl_style");
        let cfg_path = dir.join("settings.json");

        // Legacy JSON missing window_control_style MUST default to Default
        std::fs::write(
            &cfg_path,
            r#"{
  "theme": "Dark",
  "dynamic_sidebar_colors": true,
  "reduced_motion": false,
  "grid_layout": "Adaptive",
  "grid_density": "Standard",
  "wallpaper_fit": "Zoom",
  "download_dir": "/tmp/Wallex"
}"#,
        )
        .unwrap();

        let store = SettingsStore::load_or_create(cfg_path.clone(), "/tmp/Wallex".into());
        assert_eq!(store.get().window_control_style, WindowControlStyle::Default);

        store
            .update(|s| s.window_control_style = WindowControlStyle::MacOS)
            .unwrap();

        let reloaded = SettingsStore::load_or_create(cfg_path, "/tmp/Wallex".into());
        assert_eq!(
            reloaded.get().window_control_style,
            WindowControlStyle::MacOS
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_glass_backdrop_extraction() {
        let img = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("assets/wallpapers/amber_horizon.jpg");
        let (w, h, rgba) =
            extract_glass_backdrop_rgba(&img).expect("glass backdrop extraction succeeds");
        assert_eq!(w, 28);
        assert_eq!(h, 44);
        assert_eq!(rgba.len(), (w * h * 4) as usize);
    }
}
