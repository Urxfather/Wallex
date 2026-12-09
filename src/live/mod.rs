pub mod renderer;

use crate::services::{LivePlaybackManager, LivePlaybackState};
use crate::storage::{SettingsStore, SqliteStorage};
use crate::utils::diagnostics::format_bytes;
use crate::utils::paths::AppPaths;
use crate::wallpaper::{
    CategoryInfo, LiveAudioMode, LiveDownloadRecord, LivePlaybackQuality, LiveWallpaper,
};
use adw::prelude::*;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveFilterTab {
    All,
    Favorites,
    Recent,
    Downloaded,
}

#[derive(Clone)]
pub struct LiveWallpapersDashboard {
    pub root: gtk4::ScrolledWindow,
    flow: gtk4::FlowBox,
    status_badge: gtk4::Label,
    stop_btn: gtk4::Button,
    audio_dd: gtk4::DropDown,
    mute_btn: gtk4::ToggleButton,
    volume_scale: gtk4::Scale,
    audio_hint_lbl: gtk4::Label,
    quality_dd: gtk4::DropDown,
    pause_fs_chk: gtk4::CheckButton,
    pause_lock_chk: gtk4::CheckButton,
    pause_bat_chk: gtk4::CheckButton,
    restore_login_chk: gtk4::CheckButton,
    search_entry: gtk4::SearchEntry,
    category_dd: gtk4::DropDown,
    items: Rc<RefCell<Vec<LiveWallpaper>>>,
    categories: Rc<RefCell<Vec<(String, String)>>>,
    downloaded_ids: Rc<RefCell<HashSet<String>>>,
    active_tab: Rc<RefCell<LiveFilterTab>>,
    storage: SqliteStorage,
    settings_store: SettingsStore,
    live_mgr: LivePlaybackManager,
    on_toast: Rc<dyn Fn(&str)>,
}

impl LiveWallpapersDashboard {
    pub fn new(
        storage: SqliteStorage,
        settings_store: SettingsStore,
        live_mgr: LivePlaybackManager,
        _paths: AppPaths,
        on_toast: Rc<dyn Fn(&str)>,
    ) -> Self {
        let outer = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(14)
            .margin_top(14)
            .margin_bottom(28)
            .margin_start(18)
            .margin_end(18)
            .build();

        let cur = settings_store.get().live_wallpaper;

        // 1. Playback & Audio Control Card
        let ctrl_card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .build();
        ctrl_card.add_css_class("admin-card");

        let top_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        let hdr_lbl = gtk4::Label::new(Some("Live Wallpaper Playback & Audio"));
        hdr_lbl.set_xalign(0.0);
        hdr_lbl.set_hexpand(true);
        hdr_lbl.add_css_class("title-4");

        let status_badge = gtk4::Label::new(Some("Stopped"));
        status_badge.add_css_class("badge-chip");

        let stop_btn = gtk4::Button::with_label("Stop & Restore Static");
        stop_btn.add_css_class("pill-btn");
        stop_btn.set_sensitive(cur.active_live_wallpaper_id.is_some());

        top_row.append(&hdr_lbl);
        top_row.append(&status_badge);
        top_row.append(&stop_btn);
        ctrl_card.append(&top_row);

        // Audio controls row
        let audio_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        let audio_dd =
            gtk4::DropDown::from_strings(&["Without Audio (Silent)", "With Audio"]);
        audio_dd.set_selected(cur.audio_mode.index());

        let mute_btn = gtk4::ToggleButton::with_label(if cur.muted { "Muted" } else { "Unmuted" });
        mute_btn.add_css_class("pill-btn");
        mute_btn.set_active(cur.muted);
        mute_btn.set_sensitive(cur.audio_mode == LiveAudioMode::WithAudio);

        let volume_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 100.0, 5.0);
        volume_scale.set_size_request(140, -1);
        volume_scale.set_draw_value(true);
        volume_scale.set_value((cur.volume * 100.0).round());
        volume_scale.set_sensitive(cur.audio_mode == LiveAudioMode::WithAudio && !cur.muted);

