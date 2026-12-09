use crate::services::{generate_video_thumbnail, probe_video_file, VideoMetadata};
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
    let preview_btn = gtk4::Button::with_label("Preview Video");
    preview_btn.add_css_class("pill-btn");
    preview_btn.set_sensitive(false);
    let selected_lbl = gtk4::Label::new(Some("No video selected"));
    selected_lbl.set_xalign(0.0);
    selected_lbl.set_hexpand(true);
    selected_lbl.add_css_class("caption");
    picker_row.append(&pick_video_btn);
    picker_row.append(&pick_thumb_btn);
    picker_row.append(&preview_btn);
    picker_row.append(&selected_lbl);
    form_card.append(&picker_row);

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

    meta_row.append(&gtk4::Label::new(Some("Category:")));
    meta_row.append(&category_dd);
    meta_row.append(&audio_allowed_chk);
    meta_row.append(&publish_now_chk);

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
                let tp = PathBuf::from(&lw.thumbnail_url);
                if tp.is_file() {
                    pic.set_file(Some(&gio::File::for_path(&tp)));
                }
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
                    let id_p = lw.id.clone();
                    let next_p = !lw.published;
                    let om = on_mut_c.clone();
                    toggle_pub_btn.connect_clicked(move |b| {
                        if st_p.set_live_wallpaper_published(&id_p, next_p).is_ok() {
                            b.set_label(if next_p { "Unpublish" } else { "Publish" });
                            om();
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
                        }
                    });
                }
            }
        })
    };

    rebuild_list();

    // Pick Video
    {
        let sv = staged_video.clone();
        let sl = selected_lbl.clone();
        let st_lbl = status_lbl.clone();
        let sb = save_btn.clone();
        let pb = preview_btn.clone();
        let te = title_entry.clone();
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
            let sl_i = sl.clone();
            let st_i = st_lbl.clone();
            let sb_i = sb.clone();
            let pb_i = pb.clone();
            let te_i = te.clone();
            dlg.open(win.as_ref(), gio::Cancellable::NONE, move |res| {
                let Ok(file) = res else { return };
                let Some(path) = file.path() else { return };
                match probe_video_file(&path) {
                    Ok(meta) => {
                        let fname = path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Live Wallpaper")
                            .replace(['_', '-'], " ");
                        if te_i.text().trim().is_empty() {
                            te_i.set_text(&fname);
                        }
                        sl_i.set_text(&format!(
                            "{} ({}×{}, {:.1}s, {}, {})",
                            path.file_name().and_then(|s| s.to_str()).unwrap_or("video"),
                            meta.width,
                            meta.height,
                            meta.duration_secs,
                            format_bytes(meta.file_size_bytes),
                            if meta.has_audio { "Has Audio" } else { "Silent" }
                        ));
                        st_i.set_text("Video validated. Ready to preview or save.");
                        *sv_i.borrow_mut() = Some((path, meta));
                        sb_i.set_sensitive(true);
                        pb_i.set_sensitive(true);
                    }
                    Err(e) => {
                        st_i.set_text(&format!("Invalid video: {e}"));
                        *sv_i.borrow_mut() = None;
                        sb_i.set_sensitive(false);
                        pb_i.set_sensitive(false);
                    }
                }
            });
        });
    }

    // Pick custom thumbnail
    {
        let st_t = staged_thumb.clone();
        let st_lbl = status_lbl.clone();
        pick_thumb_btn.connect_clicked(move |btn| {
            let dlg = gtk4::FileDialog::builder()
                .title("Select Custom Thumbnail Image")
                .modal(true)
                .build();
            let win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let st_t2 = st_t.clone();
            let st_l2 = st_lbl.clone();
            dlg.open(win.as_ref(), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res {
                    if let Some(p) = file.path() {
                        st_l2.set_text(&format!("Custom thumbnail selected: {}", p.display()));
                        *st_t2.borrow_mut() = Some(p);
                    }
                }
            });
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

    // Save & Register
    {
        let sv = staged_video.clone();
        let st_t = staged_thumb.clone();
        let st_lbl = status_lbl.clone();
        let te = title_entry.clone();
        let de = desc_entry.clone();
        let cd = category_dd.clone();
        let ac = audio_allowed_chk.clone();
        let pc = publish_now_chk.clone();
        let cats_r = dynamic_categories.clone();
        let storage_r = storage.clone();
        let paths_r = paths.clone();
        let rb = rebuild_list.clone();
        let om = on_mutated.clone();
        save_btn.connect_clicked(move |_| {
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

            let live_dir = paths_r.data_dir.join("live_wallpapers");
            let _ = std::fs::create_dir_all(&live_dir);
            let hash_seed = sha256_hex(
                format!("{}:{}", src_video.display(), meta.file_size_bytes).as_bytes(),
            );
            let id = format!("live-{}", &hash_seed[..12]);
            let ext = if meta.video_format == "WEBM" {
                "webm"
            } else {
                "mp4"
            };
            let dest_video = live_dir.join(format!("{id}.{ext}"));
            if let Err(e) = std::fs::copy(&src_video, &dest_video) {
                st_lbl.set_text(&format!("Failed copying video to local library: {e}"));
                return;
            }

            let dest_thumb = live_dir.join(format!("{id}_thumb.jpg"));
            if let Some(custom_t) = st_t.borrow().as_ref() {
                let _ = std::fs::copy(custom_t, &dest_thumb);
            } else if let Err(e) = generate_video_thumbnail(&dest_video, &dest_thumb) {
                st_lbl.set_text(&format!("Warning: thumbnail generation failed ({e})"));
            }

            let lw = LiveWallpaper {
                id,
                title: title.clone(),
                description: desc,
                video_url: dest_video.to_string_lossy().to_string(),
                thumbnail_url: if dest_thumb.is_file() {
                    dest_thumb.to_string_lossy().to_string()
                } else {
                    String::new()
                },
                category_slug: cat_slug,
                duration_secs: meta.duration_secs,
                width: meta.width,
                height: meta.height,
                file_size_bytes: meta.file_size_bytes,
                video_format: meta.video_format,
                has_audio: meta.has_audio,
                audio_allowed: ac.is_active(),
                published: pc.is_active(),
                is_favorite: false,
                last_used_at: None,
                created_at: format!(
                    "{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0)
                ),
                is_test_entry: false,
            };

            match storage_r.upsert_live_wallpaper(&lw) {
                Ok(()) => {
                    st_lbl.set_text(&format!("Saved live wallpaper '{title}' cleanly."));
                    te.set_text("");
                    de.set_text("");
                    *sv.borrow_mut() = None;
                    *st_t.borrow_mut() = None;
                    rb();
                    om();
                }
                Err(e) => st_lbl.set_text(&format!("Database error: {e}")),
            }
        });
    }

    root
}
