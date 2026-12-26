use crate::admin::auth::build_admin_auth_gate;
use crate::admin::live_panel::build_admin_live_wallpapers_panel;
use crate::backend::{AdminApiService, CloudflareStackBlueprint, DEFAULT_WALLEX_API_URL};
use crate::components::MediaPreviewController;
use crate::services::{
    collect_images_in_folder, create_remote_category, discover_source_categories,
    format_eta_secs, format_speed_mbps, generate_static_thumbnail, inspect_local_image,
    parse_tags_input, start_source_import, start_upload_batch_cancellable,
    validate_and_normalize_thumbnail, DesktopKeyring, ImportCancelHandle, RemoteCategoryOutcome,
    SecretString, SourceDiscoveryResult, SourceImportEvent, SourceImportMode, SourceImportSpec,
    StaticUploadCheckpoint, UploadCollection, UploadEvent, UploadJobSpec, UploadStage,
    ValidatedLocalImage, UPLOAD_CATEGORIES,
};
use crate::storage::SqliteStorage;
use crate::utils::diagnostics::format_bytes;
use crate::utils::paths::AppPaths;
use crate::wallpaper::{
    slugify_category_name, validate_category_input, AdminSessionToken, SourceConfig,
    AVAILABLE_CATEGORY_COLORS, AVAILABLE_CATEGORY_ICONS,
};
use adw::prelude::*;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Clone)]
struct UploadQueueItem {
    id: String,
    image: ValidatedLocalImage,
    stage: UploadStage,
    title_override: Option<String>,
    custom_thumbnail_path: Rc<RefCell<Option<PathBuf>>>,
    category_slug: String,
    tags: Vec<String>,
    collection: UploadCollection,
    fraction: f64,
    checkpoint: StaticUploadCheckpoint,
    row: gtk4::Box,
    progress_bar: gtk4::ProgressBar,
    status_badge: gtk4::Label,
    detail_lbl: gtk4::Label,
    retry_btn: gtk4::Button,
    remove_btn: gtk4::Button,
}

struct UploadPanelState {
    next_id: u64,
    uploading: bool,
    cancel_flag: Option<Arc<AtomicBool>>,
    items: Vec<UploadQueueItem>,
    queue_box: gtk4::Box,
    overall_bar: gtk4::ProgressBar,
    overall_lbl: gtk4::Label,
    queue_summary_lbl: gtk4::Label,
    title_entry: gtk4::Entry,
    category_dd: gtk4::DropDown,
    categories: Rc<RefCell<Vec<(String, String)>>>,
    collection_dd: gtk4::DropDown,
    tags_entry: gtk4::Entry,
    upload_btn: gtk4::Button,
    cancel_btn: gtk4::Button,
    retry_failed_btn: gtk4::Button,
    clear_btn: gtk4::Button,
    select_files_btn: gtk4::Button,
    select_folder_btn: gtk4::Button,
    preview_ctrl: MediaPreviewController,
    cache_dir: PathBuf,
}

#[derive(Clone)]
pub struct AdminConsoleWindow {
    pub window: adw::Window,
    admin_api: Arc<dyn AdminApiService>,
    storage: SqliteStorage,
    paths: AppPaths,
    session: Rc<RefCell<Option<AdminSessionToken>>>,
    root_stack: gtk4::Stack,
    console_box: gtk4::Box,
    dynamic_categories: Rc<RefCell<Vec<(String, String)>>>,
    upload_category_dd: Rc<RefCell<Option<gtk4::DropDown>>>,
    preview_ctrl: MediaPreviewController,
    on_catalog_mutated: Rc<dyn Fn()>,
    on_cloud_uploaded: Rc<dyn Fn()>,
}

impl AdminConsoleWindow {
    pub fn new(
        parent: Option<&adw::ApplicationWindow>,
        admin_api: Arc<dyn AdminApiService>,
        storage: SqliteStorage,
        paths: AppPaths,
        on_catalog_mutated: Rc<dyn Fn()>,
        on_cloud_uploaded: Rc<dyn Fn()>,
    ) -> Self {
        let window = adw::Window::builder()
            .title("Wallex Admin Console (Restricted)")
            .default_width(1040)
            .default_height(720)
            .modal(false)
            .build();
        if let Some(p) = parent {
            window.set_transient_for(Some(p));
        }
        window.add_css_class("wallex-root");

        let root_stack = gtk4::Stack::new();
        root_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        let console_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        root_stack.add_named(&console_box, Some("console"));

        let toolbar_view = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        toolbar_view.add_top_bar(&header);
        toolbar_view.set_content(Some(&root_stack));
        window.set_content(Some(&toolbar_view));

        let default_cats: Vec<(String, String)> = UPLOAD_CATEGORIES
            .iter()
            .map(|(s, n)| ((*s).to_string(), (*n).to_string()))
            .collect();
        let preview_ctrl = MediaPreviewController::new();
        {
            let pc_close = preview_ctrl.clone();
            window.connect_close_request(move |_| {
                pc_close.close_existing();
                glib::Propagation::Proceed
            });
        }
        let console = Self {
            window,
            admin_api,
            storage,
            paths,
            session: Rc::new(RefCell::new(None)),
            root_stack,
            console_box,
            dynamic_categories: Rc::new(RefCell::new(default_cats)),
            upload_category_dd: Rc::new(RefCell::new(None)),
            preview_ctrl,
            on_catalog_mutated,
            on_cloud_uploaded,
        };
        console.mount_auth_gate();
        console
    }

    pub fn present(&self) {
        self.window.present();
    }

    fn mount_auth_gate(&self) {
        let c = self.clone();
        let gate = build_admin_auth_gate(
            self.admin_api.clone(),
            Rc::new(move |token| {
                *c.session.borrow_mut() = Some(token);
                c.build_authenticated_console();
                c.root_stack.set_visible_child_name("console");
            }),
        );
        if let Some(old) = self.root_stack.child_by_name("auth") {
            self.root_stack.remove(&old);
        }
        self.root_stack.add_named(&gate, Some("auth"));
        self.root_stack.set_visible_child_name("auth");
    }

    fn build_authenticated_console(&self) {
        while let Some(child) = self.console_box.first_child() {
            self.console_box.remove(&child);
        }

        let Some(token) = self.session.borrow().clone() else {
            self.mount_auth_gate();
            return;
        };

        // Top Restricted Session Banner
        let top_banner = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(12)
            .margin_top(10)
            .margin_start(16)
            .margin_end(16)
            .build();
        top_banner.add_css_class("admin-banner");

        let lock_icon = gtk4::Image::from_icon_name("wallex-shield-symbolic");
        let banner_lbl = gtk4::Label::new(Some(&format!(
            "Authenticated Operator: {} · Session Active (Backend Role: Admin · Exp: {})",
            token.username, token.expires_at
        )));
        banner_lbl.set_xalign(0.0);
        banner_lbl.set_hexpand(true);
        banner_lbl.add_css_class("caption-heading");

        let signout_btn = gtk4::Button::with_label("Sign Out & Lock");
        signout_btn.add_css_class("pill-btn");
        let c_out = self.clone();
        signout_btn.connect_clicked(move |_| {
            if let Some(tok) = c_out.session.borrow_mut().take() {
                let _ = c_out.admin_api.sign_out(&tok);
            }
            c_out.mount_auth_gate();
        });

        top_banner.append(&lock_icon);
        top_banner.append(&banner_lbl);
        top_banner.append(&signout_btn);

        let view_stack = adw::ViewStack::new();
        view_stack.set_hexpand(true);
        view_stack.set_vexpand(true);

        let switcher = adw::ViewSwitcher::builder()
            .stack(&view_stack)
            .policy(adw::ViewSwitcherPolicy::Wide)
            .margin_top(8)
            .margin_start(16)
            .margin_end(16)
            .build();

        // Build Admin sections
        let overview_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        let sources_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        let processing_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        let wallpapers_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        let live_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        let categories_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        let storage_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);

        for (b, name, title, icon) in [
            (&overview_box, "overview", "Overview", "view-list-symbolic"),
            (&sources_box, "sources", "Sources", "network-server-symbolic"),
            (&processing_box, "processing", "AI Processing", "system-run-symbolic"),
            (&wallpapers_box, "wallpapers", "Wallpapers", "image-x-generic-symbolic"),
            (&live_box, "live", "Live Wallpapers", "media-playback-start-symbolic"),
            (&categories_box, "categories", "Categories", "view-grid-symbolic"),
            (&storage_box, "storage", "Storage", "drive-harddisk-symbolic"),
        ] {
            let sc = gtk4::ScrolledWindow::builder()
                .hscrollbar_policy(gtk4::PolicyType::Never)
                .vscrollbar_policy(gtk4::PolicyType::Automatic)
                .child(b)
                .build();
            b.set_margin_top(12);
            b.set_margin_bottom(24);
            b.set_margin_start(16);
            b.set_margin_end(16);
            view_stack.add_titled_with_icon(&sc, Some(name), title, icon);
        }

        self.console_box.append(&top_banner);
        self.console_box.append(&switcher);
        self.console_box.append(&view_stack);