        let audio_hint_lbl = gtk4::Label::new(Some(if cur.audio_mode == LiveAudioMode::WithoutAudio {
            "Silent mode active (default). Videos play without sound."
        } else {
            "With Audio selected (used when video includes an audio track)."
        }));
        audio_hint_lbl.set_xalign(0.0);
        audio_hint_lbl.set_hexpand(true);
        audio_hint_lbl.set_wrap(true);
        audio_hint_lbl.add_css_class("caption");
        audio_hint_lbl.set_opacity(0.78);

        audio_row.append(&gtk4::Label::new(Some("Audio:")));
        audio_row.append(&audio_dd);
        audio_row.append(&mute_btn);
        audio_row.append(&gtk4::Label::new(Some("Vol:")));
        audio_row.append(&volume_scale);
        audio_row.append(&audio_hint_lbl);
        ctrl_card.append(&audio_row);

        // Performance & Power row
        let perf_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        let quality_dd = gtk4::DropDown::from_strings(&[
            "Auto (GPU Preferred)",
            "High (Hardware Decode)",
            "Balanced",
            "Power Saver",
        ]);
        quality_dd.set_selected(cur.playback_quality.index());

        let pause_fs_chk = gtk4::CheckButton::with_label("Pause on Fullscreen");
        pause_fs_chk.set_active(cur.pause_on_fullscreen);
        let pause_lock_chk = gtk4::CheckButton::with_label("Pause on Lock");
        pause_lock_chk.set_active(cur.pause_on_lock);
        let pause_bat_chk = gtk4::CheckButton::with_label("Pause on Battery");
        pause_bat_chk.set_active(cur.pause_on_battery);
        let restore_login_chk = gtk4::CheckButton::with_label("Restore on Login");
        restore_login_chk.set_active(cur.restore_on_login);

        perf_row.append(&gtk4::Label::new(Some("Quality:")));
        perf_row.append(&quality_dd);
        perf_row.append(&pause_fs_chk);
        perf_row.append(&pause_lock_chk);
        perf_row.append(&pause_bat_chk);
        perf_row.append(&restore_login_chk);
        ctrl_card.append(&perf_row);

        outer.append(&ctrl_card);

        // 2. Filter & Search Bar
        let filter_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let tab_all = gtk4::ToggleButton::with_label("All");
        let tab_fav = gtk4::ToggleButton::with_label("Favorites");
        let tab_rec = gtk4::ToggleButton::with_label("Recent");
        let tab_dl = gtk4::ToggleButton::with_label("Downloaded");
        tab_all.set_active(true);
        tab_fav.set_group(Some(&tab_all));
        tab_rec.set_group(Some(&tab_all));
        tab_dl.set_group(Some(&tab_all));
        for b in [&tab_all, &tab_fav, &tab_rec, &tab_dl] {
            b.add_css_class("pill-btn");
            filter_row.append(b);
        }

        let category_dd = gtk4::DropDown::from_strings(&["All Categories"]);
        category_dd.set_selected(0);

        let search_entry = gtk4::SearchEntry::builder()
            .placeholder_text("Search live wallpapers...")
            .hexpand(true)
            .build();

        filter_row.append(&category_dd);
        filter_row.append(&search_entry);
        outer.append(&filter_row);

        // 3. Gallery Grid
        let flow = gtk4::FlowBox::builder()
            .valign(gtk4::Align::Start)
            .max_children_per_line(4)
            .min_children_per_line(1)
            .selection_mode(gtk4::SelectionMode::None)
            .row_spacing(14)
            .column_spacing(14)
            .homogeneous(true)
            .build();
        outer.append(&flow);

