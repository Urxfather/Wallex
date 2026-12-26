use crate::backend::cloudflare_catalog::DEFAULT_WALLEX_API_URL;
use crate::components::MediaPreviewController;
use crate::live::attach_live_thumbnail;
use crate::services::{
    collect_videos_in_folder, compute_video_content_id, delete_remote_live_wallpaper,
    format_eta_secs, format_speed_mbps, generate_video_thumbnail_with_options,
    is_valid_thumbnail_file, prepare_custom_thumbnail_for_upload, probe_video_file_cancellable,
    start_live_upload_batch_cancellable, update_remote_live_wallpaper,
    upload_live_wallpaper_to_cloud_with_options, validate_and_normalize_thumbnail, DesktopKeyring,
    LiveBatchEvent, LiveBatchJobSpec, LiveCloudUploadCheckpoint, LiveCloudUploadRequest,
    LiveCloudUploadTimings, VideoMetadata, MAX_PARALLEL_LIVE_UPLOADS,
};
use crate::storage::SqliteStorage;
use crate::utils::diagnostics::format_bytes;
use crate::utils::http::shared_http_agent;
use crate::utils::paths::AppPaths;
use crate::wallpaper::LiveWallpaper;
use adw::prelude::*;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn build_admin_live_wallpapers_panel(
    storage: SqliteStorage,
    paths: AppPaths,
    dynamic_categories: Rc<RefCell<Vec<(String, String)>>>,
    preview_ctrl: MediaPreviewController,
    on_mutated: Rc<dyn Fn()>,
) -> gtk4::Box {
    let root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();

    // 1. Upload / Register Live Wallpaper Card
    let form_card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .build();
    form_card.add_css_class("admin-card");

    let hdr = gtk4::Label::new(Some("Add Single Video (MP4 / WebM)"));
    hdr.set_xalign(0.0);
    hdr.add_css_class("title-4");
    form_card.append(&hdr);

    let picker_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let pick_video_btn = gtk4::Button::with_label("Add Single Video...");
    pick_video_btn.add_css_class("pill-accent");
    let pick_thumb_btn = gtk4::Button::with_label("Custom Thumbnail (Optional)...");
    pick_thumb_btn.add_css_class("pill-btn");
    let clear_thumb_btn = gtk4::Button::with_label("Use Auto Thumb");
    clear_thumb_btn.add_css_class("pill-btn");
    clear_thumb_btn.set_visible(false);
    let preview_btn = gtk4::Button::with_label("Preview Video");
    preview_btn.add_css_class("pill-btn");
    preview_btn.set_sensitive(false);
    let selected_lbl = gtk4::Label::new(Some("No video selected"));
    selected_lbl.set_xalign(0.0);
    selected_lbl.set_hexpand(true);
    selected_lbl.add_css_class("caption");
    picker_row.append(&pick_video_btn);
    picker_row.append(&pick_thumb_btn);
    picker_row.append(&clear_thumb_btn);
    picker_row.append(&preview_btn);
    picker_row.append(&selected_lbl);
    form_card.append(&picker_row);

    let thumb_preview_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let thumb_preview = gtk4::Picture::new();
    thumb_preview.set_size_request(160, 90);
    thumb_preview.set_content_fit(gtk4::ContentFit::Cover);
    thumb_preview.set_overflow(gtk4::Overflow::Hidden);
    thumb_preview.add_css_class("category-card");
    let thumb_info_lbl = gtk4::Label::new(Some(
        "Thumbnail Preview: Auto-generated non-black frame appears here once a video is chosen.",
    ));
    thumb_info_lbl.set_xalign(0.0);
    thumb_info_lbl.set_hexpand(true);
    thumb_info_lbl.set_wrap(true);
    thumb_info_lbl.add_css_class("caption");
    thumb_preview_row.append(&thumb_preview);
    thumb_preview_row.append(&thumb_info_lbl);
    form_card.append(&thumb_preview_row);

    let title_entry = gtk4::Entry::builder()
        .placeholder_text("Live Wallpaper Title")
        .hexpand(true)
        .build();
    let desc_entry = gtk4::Entry::builder()
        .placeholder_text("Description (optional)")
        .hexpand(true)
        .build();

    let meta_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let cat_pairs = dynamic_categories.borrow().clone();
    let cat_labels: Vec<&str> = cat_pairs.iter().map(|(_, n)| n.as_str()).collect();
    let category_dd = gtk4::DropDown::from_strings(&cat_labels);
    category_dd.set_selected(0);

    let audio_allowed_chk = gtk4::CheckButton::with_label("Allow Original Audio");
    audio_allowed_chk.set_active(true);
    let publish_now_chk = gtk4::CheckButton::with_label("Publish Immediately");
    publish_now_chk.set_active(true);
    let upload_cloud_chk = gtk4::CheckButton::with_label("Upload to Online Catalog (Cloudflare)");
    upload_cloud_chk.set_active(true);

    meta_row.append(&gtk4::Label::new(Some("Category:")));
    meta_row.append(&category_dd);
    meta_row.append(&audio_allowed_chk);
    meta_row.append(&publish_now_chk);
    meta_row.append(&upload_cloud_chk);

    form_card.append(&title_entry);
    form_card.append(&desc_entry);
    form_card.append(&meta_row);

    let action_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let save_btn = gtk4::Button::with_label("Save & Register Live Wallpaper");
    save_btn.add_css_class("pill-accent");
    save_btn.set_sensitive(false);
    let cancel_publish_btn = gtk4::Button::with_label("Cancel");
    cancel_publish_btn.add_css_class("pill-btn");
    cancel_publish_btn.set_visible(false);
    let status_lbl = gtk4::Label::new(Some(
        "Select an MP4 or WebM file to extract resolution, duration, audio track, and thumbnail.",
    ));
    status_lbl.set_xalign(0.0);
    status_lbl.set_hexpand(true);
    status_lbl.set_wrap(true);
    status_lbl.add_css_class("caption");
    action_row.append(&save_btn);
    action_row.append(&cancel_publish_btn);
    action_row.append(&status_lbl);
    form_card.append(&action_row);

    let upload_progress = gtk4::ProgressBar::builder()
        .show_text(true)
        .visible(false)
        .hexpand(true)
        .build();
    form_card.append(&upload_progress);

    root.append(&form_card);

    let bulk_card_slot = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .build();
    root.append(&bulk_card_slot);

    // 2. Existing Live Wallpapers List
    let list_hdr = gtk4::Label::new(Some("Managed Live Wallpapers"));
    list_hdr.set_xalign(0.0);
    list_hdr.add_css_class("title-4");
    list_hdr.set_margin_top(6);
    root.append(&list_hdr);

    let list_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    root.append(&list_box);

    let staged_video: Rc<RefCell<Option<(PathBuf, VideoMetadata)>>> = Rc::new(RefCell::new(None));
    let staged_thumb: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
    let staged_auto_thumb: Rc<RefCell<Option<(PathBuf, PathBuf)>>> = Rc::new(RefCell::new(None));
    let auto_thumb_cancel: Rc<RefCell<Option<Arc<AtomicBool>>>> = Rc::new(RefCell::new(None));
    let auto_thumb_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
    let publishing_in_flight: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let publish_cancel: Rc<RefCell<Option<Arc<AtomicBool>>>> = Rc::new(RefCell::new(None));
    let publish_checkpoint: Rc<RefCell<Option<(String, LiveCloudUploadCheckpoint)>>> =
        Rc::new(RefCell::new(None));

    let rebuild_list: Rc<dyn Fn()> = {
        let storage_c = storage.clone();
        let list_c = list_box.clone();
        let cats_c = dynamic_categories.clone();
        let on_mut_c = on_mutated.clone();
        let hdr_c = list_hdr.clone();
        let paths_c = paths.clone();
        let preview_list = preview_ctrl.clone();
        Rc::new(move || {
            while let Some(c) = list_c.first_child() {
                list_c.remove(&c);
            }
            let items = storage_c.list_live_wallpapers(false).unwrap_or_default();
            hdr_c.set_text(&format!("Managed Live Wallpapers ({})", items.len()));
            for lw in items {
                let row = gtk4::Box::builder()
                    .orientation(gtk4::Orientation::Horizontal)
                    .spacing(10)
                    .build();
                row.add_css_class("admin-card");

                let pic = gtk4::Picture::new();
                pic.set_size_request(96, 54);
                pic.set_content_fit(gtk4::ContentFit::Cover);
                attach_live_thumbnail(&pic, &lw, &paths_c, Some(&storage_c));
                row.append(&pic);

                let info = gtk4::Box::builder()
                    .orientation(gtk4::Orientation::Vertical)
                    .spacing(2)
                    .hexpand(true)
                    .build();
                let t_lbl = gtk4::Label::new(Some(&lw.title));
                t_lbl.set_xalign(0.0);
                t_lbl.add_css_class("caption-heading");
                let sub = gtk4::Label::new(Some(&format!(
                    "{} · {} · {} · {} · {} · Audio: {}",
                    lw.category_slug,
                    lw.resolution_label(),
                    lw.duration_label(),
                    format_bytes(lw.file_size_bytes),
                    lw.video_format,
                    if !lw.has_audio {
                        "No track"
                    } else if lw.audio_allowed {
                        "Allowed"
                    } else {
                        "Muted by Admin"
                    }
                )));
                sub.set_xalign(0.0);
                sub.add_css_class("caption");
                sub.set_opacity(0.75);
                info.append(&t_lbl);
                info.append(&sub);
                row.append(&info);

                let pub_badge = gtk4::Label::new(Some(if lw.published {
                    "Published"
                } else {
                    "Unpublished"
                }));
                pub_badge.add_css_class(if lw.published {
                    "badge-chip-live"
                } else {
                    "badge-chip-demo"
                });
                row.append(&pub_badge);

                let row_preview_btn = gtk4::Button::with_label("Preview");
                row_preview_btn.add_css_class("pill-btn");
                let toggle_pub_btn = gtk4::Button::with_label(if lw.published {
                    "Unpublish"
                } else {
                    "Publish"
                });
                toggle_pub_btn.add_css_class("pill-btn");
                let edit_btn = gtk4::Button::with_label("Edit");
                edit_btn.add_css_class("pill-btn");
                let del_btn = gtk4::Button::with_label("Delete");
                del_btn.add_css_class("pill-btn");

                row.append(&row_preview_btn);
                row.append(&toggle_pub_btn);
                row.append(&edit_btn);
                row.append(&del_btn);
                list_c.append(&row);

                // Admin row live video preview (single-instance, Escape/X close, aspect-fit)
                {
                    let pc = preview_list.clone();
                    let lw_prev = lw.clone();
                    let paths_prev = paths_c.clone();
                    row_preview_btn.connect_clicked(move |btn| {
                        let parent = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
                        let lw_bg = lw_prev.clone();
                        let cache_dir = paths_prev.cache_dir.clone();
                        let live_dir = paths_prev.data_dir.join("live_wallpapers");
                        let meta_txt = format!(
                            "{} · {} · {} · {}",
                            lw_prev.resolution_label(),
                            lw_prev.duration_label(),
                            format_bytes(lw_prev.file_size_bytes),
                            lw_prev.video_format
                        );
                        pc.open_live_preview(
                            parent.as_ref(),
                            &format!("Admin Live Preview — {}", lw_prev.title),
                            &meta_txt,
                            lw_prev.width,
                            lw_prev.height,
                            true,
                            0.0,
                            cache_dir,
                            Box::new(move || resolve_admin_live_video_path(&lw_bg, &live_dir)),
                            None,
                        );
                    });
                }

                // Toggle publish
                {
                    let st_p = storage_c.clone();
                    let lw_p = lw.clone();
                    let next_p = !lw.published;
                    let om = on_mut_c.clone();
                    toggle_pub_btn.connect_clicked(move |b| {
                        if st_p.set_live_wallpaper_published(&lw_p.id, next_p).is_ok() {
                            b.set_label(if next_p { "Unpublish" } else { "Publish" });
                            om();
                            if let Ok(Some(tok)) = DesktopKeyring.load_admin_token() {
                                let api_url = DesktopKeyring
                                    .load_api_url()
                                    .ok()
                                    .flatten()
                                    .unwrap_or_else(|| DEFAULT_WALLEX_API_URL.to_string());
                                let lw_r = lw_p.clone();
                                std::thread::spawn(move || {
                                    let _ = update_remote_live_wallpaper(
                                        &api_url,
                                        &tok,
                                        &lw_r.id,
                                        &lw_r.title,
                                        &lw_r.description,
                                        &lw_r.category_slug,
                                        lw_r.audio_allowed,
                                        next_p,
                                    );
                                });
                            }
                        }
                    });
                }

                // Edit dialog
                {
                    let st_e = storage_c.clone();
                    let lw_e = lw.clone();
                    let cats_e = cats_c.clone();
                    let om = on_mut_c.clone();
                    edit_btn.connect_clicked(move |btn| {
                        let parent = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
                        let dlg = adw::Window::builder()
                            .title("Edit Live Wallpaper")
                            .default_width(420)
                            .modal(true)
                            .build();
                        if let Some(p) = parent.as_ref() {
                            dlg.set_transient_for(Some(p));
                        }
                        let box_e = gtk4::Box::builder()
                            .orientation(gtk4::Orientation::Vertical)
                            .spacing(10)
                            .margin_top(14)
                            .margin_bottom(14)
                            .margin_start(14)
                            .margin_end(14)
                            .build();
                        let t_e = gtk4::Entry::builder().text(&lw_e.title).build();
                        let d_e = gtk4::Entry::builder().text(&lw_e.description).build();
                        let pairs = cats_e.borrow().clone();
                        let labels: Vec<&str> = pairs.iter().map(|(_, n)| n.as_str()).collect();
                        let c_dd = gtk4::DropDown::from_strings(&labels);
                        let cur_idx = pairs
                            .iter()
                            .position(|(s, _)| s == &lw_e.category_slug)
                            .unwrap_or(0);
                        c_dd.set_selected(cur_idx as u32);
                        let a_chk = gtk4::CheckButton::with_label("Allow Audio Playback");
                        a_chk.set_active(lw_e.audio_allowed);
                        let p_chk = gtk4::CheckButton::with_label("Published");
                        p_chk.set_active(lw_e.published);
                        let sv = gtk4::Button::with_label("Save Changes");
                        sv.add_css_class("pill-accent");
                        box_e.append(&t_e);
                        box_e.append(&d_e);
                        box_e.append(&c_dd);
                        box_e.append(&a_chk);
                        box_e.append(&p_chk);
                        box_e.append(&sv);
                        dlg.set_content(Some(&box_e));

                        let st2 = st_e.clone();
                        let lw2 = lw_e.clone();
                        let pairs2 = pairs.clone();
                        let om2 = om.clone();
                        let dlg2 = dlg.clone();
                        sv.connect_clicked(move |_| {
                            let mut updated = lw2.clone();
                            updated.title = t_e.text().trim().to_string();
                            updated.description = d_e.text().trim().to_string();
                            updated.category_slug = pairs2
                                .get(c_dd.selected() as usize)
                                .map(|(s, _)| s.clone())
                                .unwrap_or_else(|| "abstract".to_string());
                            updated.audio_allowed = a_chk.is_active();
                            updated.published = p_chk.is_active();
                            if st2.upsert_live_wallpaper(&updated).is_ok() {
                                if let Ok(Some(tok)) = DesktopKeyring.load_admin_token() {
                                    let api_url = DesktopKeyring
                                        .load_api_url()
                                        .ok()
                                        .flatten()
                                        .unwrap_or_else(|| DEFAULT_WALLEX_API_URL.to_string());
                                    let up_r = updated.clone();
                                    std::thread::spawn(move || {
                                        let _ = update_remote_live_wallpaper(
                                            &api_url,
                                            &tok,
                                            &up_r.id,
                                            &up_r.title,
                                            &up_r.description,
                                            &up_r.category_slug,
                                            up_r.audio_allowed,
                                            up_r.published,
                                        );
                                    });
                                }
                                om2();
                                dlg2.close();
                            }
                        });
                        dlg.present();
                    });
                }

                // Delete
                {
                    let st_d = storage_c.clone();
                    let id_d = lw.id.clone();
                    let om = on_mut_c.clone();
                    let row_c = row.clone();
                    let list_d = list_c.clone();
                    del_btn.connect_clicked(move |_| {
                        if st_d.delete_live_wallpaper(&id_d).is_ok() {
                            list_d.remove(&row_c);
                            om();
                            if let Ok(Some(tok)) = DesktopKeyring.load_admin_token() {
                                let api_url = DesktopKeyring
                                    .load_api_url()
                                    .ok()
                                    .flatten()
                                    .unwrap_or_else(|| DEFAULT_WALLEX_API_URL.to_string());
                                let del_id = id_d.clone();
                                std::thread::spawn(move || {
                                    let _ = delete_remote_live_wallpaper(&api_url, &tok, &del_id);
                                });
                            }
                        }
                    });
                }
            }
        })
    };

    rebuild_list();

    enum VideoPickMsg {
        Probed(Result<VideoMetadata, String>),
        AutoThumb(Result<PathBuf, String>),
    }

    enum PublishUiEvent {
        Progress(f64, String),
        Finished {
            res: Result<(LiveWallpaper, Option<LiveCloudUploadTimings>), String>,
            checkpoint: LiveCloudUploadCheckpoint,
            generated_auto_thumb: Option<PathBuf>,
        },
    }

    fn cancel_auto_thumb_task(
        cancel_slot: &Rc<RefCell<Option<Arc<AtomicBool>>>>,
        gen_cell: &Rc<Cell<u64>>,
    ) -> u64 {
        if let Some(prev) = cancel_slot.borrow_mut().take() {
            prev.store(true, Ordering::Relaxed);
        }
        let next = gen_cell.get().wrapping_add(1);
        gen_cell.set(next);
        next
    }

    // Pick Video (async probe + automatic non-black thumbnail preview only if no custom thumb)
    {
        let sv = staged_video.clone();
        let st_t = staged_thumb.clone();
        let st_auto = staged_auto_thumb.clone();
        let auto_c = auto_thumb_cancel.clone();
        let auto_g = auto_thumb_gen.clone();
        let pub_ckpt = publish_checkpoint.clone();
        let pub_busy = publishing_in_flight.clone();
        let sl = selected_lbl.clone();
        let st_lbl = status_lbl.clone();
        let sb = save_btn.clone();
        let pb = preview_btn.clone();
        let te = title_entry.clone();
        let tp_pic = thumb_preview.clone();
        let ti_lbl = thumb_info_lbl.clone();
        let up_bar = upload_progress.clone();
        pick_video_btn.connect_clicked(move |btn| {
            if pub_busy.get() {
                return;
            }
            let dlg = gtk4::FileDialog::builder()
                .title("Select Live Wallpaper Video (MP4 / WebM)")
                .modal(true)
                .build();
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("Videos (MP4, WebM)"));
            filter.add_suffix("mp4");
            filter.add_suffix("webm");
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);
            dlg.set_filters(Some(&filters));

            let win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let sv_i = sv.clone();
            let st_t_i = st_t.clone();
            let st_auto_i = st_auto.clone();
            let auto_c_i = auto_c.clone();
            let auto_g_i = auto_g.clone();
            let pub_ckpt_i = pub_ckpt.clone();
            let sl_i = sl.clone();
            let st_i = st_lbl.clone();
            let sb_i = sb.clone();
            let pb_i = pb.clone();
            let te_i = te.clone();
            let tp_i = tp_pic.clone();
            let ti_i = ti_lbl.clone();
            let up_bar_i = up_bar.clone();
            dlg.open(win.as_ref(), gio::Cancellable::NONE, move |res| {
                let Ok(file) = res else { return };
                let Some(path) = file.path() else { return };

                let my_gen = cancel_auto_thumb_task(&auto_c_i, &auto_g_i);
                let cancel_flag = Arc::new(AtomicBool::new(false));
                *auto_c_i.borrow_mut() = Some(cancel_flag.clone());
                *st_auto_i.borrow_mut() = None;
                *pub_ckpt_i.borrow_mut() = None;
                up_bar_i.set_visible(false);
                sb_i.set_label("Save & Register Live Wallpaper");

                let custom_selected = st_t_i.borrow().is_some();
                st_i.set_text(if custom_selected {
                    "Inspecting video metadata (keeping your custom thumbnail)..."
                } else {
                    "Inspecting video & extracting preview thumbnail..."
                });
                sb_i.set_sensitive(false);
                pb_i.set_sensitive(false);

                let (tx, rx) = async_channel::bounded::<VideoPickMsg>(4);
                let p_bg = path.clone();
                let cancel_bg = cancel_flag.clone();
                std::thread::Builder::new()
                    .name("wallex-live-probe".into())
                    .spawn(move || {
                        let meta_res = probe_video_file_cancellable(&p_bg, Some(&cancel_bg));
                        let ok_meta = meta_res.is_ok();
                        let _ = tx.send_blocking(VideoPickMsg::Probed(meta_res));
                        if ok_meta && !custom_selected && !cancel_bg.load(Ordering::Relaxed) {
                            let tmp = std::env::temp_dir().join(format!(
                                "wallex_admin_vpreview_{}_{}.jpg",
                                std::process::id(),
                                my_gen
                            ));
                            let t_res = generate_video_thumbnail_with_options(
                                &p_bg,
                                &tmp,
                                Some(&cancel_bg),
                                Duration::from_secs(45),
                            )
                            .map(|()| tmp);
                            let _ = tx.send_blocking(VideoPickMsg::AutoThumb(t_res));
                        }
                    })
                    .ok();

                let sv_ui = sv_i.clone();
                let st_t_ui = st_t_i.clone();
                let st_auto_ui = st_auto_i.clone();
                let auto_g_ui = auto_g_i.clone();
                let sl_ui = sl_i.clone();
                let st_ui = st_i.clone();
                let sb_ui = sb_i.clone();
                let pb_ui = pb_i.clone();
                let te_ui = te_i.clone();
                let tp_ui = tp_i.clone();
                let ti_ui = ti_i.clone();
                let path_ui = path.clone();
                glib::spawn_future_local(async move {
                    while let Ok(msg) = rx.recv().await {
                        match msg {
                            VideoPickMsg::Probed(meta_res) => match meta_res {
                                Ok(meta) => {
                                    let fname = path_ui
                                        .file_stem()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("Live Wallpaper")
                                        .replace(['_', '-'], " ");
                                    if te_ui.text().trim().is_empty() {
                                        te_ui.set_text(&fname);
                                    }
                                    sl_ui.set_text(&format!(
                                        "{} ({}×{}, {:.1}s, {}, {})",
                                        path_ui
                                            .file_name()
                                            .and_then(|s| s.to_str())
                                            .unwrap_or("video"),
                                        meta.width,
                                        meta.height,
                                        meta.duration_secs,
                                        format_bytes(meta.file_size_bytes),
                                        if meta.has_audio { "Has Audio" } else { "Silent" }
                                    ));
                                    *sv_ui.borrow_mut() = Some((path_ui.clone(), meta));
                                    sb_ui.set_sensitive(true);
                                    pb_ui.set_sensitive(true);
                                    if st_t_ui.borrow().is_some() {
                                        st_ui.set_text(
                                            "Video validated. Ready to publish with your custom thumbnail.",
                                        );
                                    } else {
                                        ti_ui.set_text("Extracting automatic thumbnail frame...");
                                    }
                                }
                                Err(e) => {
                                    if !cancel_flag.load(Ordering::Relaxed) {
                                        st_ui.set_text(&format!("Invalid video: {e}"));
                                    }
                                    *sv_ui.borrow_mut() = None;
                                    sb_ui.set_sensitive(false);
                                    pb_ui.set_sensitive(false);
                                    break;
                                }
                            },
                            VideoPickMsg::AutoThumb(t_res) => {
                                // Never overwrite a custom thumbnail or stale video selection
                                if auto_g_ui.get() != my_gen || st_t_ui.borrow().is_some() {
                                    if let Ok(pp) = t_res {
                                        let _ = std::fs::remove_file(pp);
                                    }
                                    continue;
                                }
                                match t_res {
                                    Ok(pp) => {
                                        tp_ui.set_file(Some(&gio::File::for_path(&pp)));
                                        *st_auto_ui.borrow_mut() = Some((path_ui.clone(), pp));
                                        ti_ui.set_text("Auto-generated preview thumbnail ready.");
                                        st_ui.set_text(
                                            "Video and automatic thumbnail ready to save or upload.",
                                        );
                                    }
                                    Err(e) => {
                                        if !cancel_flag.load(Ordering::Relaxed) {
                                            tp_ui.set_paintable(Option::<&gtk4::gdk::Paintable>::None);
                                            ti_ui.set_text(&format!("Auto-thumbnail issue: {e}"));
                                            st_ui.set_text(&format!(
                                                "Auto-thumbnail failed: {e}. Select a custom thumbnail or retry."
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                });
            });
        });
    }

    // Pick custom thumbnail (cancels any auto-gen, validates & previews immediately)
    {
        let st_t = staged_thumb.clone();
        let auto_c = auto_thumb_cancel.clone();
        let auto_g = auto_thumb_gen.clone();
        let pub_busy = publishing_in_flight.clone();
        let st_lbl = status_lbl.clone();
        let tp_pic = thumb_preview.clone();
        let ti_lbl = thumb_info_lbl.clone();
        let clr_btn = clear_thumb_btn.clone();
        pick_thumb_btn.connect_clicked(move |btn| {
            if pub_busy.get() {
                return;
            }
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("Images (PNG, JPG, WebP)"));
            for pat in [
                "*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP",
            ] {
                filter.add_pattern(pat);
            }
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);
            let dlg = gtk4::FileDialog::builder()
                .title("Select Custom Thumbnail Image")
                .modal(true)
                .filters(&filters)
                .default_filter(&filter)
                .build();
            let win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let st_t2 = st_t.clone();
            let auto_c2 = auto_c.clone();
            let auto_g2 = auto_g.clone();
            let st_l2 = st_lbl.clone();
            let tp2 = tp_pic.clone();
            let ti2 = ti_lbl.clone();
            let clr2 = clr_btn.clone();
            dlg.open(win.as_ref(), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res {
                    if let Some(p) = file.path() {
                        // Cancel any in-flight automatic video thumbnail extraction immediately
                        cancel_auto_thumb_task(&auto_c2, &auto_g2);
                        let tmp_check = std::env::temp_dir().join(format!(
                            "wallex_admin_custom_preview_{}.jpg",
                            std::process::id()
                        ));
                        match validate_and_normalize_thumbnail(&p, &tmp_check) {
                            Ok((w, h)) => {
                                tp2.set_file(Some(&gio::File::for_path(&tmp_check)));
                                ti2.set_text(&format!(
                                    "Custom thumbnail ({}×{}): {} (auto-generation skipped)",
                                    w,
                                    h,
                                    p.file_name().and_then(|s| s.to_str()).unwrap_or("image")
                                ));
                                st_l2.set_text(&format!(
                                    "Custom thumbnail selected ({}×{}). Automatic generation will be skipped.",
                                    w, h
                                ));
                                *st_t2.borrow_mut() = Some(p);
                                clr2.set_visible(true);
                            }
                            Err(e) => {
                                st_l2.set_text(&format!("Invalid thumbnail image: {e}"));
                                ti2.set_text(&format!("Invalid thumbnail rejected: {e}"));
                            }
                        }
                    }
                }
            });
        });
    }

    // Clear Custom Thumbnail (async revert to automatic video frame — never blocks GTK UI)
    {
        let sv = staged_video.clone();
        let st_t = staged_thumb.clone();
        let st_auto = staged_auto_thumb.clone();
        let auto_c = auto_thumb_cancel.clone();
        let auto_g = auto_thumb_gen.clone();
        let pub_busy = publishing_in_flight.clone();
        let st_lbl = status_lbl.clone();
        let tp_pic = thumb_preview.clone();
        let ti_lbl = thumb_info_lbl.clone();
        let clr_btn = clear_thumb_btn.clone();
        clr_btn.connect_clicked(move |btn| {
            if pub_busy.get() {
                return;
            }
            *st_t.borrow_mut() = None;
            btn.set_visible(false);
            let my_gen = cancel_auto_thumb_task(&auto_c, &auto_g);
            if let Some((path, _)) = sv.borrow().clone() {
                if let Some((cached_v, cached_t)) = st_auto.borrow().clone() {
                    if cached_v == path && is_valid_thumbnail_file(&cached_t) {
                        tp_pic.set_file(Some(&gio::File::for_path(&cached_t)));
                        ti_lbl.set_text("Reverted to automatic video thumbnail.");
                        st_lbl.set_text("Using automatic video thumbnail.");
                        return;
                    }
                }
                let cancel_flag = Arc::new(AtomicBool::new(false));
                *auto_c.borrow_mut() = Some(cancel_flag.clone());
                ti_lbl.set_text("Generating automatic video thumbnail...");
                st_lbl.set_text("Generating automatic video thumbnail preview...");
                let tmp = std::env::temp_dir().join(format!(
                    "wallex_admin_vpreview_{}_{}.jpg",
                    std::process::id(),
                    my_gen
                ));
                let (tx, rx) = async_channel::bounded::<Result<PathBuf, String>>(1);
                let p_bg = path.clone();
                let tmp_bg = tmp.clone();
                let cancel_bg = cancel_flag.clone();
                std::thread::Builder::new()
                    .name("wallex-live-rethumb".into())
                    .spawn(move || {
                        let res = generate_video_thumbnail_with_options(
                            &p_bg,
                            &tmp_bg,
                            Some(&cancel_bg),
                            Duration::from_secs(45),
                        )
                        .map(|()| tmp_bg);
                        let _ = tx.send_blocking(res);
                    })
                    .ok();

                let tp_u = tp_pic.clone();
                let ti_u = ti_lbl.clone();
                let st_u = st_lbl.clone();
                let auto_g_u = auto_g.clone();
                let st_t_u = st_t.clone();
                let st_auto_u = st_auto.clone();
                let vpath_u = path.clone();
                glib::spawn_future_local(async move {
                    let Ok(res) = rx.recv().await else { return };
                    if auto_g_u.get() != my_gen || st_t_u.borrow().is_some() {
                        if let Ok(pp) = res {
                            let _ = std::fs::remove_file(pp);
                        }
                        return;
                    }
                    match res {
                        Ok(pp) => {
                            tp_u.set_file(Some(&gio::File::for_path(&pp)));
                            *st_auto_u.borrow_mut() = Some((vpath_u, pp));
                            ti_u.set_text("Reverted to automatic video thumbnail.");
                            st_u.set_text("Using automatic video thumbnail.");
                        }
                        Err(e) => {
                            if !cancel_flag.load(Ordering::Relaxed) {
                                tp_u.set_paintable(Option::<&gtk4::gdk::Paintable>::None);
                                ti_u.set_text(&format!("Auto-thumbnail issue: {e}"));
                                st_u.set_text(&format!("Auto-thumbnail failed: {e}"));
                            }
                        }
                    }
                });
            } else {
                tp_pic.set_paintable(Option::<&gtk4::gdk::Paintable>::None);
                ti_lbl.set_text("Thumbnail Preview: Auto-generated non-black frame appears here once a video is chosen.");
            }
        });
    }

    // Preview video before publishing (single-instance, Escape & X close, 720p cached proxy for 4K)
    {
        let sv = staged_video.clone();
        let pc = preview_ctrl.clone();
        let cache_dir = paths.cache_dir.clone();
        preview_btn.connect_clicked(move |btn| {
            let Some((path, meta)) = sv.borrow().clone() else {
                return;
            };
            let parent = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let meta_txt = format!(
                "{}×{} · {:.1}s · {} · {}",
                meta.width,
                meta.height,
                meta.duration_secs,
                meta.video_format,
                if meta.has_audio { "Has Audio" } else { "Silent" }
            );
            pc.open_live_preview(
                parent.as_ref(),
                "Admin Live Video Preview",
                &meta_txt,
                meta.width,
                meta.height,
                false,
                0.75,
                cache_dir.clone(),
                Box::new(move || Ok(path)),
                None,
            );
        });
    }

    // Cancel active publish
    {
        let pub_c = publish_cancel.clone();
        let st_lbl = status_lbl.clone();
        cancel_publish_btn.connect_clicked(move |btn| {
            if let Some(flag) = pub_c.borrow().as_ref() {
                flag.store(true, Ordering::Relaxed);
                btn.set_sensitive(false);
                st_lbl.set_text("Cancelling live wallpaper publishing...");
            }
        });
    }

    // Save & Register (strict custom thumb priority, progress, cancellation & retry checkpoints)
    {
        let sv = staged_video.clone();
        let st_t = staged_thumb.clone();
        let st_auto = staged_auto_thumb.clone();
        let auto_c = auto_thumb_cancel.clone();
        let auto_g = auto_thumb_gen.clone();
        let pub_busy = publishing_in_flight.clone();
        let pub_c = publish_cancel.clone();
        let pub_ckpt = publish_checkpoint.clone();
        let st_lbl = status_lbl.clone();
        let te = title_entry.clone();
        let de = desc_entry.clone();
        let cd = category_dd.clone();
        let ac = audio_allowed_chk.clone();
        let pc = publish_now_chk.clone();
        let uc = upload_cloud_chk.clone();
        let cats_r = dynamic_categories.clone();
        let storage_r = storage.clone();
        let paths_r = paths.clone();
        let rb = rebuild_list.clone();
        let om = on_mutated.clone();
        let sb = save_btn.clone();
        let cpb = cancel_publish_btn.clone();
        let up_bar = upload_progress.clone();
        let pv_btn = pick_video_btn.clone();
        let pt_btn = pick_thumb_btn.clone();
        let clr_btn = clear_thumb_btn.clone();
        let tp_pic = thumb_preview.clone();
        let ti_lbl = thumb_info_lbl.clone();
        save_btn.connect_clicked(move |btn| {
            if pub_busy.get() {
                return;
            }
            let Some((src_video, meta)) = sv.borrow().clone() else {
                return;
            };
            let title = te.text().trim().to_string();
            if title.is_empty() {
                st_lbl.set_text("Please enter a title before saving.");
                return;
            }
            let desc = de.text().trim().to_string();
            let cat_slug = cats_r
                .borrow()
                .get(cd.selected() as usize)
                .map(|(s, _)| s.clone())
                .unwrap_or_else(|| "abstract".to_string());
            let custom_thumb = st_t.borrow().clone();
            let cached_auto_thumb = st_auto
                .borrow()
                .as_ref()
                .and_then(|(v, t)| if *v == src_video { Some(t.clone()) } else { None });
            let want_cloud = uc.is_active();
            let audio_allowed = ac.is_active();
            let published = pc.is_active();

            let cloud_creds = if want_cloud {
                match DesktopKeyring.load_admin_token() {
                    Ok(Some(tok)) if !tok.is_empty() => {
                        let api_url = DesktopKeyring
                            .load_api_url()
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| DEFAULT_WALLEX_API_URL.to_string());
                        Some((api_url, tok))
                    }
                    Ok(_) => {
                        st_lbl.set_text("Online upload blocked: save WALLEX_ADMIN_TOKEN in Wallpapers tab Keyring first (or uncheck Upload to Online Catalog).");
                        return;
                    }
                    Err(e) => {
                        st_lbl.set_text(&format!("Keyring error: {e}"));
                        return;
                    }
                }
            } else {
                None
            };

            // If custom thumbnail is selected, cancel any background auto-thumb immediately
            if custom_thumb.is_some() {
                cancel_auto_thumb_task(&auto_c, &auto_g);
            }

            let id = compute_video_content_id(&src_video, meta.file_size_bytes)
                .unwrap_or_else(|_| format!("live-{:012x}", meta.file_size_bytes));

            let existing_checkpoint = pub_ckpt
                .borrow()
                .as_ref()
                .and_then(|(cid, ckpt)| if *cid == id { Some(ckpt.clone()) } else { None })
                .unwrap_or_default();

            let cancel_flag = Arc::new(AtomicBool::new(false));
            *pub_c.borrow_mut() = Some(cancel_flag.clone());
            pub_busy.set(true);

            btn.set_sensitive(false);
            pv_btn.set_sensitive(false);
            pt_btn.set_sensitive(false);
            clr_btn.set_sensitive(false);
            cpb.set_visible(true);
            cpb.set_sensitive(true);
            up_bar.set_visible(true);
            up_bar.set_fraction(0.02);

            let initial_status = match (want_cloud, custom_thumb.is_some()) {
                (true, true) => "Uploading custom thumbnail & publishing live wallpaper...",
                (true, false) => "Preparing video thumbnail & uploading live wallpaper...",
                (false, true) => "Saving live wallpaper with your custom thumbnail...",
                (false, false) => "Preparing verified thumbnail & saving live wallpaper...",
            };
            up_bar.set_text(Some(initial_status));
            st_lbl.set_text(initial_status);

            let live_dir = paths_r.data_dir.join("live_wallpapers");
            let (tx, rx) = async_channel::bounded::<PublishUiEvent>(64);
            let tx_done = tx.clone();
            let id_worker = id.clone();
            let cancel_worker = cancel_flag.clone();
            let src_video_ui = src_video.clone();
            std::thread::Builder::new()
                .name("wallex-live-save".into())
                .spawn(move || {
                    let mut ckpt = existing_checkpoint;
                    let mut produced_auto_thumb: Option<PathBuf> = None;

                    let work = (|| -> Result<(LiveWallpaper, Option<LiveCloudUploadTimings>), String> {
                        if cancel_worker.load(Ordering::Relaxed) {
                            return Err("Publishing cancelled by user.".into());
                        }
                        if cloud_creds.is_some() && meta.file_size_bytes > 100 * 1024 * 1024 {
                            return Err(format!(
                                "Video is {} which exceeds the 100 MB online live-wallpaper limit. Uncheck Upload to Online Catalog to save locally.",
                                format_bytes(meta.file_size_bytes)
                            ));
                        }
                        std::fs::create_dir_all(&live_dir)
                            .map_err(|e| format!("Failed creating live_wallpapers folder: {e}"))?;
                        let ext = if meta.video_format == "WEBM" { "webm" } else { "mp4" };
                        let dest_video = live_dir.join(format!("{id_worker}.{ext}"));
                        let need_copy = dest_video != src_video
                            && std::fs::metadata(&dest_video)
                                .map(|m| m.len() != meta.file_size_bytes)
                                .unwrap_or(true);
                        let copied_via_link = if need_copy {
                            std::fs::hard_link(&src_video, &dest_video).is_ok()
                        } else {
                            true
                        };
                        if !copied_via_link && cloud_creds.is_none() {
                            let _ = tx.try_send(PublishUiEvent::Progress(
                                0.03,
                                "Staging video in local library...".into(),
                            ));
                            std::fs::copy(&src_video, &dest_video)
                                .map_err(|e| format!("Failed copying video to local library: {e}"))?;
                        }

                        if cancel_worker.load(Ordering::Relaxed) {
                            return Err("Publishing cancelled by user.".into());
                        }

                        let dest_thumb_base = live_dir.join(format!("{id_worker}_thumb"));
                        let dest_thumb_jpg = live_dir.join(format!("{id_worker}_thumb.jpg"));
                        let mut local_thumb_path = dest_thumb_jpg.clone();

                        if let Some(ct) = custom_thumb.as_ref() {
                            // STRICT CUSTOM THUMBNAIL PRIORITY: never touch FFmpeg
                            let _ = tx.try_send(PublishUiEvent::Progress(
                                0.06,
                                "Using selected custom thumbnail (skipping FFmpeg)...".into(),
                            ));
                            let custom_key = format!("custom:{}", ct.display());
                            let prep = prepare_custom_thumbnail_for_upload(
                                ct,
                                &dest_thumb_base,
                                5 * 1024 * 1024,
                            )?;
                            local_thumb_path = prep.path.clone();
                            if ckpt.thumb_source_key != custom_key {
                                ckpt.thumb_source_key = custom_key;
                                ckpt.thumbnail_url = None;
                                ckpt.imagekit_thumbnail_id = None;
                            }
                            ckpt.prepared_thumb_path = Some(prep.path);
                            ckpt.prepared_thumb_ext = Some(prep.file_ext.to_string());
                            ckpt.prepared_thumb_mime = Some(prep.mime_type.to_string());
                        } else {
                            let auto_key = format!("auto:{}", src_video.display());
                            if ckpt.thumb_source_key != auto_key {
                                ckpt.thumb_source_key = auto_key;
                                ckpt.thumbnail_url = None;
                                ckpt.imagekit_thumbnail_id = None;
                                ckpt.prepared_thumb_path = None;
                            }
                            if is_valid_thumbnail_file(&dest_thumb_jpg) {
                                ckpt.prepared_thumb_path = Some(dest_thumb_jpg.clone());
                                ckpt.prepared_thumb_ext = Some("jpg".to_string());
                                ckpt.prepared_thumb_mime = Some("image/jpeg".to_string());
                                produced_auto_thumb = Some(dest_thumb_jpg.clone());
                            } else if let Some(cached) =
                                cached_auto_thumb.as_ref().filter(|p| is_valid_thumbnail_file(p))
                            {
                                let _ = tx.try_send(PublishUiEvent::Progress(
                                    0.08,
                                    "Reusing already generated preview thumbnail...".into(),
                                ));
                                std::fs::copy(cached, &dest_thumb_jpg).map_err(|e| {
                                    format!("Failed staging cached preview thumbnail: {e}")
                                })?;
                                ckpt.prepared_thumb_path = Some(dest_thumb_jpg.clone());
                                ckpt.prepared_thumb_ext = Some("jpg".to_string());
                                ckpt.prepared_thumb_mime = Some("image/jpeg".to_string());
                                produced_auto_thumb = Some(dest_thumb_jpg.clone());
                            } else if cloud_creds.is_none() {
                                // Local-only save needs the thumbnail extracted before saving
                                let _ = tx.try_send(PublishUiEvent::Progress(
                                    0.05,
                                    "Extracting non-black video thumbnail frame...".into(),
                                ));
                                generate_video_thumbnail_with_options(
                                    &dest_video,
                                    &dest_thumb_jpg,
                                    Some(&cancel_worker),
                                    Duration::from_secs(45),
                                )?;
                                ckpt.prepared_thumb_path = Some(dest_thumb_jpg.clone());
                                ckpt.prepared_thumb_ext = Some("jpg".to_string());
                                ckpt.prepared_thumb_mime = Some("image/jpeg".to_string());
                                produced_auto_thumb = Some(dest_thumb_jpg.clone());
                            }
                        }

                        let created_at = format!(
                            "{}",
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0)
                        );

                        let (final_video_url, final_thumb_url, cloud_timings) =
                            if let Some((api_url, tok)) = cloud_creds {
                                let tx_prog = tx.clone();
                                let prog_cb: Arc<dyn Fn(f64, &str) + Send + Sync> =
                                    Arc::new(move |frac, msg| {
                                        let _ = tx_prog.try_send(PublishUiEvent::Progress(
                                            frac,
                                            msg.to_string(),
                                        ));
                                    });
                                // Upload directly from src_video while staging dest_video concurrently if copy needed
                                let req = LiveCloudUploadRequest {
                                    id: id_worker.clone(),
                                    title: title.clone(),
                                    description: desc.clone(),
                                    local_video_path: src_video.clone(),
                                    custom_thumbnail_path: custom_thumb.clone(),
                                    category_slug: cat_slug.clone(),
                                    duration_secs: meta.duration_secs,
                                    width: meta.width,
                                    height: meta.height,
                                    file_size_bytes: meta.file_size_bytes,
                                    video_format: meta.video_format.clone(),
                                    has_audio: meta.has_audio,
                                    audio_allowed,
                                    published,
                                    created_at: created_at.clone(),
                                };
                                let (copy_res, upload_res) = std::thread::scope(|s| {
                                    let h_copy = if !copied_via_link {
                                        let sv_c = src_video.clone();
                                        let dv_c = dest_video.clone();
                                        Some(s.spawn(move || {
                                            std::fs::copy(&sv_c, &dv_c)
                                                .map(|_| ())
                                                .map_err(|e| format!("Failed copying video to local library: {e}"))
                                        }))
                                    } else {
                                        None
                                    };
                                    let up_r = upload_live_wallpaper_to_cloud_with_options(
                                        &api_url,
                                        &tok,
                                        &req,
                                        &mut ckpt,
                                        Some(&cancel_worker),
                                        Some(prog_cb),
                                    );
                                    let cp_r = h_copy
                                        .map(|h| h.join().unwrap_or_else(|_| Err("Local copy panicked".into())))
                                        .unwrap_or(Ok(()));
                                    (cp_r, up_r)
                                });
                                let up = upload_res?;
                                copy_res?;
                                if custom_thumb.is_none() && !is_valid_thumbnail_file(&dest_thumb_jpg) {
                                    if let Some(gen_p) = ckpt.prepared_thumb_path.as_ref() {
                                        if gen_p.is_file() && std::fs::copy(gen_p, &dest_thumb_jpg).is_ok() {
                                            let _ = std::fs::remove_file(gen_p);
                                            ckpt.prepared_thumb_path = Some(dest_thumb_jpg.clone());
                                            produced_auto_thumb = Some(dest_thumb_jpg.clone());
                                        }
                                    }
                                }
                                (up.video_url, up.thumbnail_url, Some(up.timings))
                            } else {
                                if !is_valid_thumbnail_file(&local_thumb_path) {
                                    return Err(
                                        "Thumbnail verification failed; save aborted.".into(),
                                    );
                                }
                                let _ = tx.try_send(PublishUiEvent::Progress(
                                    1.0,
                                    "Saved to local library.".into(),
                                ));
                                (
                                    dest_video.to_string_lossy().to_string(),
                                    local_thumb_path.to_string_lossy().to_string(),
                                    None,
                                )
                            };

                        let lw = LiveWallpaper {
                            id: id_worker,
                            title,
                            description: desc,
                            video_url: final_video_url,
                            thumbnail_url: final_thumb_url,
                            category_slug: cat_slug,
                            duration_secs: meta.duration_secs,
                            width: meta.width,
                            height: meta.height,
                            file_size_bytes: meta.file_size_bytes,
                            video_format: meta.video_format,
                            has_audio: meta.has_audio,
                            audio_allowed,
                            published,
                            is_favorite: false,
                            last_used_at: None,
                            created_at,
                            is_test_entry: false,
                            is_viewed: false,
                        };
                        Ok((lw, cloud_timings))
                    })();

                    let _ = tx_done.send_blocking(PublishUiEvent::Finished {
                        res: work,
                        checkpoint: ckpt,
                        generated_auto_thumb: produced_auto_thumb,
                    });
                })
                .ok();

            let sv_u = sv.clone();
            let st_t_u = st_t.clone();
            let st_auto_u = st_auto.clone();
            let pub_busy_u = pub_busy.clone();
            let pub_c_u = pub_c.clone();
            let pub_ckpt_u = pub_ckpt.clone();
            let st_l_u = st_lbl.clone();
            let te_u = te.clone();
            let de_u = de.clone();
            let storage_u = storage_r.clone();
            let rb_u = rb.clone();
            let om_u = om.clone();
            let sb_u = sb.clone();
            let cpb_u = cpb.clone();
            let up_bar_u = up_bar.clone();
            let pv_u = pv_btn.clone();
            let pt_u = pt_btn.clone();
            let clr_u = clr_btn.clone();
            let tp_u = tp_pic.clone();
            let ti_u = ti_lbl.clone();
            let live_dir_ui = paths_r.data_dir.join("live_wallpapers");
            let id_ui = id.clone();
            glib::spawn_future_local(async move {
                while let Ok(ev) = rx.recv().await {
                    match ev {
                        PublishUiEvent::Progress(frac, msg) => {
                            up_bar_u.set_visible(true);
                            up_bar_u.set_fraction(frac.clamp(0.0, 1.0));
                            up_bar_u.set_text(Some(&msg));
                            st_l_u.set_text(&msg);
                        }
                        PublishUiEvent::Finished {
                            res,
                            checkpoint,
                            generated_auto_thumb,
                        } => {
                            pub_busy_u.set(false);
                            *pub_c_u.borrow_mut() = None;
                            cpb_u.set_visible(false);
                            pv_u.set_sensitive(true);
                            pt_u.set_sensitive(true);
                            clr_u.set_sensitive(true);
                            if let Some(auto_p) = generated_auto_thumb {
                                if st_t_u.borrow().is_none() && is_valid_thumbnail_file(&auto_p) {
                                    *st_auto_u.borrow_mut() =
                                        Some((src_video_ui.clone(), auto_p.clone()));
                                    tp_u.set_file(Some(&gio::File::for_path(&auto_p)));
                                }
                            }
                            match res {
                                Ok((lw, cloud_timings)) => {
                                    let thumb_local = checkpoint
                                        .prepared_thumb_path
                                        .clone()
                                        .unwrap_or_else(|| {
                                            live_dir_ui.join(format!("{}_thumb.jpg", lw.id))
                                        });
                                    match storage_u.upsert_live_wallpaper(&lw) {
                                        Ok(()) => {
                                            let title_done = lw.title.clone();
                                            let local_dir_video = live_dir_ui.join(format!(
                                                "{}.{}",
                                                lw.id,
                                                if lw.video_format == "WEBM" {
                                                    "webm"
                                                } else {
                                                    "mp4"
                                                }
                                            ));
                                            let _ = storage_u.record_live_download(
                                                &crate::wallpaper::LiveDownloadRecord {
                                                    wallpaper_id: lw.id.clone(),
                                                    title: lw.title.clone(),
                                                    local_video_path: local_dir_video
                                                        .to_string_lossy()
                                                        .to_string(),
                                                    local_thumbnail_path: thumb_local
                                                        .to_string_lossy()
                                                        .to_string(),
                                                    file_size_bytes: lw.file_size_bytes,
                                                    created_at: std::time::SystemTime::now()
                                                        .duration_since(std::time::UNIX_EPOCH)
                                                        .map(|d| d.as_secs() as i64)
                                                        .unwrap_or(0),
                                                },
                                            );
                                            st_l_u.set_text(&if let Some(tm) = cloud_timings {
                                                format!(
                                                    "Uploaded '{title_done}' in {:.2}s (thumbGen {}ms · auth {}ms · thumbUp {}ms · videoUp {}ms ({:.2} MB/s) · D1 {}ms)",
                                                    tm.total_ms as f64 / 1000.0,
                                                    tm.thumb_gen_ms,
                                                    tm.auth_ms,
                                                    tm.thumb_upload_ms,
                                                    tm.video_upload_ms,
                                                    tm.avg_upload_mbps,
                                                    tm.d1_register_ms
                                                )
                                            } else {
                                                format!("Saved live wallpaper '{title_done}' to local library cleanly.")
                                            });
                                            te_u.set_text("");
                                            de_u.set_text("");
                                            *sv_u.borrow_mut() = None;
                                            *st_t_u.borrow_mut() = None;
                                            *st_auto_u.borrow_mut() = None;
                                            *pub_ckpt_u.borrow_mut() = None;
                                            clr_u.set_visible(false);
                                            up_bar_u.set_visible(false);
                                            sb_u.set_label("Save & Register Live Wallpaper");
                                            tp_u.set_paintable(
                                                Option::<&gtk4::gdk::Paintable>::None,
                                            );
                                            ti_u.set_text("Thumbnail Preview: Auto-generated non-black frame appears here once a video is chosen.");
                                            sb_u.set_sensitive(false);
                                            rb_u();
                                            om_u();
                                        }
                                        Err(e) => {
                                            *pub_ckpt_u.borrow_mut() =
                                                Some((id_ui.clone(), checkpoint));
                                            sb_u.set_label("Retry Publish");
                                            sb_u.set_sensitive(true);
                                            st_l_u.set_text(&format!("Database error: {e}"));
                                        }
                                    }
                                }
                                Err(e) => {
                                    // Preserve staged_video, staged_thumb, and partial upload checkpoint for Retry
                                    let has_partial = checkpoint.thumbnail_url.is_some()
                                        || checkpoint.video_url.is_some()
                                        || checkpoint.prepared_thumb_path.is_some();
                                    *pub_ckpt_u.borrow_mut() =
                                        Some((id_ui.clone(), checkpoint));
                                    if want_cloud || has_partial {
                                        sb_u.set_label("Retry Publish");
                                    }
                                    if e.to_ascii_lowercase().contains("cancel") {
                                        up_bar_u.set_text(Some("Cancelled — click Retry Publish to resume"));
                                        st_l_u.set_text(
                                            "Publishing cancelled. Selected files and any uploaded parts were preserved.",
                                        );
                                    } else {
                                        up_bar_u.set_text(Some("Failed — click Retry Publish"));
                                        st_l_u.set_text(&format!("Error (not saved): {e}"));
                                    }
                                    sb_u.set_sensitive(true);
                                }
                            }
                            break;
                        }
                    }
                }
            });
        });
    }

    let bulk_card = build_bulk_live_upload_card(
        storage.clone(),
        paths.clone(),
        dynamic_categories.clone(),
        preview_ctrl.clone(),
        rebuild_list.clone(),
        on_mutated.clone(),
    );
    bulk_card_slot.append(&bulk_card);

    root
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BulkItemStage {
    Scanning,
    Ready,
    Duplicate,
    TooLarge,
    Invalid,
    Uploading,
    Succeeded,
    Failed,
    Cancelled,
}

struct BulkLiveRow {
    job_id: String,
    video_path: PathBuf,
    content_id: Option<String>,
    meta: Option<VideoMetadata>,
    stage: BulkItemStage,
    custom_thumb: Option<PathBuf>,
    auto_thumb: Option<PathBuf>,
    checkpoint: LiveCloudUploadCheckpoint,
    custom_cat: Cell<bool>,
    title_entry: gtk4::Entry,
    desc_entry: gtk4::Entry,
    cat_dd: gtk4::DropDown,
    thumb_pic: gtk4::Picture,
    meta_lbl: gtk4::Label,
    status_badge: gtk4::Label,
    progress_bar: gtk4::ProgressBar,
    detail_lbl: gtk4::Label,
    pick_thumb_btn: gtk4::Button,
    auto_thumb_btn: gtk4::Button,
    retry_btn: gtk4::Button,
    remove_btn: gtk4::Button,
    row_widget: gtk4::Box,
}

struct BulkLiveState {
    next_seq: u64,
    scanning: bool,
    uploading: bool,
    scan_cancel: Option<Arc<AtomicBool>>,
    upload_cancel: Option<Arc<AtomicBool>>,
    items: Vec<BulkLiveRow>,
    rows_box: gtk4::Box,
    summary_badge: gtk4::Label,
    status_lbl: gtk4::Label,
    overall_bar: gtk4::ProgressBar,
    add_folder_btn: gtk4::Button,
    publish_btn: gtk4::Button,
    retry_failed_btn: gtk4::Button,
    cancel_btn: gtk4::Button,
    clear_btn: gtk4::Button,
    batch_cat_dd: gtk4::DropDown,
    batch_audio_chk: gtk4::CheckButton,
    batch_publish_chk: gtk4::CheckButton,
    batch_cloud_chk: gtk4::CheckButton,
}

fn live_title_from_filename(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Live Wallpaper");
    let clean: String = stem
        .replace(['_', '-', '.'], " ")
        .split_whitespace()
        .map(|w| {
            let mut ch = w.chars();
            match ch.next() {
                Some(f) => format!("{}{}", f.to_uppercase(), ch.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() {
        "Live Wallpaper".to_string()
    } else {
        clean
    }
}

fn sync_bulk_controls(st: &BulkLiveState) {
    let total = st.items.len();
    let total_bytes: u64 = st
        .items
        .iter()
        .filter_map(|i| i.meta.as_ref().map(|m| m.file_size_bytes))
        .sum();
    let cloud = st.batch_cloud_chk.is_active();
    let ready_or_failed = st
        .items
        .iter()
        .filter(|i| {
            let eligible_stage = matches!(
                i.stage,
                BulkItemStage::Ready | BulkItemStage::Failed | BulkItemStage::Cancelled
            ) || (!cloud && i.stage == BulkItemStage::TooLarge);
            eligible_stage
                && (!cloud
                    || i.meta
                        .as_ref()
                        .map(|m| m.file_size_bytes <= 100 * 1024 * 1024)
                        .unwrap_or(false))
        })
        .count();
    let failed_count = st
        .items
        .iter()
        .filter(|i| matches!(i.stage, BulkItemStage::Failed | BulkItemStage::Cancelled))
        .count();

    st.summary_badge.set_text(&if total == 0 {
        "No folder queued".to_string()
    } else {
        format!(
            "{total} video{} · {}",
            if total == 1 { "" } else { "s" },
            format_bytes(total_bytes)
        )
    });
    st.publish_btn.set_label(&if ready_or_failed > 0 {
        format!("Publish Batch ({ready_or_failed})")
    } else {
        "Publish Batch".to_string()
    });
    st.retry_failed_btn.set_label(&if failed_count > 0 {
        format!("Retry Failed ({failed_count})")
    } else {
        "Retry Failed".to_string()
    });
    let busy = st.uploading;
    st.publish_btn.set_sensitive(!busy && !st.scanning && ready_or_failed > 0);
    st.retry_failed_btn.set_sensitive(!busy && !st.scanning && failed_count > 0);
    st.clear_btn.set_sensitive(!busy && total > 0);
    st.add_folder_btn.set_sensitive(!busy);
    st.cancel_btn.set_visible(st.uploading || st.scanning);
    st.cancel_btn.set_sensitive(st.uploading || st.scanning);
}

fn build_bulk_live_upload_card(
    storage: SqliteStorage,
    paths: AppPaths,
    dynamic_categories: Rc<RefCell<Vec<(String, String)>>>,
    preview_ctrl: MediaPreviewController,
    rebuild_list: Rc<dyn Fn()>,
    on_mutated: Rc<dyn Fn()>,
) -> gtk4::Box {
    let card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .build();
    card.add_css_class("admin-card");

    let hdr_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let hdr = gtk4::Label::new(Some("Bulk Live Wallpaper Upload (Add Folder)"));
    hdr.set_xalign(0.0);
    hdr.set_hexpand(true);
    hdr.add_css_class("title-4");
    let summary_badge = gtk4::Label::new(Some("No folder queued"));
    summary_badge.add_css_class("badge-chip");
    hdr_row.append(&hdr);
    hdr_row.append(&summary_badge);
    card.append(&hdr_row);

    let action_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let add_folder_btn = gtk4::Button::with_label("Add Folder...");
    add_folder_btn.add_css_class("pill-accent");
    let clear_btn = gtk4::Button::with_label("Clear Queue");
    clear_btn.add_css_class("pill-btn");
    clear_btn.set_sensitive(false);
    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let cancel_btn = gtk4::Button::with_label("Cancel");
    cancel_btn.add_css_class("pill-btn");
    cancel_btn.set_visible(false);
    let retry_failed_btn = gtk4::Button::with_label("Retry Failed");
    retry_failed_btn.add_css_class("pill-btn");
    retry_failed_btn.set_sensitive(false);
    let publish_btn = gtk4::Button::with_label("Publish Batch");
    publish_btn.add_css_class("pill-accent");
    publish_btn.set_sensitive(false);

    action_row.append(&add_folder_btn);
    action_row.append(&clear_btn);
    action_row.append(&spacer);
    action_row.append(&retry_failed_btn);
    action_row.append(&cancel_btn);
    action_row.append(&publish_btn);
    card.append(&action_row);

    let opts_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let cat_labels_owned: Vec<String> = dynamic_categories
        .borrow()
        .iter()
        .map(|(_, n)| n.clone())
        .collect();
    let cat_labels: Vec<&str> = cat_labels_owned.iter().map(String::as_str).collect();
    let batch_cat_dd = gtk4::DropDown::from_strings(&cat_labels);
    batch_cat_dd.set_selected(0);
    let batch_audio_chk = gtk4::CheckButton::with_label("Allow Audio");
    batch_audio_chk.set_active(true);
    let batch_publish_chk = gtk4::CheckButton::with_label("Publish Immediately");
    batch_publish_chk.set_active(true);
    let batch_cloud_chk = gtk4::CheckButton::with_label("Upload to Online Catalog (Cloudflare)");
    batch_cloud_chk.set_active(true);

    opts_row.append(&gtk4::Label::new(Some("Batch Category:")));
    opts_row.append(&batch_cat_dd);
    opts_row.append(&batch_audio_chk);
    opts_row.append(&batch_publish_chk);
    opts_row.append(&batch_cloud_chk);
    card.append(&opts_row);

    let overall_bar = gtk4::ProgressBar::builder()
        .show_text(true)
        .visible(false)
        .hexpand(true)
        .build();
    let status_lbl = gtk4::Label::new(Some(
        "Click Add Folder to queue MP4 / WebM videos, inspect auto-generated previews, edit metadata, and publish in parallel.",
    ));
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    status_lbl.add_css_class("caption");
    card.append(&overall_bar);
    card.append(&status_lbl);

    let rows_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    card.append(&rows_box);

    let state = Rc::new(RefCell::new(BulkLiveState {
        next_seq: 1,
        scanning: false,
        uploading: false,
        scan_cancel: None,
        upload_cancel: None,
        items: Vec::new(),
        rows_box,
        summary_badge,
        status_lbl,
        overall_bar,
        add_folder_btn: add_folder_btn.clone(),
        publish_btn: publish_btn.clone(),
        retry_failed_btn: retry_failed_btn.clone(),
        cancel_btn: cancel_btn.clone(),
        clear_btn: clear_btn.clone(),
        batch_cat_dd: batch_cat_dd.clone(),
        batch_audio_chk,
        batch_publish_chk,
        batch_cloud_chk: batch_cloud_chk.clone(),
    }));

    // Propagate batch common category changes to uncustomized rows
    {
        let st_c = state.clone();
        batch_cat_dd.connect_selected_notify(move |dd| {
            let sel = dd.selected();
            let guard = st_c.borrow();
            for item in guard.items.iter() {
                if !item.custom_cat.get() {
                    item.cat_dd.set_selected(sel);
                }
            }
        });
    }
    {
        let st_c = state.clone();
        batch_cloud_chk.connect_toggled(move |_| {
            let guard = st_c.borrow();
            sync_bulk_controls(&guard);
        });
    }

    // Batch execution closure (used by Publish Batch, Retry Failed, and per-row Retry)
    let launch_batch: Rc<dyn Fn(Option<Vec<String>>, bool)> = {
        let st_b = state.clone();
        let cats_b = dynamic_categories.clone();
        let storage_b = storage.clone();
        let paths_b = paths.clone();
        let rebuild_b = rebuild_list;
        let on_mut_b = on_mutated;
        Rc::new(move |only_job_ids: Option<Vec<String>>, failed_only: bool| {
            let (want_cloud, audio_allowed, published, jobs, total_bytes) = {
                let mut guard = st_b.borrow_mut();
                if guard.uploading || guard.scanning {
                    return;
                }
                let want_cloud = guard.batch_cloud_chk.is_active();
                let audio_allowed = guard.batch_audio_chk.is_active();
                let published = guard.batch_publish_chk.is_active();
                let cats_list = cats_b.borrow().clone();
                let live_dir = paths_b.data_dir.join("live_wallpapers");

                let mut jobs = Vec::new();
                let mut selected_ids = Vec::new();
                for item in guard.items.iter() {
                    if let Some(ref filter) = only_job_ids {
                        if !filter.contains(&item.job_id) {
                            continue;
                        }
                    }
                    let eligible = if failed_only {
                        matches!(item.stage, BulkItemStage::Failed | BulkItemStage::Cancelled)
                    } else {
                        matches!(
                            item.stage,
                            BulkItemStage::Ready | BulkItemStage::Failed | BulkItemStage::Cancelled
                        ) || (!want_cloud && item.stage == BulkItemStage::TooLarge)
                    };
                    if !eligible {
                        continue;
                    }
                    let (Some(meta), Some(cid)) = (item.meta.as_ref(), item.content_id.as_ref()) else {
                        continue;
                    };
                    if want_cloud && meta.file_size_bytes > 100 * 1024 * 1024 {
                        continue;
                    }
                    let title = {
                        let t = item.title_entry.text().trim().to_string();
                        if t.is_empty() {
                            live_title_from_filename(&item.video_path)
                        } else {
                            t
                        }
                    };
                    let desc = item.desc_entry.text().trim().to_string();
                    let cat_slug = cats_list
                        .get(item.cat_dd.selected() as usize)
                        .map(|(s, _)| s.clone())
                        .unwrap_or_else(|| "abstract".to_string());
                    let created_at = format!(
                        "{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0)
                    );
                    let mut ckpt = item.checkpoint.clone();
                    if item.custom_thumb.is_none() {
                        if let Some(ref auto_p) = item.auto_thumb {
                            if is_valid_thumbnail_file(auto_p) && ckpt.prepared_thumb_path.is_none() {
                                ckpt.thumb_source_key = format!("auto:{}", item.video_path.display());
                                ckpt.prepared_thumb_path = Some(auto_p.clone());
                                ckpt.prepared_thumb_ext = Some("jpg".to_string());
                                ckpt.prepared_thumb_mime = Some("image/jpeg".to_string());
                            }
                        }
                    }

                    selected_ids.push(item.job_id.clone());
                    jobs.push(LiveBatchJobSpec {
                        job_id: item.job_id.clone(),
                        req: LiveCloudUploadRequest {
                            id: cid.clone(),
                            title,
                            description: desc,
                            local_video_path: item.video_path.clone(),
                            custom_thumbnail_path: item.custom_thumb.clone(),
                            category_slug: cat_slug,
                            duration_secs: meta.duration_secs,
                            width: meta.width,
                            height: meta.height,
                            file_size_bytes: meta.file_size_bytes,
                            video_format: meta.video_format.clone(),
                            has_audio: meta.has_audio,
                            audio_allowed,
                            published,
                            created_at,
                        },
                        checkpoint: ckpt,
                        upload_to_cloud: want_cloud,
                        local_live_dir: live_dir.clone(),
                    });
                }

                if jobs.is_empty() {
                    guard.status_lbl.set_text("No eligible videos to publish.");
                    return;
                }

                let total_bytes: u64 = jobs.iter().map(|j| j.req.file_size_bytes).sum();
                for item in guard.items.iter_mut() {
                    if selected_ids.contains(&item.job_id) {
                        item.stage = BulkItemStage::Uploading;
                        item.progress_bar.set_fraction(0.02);
                        item.status_badge.set_text("Queued");
                        item.status_badge.remove_css_class("badge-chip-demo");
                        item.status_badge.remove_css_class("badge-chip-live");
                        item.detail_lbl.set_text("Waiting for live worker slot...");
                        item.retry_btn.set_visible(false);
                        item.remove_btn.set_sensitive(false);
                        item.pick_thumb_btn.set_sensitive(false);
                        item.auto_thumb_btn.set_sensitive(false);
                        item.title_entry.set_sensitive(false);
                        item.desc_entry.set_sensitive(false);
                        item.cat_dd.set_sensitive(false);
                    }
                }
                (want_cloud, audio_allowed, published, jobs, total_bytes)
            };

            let (api_url, tok_opt) = if want_cloud {
                match DesktopKeyring.load_admin_token() {
                    Ok(Some(t)) if !t.is_empty() => {
                        let url = DesktopKeyring
                            .load_api_url()
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| DEFAULT_WALLEX_API_URL.to_string());
                        (url, Some(t))
                    }
                    Ok(_) => {
                        let mut guard = st_b.borrow_mut();
                        for item in guard.items.iter_mut() {
                            if item.stage == BulkItemStage::Uploading {
                                item.stage = BulkItemStage::Failed;
                                item.status_badge.set_text("Token Needed");
                                item.remove_btn.set_sensitive(true);
                                item.pick_thumb_btn.set_sensitive(true);
                                item.auto_thumb_btn.set_sensitive(true);
                                item.title_entry.set_sensitive(true);
                                item.desc_entry.set_sensitive(true);
                                item.cat_dd.set_sensitive(true);
                            }
                        }
                        guard.status_lbl.set_text("Online upload blocked: save WALLEX_ADMIN_TOKEN in Wallpapers tab Keyring first.");
                        sync_bulk_controls(&guard);
                        return;
                    }
                    Err(e) => {
                        let mut guard = st_b.borrow_mut();
                        for item in guard.items.iter_mut() {
                            if item.stage == BulkItemStage::Uploading {
                                item.stage = BulkItemStage::Ready;
                                item.remove_btn.set_sensitive(true);
                                item.title_entry.set_sensitive(true);
                            }
                        }
                        guard.status_lbl.set_text(&format!("Keyring error: {e}"));
                        sync_bulk_controls(&guard);
                        return;
                    }
                }
            } else {
                (String::new(), None)
            };

            let cancel_flag = Arc::new(AtomicBool::new(false));
            let job_meta_map: HashMap<String, (LiveCloudUploadRequest, u64)> = jobs
                .iter()
                .map(|j| (j.job_id.clone(), (j.req.clone(), j.req.file_size_bytes)))
                .collect();
            let total_jobs = jobs.len();
            {
                let mut guard = st_b.borrow_mut();
                guard.uploading = true;
                guard.upload_cancel = Some(cancel_flag.clone());
                guard.overall_bar.set_visible(true);
                guard.overall_bar.set_fraction(0.02);
                guard.overall_bar.set_text(Some(&format!(
                    "Publishing {total_jobs} video{} ({MAX_PARALLEL_LIVE_UPLOADS} concurrent)...",
                    if total_jobs == 1 { "" } else { "s" }
                )));
                guard.status_lbl.set_text(&format!(
                    "Publishing {total_jobs} live wallpaper(s) ({})...",
                    format_bytes(total_bytes)
                ));
                sync_bulk_controls(&guard);
            }

            let rx = start_live_upload_batch_cancellable(
                api_url,
                tok_opt,
                jobs,
                Some(cancel_flag.clone()),
            );

            let st_ev = st_b.clone();
            let storage_ev = storage_b.clone();
            let paths_ev = paths_b.clone();
            let rebuild_ev = rebuild_b.clone();
            let on_mut_ev = on_mut_b.clone();
            let batch_started = Instant::now();
            let prog_map: Rc<RefCell<HashMap<String, (f64, u64)>>> =
                Rc::new(RefCell::new(HashMap::new()));
            let done_cnt = Rc::new(Cell::new(0usize));

            glib::spawn_future_local(async move {
                while let Ok(ev) = rx.recv().await {
                    match ev {
                        LiveBatchEvent::Progress {
                            job_id,
                            fraction,
                            message,
                            bytes_sent,
                            bytes_total: _,
                        } => {
                            prog_map.borrow_mut().insert(job_id.clone(), (fraction, bytes_sent));
                            let (sum_frac, sent_sum) = {
                                let m = prog_map.borrow();
                                (
                                    m.values().map(|v| v.0).sum::<f64>(),
                                    m.values().map(|v| v.1).sum::<u64>(),
                                )
                            };
                            let batch_frac = (sum_frac / total_jobs as f64).clamp(0.0, 0.99);
                            let batch_pct = (batch_frac * 100.0).round() as u32;
                            let elapsed_s = batch_started.elapsed().as_secs_f64().max(0.1);
                            let agg_bps = sent_sum as f64 / elapsed_s;
                            let rem_bytes = total_bytes.saturating_sub(sent_sum);
                            let eta = if agg_bps > 1024.0 {
                                Some((rem_bytes as f64 / agg_bps).ceil() as u64)
                            } else {
                                None
                            };

                            let guard = st_ev.borrow();
                            guard.overall_bar.set_fraction(batch_frac);
                            guard.overall_bar.set_text(Some(&format!(
                                "{} / {} ({batch_pct}%) · {} · ETA {}",
                                format_bytes(sent_sum.min(total_bytes)),
                                format_bytes(total_bytes),
                                format_speed_mbps(agg_bps),
                                format_eta_secs(eta)
                            )));
                            if let Some(item) = guard.items.iter().find(|i| i.job_id == job_id) {
                                item.progress_bar.set_fraction(fraction.clamp(0.0, 1.0));
                                let pct = (fraction * 100.0).round() as u32;
                                item.status_badge.set_text(&format!("{pct}%"));
                                item.detail_lbl.set_text(&message);
                            }
                        }
                        LiveBatchEvent::JobFinished {
                            job_id,
                            checkpoint,
                            result,
                            elapsed_ms,
                        } => {
                            done_cnt.set(done_cnt.get() + 1);
                            let mut any_saved = false;
                            let mut guard = st_ev.borrow_mut();
                            if let Some(item) = guard.items.iter_mut().find(|i| i.job_id == job_id) {
                                item.checkpoint = checkpoint;
                                item.remove_btn.set_sensitive(true);
                                item.pick_thumb_btn.set_sensitive(true);
                                item.auto_thumb_btn.set_sensitive(true);
                                item.title_entry.set_sensitive(true);
                                item.desc_entry.set_sensitive(true);
                                item.cat_dd.set_sensitive(true);

                                match result {
                                    Ok((video_url, thumb_url, timings_opt)) => {
                                        let Some((req_snap, fbytes)) = job_meta_map.get(&job_id).cloned() else {
                                            continue;
                                        };
                                        if let Some(e) = prog_map.borrow_mut().get_mut(&job_id) {
                                            *e = (1.0, fbytes);
                                        }
                                        let lw = LiveWallpaper {
                                            id: req_snap.id.clone(),
                                            title: req_snap.title.clone(),
                                            description: req_snap.description.clone(),
                                            video_url,
                                            thumbnail_url: thumb_url,
                                            category_slug: req_snap.category_slug.clone(),
                                            duration_secs: req_snap.duration_secs,
                                            width: req_snap.width,
                                            height: req_snap.height,
                                            file_size_bytes: req_snap.file_size_bytes,
                                            video_format: req_snap.video_format.clone(),
                                            has_audio: req_snap.has_audio,
                                            audio_allowed,
                                            published,
                                            is_favorite: false,
                                            last_used_at: None,
                                            created_at: req_snap.created_at.clone(),
                                            is_test_entry: false,
                                            is_viewed: false,
                                        };
                                        let live_dir = paths_ev.data_dir.join("live_wallpapers");
                                        let ext = if lw.video_format == "WEBM" { "webm" } else { "mp4" };
                                        let local_v = live_dir.join(format!("{}.{ext}", lw.id));
                                        let local_t = item
                                            .checkpoint
                                            .prepared_thumb_path
                                            .clone()
                                            .unwrap_or_else(|| live_dir.join(format!("{}_thumb.jpg", lw.id)));
                                        let _ = storage_ev.upsert_live_wallpaper(&lw);
                                        let _ = storage_ev.record_live_download(&crate::wallpaper::LiveDownloadRecord {
                                            wallpaper_id: lw.id.clone(),
                                            title: lw.title.clone(),
                                            local_video_path: local_v.to_string_lossy().to_string(),
                                            local_thumbnail_path: local_t.to_string_lossy().to_string(),
                                            file_size_bytes: lw.file_size_bytes,
                                            created_at: std::time::SystemTime::now()
                                                .duration_since(std::time::UNIX_EPOCH)
                                                .map(|d| d.as_secs() as i64)
                                                .unwrap_or(0),
                                        });
                                        item.stage = BulkItemStage::Succeeded;
                                        item.progress_bar.set_fraction(1.0);
                                        item.status_badge.remove_css_class("badge-chip-demo");
                                        item.status_badge.add_css_class("badge-chip-live");
                                        item.status_badge.set_text("Uploaded");
                                        item.retry_btn.set_visible(false);
                                        item.detail_lbl.set_text(&if let Some(tm) = timings_opt {
                                            format!(
                                                "Done in {:.2}s (thumbGen {}ms · auth {}ms · thumbUp {}ms · videoUp {}ms ({:.2} MB/s) · D1 {}ms)",
                                                tm.total_ms as f64 / 1000.0,
                                                tm.thumb_gen_ms,
                                                tm.auth_ms,
                                                tm.thumb_upload_ms,
                                                tm.video_upload_ms,
                                                tm.avg_upload_mbps,
                                                tm.d1_register_ms
                                            )
                                        } else {
                                            format!("Saved to local library in {:.2}s", elapsed_ms as f64 / 1000.0)
                                        });
                                        any_saved = true;
                                    }
                                    Err(err) => {
                                        let is_cancel = err.to_ascii_lowercase().contains("cancel");
                                        item.stage = if is_cancel {
                                            BulkItemStage::Cancelled
                                        } else {
                                            BulkItemStage::Failed
                                        };
                                        item.progress_bar.set_fraction(0.0);
                                        item.status_badge.remove_css_class("badge-chip-live");
                                        item.status_badge.add_css_class("badge-chip-demo");
                                        item.status_badge.set_text(if is_cancel { "Cancelled" } else { "Failed" });
                                        item.retry_btn.set_visible(true);
                                        let saved_note = if item.checkpoint.thumbnail_url.is_some()
                                            || item.checkpoint.video_url.is_some()
                                        {
                                            " · Uploaded part preserved for Retry"
                                        } else {
                                            ""
                                        };
                                        item.detail_lbl.set_text(&format!(
                                            "{err} ({:.2}s){saved_note}",
                                            elapsed_ms as f64 / 1000.0
                                        ));
                                    }
                                }
                            }
                            guard.status_lbl.set_text(&format!(
                                "Processed {}/{} videos...",
                                done_cnt.get(),
                                total_jobs
                            ));
                            drop(guard);
                            if any_saved {
                                rebuild_ev();
                                on_mut_ev();
                            }
                        }
                        LiveBatchEvent::BatchCompleted {
                            succeeded,
                            failed,
                            wall_ms,
                        } => {
                            let mut guard = st_ev.borrow_mut();
                            let was_cancelled = guard
                                .upload_cancel
                                .as_ref()
                                .map(|c| c.load(Ordering::Relaxed))
                                .unwrap_or(false);
                            // Reset any remaining Queued items that didn't start because of Cancel
                            for item in guard.items.iter_mut() {
                                if item.stage == BulkItemStage::Uploading {
                                    item.stage = if was_cancelled {
                                        BulkItemStage::Cancelled
                                    } else {
                                        BulkItemStage::Failed
                                    };
                                    item.status_badge.set_text(if was_cancelled { "Cancelled" } else { "Failed" });
                                    item.retry_btn.set_visible(true);
                                    item.remove_btn.set_sensitive(true);
                                    item.pick_thumb_btn.set_sensitive(true);
                                    item.auto_thumb_btn.set_sensitive(true);
                                    item.title_entry.set_sensitive(true);
                                    item.desc_entry.set_sensitive(true);
                                    item.cat_dd.set_sensitive(true);
                                }
                            }
                            guard.uploading = false;
                            guard.upload_cancel = None;
                            guard.overall_bar.set_fraction(if was_cancelled { 0.0 } else { 1.0 });
                            guard.overall_bar.set_text(Some(&if was_cancelled {
                                "Batch cancelled — click Retry Failed to resume".to_string()
                            } else {
                                format!("Completed in {:.2}s", wall_ms as f64 / 1000.0)
                            }));
                            guard.status_lbl.set_text(&if was_cancelled {
                                format!(
                                    "Batch cancelled after {:.2}s: {succeeded} uploaded, {failed} paused/failed.",
                                    wall_ms as f64 / 1000.0
                                )
                            } else {
                                format!(
                                    "Batch finished in {:.2}s: {succeeded} published, {failed} failed.",
                                    wall_ms as f64 / 1000.0
                                )
                            });
                            sync_bulk_controls(&guard);
                            break;
                        }
                    }
                }
            });
        })
    };

    // Add Folder button (scans folder & runs bounded 3-worker probe + fingerprint + auto-thumb preview)
    {
        let st_f = state.clone();
        let cats_f = dynamic_categories.clone();
        let storage_f = storage;
        let preview_f = preview_ctrl;
        let cache_dir_f = paths.cache_dir;
        let launch_f = launch_batch.clone();
        add_folder_btn.connect_clicked(move |btn| {
            let dlg = gtk4::FileDialog::builder()
                .title("Select Folder of Live Wallpapers (MP4 / WebM)")
                .modal(true)
                .build();
            let win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let st_i = st_f.clone();
            let cats_i = cats_f.clone();
            let stor_i = storage_f.clone();
            let prev_i = preview_f.clone();
            let cd_i = cache_dir_f.clone();
            let ln_i = launch_f.clone();
            dlg.select_folder(win.as_ref(), gio::Cancellable::NONE, move |res| {
                let Ok(folder) = res else { return };
                let Some(dir_path) = folder.path() else { return };

                #[allow(clippy::large_enum_variant)]
                enum ScanEvent {
                    FileScanned {
                        job_id: String,
                        video_path: PathBuf,
                        meta_res: Result<(VideoMetadata, String, bool), String>,
                        auto_thumb: Option<PathBuf>,
                    },
                    ScanDone {
                        scanned: usize,
                    },
                }

                let existing_ids: HashSet<String> = stor_i
                    .list_live_wallpapers(false)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|lw| lw.id)
                    .collect();

                let (supported, skipped) = collect_videos_in_folder(&dir_path);
                let mut skipped_msgs = Vec::new();
                for (sp, reason) in skipped.iter().take(3) {
                    let name = sp.file_name().and_then(|s| s.to_str()).unwrap_or("file");
                    skipped_msgs.push(format!("{name} ({reason})"));
                }

                if supported.is_empty() {
                    let guard = st_i.borrow();
                    guard.status_lbl.set_text(&if skipped.is_empty() {
                        format!("No video files found in {}.", dir_path.display())
                    } else {
                        format!(
                            "No supported MP4/WebM videos found. Skipped {} unsupported file(s): {}",
                            skipped.len(),
                            skipped_msgs.join(", ")
                        )
                    });
                    return;
                }

                let scan_cancel = Arc::new(AtomicBool::new(false));
                let mut scan_jobs: Vec<(String, PathBuf)> = Vec::new();
                {
                    let mut guard = st_i.borrow_mut();
                    if let Some(prev_c) = guard.scan_cancel.take() {
                        prev_c.store(true, Ordering::Relaxed);
                    }
                    guard.scanning = true;
                    guard.scan_cancel = Some(scan_cancel.clone());
                    let existing_paths: HashSet<PathBuf> =
                        guard.items.iter().map(|i| i.video_path.clone()).collect();
                    let batch_cat_sel = guard.batch_cat_dd.selected();
                    let cat_labels_owned: Vec<String> =
                        cats_i.borrow().iter().map(|(_, n)| n.clone()).collect();
                    let cat_strs: Vec<&str> = cat_labels_owned.iter().map(String::as_str).collect();

                    for vp in supported {
                        if existing_paths.contains(&vp) {
                            continue;
                        }
                        let seq = guard.next_seq;
                        guard.next_seq += 1;
                        let job_id = format!("live-q-{seq}");

                        let row_box = gtk4::Box::builder()
                            .orientation(gtk4::Orientation::Vertical)
                            .spacing(6)
                            .build();
                        row_box.add_css_class("admin-banner");

                        let top = gtk4::Box::builder()
                            .orientation(gtk4::Orientation::Horizontal)
                            .spacing(8)
                            .build();
                        let thumb_pic = gtk4::Picture::new();
                        thumb_pic.set_size_request(96, 54);
                        thumb_pic.set_content_fit(gtk4::ContentFit::Cover);
                        thumb_pic.set_overflow(gtk4::Overflow::Hidden);
                        thumb_pic.set_cursor_from_name(Some("pointer"));
                        thumb_pic.set_tooltip_text(Some("Click to preview video"));
                        {
                            let p_ctrl = prev_i.clone();
                            let v_path_s = vp.to_string_lossy().to_string();
                            let v_name = vp.file_name().and_then(|s| s.to_str()).unwrap_or("Video").to_string();
                            let cd_click = cd_i.clone();
                            let click = gtk4::GestureClick::new();
                            click.connect_released(move |g, _, _, _| {
                                let win = g.widget().and_then(|w| w.root()).and_then(|r| r.downcast::<gtk4::Window>().ok());
                                let vp_c = PathBuf::from(&v_path_s);
                                p_ctrl.open_live_preview(
                                    win.as_ref(),
                                    &format!("Preview — {v_name}"),
                                    &v_path_s,
                                    0,
                                    0,
                                    false,
                                    0.75,
                                    cd_click.clone(),
                                    Box::new(move || Ok(vp_c)),
                                    None,
                                );
                            });
                            thumb_pic.add_controller(click);
                        }

                        let meta_col = gtk4::Box::builder()
                            .orientation(gtk4::Orientation::Vertical)
                            .spacing(4)
                            .hexpand(true)
                            .build();
                        let title_entry = gtk4::Entry::builder()
                            .text(&live_title_from_filename(&vp))
                            .placeholder_text("Wallpaper Title")
                            .hexpand(true)
                            .build();
                        let desc_entry = gtk4::Entry::builder()
                            .placeholder_text("Description (optional)")
                            .hexpand(true)
                            .build();
                        let meta_lbl = gtk4::Label::new(Some(&format!(
                            "{} · Inspecting & generating thumbnail...",
                            vp.file_name().and_then(|s| s.to_str()).unwrap_or("video")
                        )));
                        meta_lbl.set_xalign(0.0);
                        meta_lbl.add_css_class("caption");
                        meta_col.append(&title_entry);
                        meta_col.append(&desc_entry);
                        meta_col.append(&meta_lbl);

                        let right_col = gtk4::Box::builder()
                            .orientation(gtk4::Orientation::Vertical)
                            .spacing(4)
                            .build();
                        let row_btns = gtk4::Box::builder()
                            .orientation(gtk4::Orientation::Horizontal)
                            .spacing(6)
                            .build();
                        let cat_dd = gtk4::DropDown::from_strings(&cat_strs);
                        cat_dd.set_selected(batch_cat_sel);
                        let pick_thumb_btn = gtk4::Button::with_label("Custom Thumb...");
                        pick_thumb_btn.add_css_class("pill-btn");
                        let auto_thumb_btn = gtk4::Button::with_label("Auto");
                        auto_thumb_btn.add_css_class("pill-btn");
                        auto_thumb_btn.set_visible(false);
                        let status_badge = gtk4::Label::new(Some("Scanning"));
                        status_badge.add_css_class("badge-chip");
                        let retry_btn = gtk4::Button::with_label("Retry");
                        retry_btn.add_css_class("pill-btn");
                        retry_btn.set_visible(false);
                        let remove_btn = gtk4::Button::from_icon_name("wallex-trash-symbolic");
                        remove_btn.add_css_class("icon-pill-btn");
                        remove_btn.set_tooltip_text(Some("Remove from batch"));
                        row_btns.append(&cat_dd);
                        row_btns.append(&pick_thumb_btn);
                        row_btns.append(&auto_thumb_btn);
                        row_btns.append(&status_badge);
                        row_btns.append(&retry_btn);
                        row_btns.append(&remove_btn);
                        right_col.append(&row_btns);

                        top.append(&thumb_pic);
                        top.append(&meta_col);
                        top.append(&right_col);

                        let progress_bar = gtk4::ProgressBar::new();
                        let detail_lbl = gtk4::Label::new(Some("Queued for probe & auto-thumbnail extraction"));
                        detail_lbl.set_xalign(0.0);
                        detail_lbl.set_wrap(true);
                        detail_lbl.add_css_class("caption");
                        detail_lbl.set_opacity(0.75);

                        row_box.append(&top);
                        row_box.append(&progress_bar);
                        row_box.append(&detail_lbl);

                        // Per-row event wiring
                        {
                            let st_r = st_i.clone();
                            let jid_r = job_id.clone();
                            cat_dd.connect_selected_notify(move |_| {
                                let guard = st_r.borrow();
                                if let Some(it) = guard.items.iter().find(|i| i.job_id == jid_r) {
                                    it.custom_cat.set(true);
                                }
                            });
                        }
                        {
                            let st_r = st_i.clone();
                            let jid_r = job_id.clone();
                            pick_thumb_btn.connect_clicked(move |b| {
                                let filter = gtk4::FileFilter::new();
                                filter.set_name(Some("Images (PNG, JPG, WebP)"));
                                for pat in ["*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP"] {
                                    filter.add_pattern(pat);
                                }
                                let filters = gio::ListStore::new::<gtk4::FileFilter>();
                                filters.append(&filter);
                                let dlg = gtk4::FileDialog::builder()
                                    .title("Select Custom Thumbnail for Video")
                                    .modal(true)
                                    .filters(&filters)
                                    .default_filter(&filter)
                                    .build();
                                let win = b.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
                                let st_c = st_r.clone();
                                let jid_c = jid_r.clone();
                                dlg.open(win.as_ref(), gio::Cancellable::NONE, move |res| {
                                    let Ok(file) = res else { return };
                                    let Some(p) = file.path() else { return };
                                    let tmp = std::env::temp_dir().join(format!(
                                        "wallex_bulk_custom_{}_{}.jpg",
                                        std::process::id(),
                                        jid_c
                                    ));
                                    match validate_and_normalize_thumbnail(&p, &tmp) {
                                        Ok((w, h)) => {
                                            let mut guard = st_c.borrow_mut();
                                            if let Some(it) = guard.items.iter_mut().find(|i| i.job_id == jid_c) {
                                                it.custom_thumb = Some(p.clone());
                                                it.checkpoint.thumb_source_key = format!("custom:{}", p.display());
                                                it.checkpoint.thumbnail_url = None;
                                                it.checkpoint.imagekit_thumbnail_id = None;
                                                it.thumb_pic.set_file(Some(&gio::File::for_path(&tmp)));
                                                it.auto_thumb_btn.set_visible(true);
                                                it.detail_lbl.set_text(&format!("Custom thumbnail ({w}×{h}) selected — FFmpeg skipped"));
                                            }
                                        }
                                        Err(e) => {
                                            let guard = st_c.borrow();
                                            if let Some(it) = guard.items.iter().find(|i| i.job_id == jid_c) {
                                                it.detail_lbl.set_text(&format!("Invalid thumbnail: {e}"));
                                            }
                                        }
                                    }
                                });
                            });
                        }
                        {
                            let st_r = st_i.clone();
                            let jid_r = job_id.clone();
                            auto_thumb_btn.connect_clicked(move |b| {
                                let mut guard = st_r.borrow_mut();
                                if let Some(it) = guard.items.iter_mut().find(|i| i.job_id == jid_r) {
                                    it.custom_thumb = None;
                                    it.checkpoint.thumbnail_url = None;
                                    it.checkpoint.imagekit_thumbnail_id = None;
                                    b.set_visible(false);
                                    if let Some(ref ap) = it.auto_thumb {
                                        it.thumb_pic.set_file(Some(&gio::File::for_path(ap)));
                                        it.detail_lbl.set_text("Reverted to automatic video thumbnail");
                                    } else {
                                        it.thumb_pic.set_paintable(Option::<&gtk4::gdk::Paintable>::None);
                                        it.detail_lbl.set_text("Will extract automatic thumbnail during upload");
                                    }
                                }
                            });
                        }
                        {
                            let ln_r = ln_i.clone();
                            let jid_r = job_id.clone();
                            retry_btn.connect_clicked(move |_| {
                                ln_r(Some(vec![jid_r.clone()]), true);
                            });
                        }
                        {
                            let st_r = st_i.clone();
                            let jid_r = job_id.clone();
                            remove_btn.connect_clicked(move |_| {
                                let mut guard = st_r.borrow_mut();
                                if guard.uploading {
                                    return;
                                }
                                if let Some(pos) = guard.items.iter().position(|i| i.job_id == jid_r) {
                                    let it = guard.items.remove(pos);
                                    guard.rows_box.remove(&it.row_widget);
                                    sync_bulk_controls(&guard);
                                }
                            });
                        }

                        guard.rows_box.append(&row_box);
                        guard.items.push(BulkLiveRow {
                            job_id: job_id.clone(),
                            video_path: vp.clone(),
                            content_id: None,
                            meta: None,
                            stage: BulkItemStage::Scanning,
                            custom_thumb: None,
                            auto_thumb: None,
                            checkpoint: LiveCloudUploadCheckpoint::default(),
                            custom_cat: Cell::new(false),
                            title_entry,
                            desc_entry,
                            cat_dd,
                            thumb_pic,
                            meta_lbl,
                            status_badge,
                            progress_bar,
                            detail_lbl,
                            pick_thumb_btn,
                            auto_thumb_btn,
                            retry_btn,
                            remove_btn,
                            row_widget: row_box,
                        });
                        scan_jobs.push((job_id, vp));
                    }

                    let skip_summary = if skipped.is_empty() {
                        String::new()
                    } else {
                        format!(
                            " · Skipped {} unsupported file(s): {}",
                            skipped.len(),
                            skipped_msgs.join(", ")
                        )
                    };
                    guard.status_lbl.set_text(&format!(
                        "Scanning {} video(s) & generating preview thumbnails...{skip_summary}",
                        scan_jobs.len()
                    ));
                    sync_bulk_controls(&guard);
                }

                if scan_jobs.is_empty() {
                    let mut guard = st_i.borrow_mut();
                    guard.scanning = false;
                    guard.scan_cancel = None;
                    guard.status_lbl.set_text("All supported videos from folder are already in batch queue.");
                    sync_bulk_controls(&guard);
                    return;
                }

                let total_to_scan = scan_jobs.len();
                let (tx_s, rx_s) = async_channel::bounded::<ScanEvent>(64);
                let cancel_bg = scan_cancel.clone();
                std::thread::Builder::new()
                    .name("wallex-live-folder-scan".into())
                    .spawn(move || {
                        let workers = scan_jobs.len().min(3).max(1);
                        let q = std::sync::Mutex::new(VecDeque::from(scan_jobs));
                        let pid = std::process::id();
                        std::thread::scope(|s| {
                            for _ in 0..workers {
                                s.spawn(|| loop {
                                    if cancel_bg.load(Ordering::Relaxed) {
                                        break;
                                    }
                                    let next = q.lock().ok().and_then(|mut g| g.pop_front());
                                    let Some((jid, vp)) = next else { break };
                                    let meta_res = probe_video_file_cancellable(&vp, Some(&cancel_bg))
                                        .and_then(|m| {
                                            let cid = compute_video_content_id(&vp, m.file_size_bytes)?;
                                            let is_dup = existing_ids.contains(&cid);
                                            Ok((m, cid, is_dup))
                                        });
                                    let auto_thumb = if meta_res.is_ok() && !cancel_bg.load(Ordering::Relaxed) {
                                        let tmp = std::env::temp_dir().join(format!(
                                            "wallex_bulk_prev_{pid}_{jid}.jpg"
                                        ));
                                        if generate_video_thumbnail_with_options(
                                            &vp,
                                            &tmp,
                                            Some(&cancel_bg),
                                            Duration::from_secs(30),
                                        )
                                        .is_ok()
                                        {
                                            Some(tmp)
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    };
                                    let _ = tx_s.send_blocking(ScanEvent::FileScanned {
                                        job_id: jid,
                                        video_path: vp,
                                        meta_res,
                                        auto_thumb,
                                    });
                                });
                            }
                        });
                        let _ = tx_s.send_blocking(ScanEvent::ScanDone {
                            scanned: total_to_scan,
                        });
                    })
                    .ok();

                let st_ui = st_i.clone();
                let skipped_count = skipped.len();
                glib::spawn_future_local(async move {
                    let mut dup_count = 0usize;
                    let mut large_count = 0usize;
                    let mut invalid_count = 0usize;
                    while let Ok(ev) = rx_s.recv().await {
                        match ev {
                            ScanEvent::FileScanned {
                                job_id,
                                video_path,
                                meta_res,
                                auto_thumb,
                            } => {
                                let mut guard = st_ui.borrow_mut();
                                if let Some(item) = guard.items.iter_mut().find(|i| i.job_id == job_id) {
                                    match meta_res {
                                        Ok((meta, cid, is_dup)) => {
                                            let too_large = meta.file_size_bytes > 100 * 1024 * 1024;
                                            if is_dup {
                                                dup_count += 1;
                                            }
                                            if too_large {
                                                large_count += 1;
                                            }
                                            item.meta_lbl.set_text(&format!(
                                                "{} · {}×{} · {:.1}s · {} · {} · {}",
                                                video_path.file_name().and_then(|s| s.to_str()).unwrap_or("video"),
                                                meta.width,
                                                meta.height,
                                                meta.duration_secs,
                                                format_bytes(meta.file_size_bytes),
                                                meta.video_format,
                                                if meta.has_audio { "Audio" } else { "Silent" }
                                            ));
                                            item.content_id = Some(cid);
                                            item.meta = Some(meta);
                                            if let Some(ref tp) = auto_thumb {
                                                if item.custom_thumb.is_none() {
                                                    item.thumb_pic.set_file(Some(&gio::File::for_path(tp)));
                                                }
                                                item.auto_thumb = Some(tp.clone());
                                            }
                                            if is_dup {
                                                item.stage = BulkItemStage::Duplicate;
                                                item.status_badge.set_text("Duplicate");
                                                item.detail_lbl.set_text("Already in catalog (skipped by duplicate check)");
                                            } else if too_large {
                                                item.stage = BulkItemStage::TooLarge;
                                                item.status_badge.add_css_class("badge-chip-demo");
                                                item.status_badge.set_text(">100 MB");
                                                item.detail_lbl.set_text("Exceeds 100 MB cloud limit (uncheck Cloudflare upload to save locally)");
                                            } else {
                                                item.stage = BulkItemStage::Ready;
                                                item.status_badge.set_text("Ready");
                                                item.detail_lbl.set_text(if auto_thumb.is_some() {
                                                    "Preview thumbnail ready · Ready to publish"
                                                } else {
                                                    "Metadata ready (choose custom thumb if auto preview failed)"
                                                });
                                            }
                                        }
                                        Err(e) => {
                                            invalid_count += 1;
                                            item.stage = BulkItemStage::Invalid;
                                            item.status_badge.add_css_class("badge-chip-demo");
                                            item.status_badge.set_text("Invalid");
                                            item.detail_lbl.set_text(&format!("Skipped: {e}"));
                                        }
                                    }
                                }
                                sync_bulk_controls(&guard);
                            }
                            ScanEvent::ScanDone { scanned } => {
                                let mut guard = st_ui.borrow_mut();
                                guard.scanning = false;
                                guard.scan_cancel = None;
                                guard.status_lbl.set_text(&format!(
                                    "Ready: {scanned} video(s) scanned · {dup_count} duplicate · {large_count} >100MB · {invalid_count} invalid · {skipped_count} unsupported skipped."
                                ));
                                sync_bulk_controls(&guard);
                                break;
                            }
                        }
                    }
                });
            });
        });
    }

    // Batch control buttons
    {
        let ln = launch_batch.clone();
        publish_btn.connect_clicked(move |_| ln(None, false));
    }
    {
        let ln = launch_batch;
        retry_failed_btn.connect_clicked(move |_| ln(None, true));
    }
    {
        let st_c = state.clone();
        cancel_btn.connect_clicked(move |b| {
            let guard = st_c.borrow();
            if let Some(c) = guard.scan_cancel.as_ref() {
                c.store(true, Ordering::Relaxed);
            }
            if let Some(c) = guard.upload_cancel.as_ref() {
                c.store(true, Ordering::Relaxed);
            }
            b.set_sensitive(false);
            guard.status_lbl.set_text("Cancelling batch operation...");
        });
    }
    {
        let st_c = state;
        clear_btn.connect_clicked(move |_| {
            let mut guard = st_c.borrow_mut();
            if guard.uploading {
                return;
            }
            if let Some(c) = guard.scan_cancel.take() {
                c.store(true, Ordering::Relaxed);
            }
            guard.scanning = false;
            while let Some(ch) = guard.rows_box.first_child() {
                guard.rows_box.remove(&ch);
            }
            guard.items.clear();
            guard.overall_bar.set_visible(false);
            guard.status_lbl.set_text("Batch queue cleared.");
            sync_bulk_controls(&guard);
        });
    }

    card
}

fn resolve_admin_live_video_path(lw: &LiveWallpaper, live_dir: &std::path::Path) -> Result<PathBuf, String> {
    let direct = PathBuf::from(&lw.video_url);
    if direct.is_file() {
        return Ok(direct);
    }
    let ext = if lw.video_format.eq_ignore_ascii_case("WEBM") {
        "webm"
    } else {
        "mp4"
    };
    let _ = std::fs::create_dir_all(live_dir);
    let cached = live_dir.join(format!("{}.{ext}", lw.id));
    if cached.is_file() {
        return Ok(cached);
    }
    if lw.video_url.starts_with("https://") || lw.video_url.starts_with("http://") {
        let mut resp = shared_http_agent()
            .get(&lw.video_url)
            .config()
            .timeout_global(Some(Duration::from_secs(120)))
            .build()
            .call()
            .map_err(|e| format!("Failed downloading video: {e}"))?;
        if !(200..300).contains(&resp.status().as_u16()) {
            return Err(format!("HTTP {} downloading video", resp.status().as_u16()));
        }
        let mut bytes = Vec::new();
        Read::read_to_end(
            &mut Read::take(resp.body_mut().as_reader(), 120 * 1024 * 1024),
            &mut bytes,
        )
        .map_err(|e| format!("Failed reading video body: {e}"))?;
        let tmp = cached.with_extension("part");
        std::fs::write(&tmp, &bytes).map_err(|e| format!("Failed caching preview video: {e}"))?;
        std::fs::rename(&tmp, &cached).map_err(|e| format!("Failed finalizing preview video: {e}"))?;
        return Ok(cached);
    }
    Err(format!("Video file unavailable: {}", lw.video_url))
}