        self.reload_dynamic_categories();
        self.populate_overview(&overview_box);
        self.populate_sources(&sources_box, &overview_box);
        self.populate_processing(&processing_box, &overview_box);
        self.populate_wallpapers(&wallpapers_box, &overview_box);
        let live_panel = build_admin_live_wallpapers_panel(
            self.storage.clone(),
            self.paths.clone(),
            self.dynamic_categories.clone(),
            self.preview_ctrl.clone(),
            self.on_catalog_mutated.clone(),
        );
        live_box.append(&live_panel);
        self.populate_categories_with_status(&categories_box, &overview_box, None);
        self.populate_storage(&storage_box);
    }

    fn reload_dynamic_categories(&self) {
        let tok = self.session.borrow().clone();
        if let Ok(cats) = self.admin_api.list_categories_admin(tok.as_ref()) {
            if !cats.is_empty() {
                let pairs: Vec<(String, String)> =
                    cats.into_iter().map(|c| (c.slug, c.name)).collect();
                *self.dynamic_categories.borrow_mut() = pairs;
            }
        }
        if let Some(dd) = self.upload_category_dd.borrow().as_ref() {
            let pairs = self.dynamic_categories.borrow();
            let labels: Vec<&str> = pairs.iter().map(|(_, n)| n.as_str()).collect();
            let prev = dd.selected();
            let model = gtk4::StringList::new(&labels);
            dd.set_model(Some(&model));
            if (prev as usize) < labels.len() {
                dd.set_selected(prev);
            } else {
                dd.set_selected(0);
            }
        }
    }

    fn populate_overview(&self, container: &gtk4::Box) {
        while let Some(c) = container.first_child() {
            container.remove(&c);
        }
        let tok = self.session.borrow().clone();
        let Ok(ov) = self.admin_api.get_overview(tok.as_ref()) else {
            self.mount_auth_gate();
            return;
        };

        let grid = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .column_spacing(12)
            .row_spacing(12)
            .min_children_per_line(2)
            .max_children_per_line(3)
            .homogeneous(true)
            .build();

        let stats = [
            ("Total Wallpapers", format!("{} ({} published)", ov.total_wallpapers, ov.published_wallpapers)),
            ("Categories", ov.total_categories.to_string()),
            ("Configured Sources", ov.total_sources.to_string()),
            ("Processed Images", ov.processed_images.to_string()),
            ("Failed Jobs", ov.failed_jobs.to_string()),
            ("Storage Usage", format_bytes(ov.storage_usage_bytes)),
        ];

        for (label, val) in stats {
            let card = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .spacing(4)
                .build();
            card.add_css_class("surface-card");
            let v_lbl = gtk4::Label::new(Some(&val));
            v_lbl.set_xalign(0.0);
            v_lbl.add_css_class("stat-value");
            let l_lbl = gtk4::Label::new(Some(label));
            l_lbl.set_xalign(0.0);
            l_lbl.add_css_class("stat-label");
            card.append(&v_lbl);
            card.append(&l_lbl);
            grid.insert(&card, -1);
        }
        container.append(&grid);

        let bp = CloudflareStackBlueprint::default();
        let stack_card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .build();
        stack_card.add_css_class("surface-card");
        let st_title = gtk4::Label::new(Some("Cloudflare Catalog API · Local Admin Console"));
        st_title.set_xalign(0.0);
        st_title.add_css_class("title-4");
        let st_body = gtk4::Label::new(Some(&format!(
            "Workers Endpoint: {} · D1 Binding: {} · R2 Bucket: {}\nCI/CD Ingest: {} · Classifier: {}",
            if bp.workers_endpoint_configured { "Public catalog configured · Admin tools remain local" } else { "Catalog API not configured · Local catalog active" },
            bp.d1_database_binding,
            bp.r2_bucket_binding,
            bp.github_actions_pipeline,
            bp.ai_classifier_runtime
        )));
        st_body.set_xalign(0.0);
        st_body.set_wrap(true);
        st_body.add_css_class("caption");
        st_body.set_opacity(0.76);
        stack_card.append(&st_title);
        stack_card.append(&st_body);
        container.append(&stack_card);
    }

    fn populate_sources(&self, container: &gtk4::Box, overview_box: &gtk4::Box) {
        while let Some(c) = container.first_child() {
            container.remove(&c);
        }
        let tok = self.session.borrow().clone();
        let Ok(sources) = self.admin_api.list_sources(tok.as_ref()) else {
            self.mount_auth_gate();
            return;
        };

        let notice = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(3)
            .build();
        notice.add_css_class("surface-card");
        let n_lbl = gtk4::Label::new(Some(
            "Local Source Registry (Offline/Mock Status View) — To run live online source discovery & imports with AI controls, use Wallpapers -> Import from Source.",
        ));
        n_lbl.set_xalign(0.0);
        n_lbl.set_wrap(true);
        n_lbl.add_css_class("caption");
        n_lbl.set_opacity(0.82);
        notice.append(&n_lbl);
        container.append(&notice);

        // Add Source Form
        let form = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        form.add_css_class("surface-card");

        let name_entry = gtk4::Entry::builder()
            .placeholder_text("Source name (e.g. DharmX Mirror)")
            .hexpand(true)
            .build();
        let url_entry = gtk4::Entry::builder()
            .placeholder_text("Source URL (https://...)")
            .hexpand(true)
            .build();
        let adapter_dd = gtk4::DropDown::from_strings(&[
            "dharmx-github-schema",
            "cloudflare-r2-manifest",
            "local-seed",
        ]);
        let add_btn = gtk4::Button::with_label("Add Source");
        add_btn.add_css_class("pill-accent");

        form.append(&name_entry);
        form.append(&url_entry);
        form.append(&adapter_dd);
        form.append(&add_btn);
        container.append(&form);

        let c_add = self.clone();
        let cont_c = container.clone();
        let ov_c = overview_box.clone();
        add_btn.connect_clicked(move |_| {
            let tok = c_add.session.borrow().clone();
            let adapter = match adapter_dd.selected() {
                1 => "cloudflare-r2-manifest",
                2 => "local-seed",
                _ => "dharmx-github-schema",
            };
            if c_add
                .admin_api
                .add_source(tok.as_ref(), &name_entry.text(), &url_entry.text(), adapter)
                .is_ok()
            {
                c_add.populate_sources(&cont_c, &ov_c);
                c_add.populate_overview(&ov_c);
            }
        });

        for src in sources {
            let row = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(12)
                .build();
            row.add_css_class("surface-card");

            let col = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .spacing(3)
                .hexpand(true)
                .build();
            let t = gtk4::Label::new(Some(&format!("{} ({})", src.name, src.adapter_type)));
            t.set_xalign(0.0);
            t.add_css_class("title-4");
            let sub = gtk4::Label::new(Some(&format!(
                "{} · Status: {} · Discovered: {}",
                src.url, src.last_scan_status, src.discovered_count
            )));
            sub.set_xalign(0.0);
            sub.set_wrap(true);
            sub.add_css_class("caption");
            sub.set_opacity(0.75);
            col.append(&t);
            col.append(&sub);

            let sw = gtk4::Switch::builder()
                .active(src.enabled)
                .valign(gtk4::Align::Center)
                .build();
            let c_tog = self.clone();
            let sid = src.id.clone();
            let ov_c2 = overview_box.clone();
            sw.connect_active_notify(move |s| {
                let tok = c_tog.session.borrow().clone();
                let _ = c_tog.admin_api.set_source_enabled(tok.as_ref(), &sid, s.is_active());
                c_tog.populate_overview(&ov_c2);
            });

            let del_btn = gtk4::Button::from_icon_name("wallex-trash-symbolic");
            del_btn.add_css_class("icon-pill-btn");
            let c_del = self.clone();
            let sid2 = src.id.clone();
            let cont_c2 = container.clone();
            let ov_c3 = overview_box.clone();
            del_btn.connect_clicked(move |_| {
                let tok = c_del.session.borrow().clone();
                if c_del.admin_api.remove_source(tok.as_ref(), &sid2).is_ok() {
                    c_del.populate_sources(&cont_c2, &ov_c3);
                    c_del.populate_overview(&ov_c3);
                }
            });

            row.append(&col);
            row.append(&sw);
            row.append(&del_btn);
            container.append(&row);
        }
    }

    fn populate_processing(&self, container: &gtk4::Box, overview_box: &gtk4::Box) {
        while let Some(c) = container.first_child() {
            container.remove(&c);
        }
        let tok = self.session.borrow().clone();
        let Ok(prog) = self.admin_api.get_processing_progress(tok.as_ref()) else {
            self.mount_auth_gate();
            return;
        };
        let jobs = self.admin_api.list_jobs(tok.as_ref()).unwrap_or_default();

        let mock_notice = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(3)
            .build();
        mock_notice.add_css_class("surface-card");
        let m_lbl = gtk4::Label::new(Some(
            "Local Mock Pipeline Diagnostics — This tab simulates local processing state only. Live ingestion with OpenCLIP AI ON/OFF runs in Wallpapers -> Import from Source.",
        ));
        m_lbl.set_xalign(0.0);
        m_lbl.set_wrap(true);
        m_lbl.add_css_class("caption");
        m_lbl.set_opacity(0.82);
        mock_notice.append(&m_lbl);
        container.append(&mock_notice);

        let ctrl_card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .build();
        ctrl_card.add_css_class("surface-card");

        let btn_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let stage_lbl = gtk4::Label::new(Some(&format!("Stage: {}", prog.stage.label())));
        stage_lbl.set_xalign(0.0);
        stage_lbl.set_hexpand(true);
        stage_lbl.add_css_class("title-4");

        let start_btn = gtk4::Button::with_label("Start Processing");
        start_btn.add_css_class("pill-accent");
        let pause_btn = gtk4::Button::with_label("Pause / Stop");
        pause_btn.add_css_class("pill-btn");
        let retry_btn = gtk4::Button::with_label("Retry Failed Jobs");
        retry_btn.add_css_class("pill-btn");

        btn_row.append(&stage_lbl);
        btn_row.append(&start_btn);
        btn_row.append(&pause_btn);
        btn_row.append(&retry_btn);

        let bar = gtk4::ProgressBar::new();
        let frac = if prog.total == 0 {
            0.0
        } else {
            (prog.classified + prog.uploaded) as f64 / (prog.total * 2) as f64
        };
        bar.set_fraction(frac.clamp(0.0, 1.0));

        let counters = gtk4::Label::new(Some(&format!(
            "Discovered: {} · Classified: {} · Uploaded (R2 Mock): {} · Failed Jobs: {}",
            prog.discovered, prog.classified, prog.uploaded, prog.failed
        )));
        counters.set_xalign(0.0);
        counters.add_css_class("caption");

        ctrl_card.append(&btn_row);
        ctrl_card.append(&bar);
        ctrl_card.append(&counters);
        container.append(&ctrl_card);

        // Wire Start, Pause, Retry
        let c_start = self.clone();
        let cont1 = container.clone();
        let ov1 = overview_box.clone();
        start_btn.connect_clicked(move |_| {
            let tok = c_start.session.borrow().clone();
            if c_start.admin_api.start_processing(tok.as_ref()).is_ok() {
                c_start.populate_processing(&cont1, &ov1);
                let c_tick = c_start.clone();
                let cont_tick = cont1.clone();
                let ov_tick = ov1.clone();
                glib::timeout_add_local(std::time::Duration::from_millis(650), move || {
                    let t = c_tick.session.borrow().clone();
                    match c_tick.admin_api.step_processing(t.as_ref()) {
                        Ok(p) => {
                            c_tick.populate_processing(&cont_tick, &ov_tick);
                            c_tick.populate_overview(&ov_tick);
                            if p.active && !p.paused {
                                glib::ControlFlow::Continue
                            } else {
                                glib::ControlFlow::Break
                            }
                        }
                        Err(_) => glib::ControlFlow::Break,
                    }
                });
            }
        });

        let c_pause = self.clone();
        let cont2 = container.clone();
        let ov2 = overview_box.clone();
        pause_btn.connect_clicked(move |_| {
            let tok = c_pause.session.borrow().clone();
            let _ = c_pause.admin_api.pause_processing(tok.as_ref());
            c_pause.populate_processing(&cont2, &ov2);
        });

        let c_retry = self.clone();
        let cont3 = container.clone();
        let ov3 = overview_box.clone();
        retry_btn.connect_clicked(move |_| {
            let tok = c_retry.session.borrow().clone();
            let _ = c_retry.admin_api.retry_failed_jobs(tok.as_ref());
            c_retry.populate_processing(&cont3, &ov3);
            c_retry.populate_overview(&ov3);
        });

        for job in jobs {
            let row = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(10)
                .build();
            row.add_css_class("surface-card");
            let lbl = gtk4::Label::new(Some(&format!(
                "{} — {} {}",
                job.wallpaper_title,
                job.stage,
                job.error_message
                    .as_deref()
                    .map(|e| format!("({e})"))
                    .unwrap_or_default()
            )));
            lbl.set_xalign(0.0);
            lbl.set_hexpand(true);
            lbl.set_wrap(true);
            let badge = gtk4::Label::new(Some(&job.status));
            badge.add_css_class(if job.status == "Failed" {
                "badge-chip-demo"
            } else {
                "badge-chip-live"
            });
            row.append(&lbl);
            row.append(&badge);
            container.append(&row);
        }
    }

    fn populate_wallpapers(&self, container: &gtk4::Box, overview_box: &gtk4::Box) {
        while let Some(c) = container.first_child() {
            container.remove(&c);
        }
        let tok = self.session.borrow().clone();
        if self.admin_api.list_managed_wallpapers(tok.as_ref()).is_err() {
            self.mount_auth_gate();
            return;
        }

        // 1. Direct-to-ImageKit + D1 Upload Panel (includes Desktop Keyring credentials)
        let upload_section = self.build_cloud_upload_panel();
        container.append(&upload_section);

        // 2. Live Online Source Discovery & Import Panel (reuses ingestion engine + keyring)
        let source_import_section = self.build_source_import_panel(overview_box);
        container.append(&source_import_section);

        // 3. Existing Managed Catalog Section (isolated container so edits never wipe active upload queue)
        let catalog_hdr = gtk4::Label::new(Some("Local & Managed Wallpapers"));
        catalog_hdr.set_xalign(0.0);
        catalog_hdr.add_css_class("title-4");
        catalog_hdr.set_margin_top(6);
        container.append(&catalog_hdr);

        let managed_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        container.append(&managed_box);
        self.populate_managed_wallpaper_rows(&managed_box, overview_box);
    }

    fn populate_managed_wallpaper_rows(&self, managed_box: &gtk4::Box, overview_box: &gtk4::Box) {
        while let Some(c) = managed_box.first_child() {
            managed_box.remove(&c);
        }
        let tok = self.session.borrow().clone();
        let Ok(walls) = self.admin_api.list_managed_wallpapers(tok.as_ref()) else {
            self.mount_auth_gate();
            return;
        };

        for w in walls {
            let row = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(12)
                .build();
            row.add_css_class("surface-card");

            let preview_pic = gtk4::Picture::new();
            preview_pic.set_size_request(72, 44);
            preview_pic.set_content_fit(gtk4::ContentFit::Cover);
            preview_pic.set_cursor_from_name(Some("pointer"));
            preview_pic.set_tooltip_text(Some("Click to preview static wallpaper"));
            let thumb_src = w.thumbnail_source().to_string();
            if thumb_src.starts_with("https://") || thumb_src.starts_with("http://") {
                let cache_file = self.paths.thumb_cache_dir.join(format!(
                    "admin_{}.jpg",
                    crate::utils::crypto::sha256_hex(thumb_src.as_bytes())
                ));
                if cache_file.is_file() {
                    preview_pic.set_file(Some(&gio::File::for_path(&cache_file)));
                } else {
                    let pic_w = preview_pic.downgrade();
                    let (tx, rx) = async_channel::bounded::<Option<PathBuf>>(1);
                    std::thread::spawn(move || {
                        let ok = (|| -> Option<PathBuf> {
                            let mut resp = crate::utils::http::shared_http_agent()
                                .get(&thumb_src)
                                .config()
                                .timeout_global(Some(std::time::Duration::from_secs(15)))
                                .build()
                                .call()
                                .ok()?;
                            if !(200..300).contains(&resp.status().as_u16()) {
                                return None;
                            }
                            let mut bytes = Vec::new();
                            std::io::Read::read_to_end(
                                &mut std::io::Read::take(resp.body_mut().as_reader(), 6 * 1024 * 1024),
                                &mut bytes,
                            )
                            .ok()?;
                            let img = image::load_from_memory(&bytes).ok()?;
                            let rgb = img.thumbnail(256, 256).to_rgb8();
                            let mut out = Vec::new();
                            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
                                .encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
                                .ok()?;
                            let tmp = cache_file.with_extension("part.jpg");
                            std::fs::write(&tmp, &out).ok()?;
                            std::fs::rename(&tmp, &cache_file).ok()?;
                            Some(cache_file)
                        })();
                        let _ = tx.send_blocking(ok);
                    });
                    glib::spawn_future_local(async move {
                        if let Ok(Some(p)) = rx.recv().await {
                            if let Some(pic) = pic_w.upgrade() {
                                pic.set_file(Some(&gio::File::for_path(&p)));
                            }
                        }
                    });
                }
            } else {
                let thumb_path = self.paths.wallpaper_file(&thumb_src);
                if thumb_path.is_file() {
                    preview_pic.set_file(Some(&gio::File::for_path(&thumb_path)));
                }
            }
            row.append(&preview_pic);

            let col = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .spacing(3)
                .hexpand(true)
                .build();

            let title = gtk4::Label::new(Some(&format!(
                "{} · {} ({})",
                w.title,
                w.category,
                w.dimensions_label()
            )));
            title.set_xalign(0.0);
            title.add_css_class("title-4");

            let sub = gtk4::Label::new(Some(&format!(
                "Tags: {} · Source: {} ({}) · {}",
                w.tags.join(", "),
                w.source_name,
                w.source_url,
                w.license
            )));
            sub.set_xalign(0.0);
            sub.set_wrap(true);
            sub.add_css_class("caption");
            sub.set_opacity(0.75);

            col.append(&title);
            col.append(&sub);

            let pub_lbl = gtk4::Label::new(Some(if w.published { "Published" } else { "Unpublished" }));
            pub_lbl.add_css_class(if w.published {
                "badge-chip-live"
            } else {
                "badge-chip-demo"
            });
            pub_lbl.set_valign(gtk4::Align::Center);

            let sw = gtk4::Switch::builder()
                .active(w.published)
                .valign(gtk4::Align::Center)
                .build();
            let c_pub = self.clone();
            let wid = w.id.clone();
            let ov_c = overview_box.clone();
            let pub_lbl_c = pub_lbl.clone();
            sw.connect_active_notify(move |s| {
                let tok = c_pub.session.borrow().clone();
                let active = s.is_active();
                if c_pub
                    .admin_api
                    .set_wallpaper_published(tok.as_ref(), &wid, active)
                    .is_ok()
                {
                    pub_lbl_c.set_text(if active { "Published" } else { "Unpublished" });
                    (c_pub.on_catalog_mutated)();
                    c_pub.populate_overview(&ov_c);
                }
            });

            let del_btn = gtk4::Button::from_icon_name("wallex-trash-symbolic");
            del_btn.add_css_class("icon-pill-btn");
            del_btn.set_tooltip_text(Some("Remove wallpaper from catalog"));
            let c_del = self.clone();
            let wid2 = w.id.clone();
            let box_c = managed_box.clone();
            let ov_c2 = overview_box.clone();
            del_btn.connect_clicked(move |_| {
                let tok = c_del.session.borrow().clone();
                if c_del.admin_api.remove_wallpaper(tok.as_ref(), &wid2).is_ok() {
                    (c_del.on_catalog_mutated)();
                    c_del.populate_managed_wallpaper_rows(&box_c, &ov_c2);
                    c_del.populate_overview(&ov_c2);
                }
            });

            row.append(&col);
            let preview_btn = gtk4::Button::with_label("Preview");
            preview_btn.add_css_class("pill-btn");
            preview_btn.set_tooltip_text(Some("Preview static wallpaper"));
            {
                let pc = self.preview_ctrl.clone();
                let title_p = w.title.clone();
                let full_src = if w.filename.starts_with("https://") || w.filename.starts_with("http://") {
                    w.filename.clone()
                } else {
                    self.paths.wallpaper_file(&w.filename).to_string_lossy().to_string()
                };
                let cache_p = self.paths.thumb_cache_dir.clone();
                let w_dim = w.width;
                let h_dim = w.height;
                let win_parent = self.window.clone();
                let open_static = Rc::new(move || {
                    pc.open_static_preview(
                        Some(win_parent.upcast_ref()),
                        &format!("Admin Preview — {title_p}"),
                        &full_src,
                        &cache_p,
                        w_dim,
                        h_dim,
                    );
                });
                let open_click = open_static.clone();
                preview_btn.connect_clicked(move |_| open_static());
                let click = gtk4::GestureClick::new();
                click.connect_released(move |_, _, _, _| open_click());
                preview_pic.add_controller(click);
            }
            row.append(&preview_btn);
            row.append(&pub_lbl);
            row.append(&sw);
            row.append(&del_btn);
            managed_box.append(&row);
        }
    }

    fn build_cloud_upload_panel(&self) -> gtk4::Box {
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .build();

        let keyring = DesktopKeyring;
        let has_token = matches!(keyring.load_admin_token(), Ok(Some(_)));
        let stored_url = keyring
            .load_api_url()
            .ok()
            .flatten()
            .or_else(|| {
                std::env::var("WALLEX_API_URL")
                    .ok()
                    .map(|s| s.trim().trim_end_matches('/').to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| DEFAULT_WALLEX_API_URL.to_string());

        // --- Desktop Keyring Credential Card ---
        let cred_card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .build();
        cred_card.add_css_class("surface-card");

        let cred_hdr = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let cred_title = gtk4::Label::new(Some("Cloud Upload Credentials (Desktop Keyring)"));
        cred_title.set_xalign(0.0);
        cred_title.set_hexpand(true);
        cred_title.add_css_class("title-4");

        let cred_badge = gtk4::Label::new(Some(if has_token {
            "Keyring: Token Saved"
        } else {
            "Keyring: Token Needed"
        }));
        cred_badge.add_css_class(if has_token {
            "badge-chip-live"
        } else {
            "badge-chip-demo"
        });
        cred_hdr.append(&cred_title);
        cred_hdr.append(&cred_badge);

        let cred_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let url_entry = gtk4::Entry::builder()
            .text(&stored_url)
            .placeholder_text("Cloudflare Worker URL (https://...)")
            .hexpand(true)
            .build();
        let token_entry = gtk4::PasswordEntry::builder()
            .placeholder_text(if has_token {
                "Admin token saved in keyring (enter to replace)"
            } else {
                "Enter WALLEX_ADMIN_TOKEN (stored only in desktop keyring)"
            })
            .show_peek_icon(true)
            .hexpand(true)
            .build();
        let save_cred_btn = gtk4::Button::with_label("Save to Keyring");
        save_cred_btn.add_css_class("pill-btn");
        let clear_cred_btn = gtk4::Button::with_label("Clear Token");
        clear_cred_btn.add_css_class("pill-btn");
        clear_cred_btn.set_sensitive(has_token);

        cred_row.append(&url_entry);
        cred_row.append(&token_entry);
        cred_row.append(&save_cred_btn);
        cred_row.append(&clear_cred_btn);

        let cred_msg = gtk4::Label::new(Some(
            "Tokens stay in your GNOME/Freedesktop Keyring and are never embedded in the app or written to SQLite.",
        ));
        cred_msg.set_xalign(0.0);
        cred_msg.set_wrap(true);
        cred_msg.add_css_class("caption");
        cred_msg.set_opacity(0.75);

        cred_card.append(&cred_hdr);
        cred_card.append(&cred_row);
        cred_card.append(&cred_msg);
        root.append(&cred_card);

        // --- Main Upload Card ---
        let card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .build();
        card.add_css_class("surface-card");

        let top_hdr = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let up_title = gtk4::Label::new(Some("Upload Wallpapers (Direct ImageKit + D1)"));
        up_title.set_xalign(0.0);
        up_title.set_hexpand(true);
        up_title.add_css_class("title-4");
        let queue_summary_lbl = gtk4::Label::new(Some("No files selected"));
        queue_summary_lbl.add_css_class("badge-chip");
        top_hdr.append(&up_title);
        top_hdr.append(&queue_summary_lbl);
        card.append(&top_hdr);

        // File Picker Row
        let picker_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let select_files_btn = gtk4::Button::with_label("Select Images...");
        select_files_btn.add_css_class("pill-accent");
        let select_folder_btn = gtk4::Button::with_label("Import Folder...");
        select_folder_btn.add_css_class("pill-btn");
        let clear_btn = gtk4::Button::with_label("Clear Queue");
        clear_btn.add_css_class("pill-btn");
        clear_btn.set_sensitive(false);

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let upload_btn = gtk4::Button::with_label("Upload Queue");
        upload_btn.add_css_class("pill-accent");
        upload_btn.set_sensitive(false);
        let cancel_btn = gtk4::Button::with_label("Cancel");
        cancel_btn.add_css_class("pill-btn");
        cancel_btn.set_visible(false);
        let retry_failed_btn = gtk4::Button::with_label("Retry Failed");
        retry_failed_btn.add_css_class("pill-btn");
        retry_failed_btn.set_sensitive(false);
        let refresh_btn = gtk4::Button::with_label("Refresh App Catalog");
        refresh_btn.add_css_class("pill-btn");

        picker_row.append(&select_files_btn);
        picker_row.append(&select_folder_btn);
        picker_row.append(&clear_btn);
        picker_row.append(&spacer);
        picker_row.append(&retry_failed_btn);
        picker_row.append(&cancel_btn);
        picker_row.append(&upload_btn);
        picker_row.append(&refresh_btn);
        card.append(&picker_row);

        // Metadata Fields Grid
        let meta_row1 = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let title_entry = gtk4::Entry::builder()
            .placeholder_text("Title (optional for multi-file; blank uses filename)")
            .hexpand(true)
            .build();

        let cat_labels_owned: Vec<String> = self
            .dynamic_categories
            .borrow()
            .iter()
            .map(|(_, label)| label.clone())
            .collect();
        let cat_labels: Vec<&str> = cat_labels_owned.iter().map(String::as_str).collect();
        let category_dd = gtk4::DropDown::from_strings(&cat_labels);
        category_dd.set_tooltip_text(Some("Category"));
        category_dd.set_selected(0);
        *self.upload_category_dd.borrow_mut() = Some(category_dd.clone());

        let collection_dd = gtk4::DropDown::from_strings(&["Community", "Curated"]);
        collection_dd.set_tooltip_text(Some("Target Collection"));
        collection_dd.set_selected(0);

        meta_row1.append(&title_entry);
        meta_row1.append(&gtk4::Label::new(Some("Category:")));
        meta_row1.append(&category_dd);
        meta_row1.append(&gtk4::Label::new(Some("Collection:")));
        meta_row1.append(&collection_dd);
        card.append(&meta_row1);

        let tags_entry = gtk4::Entry::builder()
            .placeholder_text("Tags (comma-separated, e.g. sunset, 4k, minimal)")
            .hexpand(true)
            .build();
        card.append(&tags_entry);

        // Overall Progress
        let overall_bar = gtk4::ProgressBar::builder().show_text(true).build();
        let overall_lbl = gtk4::Label::new(Some(
            "Select image files or a folder. Up to 3 originals upload directly in parallel with full quality preserved.",
        ));
        overall_lbl.set_xalign(0.0);
        overall_lbl.set_wrap(true);
        overall_lbl.add_css_class("caption");
        card.append(&overall_bar);
        card.append(&overall_lbl);

        // Per-file Queue Container
        let queue_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .build();
        card.append(&queue_box);

        root.append(&card);

        let state = Rc::new(RefCell::new(UploadPanelState {
            next_id: 1,
            uploading: false,
            cancel_flag: None,
            items: Vec::new(),
            queue_box,
            overall_bar,
            overall_lbl,
            queue_summary_lbl,
            title_entry,
            category_dd,
            categories: self.dynamic_categories.clone(),
            collection_dd,
            tags_entry,
            upload_btn: upload_btn.clone(),
            cancel_btn: cancel_btn.clone(),
            retry_failed_btn: retry_failed_btn.clone(),
            clear_btn: clear_btn.clone(),
            select_files_btn: select_files_btn.clone(),
            select_folder_btn: select_folder_btn.clone(),
            preview_ctrl: self.preview_ctrl.clone(),
            cache_dir: self.paths.thumb_cache_dir.clone(),
        }));

        // Wire Keyring Save / Clear
        {
            let url_e = url_entry.clone();
            let tok_e = token_entry.clone();
            let badge = cred_badge.clone();
            let msg = cred_msg.clone();
            let clr_b = clear_cred_btn.clone();
            save_cred_btn.connect_clicked(move |_| {
                let kr = DesktopKeyring;
                let url_val = url_e.text().to_string();
                let tok_val = tok_e.text().to_string();
                let mut notes = Vec::new();
                if let Err(e) = kr.store_api_url(&url_val) {
                    msg.set_text(&e);
                    return;
                }
                notes.push("Worker URL saved");

                if !tok_val.trim().is_empty() {
                    let sec = SecretString::new(tok_val.trim());
                    match kr.store_admin_token(&sec) {
                        Ok(()) => {
                            tok_e.set_text("");
                            tok_e.set_placeholder_text(Some("Admin token saved in keyring (enter to replace)"));
                            badge.set_text("Keyring: Token Saved");
                            badge.remove_css_class("badge-chip-demo");
                            badge.add_css_class("badge-chip-live");
                            clr_b.set_sensitive(true);
                            notes.push("Admin token saved securely to keyring");
                        }
                        Err(e) => {
                            msg.set_text(&e);
                            return;
                        }
                    }
                }
                msg.set_text(&notes.join(" · "));
            });
        }
        {
            let tok_e = token_entry.clone();
            let badge = cred_badge.clone();
            let msg = cred_msg.clone();
            clear_cred_btn.connect_clicked(move |btn| {
                let kr = DesktopKeyring;
                match kr.clear_admin_token() {
                    Ok(()) => {
                        tok_e.set_text("");
                        tok_e.set_placeholder_text(Some(
                            "Enter WALLEX_ADMIN_TOKEN (stored only in desktop keyring)",
                        ));
                        badge.set_text("Keyring: Token Needed");
                        badge.remove_css_class("badge-chip-live");
                        badge.add_css_class("badge-chip-demo");
                        btn.set_sensitive(false);
                        msg.set_text("Cleared admin token from desktop keyring.");
                    }
                    Err(e) => msg.set_text(&e),
                }
            });
        }

        // Refresh app catalog button
        {
            let on_cloud = self.on_cloud_uploaded.clone();
            let st_ref = state.clone();
            refresh_btn.connect_clicked(move |_| {
                st_ref
                    .borrow()
                    .overall_lbl
                    .set_text("Refreshing app catalog from Cloudflare Worker...");
                on_cloud();
            });
        }

        // Helper closure to enqueue selected paths on a background validation thread
        let on_cloud_cb = self.on_cloud_uploaded.clone();
        let cred_msg_up = cred_msg.clone();
        let url_entry_up = url_entry.clone();

        let launch_batch: Rc<dyn Fn(Vec<UploadJobSpec>)> = {
            let st = state.clone();
            let on_cloud = on_cloud_cb.clone();
            let url_e = url_entry_up.clone();
            let c_msg = cred_msg_up.clone();
            Rc::new(move |jobs: Vec<UploadJobSpec>| {
                if jobs.is_empty() {
                    return;
                }
                let kr = DesktopKeyring;
                let token = match kr.load_admin_token() {
                    Ok(Some(t)) if !t.is_empty() => t,
                    Ok(_) => {
                        c_msg.set_text("No WALLEX_ADMIN_TOKEN in desktop keyring. Enter and click Save to Keyring first.");
                        st.borrow()
                            .overall_lbl
                            .set_text("Upload blocked: save WALLEX_ADMIN_TOKEN in the Desktop Keyring card above.");
                        return;
                    }
                    Err(e) => {
                        c_msg.set_text(&e);
                        st.borrow().overall_lbl.set_text(&e);
                        return;
                    }
                };
                let api_url = url_e.text().trim().trim_end_matches('/').to_string();
                if !api_url.starts_with("https://") && !api_url.starts_with("http://") {
                    st.borrow()
                        .overall_lbl
                        .set_text("Worker URL must start with https:// or http://");
                    return;
                }

                let total_jobs = jobs.len();
                let total_batch_bytes: u64 = jobs.iter().map(|j| j.image.size_bytes).sum();
                let target_ids: HashSet<String> = jobs.iter().map(|j| j.id.clone()).collect();
                let cancel_flag = Arc::new(AtomicBool::new(false));
                {
                    let mut guard = st.borrow_mut();
                    guard.uploading = true;
                    guard.cancel_flag = Some(cancel_flag.clone());
                    for item in guard.items.iter_mut() {
                        if target_ids.contains(&item.id) {
                            item.stage = UploadStage::Queued;
                            item.fraction = 0.0;
                            item.progress_bar.set_fraction(0.0);
                            item.status_badge.set_text("Queued");
                            item.status_badge.remove_css_class("badge-chip-demo");
                            item.status_badge.remove_css_class("badge-chip-live");
                            item.detail_lbl.set_text("Waiting for worker slot...");
                            item.retry_btn.set_visible(false);
                            item.remove_btn.set_sensitive(false);
                        }
                    }
                    sync_upload_buttons(&guard);
                    guard.overall_bar.set_fraction(0.02);
                    guard.overall_bar.set_text(Some("Starting upload batch..."));
                    guard.overall_lbl.set_text(&format!(
                        "Uploading {total_jobs} file{} ({}) directly to ImageKit (max 3 concurrent)...",
                        if total_jobs == 1 { "" } else { "s" },
                        format_bytes(total_batch_bytes)
                    ));
                }

                let rx = start_upload_batch_cancellable(
                    api_url,
                    token,
                    jobs,
                    Some(cancel_flag.clone()),
                );
                let st_ev = st.clone();
                let on_cloud_done = on_cloud.clone();
                let done_count = Rc::new(Cell::new(0usize));
                let total_f = total_jobs as f64;
                let progress_map: Rc<RefCell<HashMap<String, (f64, u64, f64)>>> =
                    Rc::new(RefCell::new(HashMap::new()));

                glib::spawn_future_local(async move {
                    while let Ok(ev) = rx.recv().await {
                        match ev {
                            UploadEvent::Progress {
                                job_id,
                                stage,
                                fraction,
                                bytes_sent,
                                bytes_total,
                                speed_bps,
                                eta_secs,
                            } => {
                                progress_map
                                    .borrow_mut()
                                    .insert(job_id.clone(), (fraction, bytes_sent, speed_bps));
                                let (sum_frac, total_sent, total_speed) = {
                                    let m = progress_map.borrow();
                                    let sf: f64 = m.values().map(|v| v.0).sum();
                                    let ts: u64 = m.values().map(|v| v.1).sum();
                                    let spd: f64 = m.values().map(|v| v.2).sum();
                                    (sf, ts, spd)
                                };
                                let overall_frac = (sum_frac / total_f).clamp(0.0, 0.99);
                                let overall_pct = (overall_frac * 100.0).round() as u32;
                                let remaining_bytes = total_batch_bytes.saturating_sub(total_sent);
                                let batch_eta = if total_speed > 1024.0 {
                                    Some((remaining_bytes as f64 / total_speed).ceil() as u64)
                                } else {
                                    None
                                };

                                let guard = st_ev.borrow();
                                guard.overall_bar.set_fraction(overall_frac);
                                guard.overall_bar.set_text(Some(&format!(
                                    "{} / {} ({overall_pct}%) · {} · ETA {}",
                                    format_bytes(total_sent.min(total_batch_bytes)),
                                    format_bytes(total_batch_bytes),
                                    format_speed_mbps(total_speed),
                                    format_eta_secs(batch_eta)
                                )));
                                if let Some(item) = guard.items.iter().find(|i| i.id == job_id) {
                                    item.progress_bar.set_fraction(fraction.clamp(0.0, 1.0));
                                    let pct = (fraction * 100.0).round() as u32;
                                    match stage {
                                        UploadStage::Authenticating => {
                                            item.status_badge.set_text("Auth...");
                                            item.detail_lbl.set_text("Checking duplicate & requesting ImageKit auth from Worker");
                                        }
                                        UploadStage::UploadingImageKit => {
                                            let spd_str = format_speed_mbps(speed_bps);
                                            let eta_str = format_eta_secs(eta_secs);
                                            item.status_badge.set_text(&format!("{pct}% · {spd_str}"));
                                            item.detail_lbl.set_text(&format!(
                                                "Uploading · {} / {} ({pct}%) · {spd_str} · ETA {eta_str}",
                                                format_bytes(bytes_sent),
                                                format_bytes(bytes_total)
                                            ));
                                        }
                                        UploadStage::FinalizingD1 => {
                                            item.status_badge.set_text("Finalizing D1...");
                                            item.detail_lbl.set_text("Validating upload & committing metadata to D1");
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            UploadEvent::CheckpointUpdated { job_id, checkpoint } => {
                                let mut guard = st_ev.borrow_mut();
                                if let Some(item) = guard.items.iter_mut().find(|i| i.id == job_id) {
                                    item.checkpoint = checkpoint;
                                }
                            }
                            UploadEvent::JobFinished { job_id, result } => {
                                done_count.set(done_count.get() + 1);
                                {
                                    let mut m = progress_map.borrow_mut();
                                    let prev_bytes = m.get(&job_id).map(|v| v.1).unwrap_or(0);
                                    m.insert(job_id.clone(), (1.0, prev_bytes, 0.0));
                                }
                                let mut guard = st_ev.borrow_mut();
                                if let Some(item) = guard.items.iter_mut().find(|i| i.id == job_id) {
                                    item.progress_bar.set_fraction(1.0);
                                    match result {
                                        Ok(ok) => {
                                            if let Some(entry) = progress_map.borrow_mut().get_mut(&job_id) {
                                                entry.1 = ok.bytes;
                                            }
                                            item.stage = if ok.duplicate {
                                                UploadStage::Duplicate
                                            } else {
                                                UploadStage::Succeeded
                                            };
                                            item.fraction = 1.0;
                                            item.status_badge.remove_css_class("badge-chip-demo");
                                            item.status_badge.add_css_class("badge-chip-live");
                                            let mbps = if ok.imagekit_ms > 0 {
                                                (ok.bytes as f64 / (1024.0 * 1024.0))
                                                    / (ok.imagekit_ms as f64 / 1000.0)
                                            } else {
                                                0.0
                                            };
                                            if ok.duplicate {
                                                item.status_badge.set_text("Duplicate");
                                                item.detail_lbl.set_text(&format!(
                                                    "Already in D1 catalog ({}) · {:.2}s (skipped upload)",
                                                    ok.wallpaper_id,
                                                    ok.total_ms as f64 / 1000.0
                                                ));
                                            } else {
                                                item.status_badge.set_text("Uploaded");
                                                item.detail_lbl.set_text(&format!(
                                                    "Done in {:.2}s (thumb {}ms · auth {}ms · ImageKit {}ms ({:.2} MB/s) · thumbUp {}ms · D1 {}ms)",
                                                    ok.total_ms as f64 / 1000.0,
                                                    ok.thumb_gen_ms,
                                                    ok.auth_ms,
                                                    ok.imagekit_ms,
                                                    mbps,
                                                    ok.thumb_upload_ms,
                                                    ok.finalize_ms
                                                ));
                                            }
                                            item.retry_btn.set_visible(false);
                                        }
                                        Err(err) => {
                                            item.stage = UploadStage::Failed;
                                            item.fraction = 0.0;
                                            item.progress_bar.set_fraction(0.0);
                                            item.status_badge.remove_css_class("badge-chip-live");
                                            item.status_badge.add_css_class("badge-chip-demo");
                                            let cancelled = err.message.to_ascii_lowercase().contains("cancel");
                                            item.status_badge.set_text(if cancelled { "Cancelled" } else { "Failed" });
                                            item.detail_lbl.set_text(&format!(
                                                "{} ({:.2}s){}",
                                                err.message,
                                                err.elapsed_ms as f64 / 1000.0,
                                                if item.checkpoint.uploaded_file_id.is_some() {
                                                    " · Image saved for Retry"
                                                } else {
                                                    ""
                                                }
                                            ));
                                            item.retry_btn.set_visible(true);
                                        }
                                    }
                                }
                                let sum_frac: f64 = progress_map.borrow().values().map(|v| v.0).sum();
                                guard.overall_bar.set_fraction((sum_frac / total_f).clamp(0.0, 1.0));
                                guard.overall_lbl.set_text(&format!(
                                    "Processed {}/{} files...",
                                    done_count.get(),
                                    total_jobs
                                ));
                            }
                            UploadEvent::BatchCompleted {
                                succeeded,
                                duplicates,
                                failed,
                                wall_ms,
                            } => {
                                let mut guard = st_ev.borrow_mut();
                                let was_cancelled = guard
                                    .cancel_flag
                                    .as_ref()
                                    .map(|c| c.load(Ordering::Relaxed))
                                    .unwrap_or(false);
                                guard.uploading = false;
                                guard.cancel_flag = None;
                                guard.overall_bar.set_fraction(if was_cancelled { 0.0 } else { 1.0 });
                                guard.overall_bar.set_text(Some(&if was_cancelled {
                                    "Upload cancelled — retryable items preserved".to_string()
                                } else {
                                    format!("Completed in {:.2}s", wall_ms as f64 / 1000.0)
                                }));
                                guard.overall_lbl.set_text(&if was_cancelled {
                                    format!(
                                        "Batch cancelled after {:.2}s: {succeeded} uploaded, {duplicates} duplicate, {failed} paused/failed",
                                        wall_ms as f64 / 1000.0
                                    )
                                } else {
                                    format!(
                                        "Batch finished in {:.2}s: {succeeded} uploaded, {duplicates} duplicate, {failed} failed",
                                        wall_ms as f64 / 1000.0
                                    )
                                });
                                for item in guard.items.iter() {
                                    item.remove_btn.set_sensitive(true);
                                }
                                sync_upload_buttons(&guard);
                                drop(guard);
                                if succeeded > 0 || duplicates > 0 {
                                    on_cloud_done();
                                }
                            }
                        }
                    }
                });
            })
        };

        let enqueue_paths: Rc<dyn Fn(Vec<PathBuf>)> = {
            let st = state.clone();
            let launch = launch_batch.clone();
            Rc::new(move |paths: Vec<PathBuf>| {
                if paths.is_empty() {
                    return;
                }
                {
                    let guard = st.borrow();
                    if guard.uploading {
                        guard
                            .overall_lbl
                            .set_text("Wait for the current upload batch to finish before adding more files.");
                        return;
                    }
                    guard
                        .overall_lbl
                        .set_text(&format!("Validating {} selected file(s)...", paths.len()));
                }

                let (tx, rx) = async_channel::bounded::<(Vec<ValidatedLocalImage>, Vec<String>)>(1);
                std::thread::Builder::new()
                    .name("wallex-upload-inspect".into())
                    .spawn(move || {
                        let workers = paths.len().min(4).max(1);
                        let queue = std::sync::Mutex::new(std::collections::VecDeque::from(paths));
                        let valid_m = std::sync::Mutex::new(Vec::new());
                        let err_m = std::sync::Mutex::new(Vec::new());
                        std::thread::scope(|s| {
                            for _ in 0..workers {
                                s.spawn(|| loop {
                                    let next = queue.lock().ok().and_then(|mut g| g.pop_front());
                                    let Some(p) = next else { break };
                                    match inspect_local_image(&p) {
                                        Ok(v) => {
                                            if let Ok(mut g) = valid_m.lock() {
                                                g.push(v);
                                            }
                                        }
                                        Err(e) => {
                                            if let Ok(mut g) = err_m.lock() {
                                                g.push(e);
                                            }
                                        }
                                    }
                                });
                            }
                        });
                        let mut valid = valid_m.into_inner().unwrap_or_default();
                        valid.sort_by(|a, b| a.path.cmp(&b.path));
                        let errors = err_m.into_inner().unwrap_or_default();
                        let _ = tx.send_blocking((valid, errors));
                    })
                    .ok();

                let st_ui = st.clone();
                let launch_retry = launch.clone();
                glib::spawn_future_local(async move {
                    let Ok((valid, errors)) = rx.recv().await else {
                        return;
                    };
                    let mut guard = st_ui.borrow_mut();
                    let existing_paths: HashSet<PathBuf> =
                        guard.items.iter().map(|i| i.image.path.clone()).collect();
                    let cat_slug = {
                        let cats = guard.categories.borrow();
                        selected_category_slug(&guard.category_dd, &cats)
                    };
                    let coll = selected_collection(&guard.collection_dd);
                    let tags = parse_tags_input(&guard.tags_entry.text());

                    let mut added = 0usize;
                    for img in valid {
                        if existing_paths.contains(&img.path) {
                            continue;
                        }
                        let item_id = format!("upl-{}", guard.next_id);
                        guard.next_id += 1;
                        let item = build_queue_row(
                            item_id,
                            img,
                            cat_slug.clone(),
                            tags.clone(),
                            coll,
                            st_ui.clone(),
                            launch_retry.clone(),
                        );
                        guard.queue_box.append(&item.row);
                        guard.items.push(item);
                        added += 1;
                    }

                    sync_upload_buttons(&guard);
                    if !errors.is_empty() {
                        guard.overall_lbl.set_text(&format!(
                            "Added {added} image(s). Skipped {} invalid file(s): {}",
                            errors.len(),
                            errors[0]
                        ));
                    } else if added > 0 {
                        guard.overall_lbl.set_text(&format!(
                            "Queued {added} original image(s) ready to upload."
                        ));
                    } else {
                        guard
                            .overall_lbl
                            .set_text("Selected file(s) already in queue.");
                    }
                });
            })
        };

        // Select Images dialog
        {
            let enq = enqueue_paths.clone();
            select_files_btn.connect_clicked(move |btn| {
                let filter = gtk4::FileFilter::new();
                filter.set_name(Some("Supported Images (PNG, JPG, WebP, BMP, GIF, TIFF, AVIF)"));
                for pat in [
                    "*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP",
                    "*.bmp", "*.BMP", "*.gif", "*.GIF", "*.tif", "*.TIF", "*.tiff", "*.TIFF",
                    "*.avif", "*.AVIF",
                ] {
                    filter.add_pattern(pat);
                }
                let filters = gio::ListStore::new::<gtk4::FileFilter>();
                filters.append(&filter);
                let dlg = gtk4::FileDialog::builder()
                    .title("Select Wallpapers to Upload")
                    .modal(true)
                    .filters(&filters)
                    .default_filter(&filter)
                    .build();
                let win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
                let enq_c = enq.clone();
                dlg.open_multiple(win.as_ref(), gio::Cancellable::NONE, move |res| {
                    if let Ok(list) = res {
                        let mut paths = Vec::new();
                        for idx in 0..list.n_items() {
                            if let Some(obj) = list.item(idx) {
                                if let Ok(file) = obj.downcast::<gio::File>() {
                                    if let Some(p) = file.path() {
                                        paths.push(p);
                                    }
                                }
                            }
                        }
                        enq_c(paths);
                    }
                });
            });
        }

        // Import Folder dialog
        {
            let enq = enqueue_paths.clone();
            let st_f = state.clone();
            select_folder_btn.connect_clicked(move |btn| {
                let dlg = gtk4::FileDialog::builder()
                    .title("Import Wallpaper Folder to Upload Queue")
                    .modal(true)
                    .build();
                let win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
                let enq_c = enq.clone();
                let st_inner = st_f.clone();
                dlg.select_folder(win.as_ref(), gio::Cancellable::NONE, move |res| {
                    if let Ok(folder) = res {
                        if let Some(dir_path) = folder.path() {
                            st_inner
                                .borrow()
                                .overall_lbl
                                .set_text("Scanning folder for wallpapers...");
                            let (tx, rx) = async_channel::bounded::<Vec<PathBuf>>(1);
                            std::thread::Builder::new()
                                .name("wallex-upload-scan".into())
                                .spawn(move || {
                                    let found = collect_images_in_folder(&dir_path);
                                    let _ = tx.send_blocking(found);
                                })
                                .ok();
                            let enq_done = enq_c.clone();
                            let st_none = st_inner.clone();
                            glib::spawn_future_local(async move {
                                if let Ok(paths) = rx.recv().await {
                                    if paths.is_empty() {
                                        st_none
                                            .borrow()
                                            .overall_lbl
                                            .set_text("No supported images found in selected folder.");
                                    } else {
                                        enq_done(paths);
                                    }
                                }
                            });
                        }
                    }
                });
            });
        }

        // Clear Queue button
        {
            let st_c = state.clone();
            clear_btn.connect_clicked(move |_| {
                let mut guard = st_c.borrow_mut();
                if guard.uploading {
                    return;
                }
                while let Some(ch) = guard.queue_box.first_child() {
                    guard.queue_box.remove(&ch);
                }
                guard.items.clear();
                guard.overall_bar.set_fraction(0.0);
                guard.overall_lbl.set_text("Queue cleared.");
                sync_upload_buttons(&guard);
            });
        }

        // Upload Queue button
        {
            let st_u = state.clone();
            let launch = launch_batch.clone();
            upload_btn.connect_clicked(move |_| {
                let jobs = collect_pending_jobs(&st_u, false);
                launch(jobs);
            });
        }

        // Cancel Upload button
        {
            let st_c = state.clone();
            cancel_btn.connect_clicked(move |btn| {
                let guard = st_c.borrow();
                if let Some(flag) = guard.cancel_flag.as_ref() {
                    flag.store(true, Ordering::Relaxed);
                    btn.set_sensitive(false);
                    guard
                        .overall_lbl
                        .set_text("Cancelling active upload(s)...");
                }
            });
        }

        // Retry Failed button
        {
            let st_r = state.clone();
            let launch = launch_batch;
            retry_failed_btn.connect_clicked(move |_| {
                let jobs = collect_pending_jobs(&st_r, true);
                launch(jobs);
            });
        }

        root
    }

    fn build_source_import_panel(&self, overview_box: &gtk4::Box) -> gtk4::Box {
        struct ImportItemRow {
            badge: gtk4::Label,
            sub: gtk4::Label,
        }

        struct ImportPanelState {
            sources: Vec<SourceConfig>,
            category_keys: Vec<Option<String>>,
            discovery: Option<SourceDiscoveryResult>,
            user_category_map: HashMap<String, String>,
            item_rows: HashMap<String, ImportItemRow>,
            cancel_handle: Option<ImportCancelHandle>,
            running: bool,
            last_failed: usize,
            source_dd: gtk4::DropDown,
            category_dd: gtk4::DropDown,
            discover_btn: gtk4::Button,
            discover_spinner: gtk4::Spinner,
            status_badge: gtk4::Label,
            ai_switch: gtk4::Switch,
            ai_desc_lbl: gtk4::Label,
            updating_ai: bool,
            mapping_box: gtk4::Box,
            limit_spin: gtk4::SpinButton,
            all_chk: gtk4::CheckButton,
            collection_dd: gtk4::DropDown,
            import_btn: gtk4::Button,
            retry_btn: gtk4::Button,
            stop_btn: gtk4::Button,
            overall_bar: gtk4::ProgressBar,
            overall_lbl: gtk4::Label,
            feed_box: gtk4::Box,
        }

        let card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .build();
        card.add_css_class("surface-card");

        // Header
        let hdr = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let title = gtk4::Label::new(Some("Import from Online Source"));
        title.set_xalign(0.0);
        title.set_hexpand(true);
        title.add_css_class("title-4");
        let status_badge = gtk4::Label::new(Some("Ready"));
        status_badge.add_css_class("badge-chip");
        hdr.append(&title);
        hdr.append(&status_badge);
        card.append(&hdr);

        // Load configured online sources (never treat wallex:// local seed as an online source)
        let tok = self.session.borrow().clone();
        let mut online_sources: Vec<SourceConfig> = self
            .admin_api
            .list_sources(tok.as_ref())
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.url.starts_with("https://") || s.url.starts_with("http://"))
            .collect();
        if online_sources.is_empty() {
            online_sources.push(SourceConfig {
                id: "src-dharmx-walls".into(),
                name: "DharmX Walls".into(),
                url: "https://dharmx.is-a.dev/walls/".into(),
                adapter_type: "dharmx-github-schema".into(),
                enabled: true,
                ai_enabled: true,
                last_scan_status: "Ready".into(),
                last_scan_at: None,
                discovered_count: 0,
            });
        }
        online_sources.sort_by_key(|s| {
            if s.id == "src-dharmx-walls" {
                0
            } else if s.id == "src-dharmx-repo" {
                1
            } else {
                2
            }
        });

        let src_labels: Vec<String> = online_sources
            .iter()
            .map(|s| format!("{} — {}", s.name, s.url))
            .collect();
        let src_strs: Vec<&str> = src_labels.iter().map(String::as_str).collect();
        let source_dd = gtk4::DropDown::from_strings(&src_strs);
        source_dd.set_hexpand(true);
        source_dd.set_selected(0);

        let discover_btn = gtk4::Button::with_label("Discover Categories");
        discover_btn.add_css_class("pill-btn");
        let discover_spinner = gtk4::Spinner::new();
        discover_spinner.set_visible(false);

        let row_src = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        row_src.append(&gtk4::Label::new(Some("Source:")));
        row_src.append(&source_dd);
        row_src.append(&discover_spinner);
        row_src.append(&discover_btn);
        card.append(&row_src);

        // Source Category + Limit + All available + Collection row
        let category_dd = gtk4::DropDown::from_strings(&["All categories"]);
        category_dd.set_hexpand(true);
        category_dd.set_selected(0);

        let limit_spin = gtk4::SpinButton::with_range(1.0, 5000.0, 1.0);
        limit_spin.set_value(10.0);
        limit_spin.set_width_chars(5);
        limit_spin.set_tooltip_text(Some("Maximum wallpapers to import"));

        let all_chk = gtk4::CheckButton::with_label("All available");
        let collection_dd = gtk4::DropDown::from_strings(&["Community", "Curated"]);
        collection_dd.set_selected(0);

        let row_opts = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        row_opts.append(&gtk4::Label::new(Some("Source Category:")));
        row_opts.append(&category_dd);
        row_opts.append(&gtk4::Label::new(Some("Limit:")));
        row_opts.append(&limit_spin);
        row_opts.append(&all_chk);
        row_opts.append(&gtk4::Label::new(Some("Collection:")));
        row_opts.append(&collection_dd);
        card.append(&row_opts);

        // Per-source AI toggle row
        let initial_ai = online_sources.first().map(|s| s.ai_enabled).unwrap_or(true);
        let ai_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        let ai_switch = gtk4::Switch::builder()
            .active(initial_ai)
            .valign(gtk4::Align::Center)
            .build();
        let ai_title = gtk4::Label::new(Some("AI Processing (OpenCLIP):"));
        ai_title.set_xalign(0.0);
        let ai_desc_lbl = gtk4::Label::new(Some(Self::ai_toggle_description(initial_ai)));
        ai_desc_lbl.set_xalign(0.0);
        ai_desc_lbl.set_hexpand(true);
        ai_desc_lbl.set_wrap(true);
        ai_desc_lbl.add_css_class("caption");
        ai_desc_lbl.set_opacity(0.78);
        ai_row.append(&ai_title);
        ai_row.append(&ai_switch);
        ai_row.append(&ai_desc_lbl);
        card.append(&ai_row);

        // Unmapped Source Category Mapping Box (shown cleanly when needed)
        let mapping_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .visible(false)
            .build();
        card.append(&mapping_box);

        // Action row
        let action_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let import_btn = gtk4::Button::with_label("Import from Source");
        import_btn.add_css_class("pill-accent");
        let retry_btn = gtk4::Button::with_label("Retry Failed");
        retry_btn.add_css_class("pill-btn");
        retry_btn.set_sensitive(false);
        let stop_btn = gtk4::Button::with_label("Stop");
        stop_btn.add_css_class("pill-btn");
        stop_btn.set_sensitive(false);
        let action_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        action_spacer.set_hexpand(true);

        action_row.append(&import_btn);
        action_row.append(&retry_btn);
        action_row.append(&stop_btn);
        action_row.append(&action_spacer);
        card.append(&action_row);

        // Progress bar + summary label
        let overall_bar = gtk4::ProgressBar::new();
        let overall_lbl = gtk4::Label::new(Some(
            "Choose a configured online source and click Discover Categories (or import directly).",
        ));
        overall_lbl.set_xalign(0.0);
        overall_lbl.set_wrap(true);
        overall_lbl.add_css_class("caption");
        card.append(&overall_bar);
        card.append(&overall_lbl);

        // Per-wallpaper item progress feed
        let feed_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .build();
        let feed_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .min_content_height(150)
            .max_content_height(260)
            .child(&feed_box)
            .build();
        card.append(&feed_scroll);

        let st = Rc::new(RefCell::new(ImportPanelState {
            sources: online_sources,
            category_keys: vec![None],
            discovery: None,
            user_category_map: HashMap::new(),
            item_rows: HashMap::new(),
            cancel_handle: None,
            running: false,
            last_failed: 0,
            source_dd: source_dd.clone(),
            category_dd: category_dd.clone(),
            discover_btn: discover_btn.clone(),
            discover_spinner: discover_spinner.clone(),
            status_badge,
            ai_switch: ai_switch.clone(),
            ai_desc_lbl,
            updating_ai: false,
            mapping_box,
            limit_spin: limit_spin.clone(),
            all_chk: all_chk.clone(),
            collection_dd,
            import_btn: import_btn.clone(),
            retry_btn: retry_btn.clone(),
            stop_btn: stop_btn.clone(),
            overall_bar,
            overall_lbl,
            feed_box,
        }));

        let dyn_cats_map = self.dynamic_categories.clone();
        let rebuild_mapping_ui: Rc<dyn Fn(&Rc<RefCell<ImportPanelState>>)> = Rc::new(move |st_ref| {
            let (disc_opt, sel_cat, existing_map, mapping_box) = {
                let g = st_ref.borrow();
                let idx = g.category_dd.selected() as usize;
                let sel_cat = g.category_keys.get(idx).cloned().flatten();
                (
                    g.discovery.clone(),
                    sel_cat,
                    g.user_category_map.clone(),
                    g.mapping_box.clone(),
                )
            };
            while let Some(ch) = mapping_box.first_child() {
                mapping_box.remove(&ch);
            }
            let Some(disc) = disc_opt else {
                mapping_box.set_visible(false);
                return;
            };

            let relevant: Vec<_> = disc
                .categories
                .iter()
                .filter(|c| match sel_cat.as_deref() {
                    Some(target) => c.source_category.eq_ignore_ascii_case(target),
                    None => !c.mapped_cleanly,
                })
                .collect();

            if let Some(target) = sel_cat.as_deref() {
                if let Some(entry) = relevant.first() {
                    if entry.mapped_cleanly {
                        let name = entry.wallex_name.as_deref().unwrap_or("Mapped");
                        let lbl = gtk4::Label::new(Some(&format!(
                            "Category '{target}' ({} items) maps cleanly to Wallex: {name} (AI will never overwrite it).",
                            entry.count
                        )));
                        lbl.set_xalign(0.0);
                        lbl.set_wrap(true);
                        lbl.add_css_class("badge-chip-live");
                        mapping_box.append(&lbl);
                        mapping_box.set_visible(true);
                        return;
                    }
                }
            }

            let unmapped: Vec<_> = relevant.into_iter().filter(|c| !c.mapped_cleanly).collect();
            if unmapped.is_empty() {
                mapping_box.set_visible(false);
                return;
            }

            let warn = gtk4::Label::new(Some(&format!(
                "{} source {} cannot map cleanly to a Wallex category automatically — choose a Wallex category mapping:",
                unmapped.len(),
                if unmapped.len() == 1 { "category" } else { "categories" }
            )));
            warn.set_xalign(0.0);
            warn.set_wrap(true);
            warn.add_css_class("caption");
            mapping_box.append(&warn);

            let cat_pairs = dyn_cats_map.borrow().clone();
            let cat_names: Vec<&str> = cat_pairs.iter().map(|(_, n)| n.as_str()).collect();
            for entry in unmapped {
                let row = gtk4::Box::builder()
                    .orientation(gtk4::Orientation::Horizontal)
                    .spacing(8)
                    .build();
                let name_lbl = gtk4::Label::new(Some(&format!(
                    "'{}' ({} items)",
                    entry.source_category, entry.count
                )));
                name_lbl.set_xalign(0.0);
                name_lbl.set_hexpand(true);
                let pill = gtk4::Label::new(Some("Unmapped"));
                pill.add_css_class("badge-chip-demo");

                let dd = gtk4::DropDown::from_strings(&cat_names);
                let src_key = entry.source_category.to_ascii_lowercase();
                let preset_slug = existing_map.get(&src_key).map(String::as_str).unwrap_or("other");
                let preset_idx = cat_pairs
                    .iter()
                    .position(|(slug, _)| slug == preset_slug)
                    .unwrap_or(0);
                dd.set_selected(preset_idx as u32);

                let st_m = st_ref.clone();
                let key_m = src_key;
                let pairs_m = cat_pairs.clone();
                dd.connect_selected_notify(move |d| {
                    let sel = d.selected() as usize;
                    let slug = pairs_m
                        .get(sel)
                        .map(|(s, _)| s.as_str())
                        .unwrap_or("other");
                    st_m.borrow_mut()
                        .user_category_map
                        .insert(key_m.clone(), slug.to_string());
                });

                row.append(&name_lbl);
                row.append(&pill);
                row.append(&dd);
                mapping_box.append(&row);
            }
            mapping_box.set_visible(true);
        });

        // "All available" toggle disables numeric limit input
        {
            let lim = limit_spin.clone();
            all_chk.connect_toggled(move |chk| {
                lim.set_sensitive(!chk.is_active());
            });
        }

        // Source selector change restores remembered per-source AI toggle and clears stale discovery
        {
            let st_s = st.clone();
            let rm_s = rebuild_mapping_ui.clone();
            source_dd.connect_selected_notify(move |dd| {
                let idx = dd.selected() as usize;
                let (ai_on, ai_switch, ai_desc_lbl, category_dd, status_badge) = {
                    let mut g = st_s.borrow_mut();
                    let ai_on = g.sources.get(idx).map(|s| s.ai_enabled).unwrap_or(true);
                    g.updating_ai = true;
                    g.discovery = None;
                    g.category_keys = vec![None];
                    (
                        ai_on,
                        g.ai_switch.clone(),
                        g.ai_desc_lbl.clone(),
                        g.category_dd.clone(),
                        g.status_badge.clone(),
                    )
                };

                // These GTK updates emit notify signals synchronously. Keep them
                // outside the RefCell borrow so their handlers can safely read state.
                ai_switch.set_active(ai_on);
                ai_desc_lbl.set_text(Self::ai_toggle_description(ai_on));
                let model = gtk4::StringList::new(&["All categories"]);
                category_dd.set_model(Some(&model));
                category_dd.set_selected(0);
                status_badge.set_text("Ready");
                st_s.borrow_mut().updating_ai = false;
                rm_s(&st_s);
            });
        }

        // Source category dropdown change updates unmapped-category warnings/mappings
        {
            let st_c = st.clone();
            let rm_c = rebuild_mapping_ui.clone();
            category_dd.connect_selected_notify(move |_| {
                let st_c = st_c.clone();
                let rm_c = rm_c.clone();
                glib::idle_add_local_once(move || rm_c(&st_c));
            });
        }

        // Per-source AI toggle persistence
        {
            let st_ai = st.clone();
            let admin_self = self.clone();
            ai_switch.connect_active_notify(move |sw| {
                let (ignore, src_id, active) = {
                    let mut g = st_ai.borrow_mut();
                    if g.updating_ai {
                        return;
                    }
                    let idx = g.source_dd.selected() as usize;
                    let active = sw.is_active();
                    g.ai_desc_lbl.set_text(Self::ai_toggle_description(active));
                    if let Some(src) = g.sources.get_mut(idx) {
                        src.ai_enabled = active;
                        (false, src.id.clone(), active)
                    } else {
                        (true, String::new(), active)
                    }
                };
                if !ignore && !src_id.is_empty() {
                    let tok = admin_self.session.borrow().clone();
                    let _ = admin_self
                        .admin_api
                        .set_source_ai_enabled(tok.as_ref(), &src_id, active);
                }
            });
        }

        // Discover Categories button
        {
            let st_d = st.clone();
            let rm_d = rebuild_mapping_ui.clone();
            discover_btn.connect_clicked(move |_| {
                let (source_url, discover_btn, discover_spinner, status_badge, overall_lbl) = {
                    let g = st_d.borrow();
                    if g.running {
                        return;
                    }
                    let idx = g.source_dd.selected() as usize;
                    let Some(src) = g.sources.get(idx) else {
                        return;
                    };
                    (
                        src.url.clone(),
                        g.discover_btn.clone(),
                        g.discover_spinner.clone(),
                        g.status_badge.clone(),
                        g.overall_lbl.clone(),
                    )
                };
                discover_btn.set_sensitive(false);
                discover_spinner.set_visible(true);
                discover_spinner.start();
                status_badge.set_text("Discovering…");
                overall_lbl.set_text(&format!("Fetching catalog index from {source_url}…"));

                let rx = discover_source_categories(source_url);
                let st_rx = st_d.clone();
                let rm_rx = rm_d.clone();
                glib::spawn_future_local(async move {
                    if let Ok(res) = rx.recv().await {
                        let (discover_spinner, discover_btn, status_badge, overall_lbl, running) = {
                            let g = st_rx.borrow();
                            (
                                g.discover_spinner.clone(),
                                g.discover_btn.clone(),
                                g.status_badge.clone(),
                                g.overall_lbl.clone(),
                                g.running,
                            )
                        };
                        discover_spinner.stop();
                        discover_spinner.set_visible(false);
                        discover_btn.set_sensitive(!running);

                        match res {
                            Ok(disc) => {
                                let mut labels =
                                    vec![format!("All categories ({})", disc.total_count)];
                                let mut keys: Vec<Option<String>> = vec![None];
                                let mut unmapped_cnt = 0usize;
                                for c in &disc.categories {
                                    if !c.mapped_cleanly {
                                        unmapped_cnt += 1;
                                    }
                                    let suffix = if c.mapped_cleanly {
                                        format!(
                                            " -> {}",
                                            c.wallex_name.as_deref().unwrap_or("")
                                        )
                                    } else {
                                        " [Unmapped]".to_string()
                                    };
                                    labels.push(format!(
                                        "{} ({}){}",
                                        c.source_category, c.count, suffix
                                    ));
                                    keys.push(Some(c.source_category.clone()));
                                }
                                let label_refs: Vec<&str> =
                                    labels.iter().map(String::as_str).collect();
                                let model = gtk4::StringList::new(&label_refs);
                                let total_count = disc.total_count;
                                let category_count = disc.categories.len();
                                let source_name = disc.source_name.clone();
                                let (category_dd, status_badge, overall_lbl) = {
                                    let mut g = st_rx.borrow_mut();
                                    g.category_keys = keys;
                                    g.discovery = Some(disc);
                                    (
                                        g.category_dd.clone(),
                                        g.status_badge.clone(),
                                        g.overall_lbl.clone(),
                                    )
                                };
                                category_dd.set_model(Some(&model));
                                category_dd.set_selected(0);
                                status_badge.remove_css_class("badge-chip-demo");
                                status_badge.add_css_class("badge-chip-live");
                                status_badge.set_text(&format!("{total_count} found"));
                                overall_lbl.set_text(&format!(
                                    "Discovered {total_count} wallpapers across {category_count} categories ({unmapped_cnt} unmapped) from {source_name}."
                                ));
                            }
                            Err(err) => {
                                status_badge.remove_css_class("badge-chip-live");
                                status_badge.add_css_class("badge-chip-demo");
                                status_badge.set_text("Discovery Failed");
                                overall_lbl.set_text(&format!("Discovery error: {err}"));
                            }
                        }
                        rm_rx(&st_rx);
                    }
                });
            });
        }

        // Shared import launcher (for fresh Import or Retry Failed)
        let launch_import: Rc<dyn Fn(SourceImportMode)> = {
            let st_l = st.clone();
            let admin_self = self.clone();
            let ov_c = overview_box.clone();
            Rc::new(move |mode| {
                let spec = {
                    let mut g = st_l.borrow_mut();
                    if g.running {
                        return;
                    }
                    let keyring = DesktopKeyring;
                    let token = match keyring.load_admin_token() {
                        Ok(Some(t)) if !t.is_empty() => t,
                        Ok(_) => {
                            g.overall_lbl.set_text(
                                "Save WALLEX_ADMIN_TOKEN in the Cloud Upload Credentials panel above before importing.",
                            );
                            return;
                        }
                        Err(e) => {
                            g.overall_lbl.set_text(&format!("Keyring read failed: {e}"));
                            return;
                        }
                    };
                    let api_url = keyring
                        .load_api_url()
                        .ok()
                        .flatten()
                        .or_else(|| {
                            std::env::var("WALLEX_API_URL")
                                .ok()
                                .map(|s| s.trim().trim_end_matches('/').to_string())
                                .filter(|s| !s.is_empty())
                        })
                        .unwrap_or_else(|| DEFAULT_WALLEX_API_URL.to_string());

                    let s_idx = g.source_dd.selected() as usize;
                    let Some(source_url) = g.sources.get(s_idx).map(|s| s.url.clone()) else {
                        return;
                    };
                    let c_idx = g.category_dd.selected() as usize;
                    let source_category = g.category_keys.get(c_idx).cloned().flatten();
                    let limit = if g.all_chk.is_active() {
                        None
                    } else {
                        Some(g.limit_spin.value_as_int().max(1) as usize)
                    };
                    let collection = match g.collection_dd.selected() {
                        1 => UploadCollection::Curated,
                        _ => UploadCollection::Community,
                    };

                    if mode == SourceImportMode::Incremental {
                        while let Some(ch) = g.feed_box.first_child() {
                            g.feed_box.remove(&ch);
                        }
                        g.item_rows.clear();
                    }

                    g.running = true;
                    g.last_failed = 0;
                    g.import_btn.set_sensitive(false);
                    g.retry_btn.set_sensitive(false);
                    g.discover_btn.set_sensitive(false);
                    g.source_dd.set_sensitive(false);
                    g.stop_btn.set_sensitive(true);
                    g.status_badge.remove_css_class("badge-chip-live");
                    g.status_badge.remove_css_class("badge-chip-demo");
                    g.status_badge.set_text(match mode {
                        SourceImportMode::Incremental => "Importing…",
                        SourceImportMode::RetryFailed => "Retrying Failed…",
                    });
                    g.overall_bar.set_fraction(0.02);
                    g.overall_lbl.set_text("Starting source ingestion pipeline…");

                    SourceImportSpec {
                        source_url,
                        source_category,
                        limit,
                        use_ai: g.ai_switch.is_active(),
                        category_map: g.user_category_map.clone(),
                        collection,
                        mode,
                        api_url,
                        admin_token: token,
                    }
                };

                let (cancel_handle, rx) = start_source_import(spec);
                st_l.borrow_mut().cancel_handle = Some(cancel_handle);

                let st_ev = st_l.clone();
                let admin_ev = admin_self.clone();
                let ov_ev = ov_c.clone();
                glib::spawn_future_local(async move {
                    while let Ok(ev) = rx.recv().await {
                        match ev {
                            SourceImportEvent::Stage {
                                stage,
                                discovered,
                                downloaded,
                                classified: _,
                                duplicates,
                                uploaded,
                                failed,
                            } => {
                                let g = st_ev.borrow();
                                let done = (uploaded + duplicates + failed) as f64;
                                if discovered > 0 {
                                    let dl_frac = downloaded as f64 / discovered as f64;
                                    let fin_frac = done / discovered as f64;
                                    g.overall_bar
                                        .set_fraction((dl_frac * 0.35 + fin_frac * 0.65).clamp(0.03, 0.99));
                                } else {
                                    g.overall_bar.pulse();
                                }
                                g.overall_lbl.set_text(&format!(
                                    "{stage} · Discovered: {discovered} · Downloaded: {downloaded} · Uploaded: {uploaded} · Duplicates: {duplicates} · Failed: {failed}"
                                ));
                            }
                            SourceImportEvent::Item {
                                item_id,
                                title,
                                status,
                                stage,
                                category_slug,
                                source_category,
                                error,
                                duplicate_reason,
                            } => {
                                let mut g = st_ev.borrow_mut();
                                let cat_display = if source_category.is_empty() {
                                    category_slug.clone()
                                } else {
                                    format!("{source_category} -> {category_slug}")
                                };
                                let detail_text = if !error.is_empty() {
                                    error
                                } else if !duplicate_reason.is_empty() {
                                    duplicate_reason
                                } else {
                                    format!("{cat_display} · Stage: {stage}")
                                };

                                if let Some(existing) = g.item_rows.get(&item_id) {
                                    existing.badge.set_text(&status);
                                    existing.sub.set_text(&detail_text);
                                    existing.badge.remove_css_class("badge-chip-live");
                                    existing.badge.remove_css_class("badge-chip-demo");
                                    match status.as_str() {
                                        "uploaded" => existing.badge.add_css_class("badge-chip-live"),
                                        "failed" | "rejected" => {
                                            existing.badge.add_css_class("badge-chip-demo")
                                        }
                                        _ => {}
                                    }
                                } else {
                                    let row = gtk4::Box::builder()
                                        .orientation(gtk4::Orientation::Horizontal)
                                        .spacing(8)
                                        .build();
                                    row.add_css_class("surface-card");
                                    let col = gtk4::Box::builder()
                                        .orientation(gtk4::Orientation::Vertical)
                                        .spacing(2)
                                        .hexpand(true)
                                        .build();
                                    let title_lbl = gtk4::Label::new(Some(&title));
                                    title_lbl.set_xalign(0.0);
                                    title_lbl.add_css_class("title-4");
                                    let sub = gtk4::Label::new(Some(&detail_text));
                                    sub.set_xalign(0.0);
                                    sub.set_wrap(true);
                                    sub.add_css_class("caption");
                                    sub.set_opacity(0.75);
                                    col.append(&title_lbl);
                                    col.append(&sub);

                                    let badge = gtk4::Label::new(Some(&status));
                                    badge.add_css_class("badge-chip");
                                    badge.set_valign(gtk4::Align::Center);
                                    match status.as_str() {
                                        "uploaded" => badge.add_css_class("badge-chip-live"),
                                        "failed" | "rejected" => {
                                            badge.add_css_class("badge-chip-demo")
                                        }
                                        _ => {}
                                    }
                                    row.append(&col);
                                    row.append(&badge);
                                    g.feed_box.prepend(&row);
                                    g.item_rows.insert(
                                        item_id,
                                        ImportItemRow { badge, sub },
                                    );
                                }
                            }
                            SourceImportEvent::Error {
                                stage: _,
                                item_id: _,
                                message,
                            } => {
                                st_ev
                                    .borrow()
                                    .overall_lbl
                                    .set_text(&format!("Error: {message}"));
                            }
                            SourceImportEvent::Completed {
                                discovered,
                                uploaded,
                                duplicates_skipped,
                                failed,
                                cancelled,
                            } => {
                                {
                                    let mut g = st_ev.borrow_mut();
                                    g.running = false;
                                    g.cancel_handle = None;
                                    g.last_failed = failed;
                                    g.import_btn.set_sensitive(true);
                                    g.discover_btn.set_sensitive(true);
                                    g.source_dd.set_sensitive(true);
                                    g.stop_btn.set_sensitive(false);
                                    g.retry_btn.set_sensitive(failed > 0);
                                    g.overall_bar.set_fraction(1.0);
                                    g.status_badge.remove_css_class("badge-chip-live");
                                    g.status_badge.remove_css_class("badge-chip-demo");
                                    if cancelled {
                                        g.status_badge.add_css_class("badge-chip-demo");
                                        g.status_badge.set_text("Stopped");
                                    } else if failed > 0 && uploaded == 0 {
                                        g.status_badge.add_css_class("badge-chip-demo");
                                        g.status_badge.set_text("Completed w/ Errors");
                                    } else {
                                        g.status_badge.add_css_class("badge-chip-live");
                                        g.status_badge.set_text("Complete");
                                    }
                                    g.overall_lbl.set_text(&format!(
                                        "{} · Discovered: {discovered} · Succeeded: {uploaded} · Duplicates: {duplicates_skipped} · Failed: {failed}",
                                        if cancelled { "Stopped safely" } else { "Import complete" }
                                    ));
                                }
                                if uploaded > 0 {
                                    (admin_ev.on_cloud_uploaded)();
                                    admin_ev.populate_overview(&ov_ev);
                                }
                            }
                            SourceImportEvent::Fatal(msg) => {
                                let mut g = st_ev.borrow_mut();
                                g.running = false;
                                g.cancel_handle = None;
                                g.import_btn.set_sensitive(true);
                                g.discover_btn.set_sensitive(true);
                                g.source_dd.set_sensitive(true);
                                g.stop_btn.set_sensitive(false);
                                g.retry_btn.set_sensitive(g.last_failed > 0);
                                g.overall_bar.set_fraction(0.0);
                                g.status_badge.remove_css_class("badge-chip-live");
                                g.status_badge.add_css_class("badge-chip-demo");
                                g.status_badge.set_text("Failed");
                                g.overall_lbl.set_text(&format!("Import stopped: {msg}"));
                            }
                        }
                    }
                });
            })
        };

        {
            let li = launch_import.clone();
            import_btn.connect_clicked(move |_| li(SourceImportMode::Incremental));
        }
        {
            let li = launch_import;
            retry_btn.connect_clicked(move |_| li(SourceImportMode::RetryFailed));
        }
        {
            let st_stop = st;
            stop_btn.connect_clicked(move |_| {
                if let Some(handle) = st_stop.borrow().cancel_handle.as_ref() {
                    handle.cancel();
                }
            });
        }

        card
    }

    fn ai_toggle_description(enabled: bool) -> &'static str {
        if enabled {
            "AI ON: OpenCLIP tags & fallback categorization for unmapped folders (never overwrites mapped source categories)."
        } else {
            "AI OFF: Skips AI tags, classification & scoring · Keeps validation, dimensions, hashing, dedup, attribution, thumbnails & source categories."
        }
    }

    fn populate_categories_with_status(
        &self,
        container: &gtk4::Box,
        overview_box: &gtk4::Box,
        initial_status: Option<&str>,
    ) {
        while let Some(c) = container.first_child() {
            container.remove(&c);
        }
        let tok = self.session.borrow().clone();
        let Ok(categories) = self.admin_api.list_categories_admin(tok.as_ref()) else {
            self.mount_auth_gate();
            return;
        };

        // 1. Add Category Card
        let form_card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .build();
        form_card.add_css_class("admin-card");

        let hdr = gtk4::Label::new(Some("Add Category"));
        hdr.set_xalign(0.0);
        hdr.add_css_class("title-4");
        form_card.append(&hdr);

        let name_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let name_entry = gtk4::Entry::builder()
            .placeholder_text("Category Name (e.g. Cyberpunk)")
            .hexpand(true)
            .build();
        let slug_preview = gtk4::Label::new(Some("Slug: —"));
        slug_preview.add_css_class("badge-chip");
        name_row.append(&name_entry);
        name_row.append(&slug_preview);
        form_card.append(&name_row);

        {
            let sp = slug_preview.clone();
            name_entry.connect_changed(move |e| {
                let s = slugify_category_name(&e.text());
                if s.is_empty() {
                    sp.set_text("Slug: —");
                } else {
                    sp.set_text(&format!("Slug: {s}"));
                }
            });
        }

        let desc_entry = gtk4::Entry::builder()
            .placeholder_text("Short description (optional)")
            .hexpand(true)
            .build();
        form_card.append(&desc_entry);

        // Icon + Accent Color Picker Row
        let style_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();

        let icon_labels: Vec<&str> = AVAILABLE_CATEGORY_ICONS.iter().map(|(_, l)| *l).collect();
        let icon_dd = gtk4::DropDown::from_strings(&icon_labels);
        icon_dd.set_selected(0);
        let icon_preview = gtk4::Image::from_icon_name(AVAILABLE_CATEGORY_ICONS[0].0);
        icon_preview.set_pixel_size(18);
        {
            let img = icon_preview.clone();
            icon_dd.connect_selected_notify(move |dd| {
                let idx = dd.selected() as usize;
                let icon_name = AVAILABLE_CATEGORY_ICONS
                    .get(idx)
                    .map(|(n, _)| *n)
                    .unwrap_or("view-grid-symbolic");
                img.set_icon_name(Some(icon_name));
            });
        }

        let accent_entry = gtk4::Entry::builder()
            .text(AVAILABLE_CATEGORY_COLORS[0].0)
            .max_length(7)
            .width_chars(9)
            .build();

        let color_swatch = gtk4::Label::new(Some("  "));
        color_swatch.add_css_class("badge-chip");

        style_row.append(&gtk4::Label::new(Some("Icon:")));
        style_row.append(&icon_preview);
        style_row.append(&icon_dd);
        style_row.append(&gtk4::Label::new(Some("Accent:")));
        style_row.append(&accent_entry);
        style_row.append(&color_swatch);
        form_card.append(&style_row);

        // Quick Accent Swatch Buttons
        let swatches_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        let sw_lbl = gtk4::Label::new(Some("Presets:"));
        sw_lbl.add_css_class("caption");
        swatches_row.append(&sw_lbl);
        for (hex, label) in AVAILABLE_CATEGORY_COLORS {
            let btn = gtk4::Button::with_label(label);
            btn.add_css_class("pill-btn");
            let ae = accent_entry.clone();
            let h_val = (*hex).to_string();
            btn.connect_clicked(move |_| {
                ae.set_text(&h_val);
            });
            swatches_row.append(&btn);
        }
        form_card.append(&swatches_row);

        let action_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        let save_btn = gtk4::Button::with_label("Save Category");
        save_btn.add_css_class("pill-accent");
        let status_lbl = gtk4::Label::new(Some(initial_status.unwrap_or(
            "New categories appear in Explore/Categories, Upload, Import, and the backend catalog.",
        )));
        status_lbl.set_xalign(0.0);
        status_lbl.set_hexpand(true);
        status_lbl.set_wrap(true);
        status_lbl.add_css_class("caption");
        action_row.append(&save_btn);
        action_row.append(&status_lbl);
        form_card.append(&action_row);

        container.append(&form_card);

        // 2. Existing Categories Card
        let list_hdr = gtk4::Label::new(Some(&format!("Catalog Categories ({})", categories.len())));
        list_hdr.set_xalign(0.0);
        list_hdr.add_css_class("title-4");
        list_hdr.set_margin_top(4);
        container.append(&list_hdr);

        for cat in &categories {
            let row = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(10)
                .build();
            row.add_css_class("admin-card");

            let ic = gtk4::Image::from_icon_name(&cat.icon_name);
            ic.set_pixel_size(18);
            let title = gtk4::Label::new(Some(&cat.name));
            title.set_xalign(0.0);
            title.set_hexpand(true);
            title.add_css_class("caption-heading");

            let slug_badge = gtk4::Label::new(Some(&format!("slug: {}", cat.slug)));
            slug_badge.add_css_class("badge-chip");

            let hex_badge = gtk4::Label::new(Some(&cat.accent_hex));
            hex_badge.add_css_class("badge-chip");

            row.append(&ic);
            row.append(&title);
            row.append(&slug_badge);
            row.append(&hex_badge);
            container.append(&row);
        }

        // Wire Save Category
        let c_self = self.clone();
        let cont_c = container.clone();
        let ov_c = overview_box.clone();
        let name_e = name_entry.clone();
        let desc_e = desc_entry.clone();
        let icon_d = icon_dd.clone();
        let accent_e = accent_entry.clone();
        let st_lbl = status_lbl.clone();
        let save_b = save_btn.clone();
        save_btn.connect_clicked(move |_| {
            let name = name_e.text().trim().to_string();
            let desc = desc_e.text().trim().to_string();
            let icon_idx = icon_d.selected() as usize;
            let icon_name = AVAILABLE_CATEGORY_ICONS
                .get(icon_idx)
                .map(|(n, _)| *n)
                .unwrap_or("view-grid-symbolic")
                .to_string();
            let accent = accent_e.text().trim().to_string();

            let (slug, _clean_name, _clean_icon, norm_hex) =
                match validate_category_input(&name, &icon_name, &accent) {
                Ok(v) => v,
                Err(msg) => {
                    st_lbl.set_text(&format!("Validation error: {msg}"));
                    return;
                }
            };

            save_b.set_sensitive(false);
            st_lbl.set_text("Saving category...");

            let kr = DesktopKeyring;
            let worker_url = kr
                .load_api_url()
                .ok()
                .flatten()
                .unwrap_or_else(|| DEFAULT_WALLEX_API_URL.to_string());
            let admin_tok = kr.load_admin_token().ok().flatten();

            let (tx, rx) = async_channel::bounded::<Option<RemoteCategoryOutcome>>(1);
            let name_bg = name.clone();
            let desc_bg = desc.clone();
            let icon_bg = icon_name.clone();
            let hex_bg = norm_hex.clone();
            std::thread::spawn(move || {
                let outcome = admin_tok.map(|tok| {
                    create_remote_category(
                        &worker_url,
                        &tok,
                        &name_bg,
                        &desc_bg,
                        &icon_bg,
                        &hex_bg,
                    )
                });
                let _ = tx.send_blocking(outcome);
            });

            let c2 = c_self.clone();
            let cont2 = cont_c.clone();
            let ov2 = ov_c.clone();
            let st2 = st_lbl.clone();
            let sb2 = save_b.clone();
            let name_u = name.clone();
            let desc_u = desc.clone();
            let icon_u = icon_name.clone();
            let hex_u = norm_hex.clone();
            let slug_u = slug.clone();

            glib::spawn_future_local(async move {
                let remote_res = rx.recv().await.unwrap_or(None);
                sb2.set_sensitive(true);

                let remote_note = match remote_res {
                    Some(RemoteCategoryOutcome::Created { .. }) => {
                        Some("Synced to Cloudflare backend catalog.")
                    }
                    Some(RemoteCategoryOutcome::Duplicate(msg)) => {
                        st2.set_text(&format!("Duplicate category on backend: {msg}"));
                        return;
                    }
                    Some(RemoteCategoryOutcome::ValidationError(msg)) => {
                        st2.set_text(&format!("Backend rejected category: {msg}"));
                        return;
                    }
                    Some(RemoteCategoryOutcome::Unauthorized(msg)) => {
                        st2.set_text(&format!("Backend auth error: {msg}"));
                        return;
                    }
                    Some(RemoteCategoryOutcome::EndpointMissing) => {
                        Some("Saved locally (Worker /api/admin/categories not deployed yet).")
                    }
                    Some(RemoteCategoryOutcome::NetworkOrServerError(msg)) => {
                        st2.set_text(&format!("Backend error: {msg}"));
                        return;
                    }
                    None => Some("Saved locally (configure Admin Token in Wallpapers tab to sync to Worker)."),
                };

                let tok = c2.session.borrow().clone();
                match c2
                    .admin_api
                    .add_category(tok.as_ref(), &name_u, &desc_u, &icon_u, &hex_u)
                {
                    Ok(cat) => {
                        c2.reload_dynamic_categories();
                        c2.populate_overview(&ov2);
                        (c2.on_catalog_mutated)();
                        (c2.on_cloud_uploaded)();
                        c2.populate_categories_with_status(
                            &cont2,
                            &ov2,
                            Some(&format!(
                                "Category '{}' ({}) saved. {}",
                                cat.name,
                                cat.slug,
                                remote_note.unwrap_or("")
                            )),
                        );
                        let _ = slug_u;
                    }
                    Err(e) => {
                        st2.set_text(&format!("Could not save category: {e}"));
                    }
                }
            });
        });
    }

    fn populate_storage(&self, container: &gtk4::Box) {
        while let Some(c) = container.first_child() {
            container.remove(&c);
        }
        let tok = self.session.borrow().clone();
        let Ok(st) = self.admin_api.get_storage_stats(tok.as_ref()) else {
            self.mount_auth_gate();
            return;
        };

        let items = [
            ("Total Local Storage Usage", format_bytes(st.total_usage_bytes)),
            ("Indexed Wallpapers", format!("{} full-resolution assets", st.image_count)),
            ("Cached Thumbnails", format!("{} files ({})", st.thumbnail_count, format_bytes(st.thumbnail_bytes))),
            ("SQLite Database Size", format_bytes(st.db_bytes)),
            ("Remote Provider Allowance", st.remote_allowance_label),
        ];

        for (title, val) in items {
            let card = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(12)
                .build();
            card.add_css_class("surface-card");
            let t = gtk4::Label::new(Some(title));
            t.set_xalign(0.0);
            t.set_hexpand(true);
            let v = gtk4::Label::new(Some(&val));
            v.add_css_class("badge-chip");
            card.append(&t);
            card.append(&v);
            container.append(&card);
        }
    }
}

fn selected_category_slug(dd: &gtk4::DropDown, categories: &[(String, String)]) -> String {
    let idx = dd.selected() as usize;
    categories
        .get(idx)
        .map(|(slug, _)| slug.clone())
        .unwrap_or_else(|| "other".to_string())
}

fn selected_collection(dd: &gtk4::DropDown) -> UploadCollection {
    if dd.selected() == 1 {
        UploadCollection::Curated
    } else {
        UploadCollection::Community
    }
}

fn collect_pending_jobs(state: &Rc<RefCell<UploadPanelState>>, failed_only: bool) -> Vec<UploadJobSpec> {
    let mut guard = state.borrow_mut();
    let form_title = guard.title_entry.text().trim().to_string();
    let form_cat = {
        let cats = guard.categories.borrow();
        selected_category_slug(&guard.category_dd, &cats)
    };
    let form_coll = selected_collection(&guard.collection_dd);
    let form_tags = parse_tags_input(&guard.tags_entry.text());

    let eligible_count = guard
        .items
        .iter()
        .filter(|i| {
            if failed_only {
                i.stage == UploadStage::Failed
            } else {
                i.stage == UploadStage::Queued || i.stage == UploadStage::Failed
            }
        })
        .count();

    let mut out = Vec::with_capacity(eligible_count);
    for item in guard.items.iter_mut() {
        let take = if failed_only {
            item.stage == UploadStage::Failed
        } else {
            item.stage == UploadStage::Queued || item.stage == UploadStage::Failed
        };
        if !take {
            continue;
        }
        let chosen_title = if !form_title.is_empty() && eligible_count == 1 {
            form_title.clone()
        } else if !form_title.is_empty() && eligible_count > 1 {
            format!("{form_title} — {}", item.image.default_title)
        } else {
            item.title_override
                .clone()
                .unwrap_or_else(|| item.image.default_title.clone())
        };
        item.category_slug = form_cat.clone();
        item.collection = form_coll;
        item.tags = form_tags.clone();
        item.title_override = Some(chosen_title.clone());
        out.push(UploadJobSpec {
            id: item.id.clone(),
            image: item.image.clone(),
            title: chosen_title,
            category_slug: form_cat.clone(),
            tags: form_tags.clone(),
            collection: form_coll,
            custom_thumbnail_path: item.custom_thumbnail_path.borrow().clone(),
            checkpoint: item.checkpoint.clone(),
        });
    }
    out
}

fn build_queue_row(
    item_id: String,
    image: ValidatedLocalImage,
    category_slug: String,
    tags: Vec<String>,
    collection: UploadCollection,
    state_ref: Rc<RefCell<UploadPanelState>>,
    launch_retry: Rc<dyn Fn(Vec<UploadJobSpec>)>,
) -> UploadQueueItem {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .margin_top(2)
        .margin_bottom(2)
        .build();
    row.add_css_class("admin-banner");

    let top = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();

    let custom_thumb: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
    let preview_pic = gtk4::Picture::new();
    preview_pic.set_size_request(56, 34);
    preview_pic.set_content_fit(gtk4::ContentFit::Cover);
    preview_pic.set_cursor_from_name(Some("pointer"));
    preview_pic.set_tooltip_text(Some("Click to preview static image"));
    {
        let st_p = state_ref.clone();
        let src_p = image.path.to_string_lossy().to_string();
        let fname = image.file_name.clone();
        let sw = image.width;
        let sh = image.height;
        let click = gtk4::GestureClick::new();
        click.connect_released(move |gesture, _, _, _| {
            let win = gesture
                .widget()
                .and_then(|w| w.root())
                .and_then(|r| r.downcast::<gtk4::Window>().ok());
            let (pc, cache_d) = {
                let st = st_p.borrow();
                (st.preview_ctrl.clone(), st.cache_dir.clone())
            };
            pc.open_static_preview(
                win.as_ref(),
                &format!("Preview — {fname}"),
                &src_p,
                &cache_d,
                sw,
                sh,
            );
        });
        preview_pic.add_controller(click);
    }
    {
        let src_p = image.path.clone();
        let preview_tmp = std::env::temp_dir().join(format!(
            "wallex_qthumb_{}_{}.jpg",
            std::process::id(),
            &item_id
        ));
        let (tx_t, rx_t) = async_channel::bounded::<Option<PathBuf>>(1);
        std::thread::spawn(move || {
            let ok = generate_static_thumbnail(&src_p, &preview_tmp, 256).is_ok();
            let _ = tx_t.send_blocking(ok.then_some(preview_tmp));
        });
        let pic_weak = preview_pic.downgrade();
        glib::spawn_future_local(async move {
            if let Ok(Some(tp)) = rx_t.recv().await {
                if let Some(p) = pic_weak.upgrade() {
                    p.set_file(Some(&gio::File::for_path(&tp)));
                }
            }
        });
    }

    let dim_txt = if image.width > 0 && image.height > 0 {
        format!("{}×{}", image.width, image.height)
    } else {
        "Original".to_string()
    };
    let name_lbl = gtk4::Label::new(Some(&format!(
        "{} · {} {} · {}",
        image.file_name,
        image.format_label,
        dim_txt,
        format_bytes(image.size_bytes)
    )));
    name_lbl.set_xalign(0.0);
    name_lbl.set_hexpand(true);
    name_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
    name_lbl.add_css_class("caption-heading");

    let q_preview_btn = gtk4::Button::with_label("Preview");
    q_preview_btn.add_css_class("pill-btn");
    q_preview_btn.set_tooltip_text(Some("Preview static image"));
    {
        let st_p = state_ref.clone();
        let src_p = image.path.to_string_lossy().to_string();
        let fname = image.file_name.clone();
        let sw = image.width;
        let sh = image.height;
        q_preview_btn.connect_clicked(move |btn| {
            let win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let (pc, cache_d) = {
                let st = st_p.borrow();
                (st.preview_ctrl.clone(), st.cache_dir.clone())
            };
            pc.open_static_preview(
                win.as_ref(),
                &format!("Preview — {fname}"),
                &src_p,
                &cache_d,
                sw,
                sh,
            );
        });
    }

    let thumb_btn = gtk4::Button::with_label("Thumb...");
    thumb_btn.add_css_class("pill-btn");
    thumb_btn.set_tooltip_text(Some("Optional custom thumbnail override (auto-generated by default)"));

    let status_badge = gtk4::Label::new(Some("Queued"));
    status_badge.add_css_class("badge-chip");

    let retry_btn = gtk4::Button::with_label("Retry");
    retry_btn.add_css_class("pill-btn");
    retry_btn.set_visible(false);

    let remove_btn = gtk4::Button::from_icon_name("wallex-trash-symbolic");
    remove_btn.add_css_class("icon-pill-btn");
    remove_btn.set_tooltip_text(Some("Remove from upload queue"));

    top.append(&preview_pic);
    top.append(&name_lbl);
    top.append(&q_preview_btn);
    top.append(&thumb_btn);
    top.append(&status_badge);
    top.append(&retry_btn);
    top.append(&remove_btn);

    let progress_bar = gtk4::ProgressBar::new();
    let detail_lbl = gtk4::Label::new(Some("Auto thumbnail ready · Full original will upload cleanly"));
    detail_lbl.set_xalign(0.0);
    detail_lbl.set_wrap(true);
    detail_lbl.add_css_class("caption");
    detail_lbl.set_opacity(0.75);

    row.append(&top);
    row.append(&progress_bar);
    row.append(&detail_lbl);

    // Optional manual thumbnail override button
    {
        let ct = custom_thumb.clone();
        let pic_c = preview_pic.clone();
        let det_c = detail_lbl.clone();
        let iid = item_id.clone();
        thumb_btn.connect_clicked(move |btn| {
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("Images (PNG, JPG, WebP)"));
            for pat in ["*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP"] {
                filter.add_pattern(pat);
            }
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);
            let dlg = gtk4::FileDialog::builder()
                .title("Optional Custom Thumbnail")
                .modal(true)
                .filters(&filters)
                .default_filter(&filter)
                .build();
            let win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let ct_i = ct.clone();
            let pic_i = pic_c.clone();
            let det_i = det_c.clone();
            let iid_i = iid.clone();
            let btn_i = btn.clone();
            dlg.open(win.as_ref(), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res {
                    if let Some(p) = file.path() {
                        let tmp = std::env::temp_dir().join(format!(
                            "wallex_qcustom_{}_{}.jpg",
                            std::process::id(),
                            iid_i
                        ));
                        match validate_and_normalize_thumbnail(&p, &tmp) {
                            Ok((w, h)) => {
                                *ct_i.borrow_mut() = Some(p.clone());
                                pic_i.set_file(Some(&gio::File::for_path(&tmp)));
                                btn_i.set_label("Custom Thumb ✓");
                                det_i.set_text(&format!(
                                    "Using custom thumbnail ({}×{})",
                                    w, h
                                ));
                            }
                            Err(e) => {
                                det_i.set_text(&format!("Invalid thumbnail rejected: {e}"));
                            }
                        }
                    }
                }
            });
        });
    }

    // Wire per-item Retry button
    {
        let id_r = item_id.clone();
        let st_r = state_ref.clone();
        let launch_r = launch_retry;
        retry_btn.connect_clicked(move |_| {
            let job_opt = {
                let mut guard = st_r.borrow_mut();
                if guard.uploading {
                    return;
                }
                let cat = {
                    let cats = guard.categories.borrow();
                    selected_category_slug(&guard.category_dd, &cats)
                };
                let coll = selected_collection(&guard.collection_dd);
                let tags_now = parse_tags_input(&guard.tags_entry.text());
                let form_title = guard.title_entry.text().trim().to_string();
                guard.items.iter_mut().find(|i| i.id == id_r).map(|item| {
                    let chosen_title = item
                        .title_override
                        .clone()
                        .filter(|_| form_title.is_empty())
                        .unwrap_or_else(|| {
                            if form_title.is_empty() {
                                item.image.default_title.clone()
                            } else {
                                form_title
                            }
                        });
                    UploadJobSpec {
                        id: item.id.clone(),
                        image: item.image.clone(),
                        title: chosen_title,
                        category_slug: cat,
                        tags: tags_now,
                        collection: coll,
                        custom_thumbnail_path: item.custom_thumbnail_path.borrow().clone(),
                        checkpoint: item.checkpoint.clone(),
                    }
                })
            };
            if let Some(job) = job_opt {
                launch_r(vec![job]);
            }
        });
    }

    // Wire per-item Remove button
    {
        let id_d = item_id.clone();
        let st_d = state_ref;
        remove_btn.connect_clicked(move |_| {
            let mut guard = st_d.borrow_mut();
            if guard.uploading {
                return;
            }
            if let Some(pos) = guard.items.iter().position(|i| i.id == id_d) {
                let item = guard.items.remove(pos);
                guard.queue_box.remove(&item.row);
                sync_upload_buttons(&guard);
            }
        });
    }

    UploadQueueItem {
        id: item_id,
        image,
        stage: UploadStage::Queued,
        title_override: None,
        custom_thumbnail_path: custom_thumb,
        category_slug,
        tags,
        collection,
        fraction: 0.0,
        checkpoint: StaticUploadCheckpoint::default(),
        row,
        progress_bar,
        status_badge,
        detail_lbl,
        retry_btn,
        remove_btn,
    }
}

