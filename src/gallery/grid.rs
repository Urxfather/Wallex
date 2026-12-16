use crate::components::WallpaperTile;
use crate::services::ImageLoaderService;
use crate::utils::paths::AppPaths;
use crate::wallpaper::{GridDensity, GridLayoutMode, Wallpaper};
use gtk4::glib;
use gtk4::graphene;
use gtk4::gsk;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Debug, Clone, Copy)]
pub struct TileRect {
    pub index: usize,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

mod imp {
    use super::*;

    pub struct WallexGalleryGrid {
        pub items: RefCell<Vec<Wallpaper>>,
        pub rects: RefCell<Vec<TileRect>>,
        pub total_height: Cell<i32>,
        pub last_layout_width: Cell<i32>,
        pub layout_mode: Cell<GridLayoutMode>,
        pub density: Cell<GridDensity>,
        pub reduced_motion: Cell<bool>,
        pub selected_id: RefCell<Option<String>>,
        pub active_tiles: RefCell<HashMap<usize, WallpaperTile>>,
        pub pool: RefCell<Vec<WallpaperTile>>,
        pub scroll_y: Cell<f64>,
        pub viewport_h: Cell<f64>,
        pub loader: RefCell<Option<ImageLoaderService>>,
        pub paths: RefCell<Option<AppPaths>>,
        pub on_open: RefCell<Option<Rc<dyn Fn(Wallpaper)>>>,
        pub on_select: RefCell<Option<Rc<dyn Fn(Wallpaper)>>>,
        pub on_toggle_fav: RefCell<Option<Rc<dyn Fn(String)>>>,
        pub on_visible_changed: RefCell<Option<Rc<dyn Fn(Vec<(String, f32)>)>>>,
        pub last_visible_sig: RefCell<Vec<(String, i32)>>,
        pub on_hover_enter: RefCell<Option<Rc<dyn Fn(String, PathBuf)>>>,
        pub on_hover_leave: RefCell<Option<Rc<dyn Fn(String)>>>,
        pub on_layout_or_items_changed: RefCell<Option<Rc<dyn Fn()>>>,
        pub on_first_image_ready: RefCell<Option<Rc<dyn Fn()>>>,
        pub first_image_emitted: Cell<bool>,
        pub pending_layout_idle: RefCell<Option<glib::SourceId>>,
        pub in_size_allocate: Cell<bool>,
    }

    impl Default for WallexGalleryGrid {
        fn default() -> Self {
            Self {
                items: RefCell::new(Vec::new()),
                rects: RefCell::new(Vec::new()),
                total_height: Cell::new(400),
                last_layout_width: Cell::new(0),
                layout_mode: Cell::new(GridLayoutMode::AdaptiveAspect),
                density: Cell::new(GridDensity::Balanced),
                reduced_motion: Cell::new(false),
                selected_id: RefCell::new(None),
                active_tiles: RefCell::new(HashMap::new()),
                pool: RefCell::new(Vec::new()),
                scroll_y: Cell::new(0.0),
                viewport_h: Cell::new(720.0),
                loader: RefCell::new(None),
                paths: RefCell::new(None),
                on_open: RefCell::new(None),
                on_select: RefCell::new(None),
                on_toggle_fav: RefCell::new(None),
                on_visible_changed: RefCell::new(None),
                last_visible_sig: RefCell::new(Vec::new()),
                on_hover_enter: RefCell::new(None),
                on_hover_leave: RefCell::new(None),
                on_layout_or_items_changed: RefCell::new(None),
                on_first_image_ready: RefCell::new(None),
                first_image_emitted: Cell::new(false),
                pending_layout_idle: RefCell::new(None),
                in_size_allocate: Cell::new(false),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WallexGalleryGrid {
        const NAME: &'static str = "WallexGalleryGrid";
        type Type = super::WallexGalleryGrid;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("wallex-gallery-grid");
        }
    }

    impl ObjectImpl for WallexGalleryGrid {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_hexpand(true);
            obj.set_vexpand(false);
            obj.set_overflow(gtk4::Overflow::Visible);
        }

        fn dispose(&self) {
            if let Some(id) = self.pending_layout_idle.borrow_mut().take() {
                id.remove();
            }
            for (_, tile) in self.active_tiles.borrow_mut().drain() {
                tile.unbind();
                tile.unparent();
            }
            self.pool.borrow_mut().clear();
        }
    }