        let root = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&outer)
            .build();

        let dash = Self {
            root,
            flow,
            status_badge,
            stop_btn,
            audio_dd,
            mute_btn,
            volume_scale,
            audio_hint_lbl,
            quality_dd,
            pause_fs_chk,
            pause_lock_chk,
            pause_bat_chk,
            restore_login_chk,
            search_entry,
            category_dd,
            items: Rc::new(RefCell::new(Vec::new())),
            categories: Rc::new(RefCell::new(vec![("".to_string(), "All Categories".to_string())])),
            downloaded_ids: Rc::new(RefCell::new(HashSet::new())),
            active_tab: Rc::new(RefCell::new(LiveFilterTab::All)),
            storage,
            settings_store,
            live_mgr,
            on_toast,
        };

        dash.wire_controls(tab_all, tab_fav, tab_rec, tab_dl);
        dash.reload();
        dash
    }

    fn wire_controls(
        &self,
        tab_all: gtk4::ToggleButton,
        tab_fav: gtk4::ToggleButton,
        tab_rec: gtk4::ToggleButton,
        tab_dl: gtk4::ToggleButton,
    ) {
        let sync_audio_to_engine = {
            let d = self.clone();
            Rc::new(move || {
                let st = d.settings_store.get().live_wallpaper;
                if let Some(active_id) = st.active_live_wallpaper_id.as_deref() {
                    if let Some(lw) = d.items.borrow().iter().find(|x| x.id == active_id).cloned() {
                        d.live_mgr.update_live_audio(&st, lw.has_audio, lw.audio_allowed);
                    }
                }
            })
        };

        // Audio mode dropdown
        {
            let d = self.clone();
            let sync = sync_audio_to_engine.clone();
            self.audio_dd.connect_selected_notify(move |dd| {
                let mode = LiveAudioMode::from_index(dd.selected());
                let updated = d.settings_store.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| {
                    s.live_wallpaper.audio_mode = mode;
                    if mode == LiveAudioMode::WithoutAudio {
                        s.live_wallpaper.muted = true;
                    } else {
                        s.live_wallpaper.muted = false;
                    }
                }));
                if let Ok(s) = updated {
                    let is_audio = mode == LiveAudioMode::WithAudio;
                    d.mute_btn.set_sensitive(is_audio);
                    d.mute_btn.set_active(s.live_wallpaper.muted);
                    d.mute_btn
                        .set_label(if s.live_wallpaper.muted { "Muted" } else { "Unmuted" });
                    d.volume_scale
                        .set_sensitive(is_audio && !s.live_wallpaper.muted);
                    d.audio_hint_lbl.set_text(if is_audio {
                        "With Audio selected (used when video includes an audio track)."
                    } else {
                        "Silent mode active (default). Videos play without sound."
                    });
                    sync();
                }
            });
        }

        // Mute toggle
        {
            let d = self.clone();
            let sync = sync_audio_to_engine.clone();
            self.mute_btn.connect_toggled(move |btn| {
                let muted = btn.is_active();
                btn.set_label(if muted { "Muted" } else { "Unmuted" });
                let _ = d.settings_store.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| {
                    s.live_wallpaper.muted = muted;
                }));
                let is_audio = d.settings_store.get().live_wallpaper.audio_mode == LiveAudioMode::WithAudio;
                d.volume_scale.set_sensitive(is_audio && !muted);
                sync();
            });
        }

        // Volume scale
        {
            let d = self.clone();
            let sync = sync_audio_to_engine;
            self.volume_scale.connect_value_changed(move |sc| {
                let vol = (sc.value() / 100.0).clamp(0.0, 1.0);
                let _ = d.settings_store.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| {
                    s.live_wallpaper.volume = vol;
                }));
                sync();
            });
        }

        // Quality & Power toggles
        {
            let ss = self.settings_store.clone();
            self.quality_dd.connect_selected_notify(move |dd| {
                let q = LivePlaybackQuality::from_index(dd.selected());
                let _ = ss.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| s.live_wallpaper.playback_quality = q));
            });
        }
        {
            let ss = self.settings_store.clone();
            self.pause_fs_chk.connect_toggled(move |c| {
                let v = c.is_active();
                let _ = ss.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| s.live_wallpaper.pause_on_fullscreen = v));
            });
        }
        {
            let ss = self.settings_store.clone();
            self.pause_lock_chk.connect_toggled(move |c| {
                let v = c.is_active();
                let _ = ss.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| s.live_wallpaper.pause_on_lock = v));
            });
        }
        {
            let ss = self.settings_store.clone();
            self.pause_bat_chk.connect_toggled(move |c| {
                let v = c.is_active();
                let _ = ss.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| s.live_wallpaper.pause_on_battery = v));
            });
        }
        {
            let d = self.clone();
            self.restore_login_chk.connect_toggled(move |c| {
                let v = c.is_active();
                if let Ok(updated) =
                    d.settings_store
                        .update(Box::new(move |s: &mut crate::wallpaper::AppSettings| s.live_wallpaper.restore_on_login = v))
                {
                    d.live_mgr.sync_autostart(&updated.live_wallpaper);
                }
            });
        }

        // Stop button
        {
            let d = self.clone();
            self.stop_btn.connect_clicked(move |_| {
                d.stop_active();
            });
        }

        // Filter tabs & search
        for (btn, tab) in [
            (tab_all, LiveFilterTab::All),
            (tab_fav, LiveFilterTab::Favorites),
            (tab_rec, LiveFilterTab::Recent),
            (tab_dl, LiveFilterTab::Downloaded),
        ] {
            let d = self.clone();
            btn.connect_toggled(move |b| {
                if b.is_active() {
                    *d.active_tab.borrow_mut() = tab;
                    d.render_grid();
                }
            });
        }
        {
            let d = self.clone();
            self.search_entry.connect_search_changed(move |_| {
                d.render_grid();
            });
        }
        {
            let d = self.clone();
            self.category_dd.connect_selected_notify(move |_| {
                d.render_grid();
            });
        }
    }

    pub fn set_categories(&self, cats: &[CategoryInfo]) {
        let mut pairs = vec![("".to_string(), "All Categories".to_string())];
        for c in cats {
            pairs.push((c.slug.clone(), c.name.clone()));
        }
        let labels: Vec<&str> = pairs.iter().map(|(_, n)| n.as_str()).collect();
        let model = gtk4::StringList::new(&labels);
        self.category_dd.set_model(Some(&model));
        self.category_dd.set_selected(0);
        *self.categories.borrow_mut() = pairs;
    }

    pub fn reload(&self) {
        let list = self.storage.list_live_wallpapers(true).unwrap_or_default();
        let dls: HashSet<String> = self
            .storage
            .list_live_downloads()
            .unwrap_or_default()
            .into_iter()
            .map(|d| d.wallpaper_id)
            .collect();
        *self.items.borrow_mut() = list;
        *self.downloaded_ids.borrow_mut() = dls;
        self.refresh_status_badge();
        self.render_grid();
    }

    pub fn refresh_status_badge(&self) {
        match self.live_mgr.state() {
            LivePlaybackState::Stopped => {
                self.status_badge.set_text("Stopped");
                self.status_badge.remove_css_class("badge-chip-live");
                self.stop_btn.set_sensitive(
                    self.settings_store
                        .get()
                        .live_wallpaper
                        .active_live_wallpaper_id
                        .is_some(),
                );
            }
            LivePlaybackState::Playing {
                title,
                paused_reason,
                ..
            } => {
                let txt = match paused_reason {
                    Some(r) => format!("{r}: {title}"),
                    None => format!("Playing: {title}"),
                };
                self.status_badge.set_text(&txt);
                self.status_badge.add_css_class("badge-chip-live");
                self.stop_btn.set_sensitive(true);
            }
        }
    }

    pub fn apply_wallpaper(&self, lw: &LiveWallpaper) {
        let mut lw_settings = self.settings_store.get().live_wallpaper;
        match self.live_mgr.apply_live_wallpaper(lw, &mut lw_settings) {
            Ok(ext_new) => {
                let lw_set_clone = lw_settings.clone();
                let _ = self
                    .settings_store
                    .update(Box::new(move |s: &mut crate::wallpaper::AppSettings| s.live_wallpaper = lw_set_clone));
                let _ = self.storage.mark_live_used(&lw.id);
                if let Ok(local) = self.live_mgr.ensure_local_video(lw) {
                    let _ = self.storage.record_live_download(&LiveDownloadRecord {
                        wallpaper_id: lw.id.clone(),
                        title: lw.title.clone(),
                        local_video_path: local.to_string_lossy().to_string(),
                        local_thumbnail_path: lw.thumbnail_url.clone(),
                        file_size_bytes: lw.file_size_bytes,
                        created_at: std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0),
                    });
                }
                self.reload();
                if ext_new {
                    (self.on_toast)(
                        "Live wallpaper started! Log out & back in once if GNOME Shell needs to activate the new background extension.",
                    );
                } else {
                    (self.on_toast)(&format!("Applied live wallpaper: {}", lw.title));
                }
            }
            Err(e) => {
                (self.on_toast)(&format!("Could not apply live wallpaper: {e}"));
            }
        }
    }

    pub fn stop_active(&self) {
        let mut lw_settings = self.settings_store.get().live_wallpaper;
        if let Err(e) = self.live_mgr.stop_live_wallpaper(&mut lw_settings) {
            (self.on_toast)(&format!("Failed stopping live wallpaper: {e}"));
            return;
        }
        let lw_set_clone = lw_settings;
        let _ = self
            .settings_store
            .update(Box::new(move |s: &mut crate::wallpaper::AppSettings| s.live_wallpaper = lw_set_clone));
        self.refresh_status_badge();
        (self.on_toast)("Live wallpaper stopped and previous static wallpaper restored.");
    }

    fn render_grid(&self) {
        while let Some(child) = self.flow.first_child() {
            self.flow.remove(&child);
        }

        let query = self.search_entry.text().trim().to_ascii_lowercase();
        let tab = *self.active_tab.borrow();
        let cat_idx = self.category_dd.selected() as usize;
        let cat_slug = self
            .categories
            .borrow()
            .get(cat_idx)
            .map(|(s, _)| s.clone())
            .unwrap_or_default();
        let dls = self.downloaded_ids.borrow();

        let mut filtered: Vec<LiveWallpaper> = self
            .items
            .borrow()
            .iter()
            .filter(|lw| {
                if !cat_slug.is_empty() && !lw.category_slug.eq_ignore_ascii_case(&cat_slug) {
                    return false;
                }
                if !query.is_empty()
                    && !lw.title.to_ascii_lowercase().contains(&query)
                    && !lw.description.to_ascii_lowercase().contains(&query)
                    && !lw.category_slug.to_ascii_lowercase().contains(&query)
                {
                    return false;
                }
                match tab {
                    LiveFilterTab::All => true,
                    LiveFilterTab::Favorites => lw.is_favorite,
                    LiveFilterTab::Recent => lw.last_used_at.is_some(),
                    LiveFilterTab::Downloaded => dls.contains(&lw.id),
                }
            })
            .cloned()
            .collect();

        if tab == LiveFilterTab::Recent {
            filtered.sort_by(|a, b| b.last_used_at.cmp(&a.last_used_at));
        }

        if filtered.is_empty() {
            let empty = gtk4::Label::new(Some(
                "No matching live wallpapers. Try clearing filters or add a live wallpaper in Admin Console.",
            ));
            empty.add_css_class("caption");
            empty.set_margin_top(24);
            self.flow.insert(&empty, -1);
            return;
        }

        for lw in filtered {
            let card = self.build_card(&lw, dls.contains(&lw.id));
            self.flow.insert(&card, -1);
        }
    }

    fn build_card(&self, lw: &LiveWallpaper, is_downloaded: bool) -> gtk4::Box {
        let card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .build();
        card.add_css_class("admin-card");

        // Thumbnail frame with overlay pills
        let overlay = gtk4::Overlay::new();
        overlay.set_size_request(260, 152);
        overlay.set_overflow(gtk4::Overflow::Hidden);
        overlay.add_css_class("category-card");

        let pic = gtk4::Picture::new();
        pic.set_content_fit(gtk4::ContentFit::Cover);
        pic.set_can_shrink(true);
        pic.set_hexpand(true);
        pic.set_vexpand(true);
        let thumb_p = PathBuf::from(&lw.thumbnail_url);
        if thumb_p.is_file() {
            pic.set_file(Some(&gio::File::for_path(&thumb_p)));
        }
        overlay.set_child(Some(&pic));

        let top_pills = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .halign(gtk4::Align::Start)
            .valign(gtk4::Align::Start)
            .margin_top(8)
            .margin_start(8)
            .build();
        let res_pill = gtk4::Label::new(Some(&lw.resolution_label()));
        res_pill.add_css_class("badge-chip");
        let dur_pill = gtk4::Label::new(Some(&lw.duration_label()));
        dur_pill.add_css_class("badge-chip");
        let size_pill = gtk4::Label::new(Some(&format_bytes(lw.file_size_bytes)));
        size_pill.add_css_class("badge-chip");
        top_pills.append(&res_pill);
        top_pills.append(&dur_pill);
        top_pills.append(&size_pill);
        if lw.is_test_entry {
            let test_pill = gtk4::Label::new(Some("Test Entry"));
            test_pill.add_css_class("badge-chip-live");
            top_pills.append(&test_pill);
        }
        overlay.add_overlay(&top_pills);

        let audio_pill = gtk4::Label::new(Some(lw.audio_badge_label()));
        audio_pill.add_css_class("badge-chip");
        audio_pill.set_halign(gtk4::Align::End);
        audio_pill.set_valign(gtk4::Align::End);
        audio_pill.set_margin_bottom(8);
        audio_pill.set_margin_end(8);
        overlay.add_overlay(&audio_pill);

        card.append(&overlay);

        let title_lbl = gtk4::Label::new(Some(&lw.title));
        title_lbl.set_xalign(0.0);
        title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title_lbl.add_css_class("title-4");
        card.append(&title_lbl);

        let sub_lbl = gtk4::Label::new(Some(&format!(
            "{} · {} · {}",
            lw.category_slug,
            lw.video_format,
            if is_downloaded { "Local Library" } else { "Cloud" }
        )));
        sub_lbl.set_xalign(0.0);
        sub_lbl.add_css_class("caption");
        sub_lbl.set_opacity(0.76);
        card.append(&sub_lbl);

        // Action buttons row
        let btn_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        let preview_btn = gtk4::Button::with_label("Preview");
        preview_btn.add_css_class("pill-btn");
        let apply_btn = gtk4::Button::with_label("Apply");
        apply_btn.add_css_class("pill-accent");
        let fav_btn = gtk4::Button::with_label(if lw.is_favorite { "★" } else { "☆" });
        fav_btn.add_css_class("pill-btn");
        let dl_btn = gtk4::Button::with_label(if is_downloaded { "Saved" } else { "Download" });
        dl_btn.add_css_class("pill-btn");
        dl_btn.set_sensitive(!is_downloaded);

        btn_row.append(&preview_btn);
        btn_row.append(&apply_btn);
        btn_row.append(&fav_btn);
        btn_row.append(&dl_btn);
        card.append(&btn_row);

        // Wire card actions
        {
            let d = self.clone();
            let lw_c = lw.clone();
            preview_btn.connect_clicked(move |_| d.open_video_preview(&lw_c));
        }
        {
            let d = self.clone();
            let lw_c = lw.clone();
            apply_btn.connect_clicked(move |_| d.apply_wallpaper(&lw_c));
        }
        {
            let d = self.clone();
            let id = lw.id.clone();
            fav_btn.connect_clicked(move |_| {
                if d.storage.toggle_live_favorite(&id).is_ok() {
                    d.reload();
                }
            });
        }
        {
            let d = self.clone();
            let lw_c = lw.clone();
            dl_btn.connect_clicked(move |b| {
                b.set_sensitive(false);
                b.set_label("Saving...");
                let mgr = d.live_mgr.clone();
                let lw_bg = lw_c.clone();
                let (tx, rx) = async_channel::bounded::<Result<PathBuf, String>>(1);
                std::thread::spawn(move || {
                    let _ = tx.send_blocking(mgr.ensure_local_video(&lw_bg));
                });
                let d2 = d.clone();
                let lw_ui = lw_c.clone();
                glib::spawn_future_local(async move {
                    match rx.recv().await {
                        Ok(Ok(local_p)) => {
                            let _ = d2.storage.record_live_download(&LiveDownloadRecord {
                                wallpaper_id: lw_ui.id.clone(),
                                title: lw_ui.title.clone(),
                                local_video_path: local_p.to_string_lossy().to_string(),
                                local_thumbnail_path: lw_ui.thumbnail_url.clone(),
                                file_size_bytes: lw_ui.file_size_bytes,
                                created_at: std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|x| x.as_secs() as i64)
                                    .unwrap_or(0),
                            });
                            (d2.on_toast)(&format!("Saved '{}' to local library", lw_ui.title));
                            d2.reload();
                        }
                        Ok(Err(e)) => (d2.on_toast)(&format!("Download failed: {e}")),
                        Err(_) => {}
                    }
                });
            });
        }

        card
    }

    pub fn open_video_preview(&self, lw: &LiveWallpaper) {
        let local_video = match self.live_mgr.ensure_local_video(lw) {
            Ok(p) => p,
            Err(e) => {
                (self.on_toast)(&format!("Preview unavailable: {e}"));
                return;
            }
        };

        let win = adw::Window::builder()
            .title(&format!("Live Preview — {}", lw.title))
            .default_width(860)
            .default_height(560)
            .modal(true)
            .build();
        win.add_css_class("wallex-root");

        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(14)
            .margin_end(14)
            .build();

        let header = adw::HeaderBar::new();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&root));
        win.set_content(Some(&toolbar));

        let media = gtk4::MediaFile::for_file(&gio::File::for_path(&local_video));
        media.set_loop(true);
        let cur_set = self.settings_store.get().live_wallpaper;
        let muted = cur_set.effective_muted(lw.has_audio, lw.audio_allowed);
        media.set_muted(muted);
        media.set_volume(cur_set.effective_volume(lw.has_audio, lw.audio_allowed));
        media.play();

        let video = gtk4::Video::for_media_stream(Some(&media));
        video.set_hexpand(true);
        video.set_vexpand(true);
        video.set_autoplay(true);
        video.set_loop(true);
        root.append(&video);

        let info_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        let meta_lbl = gtk4::Label::new(Some(&format!(
            "{} · {} · {} · {} · {}",
            lw.resolution_label(),
            lw.duration_label(),
            format_bytes(lw.file_size_bytes),
            lw.video_format,
            lw.audio_badge_label()
        )));
        meta_lbl.set_xalign(0.0);
        meta_lbl.set_hexpand(true);
        meta_lbl.add_css_class("caption");

        let apply_btn = gtk4::Button::with_label("Apply Live Wallpaper");
        apply_btn.add_css_class("pill-accent");
        let close_btn = gtk4::Button::with_label("Close");
        close_btn.add_css_class("pill-btn");

        info_row.append(&meta_lbl);
        info_row.append(&apply_btn);
        info_row.append(&close_btn);
        root.append(&info_row);

        let m_close = media.clone();
        win.connect_close_request(move |_| {
            m_close.pause();
            glib::Propagation::Proceed
        });
        let w_c = win.clone();
        close_btn.connect_clicked(move |_| w_c.close());
        let d_a = self.clone();
        let lw_a = lw.clone();
        let w_a = win.clone();
        apply_btn.connect_clicked(move |_| {
            w_a.close();
            d_a.apply_wallpaper(&lw_a);
        });

        win.present();
    }
}
