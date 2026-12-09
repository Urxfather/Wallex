use crate::categories::CategoriesDashboard;
use crate::components::WallexSidebar;
use crate::devices::DevicesDashboard;
use crate::downloads::DownloadsDashboard;
use crate::gallery::WallexGalleryGrid;
use crate::navigation::AppRoute;
use crate::services::{CancelToken, ImageLoaderService, PaletteService, TextureKind, ThumbnailCache};
use crate::utils::color::{
    compose_three_stop_backdrop_rgba, compose_three_stop_palette, SidebarPalette,
};
use crate::utils::diagnostics::{trace_enabled, trace_log};
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

#[derive(Clone, PartialEq, Eq)]
enum TintSpec {
    Single(String, bool),
    Triplet([String; 3], bool),
}

enum ResolvedTarget {
    Single(String, PathBuf),
    Triplet([(String, PathBuf); 3]),
}

struct ExtractInput {
    key: String,
    pixels_rgba: Option<(u32, u32, Vec<u8>)>,
    thumb_path: Option<PathBuf>,
    source_kind: &'static str,
}

fn is_image_source_reachable(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with("https://") || s.starts_with("http://") || path.exists()
}

type SamplerFn = Rc<dyn Fn() -> Vec<(String, PathBuf)>>;

#[derive(Clone)]
pub struct SidebarTintController {
    sidebar: WallexSidebar,
    palette_svc: PaletteService,
    loader: ImageLoaderService,
    thumbs: ThumbnailCache,
    light_mode: Rc<Cell<bool>>,
    active_route: Rc<Cell<AppRoute>>,
    preview_target: Rc<RefCell<Option<(String, PathBuf)>>>,
    hovered_target: Rc<RefCell<Option<(String, PathBuf)>>>,
    pending_hover_id: Rc<RefCell<Option<String>>>,
    hover_enter_timer: Rc<RefCell<Option<glib::SourceId>>>,
    hover_leave_timer: Rc<RefCell<Option<glib::SourceId>>>,
    scroll_timers: Rc<RefCell<HashMap<AppRoute, glib::SourceId>>>,
    pending_sample_idle: Rc<RefCell<Option<glib::SourceId>>>,
    dashboard_triplets: Rc<RefCell<HashMap<AppRoute, Vec<(String, PathBuf)>>>>,
    dashboard_samplers: Rc<RefCell<HashMap<AppRoute, SamplerFn>>>,
    generation: Rc<Cell<u64>>,
    in_flight: Rc<Cell<bool>>,
    queued_dirty: Rc<Cell<bool>>,
    last_applied_spec: Rc<RefCell<Option<TintSpec>>>,
    last_was_provisional: Rc<Cell<bool>>,
    inflight_thumb_waits: Rc<RefCell<HashMap<String, CancelToken>>>,
}

impl SidebarTintController {
    pub fn new(
        sidebar: WallexSidebar,
        palette_svc: PaletteService,
        loader: ImageLoaderService,
        thumbs: ThumbnailCache,
        light_mode: bool,
    ) -> Self {
        Self {
            sidebar,
            palette_svc,
            loader,
            thumbs,
            light_mode: Rc::new(Cell::new(light_mode)),
            active_route: Rc::new(Cell::new(AppRoute::Explore)),
            preview_target: Rc::new(RefCell::new(None)),
            hovered_target: Rc::new(RefCell::new(None)),
            pending_hover_id: Rc::new(RefCell::new(None)),
            hover_enter_timer: Rc::new(RefCell::new(None)),
            hover_leave_timer: Rc::new(RefCell::new(None)),
            scroll_timers: Rc::new(RefCell::new(HashMap::new())),
            pending_sample_idle: Rc::new(RefCell::new(None)),
            dashboard_triplets: Rc::new(RefCell::new(HashMap::new())),
            dashboard_samplers: Rc::new(RefCell::new(HashMap::new())),
            generation: Rc::new(Cell::new(0)),
            in_flight: Rc::new(Cell::new(false)),
            queued_dirty: Rc::new(Cell::new(false)),
            last_applied_spec: Rc::new(RefCell::new(None)),
            last_was_provisional: Rc::new(Cell::new(false)),
            inflight_thumb_waits: Rc::new(RefCell::new(HashMap::new())),
        }
    }

