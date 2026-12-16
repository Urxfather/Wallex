use crate::backend::cloudflare_catalog::DEFAULT_WALLEX_API_URL;
use crate::live::attach_live_thumbnail;
use crate::services::{
    delete_remote_live_wallpaper, generate_video_thumbnail, probe_video_file,
    update_remote_live_wallpaper, upload_live_wallpaper_to_cloud, validate_and_normalize_thumbnail,
    DesktopKeyring, LiveCloudUploadRequest, VideoMetadata,
};
use crate::storage::SqliteStorage;
use crate::utils::crypto::sha256_hex;
use crate::utils::diagnostics::format_bytes;
use crate::utils::paths::AppPaths;
use crate::wallpaper::LiveWallpaper;
use adw::prelude::*;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

pub fn build_admin_live_wallpapers_panel(
    storage: SqliteStorage,
    paths: AppPaths,
    dynamic_categories: Rc<RefCell<Vec<(String, String)>>>,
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

    let hdr = gtk4::Label::new(Some("Upload Live Wallpaper (MP4 / WebM)"));
    hdr.set_xalign(0.0);
    hdr.add_css_class("title-4");
    form_card.append(&hdr);

    let picker_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let pick_video_btn = gtk4::Button::with_label("Select Video (MP4 / WebM)...");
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
    let status_lbl = gtk4::Label::new(Some(
        "Select an MP4 or WebM file to extract resolution, duration, audio track, and thumbnail.",
    ));
    status_lbl.set_xalign(0.0);
    status_lbl.set_hexpand(true);
    status_lbl.set_wrap(true);
    status_lbl.add_css_class("caption");
    action_row.append(&save_btn);
    action_row.append(&status_lbl);
    form_card.append(&action_row);

    root.append(&form_card);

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

    let rebuild_list: Rc<dyn Fn()> = {
        let storage_c = storage.clone();
        let list_c = list_box.clone();
        let cats_c = dynamic_categories.clone();
        let on_mut_c = on_mutated.clone();
        let hdr_c = list_hdr.clone();
        let paths_c = paths.clone();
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

                row.append(&toggle_pub_btn);
                row.append(&edit_btn);
                row.append(&del_btn);
                list_c.append(&row);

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

    // Pick Video (async probe + automatic non-black thumbnail preview)
    {
        let sv = staged_video.clone();
        let st_t = staged_thumb.clone();
        let sl = selected_lbl.clone();
        let st_lbl = status_lbl.clone();
        let sb = save_btn.clone();
        let pb = preview_btn.clone();
        let te = title_entry.clone();
        let tp_pic = thumb_preview.clone();
        let ti_lbl = thumb_info_lbl.clone();
        pick_video_btn.connect_clicked(move |btn| {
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
            let sl_i = sl.clone();
            let st_i = st_lbl.clone();
            let sb_i = sb.clone();
            let pb_i = pb.clone();
            let te_i = te.clone();
            let tp_i = tp_pic.clone();
            let ti_i = ti_lbl.clone();
            dlg.open(win.as_ref(), gio::Cancellable::NONE, move |res| {
                let Ok(file) = res else { return };
                let Some(path) = file.path() else { return };
                st_i.set_text("Inspecting video & extracting preview thumbnail...");
                sb_i.set_sensitive(false);
                pb_i.set_sensitive(false);

                let (tx, rx) = async_channel::bounded::<(Result<VideoMetadata, String>, Option<PathBuf>, Option<String>)>(1);
                let p_bg = path.clone();
                let custom_selected = st_t_i.borrow().is_some();
                std::thread::spawn(move || {
                    let meta_res = probe_video_file(&p_bg);
                    let (preview_p, thumb_err) = if meta_res.is_ok() && !custom_selected {
                        let tmp = std::env::temp_dir().join(format!(
                            "wallex_admin_vpreview_{}.jpg",
                            std::process::id()
                        ));
                        match generate_video_thumbnail(&p_bg, &tmp) {
                            Ok(()) => (Some(tmp), None),
                            Err(e) => (None, Some(e)),
                        }
                    } else {
                        (None, None)
                    };
                    let _ = tx.send_blocking((meta_res, preview_p, thumb_err));
                });

                let sv_ui = sv_i.clone();
                let sl_ui = sl_i.clone();
                let st_ui = st_i.clone();
                let sb_ui = sb_i.clone();
                let pb_ui = pb_i.clone();
                let te_ui = te_i.clone();
                let tp_ui = tp_i.clone();
                let ti_ui = ti_i.clone();
                glib::spawn_future_local(async move {
                    let Ok((meta_res, preview_p, thumb_err)) = rx.recv().await else {
                        return;
                    };
                    match meta_res {
                        Ok(meta) => {
                            let fname = path
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or("Live Wallpaper")
                                .replace(['_', '-'], " ");
                            if te_ui.text().trim().is_empty() {
                                te_ui.set_text(&fname);
                            }
                            sl_ui.set_text(&format!(
                                "{} ({}×{}, {:.1}s, {}, {})",
                                path.file_name().and_then(|s| s.to_str()).unwrap_or("video"),
                                meta.width,
                                meta.height,
                                meta.duration_secs,
                                format_bytes(meta.file_size_bytes),
                                if meta.has_audio { "Has Audio" } else { "Silent" }
                            ));
                            if let Some(pp) = preview_p {
                                tp_ui.set_file(Some(&gio::File::for_path(&pp)));
                                ti_ui.set_text("Auto-generated preview thumbnail ready.");
                                st_ui.set_text("Video and automatic thumbnail ready to save or upload.");
                            } else if let Some(err) = thumb_err {
                                tp_ui.set_paintable(Option::<&gtk4::gdk::Paintable>::None);
                                ti_ui.set_text(&format!("Auto-thumbnail issue: {err}"));
                                st_ui.set_text(&format!("Auto-thumbnail failed: {err}. Select a custom thumbnail or fix the video."));
                            } else {
                                st_ui.set_text("Video validated with your selected custom thumbnail.");
                            }
                            *sv_ui.borrow_mut() = Some((path, meta));
                            sb_ui.set_sensitive(true);
                            pb_ui.set_sensitive(true);
                        }
                        Err(e) => {
                            st_ui.set_text(&format!("Invalid video: {e}"));
                            *sv_ui.borrow_mut() = None;
                            sb_ui.set_sensitive(false);
                            pb_ui.set_sensitive(false);
                        }
                    }
                });
            });
        });
    }

    // Pick custom thumbnail (validated & previewed immediately)
    {
        let st_t = staged_thumb.clone();
        let st_lbl = status_lbl.clone();
        let tp_pic = thumb_preview.clone();
        let ti_lbl = thumb_info_lbl.clone();
        let clr_btn = clear_thumb_btn.clone();
        pick_thumb_btn.connect_clicked(move |btn| {
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("Images (PNG, JPG, WebP)"));
            for pat in ["*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP"] {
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
            let st_l2 = st_lbl.clone();
            let tp2 = tp_pic.clone();
            let ti2 = ti_lbl.clone();
            let clr2 = clr_btn.clone();
            dlg.open(win.as_ref(), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res {
                    if let Some(p) = file.path() {
                        let tmp_check = std::env::temp_dir().join(format!(
                            "wallex_admin_custom_preview_{}.jpg",
                            std::process::id()
                        ));
                        match validate_and_normalize_thumbnail(&p, &tmp_check) {
                            Ok((w, h)) => {
                                tp2.set_file(Some(&gio::File::for_path(&tmp_check)));
                                ti2.set_text(&format!(
                                    "Custom thumbnail ({}×{}): {}",
                                    w,
                                    h,
                                    p.file_name().and_then(|s| s.to_str()).unwrap_or("image")
                                ));
                                st_l2.set_text(&format!("Custom thumbnail validated ({}×{}).", w, h));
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

    // Clear Custom Thumbnail (revert to automatic video frame)
    {
        let sv = staged_video.clone();
        let st_t = staged_thumb.clone();
        let st_lbl = status_lbl.clone();
        let tp_pic = thumb_preview.clone();
        let ti_lbl = thumb_info_lbl.clone();
        let clr_btn = clear_thumb_btn.clone();
        clr_btn.connect_clicked(move |btn| {
            *st_t.borrow_mut() = None;
            btn.set_visible(false);
            if let Some((path, _)) = sv.borrow().clone() {
                let tmp = std::env::temp_dir().join(format!(
                    "wallex_admin_vpreview_{}.jpg",
                    std::process::id()
                ));
                match generate_video_thumbnail(&path, &tmp) {
                    Ok(()) => {
                        tp_pic.set_file(Some(&gio::File::for_path(&tmp)));
                        ti_lbl.set_text("Reverted to automatic video thumbnail.");
                        st_lbl.set_text("Using automatic video thumbnail.");
                    }
                    Err(e) => {
                        tp_pic.set_paintable(Option::<&gtk4::gdk::Paintable>::None);
                        ti_lbl.set_text(&format!("Auto-thumbnail issue: {e}"));
                        st_lbl.set_text(&format!("Auto-thumbnail failed: {e}"));
                    }
                }
            } else {
                tp_pic.set_paintable(Option::<&gtk4::gdk::Paintable>::None);
                ti_lbl.set_text("Thumbnail Preview: Auto-generated non-black frame appears here once a video is chosen.");
            }
        });
    }

    // Preview video before publishing
    {
        let sv = staged_video.clone();
        preview_btn.connect_clicked(move |btn| {
            let Some((path, _)) = sv.borrow().clone() else {
                return;
            };
            let parent = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let win = adw::Window::builder()
                .title("Admin Live Video Preview")
                .default_width(720)
                .default_height(460)
                .modal(true)
                .build();
            if let Some(p) = parent.as_ref() {
                win.set_transient_for(Some(p));
            }
            let media = gtk4::MediaFile::for_file(&gio::File::for_path(&path));
            media.set_loop(true);
            media.play();
            let vid = gtk4::Video::for_media_stream(Some(&media));
            vid.set_autoplay(true);
            vid.set_loop(true);
            win.set_content(Some(&vid));
            let m2 = media.clone();
            win.connect_close_request(move |_| {
                m2.pause();
                glib::Propagation::Proceed
            });
            win.present();
        });
    }

    // Save & Register (with strict non-blank thumbnail verification & optional Cloudflare upload)
    {
        let sv = staged_video.clone();
        let st_t = staged_thumb.clone();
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
        let clr_btn = clear_thumb_btn.clone();
        let tp_pic = thumb_preview.clone();
        let ti_lbl = thumb_info_lbl.clone();
        save_btn.connect_clicked(move |btn| {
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

            btn.set_sensitive(false);
            st_lbl.set_text(if want_cloud {
                "Generating thumbnail & uploading live wallpaper to catalog..."
            } else {
                "Generating verified thumbnail & saving live wallpaper..."
            });

            let live_dir = paths_r.data_dir.join("live_wallpapers");
            let (tx, rx) = async_channel::bounded::<Result<(LiveWallpaper, bool), String>>(1);
            std::thread::Builder::new()
                .name("wallex-live-save".into())
                .spawn(move || {
                    let res = (|| -> Result<(LiveWallpaper, bool), String> {
                        std::fs::create_dir_all(&live_dir)
                            .map_err(|e| format!("Failed creating live_wallpapers folder: {e}"))?;
                        let hash_seed = sha256_hex(
                            format!("{}:{}", src_video.display(), meta.file_size_bytes).as_bytes(),
                        );
                        let id = format!("live-{}", &hash_seed[..12]);
                        let ext = if meta.video_format == "WEBM" { "webm" } else { "mp4" };
                        let dest_video = live_dir.join(format!("{id}.{ext}"));
                        if dest_video != src_video {
                            std::fs::copy(&src_video, &dest_video)
                                .map_err(|e| format!("Failed copying video to local library: {e}"))?;
                        }

                        let dest_thumb = live_dir.join(format!("{id}_thumb.jpg"));
                        if let Some(ct) = custom_thumb.as_ref() {
                            validate_and_normalize_thumbnail(ct, &dest_thumb)?;
                        } else {
                            generate_video_thumbnail(&dest_video, &dest_thumb)?;
                        }
                        if !dest_thumb.is_file()
                            || std::fs::metadata(&dest_thumb).map(|m| m.len() == 0).unwrap_or(true)
                        {
                            return Err("Thumbnail generation produced an empty file; upload aborted.".into());
                        }

                        let created_at = format!(
                            "{}",
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0)
                        );

                        let (final_video_url, final_thumb_url, uploaded_cloud) =
                            if let Some((api_url, tok)) = cloud_creds {
                                let up = upload_live_wallpaper_to_cloud(
                                    &api_url,
                                    &tok,
                                    &LiveCloudUploadRequest {
                                        id: id.clone(),
                                        title: title.clone(),
                                        description: desc.clone(),
                                        local_video_path: dest_video.clone(),
                                        custom_thumbnail_path: Some(dest_thumb.clone()),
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
                                    },
                                )?;
                                (up.video_url, up.thumbnail_url, true)
                            } else {
                                (
                                    dest_video.to_string_lossy().to_string(),
                                    dest_thumb.to_string_lossy().to_string(),
                                    false,
                                )
                            };

                        let lw = LiveWallpaper {
                            id,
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
                        };
                        Ok((lw, uploaded_cloud))
                    })();
                    let _ = tx.send_blocking(res);
                })
                .ok();

            let sv_u = sv.clone();
            let st_t_u = st_t.clone();
            let st_l_u = st_lbl.clone();
            let te_u = te.clone();
            let de_u = de.clone();
            let storage_u = storage_r.clone();
            let rb_u = rb.clone();
            let om_u = om.clone();
            let sb_u = sb.clone();
            let clr_u = clr_btn.clone();
            let tp_u = tp_pic.clone();
            let ti_u = ti_lbl.clone();
            let live_dir_ui = paths_r.data_dir.join("live_wallpapers");
            glib::spawn_future_local(async move {
                let Ok(res) = rx.recv().await else {
                    sb_u.set_sensitive(true);
                    return;
                };
                match res {
                    Ok((lw, uploaded_cloud)) => {
                        match storage_u.upsert_live_wallpaper(&lw) {
                            Ok(()) => {
                                let title_done = lw.title.clone();
                                let local_dir_video = live_dir_ui
                                    .join(format!(
                                        "{}.{}",
                                        lw.id,
                                        if lw.video_format == "WEBM" { "webm" } else { "mp4" }
                                    ));
                                let local_dir_thumb = live_dir_ui
                                    .join(format!("{}_thumb.jpg", lw.id));
                                let _ = storage_u.record_live_download(&crate::wallpaper::LiveDownloadRecord {
                                    wallpaper_id: lw.id.clone(),
                                    title: lw.title.clone(),
                                    local_video_path: local_dir_video.to_string_lossy().to_string(),
                                    local_thumbnail_path: local_dir_thumb.to_string_lossy().to_string(),
                                    file_size_bytes: lw.file_size_bytes,
                                    created_at: std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map(|d| d.as_secs() as i64)
                                        .unwrap_or(0),
                                });
                                st_l_u.set_text(&if uploaded_cloud {
                                    format!("Uploaded '{title_done}' to Wallex cloud catalog & local library.")
                                } else {
                                    format!("Saved live wallpaper '{title_done}' to local library cleanly.")
                                });
                                te_u.set_text("");
                                de_u.set_text("");
                                *sv_u.borrow_mut() = None;
                                *st_t_u.borrow_mut() = None;
                                clr_u.set_visible(false);
                                tp_u.set_paintable(Option::<&gtk4::gdk::Paintable>::None);
                                ti_u.set_text("Thumbnail Preview: Auto-generated non-black frame appears here once a video is chosen.");
                                sb_u.set_sensitive(false);
                                rb_u();
                                om_u();
                            }
                            Err(e) => {
                                sb_u.set_sensitive(true);
                                st_l_u.set_text(&format!("Database error: {e}"));
                            }
                        }
                    }
                    Err(e) => {
                        sb_u.set_sensitive(true);
                        st_l_u.set_text(&format!("Error (not saved): {e}"));
                    }
                }
            });
        });
    }

    root
}
