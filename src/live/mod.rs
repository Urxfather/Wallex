pub mod renderer;

use crate::backend::cloudflare_catalog::{fetch_remote_live_wallpapers, DEFAULT_WALLEX_API_URL};
use crate::services::{
    generate_video_thumbnail, is_valid_thumbnail_file, DesktopKeyring, LiveEngineBackend,
    LivePlaybackManager, LivePlaybackState,
};
use crate::storage::{SettingsStore, SqliteStorage};
use crate::utils::crypto::sha256_hex;
use crate::utils::diagnostics::{format_bytes, trace_log};
use crate::utils::http::shared_http_agent;
use crate::utils::paths::AppPaths;
use crate::wallpaper::{
    CategoryInfo, LiveAudioMode, LiveDownloadRecord, LiveEnginePreference, LivePlaybackQuality,
    LiveWallpaper, WaywallenHwdec,
};
use adw::prelude::*;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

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
    engine_info_lbl: gtk4::Label,
    stop_btn: gtk4::Button,
    audio_dd: gtk4::DropDown,
    mute_btn: gtk4::ToggleButton,
    volume_scale: gtk4::Scale,
    audio_hint_lbl: gtk4::Label,
    engine_dd: gtk4::DropDown,
    hwdec_dd: gtk4::DropDown,
    quality_dd: gtk4::DropDown,
    pause_fs_chk: gtk4::CheckButton,
    pause_lock_chk: gtk4::CheckButton,
    pause_bat_chk: gtk4::CheckButton,
    restore_login_chk: gtk4::CheckButton,
    search_entry: gtk4::SearchEntry,
    category_dd: gtk4::DropDown,
    items: Rc<RefCell<Vec<LiveWallpaper>>>,
    remote_cache: Rc<RefCell<Vec<LiveWallpaper>>>,
    categories: Rc<RefCell<Vec<(String, String)>>>,
    downloaded_ids: Rc<RefCell<HashSet<String>>>,
    active_tab: Rc<RefCell<LiveFilterTab>>,
    storage: SqliteStorage,
    settings_store: SettingsStore,
    live_mgr: LivePlaybackManager,
    paths: AppPaths,
    remote_sync_in_flight: Rc<Cell<bool>>,
    on_toast: Rc<dyn Fn(&str)>,
    on_count_changed: Rc<RefCell<Option<Rc<dyn Fn(usize)>>>>,
}