    pub fn set_light_mode(&self, light: bool) {
        if self.light_mode.replace(light) != light {
            self.resolve_and_apply(true);
        }
    }

    /// Priority 1: Preview view open / changed. Pass `None` when closing Preview.
    pub fn set_preview(&self, target: Option<(String, PathBuf)>) {
        if *self.preview_target.borrow() == target {
            return;
        }
        *self.preview_target.borrow_mut() = target;
        if let Some(id) = self.pending_sample_idle.borrow_mut().take() {
            id.remove();
        }
        if self.preview_target.borrow().is_some() {
            self.clear_hover_timers_and_state();
            self.generation.set(self.generation.get().wrapping_add(1));
            self.resolve_and_apply(false);
        } else {
            self.generation.set(self.generation.get().wrapping_add(1));
            self.notify_dashboard_shown(self.active_route.get());
        }
    }

    /// Single-shot navigation transition: clears preview/hover, cancels pending route/scroll
    /// timers from previous dashboards, bumps generation, and schedules one coalesced sample.
    pub fn on_navigate_to(&self, route: AppRoute) {
        *self.preview_target.borrow_mut() = None;
        self.clear_hover_timers_and_state();
        for (_, tid) in self.scroll_timers.borrow_mut().drain() {
            tid.remove();
        }
        if let Some(id) = self.pending_sample_idle.borrow_mut().take() {
            id.remove();
        }
        for (_, tok) in self.inflight_thumb_waits.borrow_mut().drain() {
            tok.cancel();
        }
        self.generation.set(self.generation.get().wrapping_add(1));
        self.active_route.set(route);
        self.notify_dashboard_shown(route);
    }