fn sync_upload_buttons(state: &UploadPanelState) {
    let total = state.items.len();
    let total_bytes: u64 = state.items.iter().map(|i| i.image.size_bytes).sum();
    let pending = state
        .items
        .iter()
        .filter(|i| i.stage == UploadStage::Queued || i.stage == UploadStage::Failed)
        .count();
    let failed = state
        .items
        .iter()
        .filter(|i| i.stage == UploadStage::Failed)
        .count();

    state.queue_summary_lbl.set_text(&if total == 0 {
        "No files selected".to_string()
    } else {
        format!(
            "{total} file{} · {}",
            if total == 1 { "" } else { "s" },
            format_bytes(total_bytes)
        )
    });

    state.upload_btn.set_label(&if pending > 0 {
        format!("Upload Queue ({pending})")
    } else {
        "Upload Queue".to_string()
    });
    state
        .upload_btn
        .set_sensitive(!state.uploading && pending > 0);
    state.cancel_btn.set_visible(state.uploading);
    state.cancel_btn.set_sensitive(state.uploading);
    state
        .retry_failed_btn
        .set_sensitive(!state.uploading && failed > 0);
    state.clear_btn.set_sensitive(!state.uploading && total > 0);
    state.select_files_btn.set_sensitive(!state.uploading);
    state.select_folder_btn.set_sensitive(!state.uploading);
}