impl LiveWallpapersDashboard {
    pub fn new(
        storage: SqliteStorage,
        settings_store: SettingsStore,
        live_mgr: LivePlaybackManager,
        paths: AppPaths,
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

        let engine_dd = gtk4::DropDown::from_strings(&[
            "Auto (Waywallen Primary)",
            "Waywallen Engine",
            "Legacy GTK4 Fallback",
        ]);
        engine_dd.set_selected(cur.engine_preference.index());

        let hwdec_dd = gtk4::DropDown::from_strings(&[
            "Auto (Vulkan -> VA-API -> SW)",
            "Vulkan (SW Fallback)",
            "VA-API (SW Fallback)",
            "Software Only",
        ]);
        hwdec_dd.set_selected(cur.hwdec_mode.index());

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

        let engine_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        let engine_info_lbl = gtk4::Label::new(Some("Detecting Waywallen engine..."));
        engine_info_lbl.set_xalign(0.0);
        engine_info_lbl.set_hexpand(true);
        engine_info_lbl.set_wrap(true);
        engine_info_lbl.add_css_class("caption");
        engine_info_lbl.set_opacity(0.8);
        engine_row.append(&gtk4::Label::new(Some("Engine:")));
        engine_row.append(&engine_dd);
        engine_row.append(&gtk4::Label::new(Some("Decode:")));
        engine_row.append(&hwdec_dd);
        engine_row.append(&engine_info_lbl);
        ctrl_card.append(&engine_row);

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
            engine_info_lbl,
            stop_btn,
            audio_dd,
            mute_btn,
            volume_scale,
            audio_hint_lbl,
            engine_dd,
            hwdec_dd,
            quality_dd,
            pause_fs_chk,
            pause_lock_chk,
            pause_bat_chk,
            restore_login_chk,
            search_entry,
            category_dd,
            items: Rc::new(RefCell::new(Vec::new())),
            remote_cache: Rc::new(RefCell::new(Vec::new())),
            categories: Rc::new(RefCell::new(vec![("".to_string(), "All Categories".to_string())])),
            downloaded_ids: Rc::new(RefCell::new(HashSet::new())),
            active_tab: Rc::new(RefCell::new(LiveFilterTab::All)),
            storage,
            settings_store,
            live_mgr,
            paths,
            remote_sync_in_flight: Rc::new(Cell::new(false)),
            on_toast,
            on_count_changed: Rc::new(RefCell::new(None)),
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
                        let mgr = d.live_mgr.clone();
                        std::thread::spawn(move || {
                            mgr.update_live_audio(&st, lw.has_audio, lw.audio_allowed);
                        });
                    }
                }
            })
        };
        let sync_policy_to_engine = {
            let d = self.clone();
            Rc::new(move || {
                let st = d.settings_store.get().live_wallpaper;
                let (has_audio, audio_allowed) = st
                    .active_live_wallpaper_id
                    .as_deref()
                    .and_then(|aid| d.items.borrow().iter().find(|x| x.id == aid).cloned())
                    .map(|lw| (lw.has_audio, lw.audio_allowed))
                    .unwrap_or((false, false));
                let mgr = d.live_mgr.clone();
                std::thread::spawn(move || {
                    mgr.sync_performance_policy(&st, has_audio, audio_allowed);
                });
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

        // Engine, Decode, Quality & Power toggles
        {
            let d = self.clone();
            self.engine_dd.connect_selected_notify(move |dd| {
                let pref = LiveEnginePreference::from_index(dd.selected());
                let _ = d.settings_store.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| {
                    s.live_wallpaper.engine_preference = pref;
                }));
                d.refresh_telemetry_async();
            });
        }
        {
            let d = self.clone();
            let sync_p = sync_policy_to_engine.clone();
            self.hwdec_dd.connect_selected_notify(move |dd| {
                let hw = WaywallenHwdec::from_index(dd.selected());
                let _ = d.settings_store.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| {
                    s.live_wallpaper.hwdec_mode = hw;
                }));
                sync_p();
            });
        }
        {
            let ss = self.settings_store.clone();
            let sync_p = sync_policy_to_engine.clone();
            self.quality_dd.connect_selected_notify(move |dd| {
                let q = LivePlaybackQuality::from_index(dd.selected());
                let _ = ss.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| s.live_wallpaper.playback_quality = q));
                sync_p();
            });
        }
        {
            let ss = self.settings_store.clone();
            let sync_p = sync_policy_to_engine.clone();
            self.pause_fs_chk.connect_toggled(move |c| {
                let v = c.is_active();
                let _ = ss.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| s.live_wallpaper.pause_on_fullscreen = v));
                sync_p();
            });
        }
        {
            let ss = self.settings_store.clone();
            let sync_p = sync_policy_to_engine.clone();
            self.pause_lock_chk.connect_toggled(move |c| {
                let v = c.is_active();
                let _ = ss.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| s.live_wallpaper.pause_on_lock = v));
                sync_p();
            });
        }
        {
            let ss = self.settings_store.clone();
            let sync_p = sync_policy_to_engine;
            self.pause_bat_chk.connect_toggled(move |c| {
                let v = c.is_active();
                let _ = ss.update(Box::new(move |s: &mut crate::wallpaper::AppSettings| s.live_wallpaper.pause_on_battery = v));
                sync_p();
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

    pub fn set_on_count_changed(&self, cb: Rc<dyn Fn(usize)>) {
        *self.on_count_changed.borrow_mut() = Some(cb);
    }

    pub fn item_count(&self) -> usize {
        self.items.borrow().len()
    }

    pub fn refresh_remote(&self) {
        self.remote_cache.borrow_mut().clear();
        self.reload();
    }

    fn merge_with_remote(&self, local_all: Vec<LiveWallpaper>, remote: &[LiveWallpaper]) -> Vec<LiveWallpaper> {
        let mut local_by_id: HashMap<String, LiveWallpaper> =
            local_all.into_iter().map(|x| (x.id.clone(), x)).collect();
        let live_dir = self.paths.data_dir.join("live_wallpapers");
        let mut extra_dl = HashSet::new();
        let mut merged = Vec::new();
        let mut seen_ids = HashSet::new();

        for r_orig in remote {
            let mut r = r_orig.clone();
            seen_ids.insert(r.id.clone());
            let ext = if r.video_format.eq_ignore_ascii_case("WEBM") { "webm" } else { "mp4" };
            if live_dir.join(format!("{}.{ext}", r.id)).is_file() {
                extra_dl.insert(r.id.clone());
            }
            if let Some(loc) = local_by_id.remove(&r.id) {
                r.is_favorite = loc.is_favorite;
                r.last_used_at = loc.last_used_at;
                if PathBuf::from(&loc.video_url).is_file() {
                    extra_dl.insert(r.id.clone());
                }
                if r.thumbnail_url.trim().is_empty() && !loc.thumbnail_url.trim().is_empty() {
                    r.thumbnail_url = loc.thumbnail_url;
                }
            }
            if r.published {
                merged.push(r);
            }
        }
        for (id, loc) in local_by_id {
            if !seen_ids.contains(&id) && loc.published {
                if PathBuf::from(&loc.video_url).is_file() {
                    extra_dl.insert(loc.id.clone());
                }
                merged.push(loc);
            }
        }
        if !extra_dl.is_empty() {
            self.downloaded_ids.borrow_mut().extend(extra_dl);
        }
        merged
    }

    pub fn reload(&self) {
        let local_all = self.storage.list_live_wallpapers(false).unwrap_or_default();
        let dls: HashSet<String> = self
            .storage
            .list_live_downloads()
            .unwrap_or_default()
            .into_iter()
            .map(|d| d.wallpaper_id)
            .collect();
        *self.downloaded_ids.borrow_mut() = dls;
        let cached_remote = self.remote_cache.borrow().clone();
        let merged = self.merge_with_remote(local_all, &cached_remote);
        let merged_len = merged.len();
        *self.items.borrow_mut() = merged;
        if let Some(cb) = self.on_count_changed.borrow().as_ref() {
            cb(merged_len);
        }
        self.refresh_status_badge();
        self.refresh_telemetry_async();
        self.render_grid();
        if cached_remote.is_empty() {
            self.sync_remote_catalog_async();
        }
    }

    fn sync_remote_catalog_async(&self) {
        if self.remote_sync_in_flight.replace(true) {
            return;
        }
        let api_url = DesktopKeyring
            .load_api_url()
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_WALLEX_API_URL.to_string());
        let (tx, rx) = async_channel::bounded::<Result<Vec<LiveWallpaper>, String>>(1);
        std::thread::Builder::new()
            .name("wallex-live-sync".into())
            .spawn(move || {
                let _ = tx.send_blocking(fetch_remote_live_wallpapers(&api_url));
            })
            .ok();

        let d = self.clone();
        glib::spawn_future_local(async move {
            let res = rx.recv().await.unwrap_or_else(|_| Err("channel closed".into()));
            d.remote_sync_in_flight.set(false);
            let remote = match res {
                Ok(v) => {
                    trace_log("LiveCatalog", format!("fetched {} remote live wallpaper(s)", v.len()));
                    v
                }
                Err(e) => {
                    trace_log("LiveCatalog", format!("remote live fetch error: {e}"));
                    return;
                }
            };
            if remote.is_empty() {
                return;
            }
            *d.remote_cache.borrow_mut() = remote.clone();
            let local_all = d.storage.list_live_wallpapers(false).unwrap_or_default();
            let merged = d.merge_with_remote(local_all, &remote);
            let merged_len = merged.len();
            *d.items.borrow_mut() = merged;
            if let Some(cb) = d.on_count_changed.borrow().as_ref() {
                cb(merged_len);
            }
            d.render_grid();
        });
    }

    pub fn refresh_telemetry_async(&self) {
        let mgr = self.live_mgr.clone();
        let (tx, rx) = async_channel::bounded::<String>(1);
        std::thread::spawn(move || {
            let t = mgr.waywallen().probe_telemetry();
            let backend = mgr.active_backend();
            let line = if !t.installed {
                format!(
                    "Waywallen not detected (using {}); run setup-waywallen.sh to enable hardware-composited GNOME Wayland video wallpapers.",
                    backend.label()
                )
            } else {
                let disp = if t.displays.is_empty() {
                    "no GNOME display attached yet".to_string()
                } else {
                    t.displays
                        .iter()
                        .map(|d| format!("{}x{} ({})", d.width, d.height, d.name))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let dec = t.decoder_mode.unwrap_or_else(|| "idle".to_string());
                let res_usage = match (t.renderer_rss_kb, t.renderer_cpu_pct) {
                    (Some(kb), Some(cpu)) => format!(" · Renderer {} MB / {:.1}% CPU", kb / 1024, cpu),
                    _ => String::new(),
                };
                format!(
                    "Waywallen [{}] · Ext: {} · Display: {} · Decode: {}{}",
                    t.daemon_state, t.extension_state, disp, dec, res_usage
                )
            };
            let _ = tx.send_blocking(line);
        });
        let lbl = self.engine_info_lbl.clone();
        glib::spawn_future_local(async move {
            if let Ok(line) = rx.recv().await {
                lbl.set_text(&line);
            }
        });
    }

    pub fn refresh_status_badge(&self) {
        let backend_tag = match self.live_mgr.active_backend() {
            LiveEngineBackend::Waywallen => "Waywallen",
            LiveEngineBackend::LegacyGtk => "Fallback",
        };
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
                    Some(r) => format!("{r}: {title} ({backend_tag})"),
                    None => format!("Playing ({backend_tag}): {title}"),
                };
                self.status_badge.set_text(&txt);
                self.status_badge.add_css_class("badge-chip-live");
                self.stop_btn.set_sensitive(true);
            }
        }
    }

    pub fn apply_wallpaper(&self, lw: &LiveWallpaper) {
        self.status_badge.set_text(&format!("Starting: {}...", lw.title));
        let mut lw_settings = self.settings_store.get().live_wallpaper;
        let mgr = self.live_mgr.clone();
        let lw_bg = lw.clone();
        let (tx, rx) = async_channel::bounded::<(Result<bool, String>, crate::wallpaper::LiveWallpaperSettings, Option<PathBuf>)>(1);
        std::thread::spawn(move || {
            let res = mgr.apply_live_wallpaper(&lw_bg, &mut lw_settings);
            let local_p = if res.is_ok() {
                mgr.ensure_local_video(&lw_bg).ok()
            } else {
                None
            };
            let _ = tx.send_blocking((res, lw_settings, local_p));
        });

        let d = self.clone();
        let lw_ui = lw.clone();
        glib::spawn_future_local(async move {
            let Ok((res, updated_settings, local_p)) = rx.recv().await else {
                return;
            };
            match res {
                Ok(ext_new) => {
                    let _ = d
                        .settings_store
                        .update(Box::new(move |s: &mut crate::wallpaper::AppSettings| {
                            s.live_wallpaper = updated_settings
                        }));
                    let mut saved_lw = lw_ui.clone();
                    if let Some(ref local) = local_p {
                        if !saved_lw.thumbnail_url.starts_with("http://")
                            && !saved_lw.thumbnail_url.starts_with("https://")
                            && !is_valid_thumbnail_file(Path::new(&saved_lw.thumbnail_url))
                        {
                            let live_dir = d.paths.data_dir.join("live_wallpapers");
                            let repaired_thumb = live_dir.join(format!("{}_thumb.jpg", saved_lw.id));
                            if generate_video_thumbnail(local, &repaired_thumb).is_ok() {
                                saved_lw.thumbnail_url = repaired_thumb.to_string_lossy().to_string();
                            }
                        }
                    }
                    let _ = d.storage.upsert_live_wallpaper(&saved_lw);
                    let _ = d.storage.mark_live_used(&saved_lw.id);
                    if let Some(local) = local_p {
                        let _ = d.storage.record_live_download(&LiveDownloadRecord {
                            wallpaper_id: saved_lw.id.clone(),
                            title: saved_lw.title.clone(),
                            local_video_path: local.to_string_lossy().to_string(),
                            local_thumbnail_path: saved_lw.thumbnail_url.clone(),
                            file_size_bytes: saved_lw.file_size_bytes,
                            created_at: std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|x| x.as_secs() as i64)
                                .unwrap_or(0),
                        });
                    }
                    d.reload();
                    if ext_new {
                        (d.on_toast)(
                            "Live wallpaper started! Log out & back in once if GNOME Shell needs to activate the background extension.",
                        );
                    } else {
                        let engine_name = d.live_mgr.active_backend().label();
                        (d.on_toast)(&format!(
                            "Applied live wallpaper '{}' via {}",
                            lw_ui.title, engine_name
                        ));
                    }
                }
                Err(e) => {
                    d.refresh_status_badge();
                    d.refresh_telemetry_async();
                    (d.on_toast)(&format!("Could not apply live wallpaper: {e}"));
                }
            }
        });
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
        self.refresh_telemetry_async();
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
        attach_live_thumbnail(&pic, lw, &self.paths, Some(&self.storage));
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