    /// Priority 2: Pointer enters any wallpaper tile/card (`~100 ms` hover-intent delay).
    pub fn on_tile_hover_enter(&self, route: AppRoute, id: String, path: PathBuf) {
        if self.preview_target.borrow().is_some() || self.active_route.get() != route {
            return;
        }
        if let Some(tid) = self.hover_leave_timer.borrow_mut().take() {
            tid.remove();
        }
        if let Some(tid) = self.hover_enter_timer.borrow_mut().take() {
            tid.remove();
        }

        if self
            .hovered_target
            .borrow()
            .as_ref()
            .map(|(cur_id, _)| cur_id == &id)
            .unwrap_or(false)
        {
            *self.pending_hover_id.borrow_mut() = None;
            return;
        }

        *self.pending_hover_id.borrow_mut() = Some(id.clone());
        let ctrl = self.clone();
        let tid = glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
            *ctrl.hover_enter_timer.borrow_mut() = None;
            if ctrl.preview_target.borrow().is_some() || ctrl.active_route.get() != route {
                *ctrl.pending_hover_id.borrow_mut() = None;
                return;
            }
            if ctrl.pending_hover_id.borrow().as_deref() == Some(id.as_str()) {
                *ctrl.pending_hover_id.borrow_mut() = None;
                *ctrl.hovered_target.borrow_mut() = Some((id, path));
                ctrl.resolve_and_apply(false);
            }
        });
        *self.hover_enter_timer.borrow_mut() = Some(tid);
    }

    /// Priority 2 exit: when pointer leaves tile, fall back to Rule 3 after `~150 ms`.
    pub fn on_tile_hover_leave(&self, id: &str) {
        if self.pending_hover_id.borrow().as_deref() == Some(id) {
            *self.pending_hover_id.borrow_mut() = None;
            if let Some(tid) = self.hover_enter_timer.borrow_mut().take() {
                tid.remove();
            }
        }
        let matches_active = self
            .hovered_target
            .borrow()
            .as_ref()
            .map(|(cur_id, _)| cur_id == id)
            .unwrap_or(false);
        if !matches_active {
            return;
        }
        if let Some(tid) = self.hover_leave_timer.borrow_mut().take() {
            tid.remove();
        }
        let ctrl = self.clone();
        let left_id = id.to_string();
        let tid = glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
            *ctrl.hover_leave_timer.borrow_mut() = None;
            let still_same = ctrl
                .hovered_target
                .borrow()
                .as_ref()
                .map(|(cur_id, _)| cur_id == &left_id)
                .unwrap_or(false);
            if still_same {
                *ctrl.hovered_target.borrow_mut() = None;
                ctrl.resolve_and_apply(false);
            }
        });
        *self.hover_leave_timer.borrow_mut() = Some(tid);
    }

    /// Attaches `EventControllerMotion` enter/leave callbacks to any card widget.
    pub fn attach_hover_controller(
        &self,
        widget: &impl IsA<gtk4::Widget>,
        route: AppRoute,
        id: String,
        path: PathBuf,
    ) {
        let motion = gtk4::EventControllerMotion::new();
        let c_enter = self.clone();
        let id_enter = id.clone();
        let p_enter = path;
        motion.connect_enter(move |_, _, _| {
            c_enter.on_tile_hover_enter(route, id_enter.clone(), p_enter.clone());
        });
        let c_leave = self.clone();
        motion.connect_leave(move |_| {
            c_leave.on_tile_hover_leave(&id);
        });
        widget.add_controller(motion);
    }

    pub fn set_active_route(&self, route: AppRoute) {
        self.active_route.set(route);
        self.clear_hover_timers_and_state();
        for (_, tid) in self.scroll_timers.borrow_mut().drain() {
            tid.remove();
        }
        if let Some(id) = self.pending_sample_idle.borrow_mut().take() {
            id.remove();
        }
        for (_, tok) in self.inflight_thumb_waits.borrow_mut().drain() {
            tok.cancel();
        }
        self.generation.set(self.generation.get().wrapping_add(1));
        if self.preview_target.borrow().is_none() {
            self.notify_dashboard_shown(route);
        }
    }

    /// Re-samples the active dashboard's leftmost column after it is shown/laid out.
    pub fn notify_dashboard_shown(&self, route: AppRoute) {
        if self.active_route.get() != route || self.preview_target.borrow().is_some() {
            return;
        }
        if let Some(old) = self.pending_sample_idle.borrow_mut().take() {
            old.remove();
        }
        // Coalesce into one post-layout pass right after GTK completes layout / adjustment allocation
        let ctrl = self.clone();
        let id = glib::idle_add_local_once(move || {
            *ctrl.pending_sample_idle.borrow_mut() = None;
            if ctrl.active_route.get() == route && ctrl.preview_target.borrow().is_none() {
                ctrl.run_sampler_now(route, false);
            }
        });
        *self.pending_sample_idle.borrow_mut() = Some(id);
    }

    /// Registers a `WallexGalleryGrid` + its `ScrolledWindow` for hover + leftmost 3-stop sampling.
    pub fn register_grid(
        &self,
        route: AppRoute,
        grid: &WallexGalleryGrid,
        scrolled: &gtk4::ScrolledWindow,
    ) {
        let c_enter = self.clone();
        let c_leave = self.clone();
        grid.set_hover_callbacks(
            Rc::new(move |id, path| c_enter.on_tile_hover_enter(route, id, path)),
            Rc::new(move |id| c_leave.on_tile_hover_leave(&id)),
        );

        let grid_weak = grid.downgrade();
        let sampler: SamplerFn = Rc::new(move || {
            grid_weak
                .upgrade()
                .map(|g| g.sample_leftmost_thirds())
                .unwrap_or_default()
        });
        self.register_sampler_with_scroll(route, scrolled, sampler);

        let c_items = self.clone();
        grid.set_on_layout_or_items_changed(Rc::new(move || {
            if c_items.active_route.get() == route {
                c_items.notify_dashboard_shown(route);
            }
        }));
    }

    /// Registers `CategoriesDashboard` FlowBox + ScrolledWindow with the shared controller.
    pub fn register_categories(&self, dash: &CategoriesDashboard) {
        let route = AppRoute::Categories;
        let d_sample = dash.clone();
        let sampler: SamplerFn = Rc::new(move || d_sample.sample_leftmost_thirds());
        self.register_sampler_with_scroll(route, &dash.scrolled, sampler);

        let c_render = self.clone();
        dash.set_on_cards_rendered(Rc::new(move |cards| {
            for (widget, id, path) in cards {
                c_render.attach_hover_controller(widget, route, id.clone(), path.clone());
            }
            if c_render.active_route.get() == route {
                c_render.notify_dashboard_shown(route);
            }
        }));
    }

    /// Registers `DownloadsDashboard` list + ScrolledWindow with the shared controller.
    pub fn register_downloads(&self, dash: &DownloadsDashboard) {
        let route = AppRoute::Downloads;
        let d_sample = dash.clone();
        let sampler: SamplerFn = Rc::new(move || d_sample.sample_leftmost_thirds());
        self.register_sampler_with_scroll(route, &dash.scrolled, sampler);

        let c_render = self.clone();
        dash.set_on_cards_rendered(Rc::new(move |cards| {
            for (widget, id, path) in cards {
                c_render.attach_hover_controller(widget, route, id.clone(), path.clone());
            }
            if c_render.active_route.get() == route {
                c_render.notify_dashboard_shown(route);
            }
        }));
    }

    /// Registers `DevicesDashboard` cards + ScrolledWindow with the shared controller.
    pub fn register_devices(&self, dash: &DevicesDashboard) {
        let route = AppRoute::MyDevices;
        let d_sample = dash.clone();
        let sampler: SamplerFn = Rc::new(move || d_sample.sample_leftmost_thirds());
        self.register_sampler_with_scroll(route, &dash.root, sampler);

        let c_render = self.clone();
        dash.set_on_cards_rendered(Rc::new(move |cards| {
            for (widget, id, path) in cards {
                c_render.attach_hover_controller(widget, route, id.clone(), path.clone());
            }
            if c_render.active_route.get() == route {
                c_render.notify_dashboard_shown(route);
            }
        }));
    }

    fn register_sampler_with_scroll(
        &self,
        route: AppRoute,
        scrolled: &gtk4::ScrolledWindow,
        sampler: SamplerFn,
    ) {
        self.dashboard_samplers
            .borrow_mut()
            .insert(route, sampler);

        let vadj = scrolled.vadjustment();
        let c_scroll = self.clone();
        vadj.connect_value_changed(move |_| {
            c_scroll.schedule_throttled_sample(route);
        });
        let c_adj = self.clone();
        vadj.connect_changed(move |_| {
            if c_adj.active_route.get() == route {
                c_adj.schedule_throttled_sample(route);
            }
        });
    }

    fn schedule_throttled_sample(&self, route: AppRoute) {
        if self.active_route.get() != route || self.preview_target.borrow().is_some() {
            return;
        }
        if self.scroll_timers.borrow().contains_key(&route) {
            // Coalesce rapid scroll events within the ~100ms window
            return;
        }
        let ctrl = self.clone();
        let tid = glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
            ctrl.scroll_timers.borrow_mut().remove(&route);
            if ctrl.active_route.get() == route && ctrl.preview_target.borrow().is_none() {
                ctrl.run_sampler_now(route, false);
            }
        });
        self.scroll_timers.borrow_mut().insert(route, tid);
    }

    fn run_sampler_now(&self, route: AppRoute, force: bool) {
        let sampler_opt = self.dashboard_samplers.borrow().get(&route).cloned();
        let Some(sampler) = sampler_opt else {
            // Unregistered dashboard (e.g. Settings): Rule 4 preserves existing color.
            return;
        };
        let triplet = sampler();
        self.update_dashboard_triplet(route, triplet, force);
    }

    fn update_dashboard_triplet(
        &self,
        route: AppRoute,
        triplet: Vec<(String, PathBuf)>,
        force: bool,
    ) {
        let changed = {
            let mut map = self.dashboard_triplets.borrow_mut();
            let same = map
                .get(&route)
                .map(|prev| {
                    prev.len() == triplet.len()
                        && prev
                            .iter()
                            .zip(triplet.iter())
                            .all(|(a, b)| a.0 == b.0 && a.1 == b.1)
                })
                .unwrap_or(false);
            map.insert(route, triplet.clone());
            !same
        };

        if self.active_route.get() != route
            || self.preview_target.borrow().is_some()
            || self.hovered_target.borrow().is_some()
        {
            return;
        }

        // Rule 4: Empty list keeps current sidebar color, never resets to startup fallback
        if triplet.is_empty() {
            return;
        }

        if force || changed || self.last_was_provisional.get() {
            self.resolve_and_apply(force);
        }
    }

    fn clear_hover_timers_and_state(&self) {
        *self.pending_hover_id.borrow_mut() = None;
        *self.hovered_target.borrow_mut() = None;
        if let Some(tid) = self.hover_enter_timer.borrow_mut().take() {
            tid.remove();
        }
        if let Some(tid) = self.hover_leave_timer.borrow_mut().take() {
            tid.remove();
        }
    }

    fn current_target(&self) -> Option<ResolvedTarget> {
        if let Some((id, path)) = self.preview_target.borrow().clone() {
            return Some(ResolvedTarget::Single(id, path));
        }
        if let Some((id, path)) = self.hovered_target.borrow().clone() {
            return Some(ResolvedTarget::Single(id, path));
        }
        let route = self.active_route.get();
        let triplet = self.dashboard_triplets.borrow().get(&route).cloned()?;
        let first = triplet.first()?.clone();
        let second = triplet.get(1).cloned().unwrap_or_else(|| first.clone());
        let third = triplet.get(2).cloned().unwrap_or_else(|| second.clone());
        Some(ResolvedTarget::Triplet([first, second, third]))
    }

    fn resolve_and_apply(&self, force: bool) {
        let Some(target) = self.current_target() else {
            // Rule 4: keep current color when page has no tiles
            return;
        };
        let light = self.light_mode.get();
        let spec = match &target {
            ResolvedTarget::Single(id, _) => TintSpec::Single(id.clone(), light),
            ResolvedTarget::Triplet([a, b, c]) => {
                TintSpec::Triplet([a.0.clone(), b.0.clone(), c.0.clone()], light)
            }
        };

        if !force
            && !self.last_was_provisional.get()
            && self.last_applied_spec.borrow().as_ref() == Some(&spec)
        {
            return;
        }

        // Fast path: check if every needed wallpaper ID already has cached palette + 28x44 backdrop bytes
        let entries_needed: Vec<(String, PathBuf)> = match &target {
            ResolvedTarget::Single(id, path) => vec![(id.clone(), path.clone())],
            ResolvedTarget::Triplet([a, b, c]) => {
                let mut uniq = Vec::with_capacity(3);
                for item in [a, b, c] {
                    if !uniq.iter().any(|(uid, _)| uid == &item.0) {
                        uniq.push(item.clone());
                    }
                }
                uniq
            }
        };

        let t0 = if trace_enabled() { Some(Instant::now()) } else { None };
        let gen = self.generation.get().wrapping_add(1);
        self.generation.set(gen);

        let all_cached = entries_needed.iter().all(|(id, _)| {
            self.palette_svc
                .get_vivid_entry(id)
                .map(|(_, raw)| raw.is_some())
                .unwrap_or(false)
        });
        if all_cached {
            if let Some((pal, tex)) = self.compose_from_cache(&target, light) {
                *self.last_applied_spec.borrow_mut() = Some(spec);
                self.last_was_provisional.set(false);
                self.sidebar.set_target_glass(pal, tex);
                if let Some(start) = t0 {
                    trace_log(
                        "Tint",
                        format!(
                            "cache_hit route={} gen={gen} top={} mid={} bot={} elapsed_ms={:.2}",
                            self.active_route.get().id(),
                            pal.top.to_hex(),
                            pal.mid.to_hex(),
                            pal.bottom.to_hex(),
                            start.elapsed().as_secs_f64() * 1000.0
                        ),
                    );
                }
            }
            return;
        }

        // Coalesce while a background extraction worker is already running
        if self.in_flight.get() {
            self.queued_dirty.set(true);
            return;
        }

        let mut inputs: Vec<ExtractInput> = Vec::new();
        let mut waiting_thumbs: Vec<(String, PathBuf)> = Vec::new();
        for (id, path) in &entries_needed {
            let cached_complete = self
                .palette_svc
                .get_vivid_entry(id)
                .map(|(_, raw)| raw.is_some())
                .unwrap_or(false);
            if cached_complete {
                continue;
            }
            // Prefer pre-downsampled 56x56 RGBA sample computed off main thread by ImageLoaderService
            // (zero main-thread tex.download GPU readback on full-res Preview textures!)
            if let Some(sample) = self.loader.get_sample_rgba(path) {
                inputs.push(ExtractInput {
                    key: id.clone(),
                    pixels_rgba: Some((sample.0, sample.1, sample.2.clone())),
                    thumb_path: None,
                    source_kind: "sample_rgba",
                });
            } else {
                let thumb_file = self.thumbs.thumb_path(path, 580);
                if thumb_file.exists() {
                    inputs.push(ExtractInput {
                        key: id.clone(),
                        pixels_rgba: None,
                        thumb_path: Some(thumb_file),
                        source_kind: "disk_thumb",
                    });
                } else if is_image_source_reachable(path) {
                    waiting_thumbs.push((id.clone(), path.clone()));
                }
            }
        }

        // Request any missing thumbnails through ImageLoaderService's cached thumbnail queue
        for (wait_id, wait_path) in &waiting_thumbs {
            let should_spawn = !self.inflight_thumb_waits.borrow().contains_key(wait_id);
            if should_spawn {
                let tok = CancelToken::new();
                self.inflight_thumb_waits
                    .borrow_mut()
                    .insert(wait_id.clone(), tok.clone());
                let tok_c = tok.clone();
                let rx = self.loader.request_texture(
                    wait_path.clone(),
                    TextureKind::Thumbnail,
                    tok,
                );
                let ctrl = self.clone();
                let loader = self.loader.clone();
                let wid = wait_id.clone();
                let wpath = wait_path.clone();
                glib::spawn_future_local(async move {
                    if let Ok(Ok(tex)) = rx.recv().await {
                        loader.store_cached(&wpath, TextureKind::Thumbnail, tex);
                    }
                    if tok_c.is_cancelled() {
                        return;
                    }
                    ctrl.inflight_thumb_waits.borrow_mut().remove(&wid);
                    let relevant = ctrl.current_target().map(|t| match t {
                        ResolvedTarget::Single(cur_id, _) => cur_id == wid,
                        ResolvedTarget::Triplet([a, b, c]) => {
                            a.0 == wid || b.0 == wid || c.0 == wid
                        }
                    }).unwrap_or(false);
                    if relevant {
                        ctrl.queued_dirty.set(true);
                        if !ctrl.in_flight.get() {
                            ctrl.queued_dirty.set(false);
                            ctrl.resolve_and_apply(false);
                        }
                    }
                });
            }
        }

        if inputs.is_empty() {
            if !waiting_thumbs.is_empty() {
                if let Some((pal, tex)) = self.compose_provisional_from_cache(&target, light) {
                    *self.last_applied_spec.borrow_mut() = Some(spec);
                    self.last_was_provisional.set(true);
                    self.sidebar.set_target_glass(pal, tex);
                }
            } else if let Some((pal, tex)) = self.compose_provisional_from_cache(&target, light) {
                *self.last_applied_spec.borrow_mut() = Some(spec);
                self.last_was_provisional.set(false);
                self.sidebar.set_target_glass(pal, tex);
            }
            return;
        }

        // Single background worker computation in flight
        self.in_flight.set(true);
        self.queued_dirty.set(false);
        let palette_svc = self.palette_svc.clone();
        let ctrl = self.clone();
        let spec_clone = spec;
        let is_provisional = !waiting_thumbs.is_empty();
        let (tx, rx) = async_channel::bounded::<()>(1);

        glib::spawn_future_local(async move {
            let _ = rx.recv().await;
            ctrl.in_flight.set(false);
            if ctrl.generation.get() == gen {
                if let Some((pal, tex)) = ctrl.compose_provisional_from_cache(&target, light) {
                    *ctrl.last_applied_spec.borrow_mut() = Some(spec_clone);
                    ctrl.last_was_provisional.set(is_provisional);
                    ctrl.sidebar.set_target_glass(pal, tex);
                    if let Some(start) = t0 {
                        trace_log(
                            "Tint",
                            format!(
                                "worker_applied route={} gen={gen} top={} mid={} bot={} elapsed_ms={:.2}",
                                ctrl.active_route.get().id(),
                                pal.top.to_hex(),
                                pal.mid.to_hex(),
                                pal.bottom.to_hex(),
                                start.elapsed().as_secs_f64() * 1000.0
                            ),
                        );
                    }
                }
            }
            if ctrl.queued_dirty.replace(false) {
                ctrl.resolve_and_apply(false);
            }
        });

        let spawn_res = std::thread::Builder::new()
            .name("wallex-tint-worker".into())
            .spawn(move || {
                for item in inputs {
                    trace_log("TintWorker", format!("extract key={} src={}", item.key, item.source_kind));
                    let _ = palette_svc.extract_vivid_from_thumbnail_source(
                        &item.key,
                        item.pixels_rgba,
                        item.thumb_path,
                    );
                }
                let _ = tx.send_blocking(());
            });
        if spawn_res.is_err() {
            self.in_flight.set(false);
        }
    }

    fn entry_palette_or_fallback(
        &self,
        id: &str,
    ) -> Option<(SidebarPalette, Option<Vec<u8>>)> {
        if let Some(cached) = self.palette_svc.get_vivid_entry(id) {
            return Some(cached);
        }
        self.palette_svc
            .get_boosted_fallback(id)
            .map(|pal| (pal, None))
    }

    fn compose_from_cache(
        &self,
        target: &ResolvedTarget,
        light: bool,
    ) -> Option<(SidebarPalette, Option<gtk4::gdk::Texture>)> {
        self.compose_provisional_from_cache(target, light)
    }

    fn compose_provisional_from_cache(
        &self,
        target: &ResolvedTarget,
        light: bool,
    ) -> Option<(SidebarPalette, Option<gtk4::gdk::Texture>)> {
        let (base_pal, raw_opt) = match target {
            ResolvedTarget::Single(id, _) => self.entry_palette_or_fallback(id)?,
            ResolvedTarget::Triplet([a, b, c]) => {
                let ea = self.entry_palette_or_fallback(&a.0);
                let eb = self.entry_palette_or_fallback(&b.0);
                let ec = self.entry_palette_or_fallback(&c.0);

                let first = ea.clone().or_else(|| eb.clone()).or_else(|| ec.clone())?;
                let pa = ea.as_ref().map(|x| x.0).unwrap_or(first.0);
                let pb = eb.as_ref().map(|x| x.0).unwrap_or(pa);
                let pc = ec.as_ref().map(|x| x.0).unwrap_or(pb);

                let ra = ea.as_ref().and_then(|x| x.1.as_deref());
                let rb = eb.as_ref().and_then(|x| x.1.as_deref());
                let rc = ec.as_ref().and_then(|x| x.1.as_deref());

                let pal = compose_three_stop_palette(pa, pb, pc);
                let raw = compose_three_stop_backdrop_rgba(ra, rb, rc).map(|(_, _, r)| r);
                (pal, raw)
            }
        };

        let effective = if light {
            base_pal.adapt_for_light_mode()
        } else {
            base_pal
        };
        let tex = raw_opt.and_then(|raw| PaletteService::texture_from_rgba(28, 44, raw));
        Some((effective, tex))
    }
}