    impl WidgetImpl for WallexGalleryGrid {
        fn request_mode(&self) -> gtk4::SizeRequestMode {
            gtk4::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk4::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            match orientation {
                gtk4::Orientation::Horizontal => (320, 960, -1, -1),
                gtk4::Orientation::Vertical => {
                    let w = if for_size > 100 {
                        for_size
                    } else {
                        self.last_layout_width.get().max(960)
                    };
                    if w != self.last_layout_width.get() {
                        self.obj().recompute_layout(w);
                    }
                    let h = self.total_height.get().max(300);
                    (h, h, -1, -1)
                }
                _ => (0, 0, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, _height: i32, baseline: i32) {
            let obj = self.obj();
            self.in_size_allocate.set(true);
            let resized = (width - self.last_layout_width.get()).abs() > 1;
            if resized {
                obj.recompute_layout(width);
                obj.sync_visible_tiles();
            }

            let rects = self.rects.borrow();
            let active = self.active_tiles.borrow();
            for (&idx, tile) in active.iter() {
                if let Some(r) = rects.get(idx) {
                    let tw = r.w.round() as i32;
                    let th = r.h.round() as i32;
                    let _ = tile.measure(gtk4::Orientation::Horizontal, tw);
                    let _ = tile.measure(gtk4::Orientation::Vertical, th);
                    let tr = gsk::Transform::new().translate(&graphene::Point::new(r.x as f32, r.y as f32));
                    tile.allocate(tw, th, baseline, Some(tr));
                }
            }
            drop(active);
            drop(rects);
            self.in_size_allocate.set(false);
            if resized {
                obj.schedule_layout_notify();
            }
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let active = self.active_tiles.borrow();
            // Critical Z-Order Pass:
            // Draw resting tiles first (hover_progress == 0.0), shrinking tiles next,
            // and the currently hovered tile DEAD LAST so it cleanly overlaps neighbours!
            let mut order: Vec<(f64, usize, &WallpaperTile)> = active
                .iter()
                .map(|(&idx, tile)| (tile.hover_progress(), idx, tile))
                .collect();
            order.sort_by(|a, b| {
                a.0.partial_cmp(&b.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.1.cmp(&b.1))
            });

            for (_, _, tile) in order {
                obj.snapshot_child(tile, snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct WallexGalleryGrid(ObjectSubclass<imp::WallexGalleryGrid>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl WallexGalleryGrid {
    pub fn new(
        loader: ImageLoaderService,
        paths: AppPaths,
        on_open: Rc<dyn Fn(Wallpaper)>,
        on_select: Rc<dyn Fn(Wallpaper)>,
        on_toggle_fav: Rc<dyn Fn(String)>,
        on_visible_changed: Rc<dyn Fn(Vec<(String, f32)>)>,
    ) -> Self {
        let obj: Self = glib::Object::new();
        let imp = obj.imp();
        *imp.loader.borrow_mut() = Some(loader);
        *imp.paths.borrow_mut() = Some(paths);
        *imp.on_open.borrow_mut() = Some(on_open);
        *imp.on_select.borrow_mut() = Some(on_select);
        *imp.on_toggle_fav.borrow_mut() = Some(on_toggle_fav);
        *imp.on_visible_changed.borrow_mut() = Some(on_visible_changed);
        obj
    }

    pub fn attach_scrolled_window(&self, scrolled: &gtk4::ScrolledWindow) {
        let vadj = scrolled.vadjustment();
        let grid_weak = self.downgrade();
        let vadj_clone = vadj.clone();
        vadj.connect_value_changed(move |adj| {
            if let Some(grid) = grid_weak.upgrade() {
                grid.on_scroll_changed(adj.value(), adj.page_size());
            }
        });
        let grid_weak2 = self.downgrade();
        vadj.connect_changed(move |adj| {
            if let Some(grid) = grid_weak2.upgrade() {
                grid.on_scroll_changed(adj.value(), adj.page_size());
            }
        });
        self.on_scroll_changed(vadj_clone.value(), vadj_clone.page_size());
    }

    fn on_scroll_changed(&self, value: f64, page_size: f64) {
        let imp = self.imp();
        imp.scroll_y.set(value);
        imp.viewport_h.set(page_size.max(320.0));
        self.sync_visible_tiles();
        self.emit_visible_palette_weights();
    }

    pub fn set_wallpapers(&self, items: Vec<Wallpaper>) {
        let imp = self.imp();
        *imp.items.borrow_mut() = items;
        // Clear active tiles and return them to pool so fresh bindings apply cleanly
        let mut active = imp.active_tiles.borrow_mut();
        let mut pool = imp.pool.borrow_mut();
        for (_, tile) in active.drain() {
            tile.unbind();
            tile.unparent();
            pool.push(tile);
        }
        drop(active);
        drop(pool);

        let w = self.width().max(imp.last_layout_width.get()).max(960);
        self.recompute_layout(w);
        self.queue_resize();
        self.sync_visible_tiles();
        self.emit_visible_palette_weights();
        self.schedule_layout_notify();
    }

    pub fn set_layout_preferences(
        &self,
        mode: GridLayoutMode,
        density: GridDensity,
        reduced_motion: bool,
    ) {
        let imp = self.imp();
        let changed = imp.layout_mode.get() != mode
            || imp.density.get() != density
            || imp.reduced_motion.get() != reduced_motion;
        if !changed {
            return;
        }
        imp.layout_mode.set(mode);
        imp.density.set(density);
        imp.reduced_motion.set(reduced_motion);
        let w = self.width().max(imp.last_layout_width.get()).max(960);
        self.recompute_layout(w);
        self.queue_resize();
        self.sync_visible_tiles();
        self.emit_visible_palette_weights();
        self.schedule_layout_notify();
    }

    fn schedule_layout_notify(&self) {
        let imp = self.imp();
        if imp.pending_layout_idle.borrow().is_some() {
            return;
        }
        let grid_weak = self.downgrade();
        let id = glib::idle_add_local_once(move || {
            if let Some(grid) = grid_weak.upgrade() {
                *grid.imp().pending_layout_idle.borrow_mut() = None;
                if let Some(cb) = grid.imp().on_layout_or_items_changed.borrow().as_ref().cloned() {
                    cb();
                }
            }
        });
        *imp.pending_layout_idle.borrow_mut() = Some(id);
    }

    pub fn set_hover_callbacks(
        &self,
        on_hover_enter: Rc<dyn Fn(String, PathBuf)>,
        on_hover_leave: Rc<dyn Fn(String)>,
    ) {
        let imp = self.imp();
        *imp.on_hover_enter.borrow_mut() = Some(on_hover_enter.clone());
        *imp.on_hover_leave.borrow_mut() = Some(on_hover_leave.clone());
        for tile in imp.active_tiles.borrow().values() {
            tile.set_hover_callbacks(on_hover_enter.clone(), on_hover_leave.clone());
        }
        for tile in imp.pool.borrow().iter() {
            tile.set_hover_callbacks(on_hover_enter.clone(), on_hover_leave.clone());
        }
    }

    pub fn set_on_layout_or_items_changed(&self, cb: Rc<dyn Fn()>) {
        *self.imp().on_layout_or_items_changed.borrow_mut() = Some(cb);
    }

    pub fn set_on_first_image_ready(&self, cb: Rc<dyn Fn()>) {
        let grid_weak = self.downgrade();
        let notify = Rc::new(move || {
            if let Some(grid) = grid_weak.upgrade() {
                let imp = grid.imp();
                if !imp.first_image_emitted.replace(true) {
                    if let Some(inner) = imp.on_first_image_ready.borrow().as_ref() {
                        inner();
                    }
                }
            }
        });
        *self.imp().on_first_image_ready.borrow_mut() = Some(cb);
        for tile in self.imp().active_tiles.borrow().values() {
            tile.set_on_texture_ready(notify.clone());
        }
        for tile in self.imp().pool.borrow().iter() {
            tile.set_on_texture_ready(notify.clone());
        }
    }

    /// Samples visible leftmost-column tiles touching the top third, middle third,
    /// and bottom third of the viewport beside the sidebar.
    pub fn sample_leftmost_thirds(&self) -> Vec<(String, PathBuf)> {
        let imp = self.imp();
        let Some(paths) = imp.paths.borrow().clone() else {
            return Vec::new();
        };
        let items = imp.items.borrow();
        let rects = imp.rects.borrow();
        if items.is_empty() || rects.is_empty() {
            return Vec::new();
        }
        let sy = imp.scroll_y.get();
        let vh = imp.viewport_h.get().max(1.0);
        let view_top = sy;
        let view_bot = sy + vh;

        let mut vis: Vec<&TileRect> = rects
            .iter()
            .filter(|r| r.y + r.h > view_top + 2.0 && r.y < view_bot - 2.0)
            .collect();
        if vis.is_empty() {
            vis = rects.iter().collect();
            if vis.is_empty() {
                return Vec::new();
            }
        }

        let min_x = vis.iter().map(|r| r.x).fold(f64::INFINITY, f64::min);
        let leftmost: Vec<&TileRect> = vis
            .into_iter()
            .filter(|r| (r.x - min_x).abs() <= 18.0)
            .collect();
        if leftmost.is_empty() {
            return Vec::new();
        }

        let pick_band = |band_y0: f64, band_y1: f64| -> Option<(String, PathBuf)> {
            let target_y = (band_y0 + band_y1) * 0.5;
            let best = leftmost.iter().max_by(|a, b| {
                let ov_a = (a.y + a.h).min(band_y1) - a.y.max(band_y0);
                let ov_b = (b.y + b.h).min(band_y1) - b.y.max(band_y0);
                let da = ((a.y + a.h * 0.5) - target_y).abs();
                let db = ((b.y + b.h * 0.5) - target_y).abs();
                let sa = if ov_a > 0.0 { 1_000_000.0 + ov_a } else { -da };
                let sb = if ov_b > 0.0 { 1_000_000.0 + ov_b } else { -db };
                sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
            })?;
            let wp = items.get(best.index)?;
            Some((wp.id.clone(), paths.wallpaper_file(&wp.filename)))
        };

        let t0 = pick_band(view_top, view_top + vh / 3.0);
        let t1 = pick_band(view_top + vh / 3.0, view_top + 2.0 * vh / 3.0);
        let t2 = pick_band(view_top + 2.0 * vh / 3.0, view_bot);

        [t0, t1, t2].into_iter().flatten().collect()
    }

    pub fn set_selected_id(&self, selected_id: Option<String>) {
        let imp = self.imp();
        *imp.selected_id.borrow_mut() = selected_id.clone();
        for tile in imp.active_tiles.borrow().values() {
            let is_sel = selected_id
                .as_deref()
                .map(|s| tile.wallpaper_id().as_deref() == Some(s))
                .unwrap_or(false);
            tile.set_selected(is_sel);
        }
    }

    pub fn set_hover_for_index(&self, idx: usize, progress: f64) {
        if let Some(tile) = self.imp().active_tiles.borrow().get(&idx) {
            tile.set_hover_immediate(progress);
        }
    }

    pub fn mark_viewed(&self, wallpaper_id: &str) {
        let imp = self.imp();
        {
            let mut items = imp.items.borrow_mut();
            for w in items.iter_mut() {
                if w.id == wallpaper_id {
                    w.is_viewed = true;
                }
            }
        }
        for tile in imp.active_tiles.borrow().values() {
            if tile.wallpaper_id().as_deref() == Some(wallpaper_id) {
                tile.set_viewed(true);
            }
        }
    }

    pub fn update_single_favorite(&self, wallpaper_id: &str, is_fav: bool) {
        let imp = self.imp();
        let mut items = imp.items.borrow_mut();
        let mut updated_wp = None;
        for w in items.iter_mut() {
            if w.id == wallpaper_id {
                w.is_favorite = is_fav;
                updated_wp = Some(w.clone());
                break;
            }
        }
        drop(items);

        if let Some(wp) = updated_wp {
            if let (Some(loader), Some(paths)) =
                (imp.loader.borrow().as_ref(), imp.paths.borrow().as_ref())
            {
                let sel = imp.selected_id.borrow().clone();
                let rm = imp.reduced_motion.get();
                for tile in imp.active_tiles.borrow().values() {
                    if tile.wallpaper_id().as_deref() == Some(wallpaper_id) {
                        let is_sel = sel.as_deref() == Some(wallpaper_id);
                        tile.bind(
                            wp.clone(),
                            paths.wallpaper_file(wp.thumbnail_source()),
                            loader,
                            is_sel,
                            rm,
                        );
                    }
                }
            }
        }
    }

    pub fn emit_visible_palette_weights(&self) {
        self.emit_visible_palette_weights_inner(false);
    }

    pub fn emit_visible_palette_weights_force(&self) {
        self.emit_visible_palette_weights_inner(true);
    }

    fn emit_visible_palette_weights_inner(&self, force: bool) {
        let imp = self.imp();
        let Some(cb) = imp.on_visible_changed.borrow().as_ref().cloned() else {
            return;
        };
        let items = imp.items.borrow();
        let rects = imp.rects.borrow();
        let sy = imp.scroll_y.get();
        let vh = imp.viewport_h.get();
        let view_top = sy;
        let view_bot = sy + vh;

        let mut weights = Vec::new();
        let mut sig = Vec::new();
        for r in rects.iter() {
            let r_top = r.y;
            let r_bot = r.y + r.h;
            let overlap = (r_bot.min(view_bot) - r_top.max(view_top)).max(0.0);
            if overlap > 10.0 {
                if let Some(wp) = items.get(r.index) {
                    let row_bias = (1.35 - ((r.y - sy) / vh.max(1.0)).clamp(0.0, 1.0) * 0.65) as f32;
                    let frac = (overlap / r.h.max(1.0)) as f32 * row_bias;
                    weights.push((wp.id.clone(), frac));
                    sig.push((wp.id.clone(), (frac * 10.0).round() as i32));
                }
            }
        }
        drop(rects);
        drop(items);

        if force || *imp.last_visible_sig.borrow() != sig {
            *imp.last_visible_sig.borrow_mut() = sig;
            cb(weights);
        }
    }

    fn recompute_layout(&self, total_width: i32) {
        let imp = self.imp();
        let pad_x = 14.0;
        let pad_top = 10.0;
        let pad_bottom = 96.0; // Clear space above floating bottom toolbar
        let avail_w = (total_width as f64 - pad_x * 2.0).max(260.0);
        let density = imp.density.get();
        let gap = density.gap();
        let mode = imp.layout_mode.get();
        let items = imp.items.borrow();

        let mut out = Vec::with_capacity(items.len());
        let mut cur_y = pad_top;

        match mode {
            GridLayoutMode::AdaptiveAspect => {
                let target_h = density.target_row_height();
                let mut row_indices: Vec<(usize, f64)> = Vec::new();
                let mut row_aspect_sum = 0.0;

                for (idx, wp) in items.iter().enumerate() {
                    let aspect = wp.aspect_float().clamp(0.68, 2.20);
                    row_indices.push((idx, aspect));
                    row_aspect_sum += aspect;

                    let est_w =
                        row_aspect_sum * target_h + gap * (row_indices.len().saturating_sub(1) as f64);
                    // Flush row once full (or minimum 3 items on wide screens unless items are ultrawide)
                    if est_w >= avail_w && row_indices.len() >= 2 {
                        let gaps_w = gap * (row_indices.len().saturating_sub(1) as f64);
                        let row_h = ((avail_w - gaps_w) / row_aspect_sum).clamp(140.0, 360.0);
                        let mut cur_x = pad_x;
                        for &(i, asp) in &row_indices {
                            let w = row_h * asp;
                            out.push(TileRect {
                                index: i,
                                x: cur_x,
                                y: cur_y,
                                w,
                                h: row_h,
                            });
                            cur_x += w + gap;
                        }
                        cur_y += row_h + gap;
                        row_indices.clear();
                        row_aspect_sum = 0.0;
                    }
                }

                // Trailing partial row: keep natural proportions without giant stretching
                if !row_indices.is_empty() {
                    let gaps_w = gap * (row_indices.len().saturating_sub(1) as f64);
                    let natural_w = row_aspect_sum * target_h + gaps_w;
                    let row_h = if natural_w > avail_w * 0.72 {
                        ((avail_w - gaps_w) / row_aspect_sum).clamp(145.0, 340.0)
                    } else {
                        target_h
                    };
                    let mut cur_x = pad_x;
                    for &(i, asp) in &row_indices {
                        let w = row_h * asp;
                        out.push(TileRect {
                            index: i,
                            x: cur_x,
                            y: cur_y,
                            w,
                            h: row_h,
                        });
                        cur_x += w + gap;
                    }
                    cur_y += row_h + gap;
                }
            }
            GridLayoutMode::UniformGrid => {
                let cols = density.uniform_columns(avail_w);
                let col_w = (avail_w - gap * (cols.saturating_sub(1) as f64)) / cols as f64;
                let cell_h = col_w / 1.60; // Clean 16:10 frame matching screenshot aesthetic
                for (idx, _) in items.iter().enumerate() {
                    let col = idx % cols;
                    let row = idx / cols;
                    out.push(TileRect {
                        index: idx,
                        x: pad_x + col as f64 * (col_w + gap),
                        y: pad_top + row as f64 * (cell_h + gap),
                        w: col_w,
                        h: cell_h,
                    });
                }
                let rows = items.len().div_ceil(cols);
                if rows > 0 {
                    cur_y = pad_top + rows as f64 * (cell_h + gap);
                }
            }
        }

        let total_h = (cur_y + pad_bottom).round() as i32;
        *imp.rects.borrow_mut() = out;
        imp.total_height.set(total_h);
        imp.last_layout_width.set(total_width);
    }

    fn sync_visible_tiles(&self) {
        let imp = self.imp();
        let (Some(loader), Some(paths)) =
            (imp.loader.borrow().clone(), imp.paths.borrow().clone())
        else {
            return;
        };

        let items = imp.items.borrow();
        let rects = imp.rects.borrow();
        let sy = imp.scroll_y.get();
        let vh = imp.viewport_h.get();
        let preload = 280.0;
        let min_y = (sy - preload).max(0.0);
        let max_y = sy + vh + preload;

        let mut desired: Vec<usize> = Vec::new();
        for r in rects.iter() {
            if r.y + r.h >= min_y && r.y <= max_y {
                desired.push(r.index);
            }
        }

        let mut active = imp.active_tiles.borrow_mut();
        let mut pool = imp.pool.borrow_mut();

        // Recycle tiles scrolled outside viewport buffer
        let to_remove: Vec<usize> = active
            .keys()
            .copied()
            .filter(|idx| !desired.contains(idx))
            .collect();
        let mut changed = !to_remove.is_empty();
        for idx in to_remove {
            if let Some(tile) = active.remove(&idx) {
                tile.unbind();
                tile.unparent();
                pool.push(tile);
            }
        }

        let selected_id = imp.selected_id.borrow().clone();
        let reduced_motion = imp.reduced_motion.get();
        let on_open = imp.on_open.borrow().clone();
        let on_select = imp.on_select.borrow().clone();
        let on_toggle_fav = imp.on_toggle_fav.borrow().clone();
        let on_hover_enter = imp.on_hover_enter.borrow().clone();
        let on_hover_leave = imp.on_hover_leave.borrow().clone();

        for idx in desired {
            if active.contains_key(&idx) {
                continue;
            }
            let Some(wp) = items.get(idx) else {
                continue;
            };
            let tile = pool.pop().unwrap_or_else(|| {
                let t = WallpaperTile::new();
                if let (Some(oo), Some(os), Some(of)) =
                    (on_open.clone(), on_select.clone(), on_toggle_fav.clone())
                {
                    t.set_callbacks(oo, os, of);
                }
                if let (Some(he), Some(hl)) = (on_hover_enter.clone(), on_hover_leave.clone()) {
                    t.set_hover_callbacks(he, hl);
                }
                let grid_weak = self.downgrade();
                t.set_on_texture_ready(Rc::new(move || {
                    if let Some(grid) = grid_weak.upgrade() {
                        let imp = grid.imp();
                        if !imp.first_image_emitted.replace(true) {
                            if let Some(cb) = imp.on_first_image_ready.borrow().as_ref() {
                                cb();
                            }
                        }
                    }
                }));
                t
            });
            tile.set_parent(self);
            let is_sel = selected_id.as_deref() == Some(wp.id.as_str());
            tile.bind(
                wp.clone(),
                paths.wallpaper_file(wp.thumbnail_source()),
                &loader,
                is_sel,
                reduced_motion,
            );
            active.insert(idx, tile);
            changed = true;
        }

        drop(active);
        drop(pool);
        drop(rects);
        drop(items);

        if changed && !imp.in_size_allocate.get() {
            self.queue_allocate();
        }
    }
}