/// Attaches a local or remote live wallpaper thumbnail to `pic`, downloading remote URLs cleanly
/// to the disk cache and automatically regenerating missing/corrupted local thumbnails on a worker thread.
pub fn attach_live_thumbnail(
    pic: &gtk4::Picture,
    lw: &LiveWallpaper,
    paths: &AppPaths,
    storage: Option<&SqliteStorage>,
) {
    let raw_thumb = lw.thumbnail_url.trim().to_string();
    if raw_thumb.starts_with("https://") || raw_thumb.starts_with("http://") {
        let key = sha256_hex(raw_thumb.as_bytes());
        let cached = paths.thumb_cache_dir.join(format!("live_{key}.jpg"));
        if is_valid_thumbnail_file(&cached) {
            pic.set_file(Some(&gio::File::for_path(&cached)));
            return;
        }
        let pic_weak = pic.downgrade();
        let url_c = raw_thumb;
        let cached_c = cached;
        let (tx, rx) = async_channel::bounded::<Option<PathBuf>>(1);
        std::thread::Builder::new()
            .name("wallex-live-thumb-dl".into())
            .spawn(move || {
                let res = (|| -> Option<PathBuf> {
                    let mut resp = shared_http_agent()
                        .get(&url_c)
                        .config()
                        .timeout_global(Some(Duration::from_secs(20)))
                        .build()
                        .call()
                        .ok()?;
                    if !(200..300).contains(&resp.status().as_u16()) {
                        return None;
                    }
                    let mut bytes = Vec::new();
                    use std::io::Read;
                    resp.body_mut().as_reader().take(8 * 1024 * 1024).read_to_end(&mut bytes).ok()?;
                    let img = image::load_from_memory(&bytes).ok()?;
                    if img.width() == 0 || img.height() == 0 {
                        return None;
                    }
                    let tmp = cached_c.with_extension("part.jpg");
                    if let Some(p) = cached_c.parent() {
                        let _ = std::fs::create_dir_all(p);
                    }
                    let rgb = img.to_rgb8();
                    let mut encoded = Vec::new();
                    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 90);
                    enc.encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8).ok()?;
                    std::fs::write(&tmp, &encoded).ok()?;
                    std::fs::rename(&tmp, &cached_c).ok()?;
                    Some(cached_c)
                })();
                let _ = tx.send_blocking(res);
            })
            .ok();
        glib::spawn_future_local(async move {
            if let Ok(Some(path)) = rx.recv().await {
                if let Some(p) = pic_weak.upgrade() {
                    p.set_file(Some(&gio::File::for_path(&path)));
                }
            }
        });
        return;
    }

    if !raw_thumb.is_empty() {
        let local_thumb = PathBuf::from(&raw_thumb);
        if is_valid_thumbnail_file(&local_thumb) {
            pic.set_file(Some(&gio::File::for_path(&local_thumb)));
            return;
        }
    }

    // Attempt automatic repair from local video file if thumbnail was missing/corrupted
    let live_dir = paths.data_dir.join("live_wallpapers");
    let ext = if lw.video_format.eq_ignore_ascii_case("WEBM") { "webm" } else { "mp4" };
    let local_video = if !lw.video_url.starts_with("http") && Path::new(&lw.video_url).is_file() {
        Some(PathBuf::from(&lw.video_url))
    } else {
        let candidate = live_dir.join(format!("{}.{ext}", lw.id));
        candidate.is_file().then_some(candidate)
    };

    let Some(video_path) = local_video else {
        return;
    };

    let dest_thumb = live_dir.join(format!("{}_thumb.jpg", lw.id));
    let pic_weak = pic.downgrade();
    let lw_clone = lw.clone();
    let storage_clone = storage.cloned();
    let (tx, rx) = async_channel::bounded::<Option<PathBuf>>(1);
    std::thread::Builder::new()
        .name("wallex-live-thumb-gen".into())
        .spawn(move || {
            if generate_video_thumbnail(&video_path, &dest_thumb).is_ok()
                && is_valid_thumbnail_file(&dest_thumb)
            {
                if let Some(st) = storage_clone {
                    let mut fixed = lw_clone;
                    fixed.thumbnail_url = dest_thumb.to_string_lossy().to_string();
                    let _ = st.upsert_live_wallpaper(&fixed);
                }
                let _ = tx.send_blocking(Some(dest_thumb));
            } else {
                let _ = tx.send_blocking(None);
            }
        })
        .ok();
    glib::spawn_future_local(async move {
        if let Ok(Some(path)) = rx.recv().await {
            if let Some(p) = pic_weak.upgrade() {
                p.set_file(Some(&gio::File::for_path(&path)));
            }
        }
    });
}