/// Shared leftmost-column top/middle/bottom third sampler for Flows and vertical card lists
/// (`Categories`, `Downloads`, `My Devices`).
pub fn sample_widgets_leftmost_thirds(
    cards: &[(gtk4::Widget, String, PathBuf)],
    container: &impl IsA<gtk4::Widget>,
    scrolled: &gtk4::ScrolledWindow,
) -> Vec<(String, PathBuf)> {
    if cards.is_empty() {
        return Vec::new();
    }
    let vadj = scrolled.vadjustment();
    let sy = vadj.value();
    let vh = vadj.page_size().max(scrolled.height() as f64).max(320.0);
    let view_top = sy;
    let view_bot = sy + vh;

    let mut positioned: Vec<(f64, f64, f64, &str, &PathBuf)> = Vec::new();
    for (w, id, path) in cards {
        if !is_image_source_reachable(path) {
            continue;
        }
        if let Some(b) = w.compute_bounds(container) {
            let x = b.x() as f64;
            let y = b.y() as f64;
            let bw = b.width() as f64;
            let bh = b.height() as f64;
            if bw > 2.0 && bh > 2.0 {
                positioned.push((x, y, bh, id.as_str(), path));
            }
        }
    }

    if positioned.is_empty() {
        return cards
            .iter()
            .filter(|(_, _, p)| is_image_source_reachable(p))
            .take(3)
            .map(|(_, id, p)| (id.clone(), p.clone()))
            .collect();
    }

    let mut vis: Vec<_> = positioned
        .iter()
        .copied()
        .filter(|&(_, y, h, _, _)| y + h > view_top + 2.0 && y < view_bot - 2.0)
        .collect();
    if vis.is_empty() {
        vis = positioned;
    }

    let min_x = vis.iter().map(|c| c.0).fold(f64::INFINITY, f64::min);
    let leftmost: Vec<_> = vis
        .into_iter()
        .filter(|c| (c.0 - min_x).abs() <= 24.0)
        .collect();
    if leftmost.is_empty() {
        return Vec::new();
    }

    let pick_band = |b0: f64, b1: f64| -> Option<(String, PathBuf)> {
        let target_y = (b0 + b1) * 0.5;
        let best = leftmost.iter().max_by(|a, b| {
            let ov_a = (a.1 + a.2).min(b1) - a.1.max(b0);
            let ov_b = (b.1 + b.2).min(b1) - b.1.max(b0);
            let da = ((a.1 + a.2 * 0.5) - target_y).abs();
            let db = ((b.1 + b.2 * 0.5) - target_y).abs();
            let sa = if ov_a > 0.0 { 1_000_000.0 + ov_a } else { -da };
            let sb = if ov_b > 0.0 { 1_000_000.0 + ov_b } else { -db };
            sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
        })?;
        Some((best.3.to_string(), best.4.clone()))
    };

    let t0 = pick_band(view_top, view_top + vh / 3.0);
    let t1 = pick_band(view_top + vh / 3.0, view_top + 2.0 * vh / 3.0);
    let t2 = pick_band(view_top + 2.0 * vh / 3.0, view_bot);
    [t0, t1, t2].into_iter().flatten().collect()
}
