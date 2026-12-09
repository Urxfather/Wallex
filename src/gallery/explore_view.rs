use crate::components::{build_empty_state, FloatingBottomToolbar};
use crate::gallery::WallexGalleryGrid;
use crate::services::ImageLoaderService;
use crate::utils::paths::AppPaths;
use crate::wallpaper::{
    compare_wallpapers_newest_first, wallpaper_matches_category, CategoryInfo, ExploreSourceFilter,
    GridDensity, GridLayoutMode, SortOrder, Wallpaper,
};
use gtk4::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
pub struct ExploreDashboard {
    pub root: gtk4::Overlay,
    pub grid: WallexGalleryGrid,
    pub scrolled: gtk4::ScrolledWindow,
    pub toolbar: FloatingBottomToolbar,
    stack: gtk4::Stack,
    active_filter_bar: gtk4::Box,
    active_filter_lbl: gtk4::Label,
    all_items: Rc<RefCell<Vec<Wallpaper>>>,
    filtered_items: Rc<RefCell<Vec<Wallpaper>>>,
    search_query: Rc<RefCell<String>>,
    selected_category: Rc<RefCell<Option<String>>>,
    source_filter: Rc<RefCell<ExploreSourceFilter>>,
    sort_order: Rc<RefCell<SortOrder>>,
    on_count_changed: Rc<RefCell<Option<Rc<dyn Fn(usize, Option<String>)>>>>,
}

impl ExploreDashboard {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        loader: ImageLoaderService,
        paths: AppPaths,
        on_open_preview: Rc<dyn Fn(Wallpaper, Vec<Wallpaper>)>,
        on_select_wallpaper: Rc<dyn Fn(Wallpaper)>,
        on_toggle_fav: Rc<dyn Fn(String)>,
        on_apply_selected: Rc<dyn Fn()>,
        on_preview_selected: Rc<dyn Fn()>,
        on_layout_pref_changed: Rc<dyn Fn(GridLayoutMode, GridDensity)>,
        on_visible_changed: Rc<dyn Fn(Vec<(String, f32)>)>,
    ) -> Self {
        let root = gtk4::Overlay::new();
        root.set_hexpand(true);
        root.set_vexpand(true);

        let all_items: Rc<RefCell<Vec<Wallpaper>>> = Rc::new(RefCell::new(Vec::new()));
        let filtered_items: Rc<RefCell<Vec<Wallpaper>>> = Rc::new(RefCell::new(Vec::new()));
        let search_query = Rc::new(RefCell::new(String::new()));
        let selected_category: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let source_filter = Rc::new(RefCell::new(ExploreSourceFilter::All));
        let sort_order = Rc::new(RefCell::new(SortOrder::Featured));
        let on_count_changed: Rc<RefCell<Option<Rc<dyn Fn(usize, Option<String>)>>>> =
            Rc::new(RefCell::new(None));

        let f_items_open = filtered_items.clone();
        let grid_open = Rc::new(move |wp: Wallpaper| {
            let list = f_items_open.borrow().clone();
            on_open_preview(wp, list);
        });

        let grid = WallexGalleryGrid::new(
            loader,
            paths,
            grid_open,
            on_select_wallpaper,
            on_toggle_fav,
            on_visible_changed,
        );

        let scrolled = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&grid)
            .build();
        grid.attach_scrolled_window(&scrolled);

        let stack = gtk4::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        stack.add_named(&scrolled, Some("grid"));

        let empty_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        empty_wrap.set_valign(gtk4::Align::Center);
        stack.add_named(&empty_wrap, Some("empty"));
        stack.set_visible_child_name("grid");

        // Active filter pill banner at top-left when filtering by category/source/search
        let active_filter_bar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .halign(gtk4::Align::Start)
            .valign(gtk4::Align::Start)
            .margin_top(10)
            .margin_start(16)
            .visible(false)
            .build();
        active_filter_bar.add_css_class("floating-dock");

        let active_filter_lbl = gtk4::Label::new(None);
        active_filter_lbl.add_css_class("caption");
        active_filter_lbl.set_margin_start(8);

        let clear_filter_btn = gtk4::Button::with_label("Clear");
        clear_filter_btn.add_css_class("pill-btn");

        active_filter_bar.append(&active_filter_lbl);
        active_filter_bar.append(&clear_filter_btn);

        let main_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        main_box.append(&active_filter_bar);
        main_box.append(&stack);
        root.set_child(Some(&main_box));

        let dash_ref: Rc<RefCell<Option<ExploreDashboard>>> = Rc::new(RefCell::new(None));

        let d1 = dash_ref.clone();
        let on_search: Rc<dyn Fn(String)> = Rc::new(move |q| {
            if let Some(d) = d1.borrow().as_ref() {
                *d.search_query.borrow_mut() = q;
                d.apply_filters();
            }
        });

        let d2 = dash_ref.clone();
        let on_category: Rc<dyn Fn(Option<String>)> = Rc::new(move |cat| {
            if let Some(d) = d2.borrow().as_ref() {
                *d.selected_category.borrow_mut() = cat;
                d.apply_filters();
            }
        });

        let d_src = dash_ref.clone();
        let on_source: Rc<dyn Fn(ExploreSourceFilter)> = Rc::new(move |src| {
            if let Some(d) = d_src.borrow().as_ref() {
                *d.source_filter.borrow_mut() = src;
                d.apply_filters();
            }
        });

        let d3 = dash_ref.clone();
        let on_sort: Rc<dyn Fn(SortOrder)> = Rc::new(move |order| {
            if let Some(d) = d3.borrow().as_ref() {
                *d.sort_order.borrow_mut() = order;
                d.apply_filters();
            }
        });

        let lp1 = on_layout_pref_changed.clone();
        let d4 = dash_ref.clone();
        let on_layout: Rc<dyn Fn(GridLayoutMode)> = Rc::new(move |mode| {
            if let Some(d) = d4.borrow().as_ref() {
                let density = d.grid_density();
                lp1(mode, density);
            }
        });

        let lp2 = on_layout_pref_changed;
        let d5 = dash_ref.clone();
        let on_density: Rc<dyn Fn(GridDensity)> = Rc::new(move |density| {
            if let Some(d) = d5.borrow().as_ref() {
                let mode = d.grid_layout_mode();
                lp2(mode, density);
            }
        });

        let toolbar = FloatingBottomToolbar::new(
            on_search,
            on_category.clone(),
            on_source,
            on_sort,
            on_layout,
            on_density,
            on_apply_selected,
            on_preview_selected,
        );
        root.add_overlay(&toolbar.root);

        let d_clear = dash_ref.clone();
        clear_filter_btn.connect_clicked(move |_| {
            if let Some(d) = d_clear.borrow().as_ref() {
                *d.selected_category.borrow_mut() = None;
                *d.source_filter.borrow_mut() = ExploreSourceFilter::All;
                *d.search_query.borrow_mut() = String::new();
                d.toolbar.search_entry.set_text("");
                d.apply_filters();
            }
        });

        let reset_btn_cb = {
            let d_reset = dash_ref.clone();
            Box::new(move || {
                if let Some(d) = d_reset.borrow().as_ref() {
                    *d.selected_category.borrow_mut() = None;
                    *d.source_filter.borrow_mut() = ExploreSourceFilter::All;
                    *d.search_query.borrow_mut() = String::new();
                    d.toolbar.search_entry.set_text("");
                    d.apply_filters();
                }
            })
        };
        let empty = build_empty_state(
            "wallex-search-symbolic",
            "No matching wallpapers",
            "Try clearing your search query, source filter, or switching to another category.",
            Some("Reset Filters"),
            Some(reset_btn_cb),
        );
        empty_wrap.append(&empty);

        let dash = Self {
            root,
            grid,
            scrolled,
            toolbar,
            stack,
            active_filter_bar,
            active_filter_lbl,
            all_items,
            filtered_items,
            search_query,
            selected_category,
            source_filter,
            sort_order,
            on_count_changed,
        };
        *dash_ref.borrow_mut() = Some(dash.clone());
        dash
    }

    pub fn set_on_count_changed(&self, cb: Rc<dyn Fn(usize, Option<String>)>) {
        *self.on_count_changed.borrow_mut() = Some(cb);
    }

    pub fn set_catalog(&self, items: Vec<Wallpaper>, categories: &[CategoryInfo]) {
        *self.all_items.borrow_mut() = items;
        let d_cat = self.clone();
        let on_cat: Rc<dyn Fn(Option<String>)> = Rc::new(move |cat| {
            d_cat.filter_by_category(cat);
        });
        self.toolbar.populate_categories(categories, on_cat);
        self.apply_filters();
    }

    pub fn filter_by_category(&self, category: Option<String>) {
        *self.selected_category.borrow_mut() = category;
        self.apply_filters();
    }

    pub fn filter_by_source(&self, source: ExploreSourceFilter) {
        *self.source_filter.borrow_mut() = source;
        self.apply_filters();
    }

    pub fn scroll_to_fraction(&self, frac: f64) {
        let adj = self.scrolled.vadjustment();
        let max_scroll = (adj.upper() - adj.page_size()).max(0.0);
        adj.set_value(max_scroll * frac.clamp(0.0, 1.0));
    }

    fn apply_filters(&self) {
        let q = self.search_query.borrow().trim().to_ascii_lowercase();
        let cat = self.selected_category.borrow().clone();
        let src = *self.source_filter.borrow();
        let sort = *self.sort_order.borrow();

        let mut list: Vec<Wallpaper> = self
            .all_items
            .borrow()
            .iter()
            .filter(|w| {
                let src_ok = match src {
                    ExploreSourceFilter::All => true,
                    ExploreSourceFilter::Curated => w.collection == "curated",
                    ExploreSourceFilter::Community => w.collection == "community",
                    ExploreSourceFilter::MyMedia => w.collection == "my_media",
                };
                if !src_ok {
                    return false;
                }
                let cat_ok = match &cat {
                    Some(c) => wallpaper_matches_category(w, c),
                    None => true,
                };
                if !cat_ok {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                w.title.to_ascii_lowercase().contains(&q)
                    || w.category.to_ascii_lowercase().contains(&q)
                    || w.author.to_ascii_lowercase().contains(&q)
                    || w.source_name.to_ascii_lowercase().contains(&q)
                    || w.tags.iter().any(|t| t.to_ascii_lowercase().contains(&q))
            })
            .cloned()
            .collect();

        match sort {
            SortOrder::Featured => list.sort_by(compare_wallpapers_newest_first),
            SortOrder::MostLiked => list.sort_by(|a, b| b.likes_count.cmp(&a.likes_count)),
            SortOrder::TitleAsc => list.sort_by(|a, b| a.title.cmp(&b.title)),
            SortOrder::HighestRes => list.sort_by(|a, b| {
                (b.width as u64 * b.height as u64).cmp(&(a.width as u64 * a.height as u64))
            }),
        }

        if cat.is_some() || !q.is_empty() || src != ExploreSourceFilter::All {
            let mut parts = Vec::new();
            if src != ExploreSourceFilter::All {
                parts.push(format!("Source: {}", src.label()));
            }
            if let Some(c) = &cat {
                parts.push(format!("Category: {c}"));
            }
            if !q.is_empty() {
                parts.push(format!("Query: \"{q}\""));
            }
            self.active_filter_lbl.set_text(&parts.join(" · "));
            self.active_filter_bar.set_visible(true);
        } else {
            self.active_filter_bar.set_visible(false);
        }

        let count = list.len();
        *self.filtered_items.borrow_mut() = list.clone();
        self.grid.set_wallpapers(list);

        if count == 0 {
            self.stack.set_visible_child_name("empty");
        } else {
            self.stack.set_visible_child_name("grid");
        }

        if let Some(cb) = self.on_count_changed.borrow().as_ref() {
            cb(count, cat);
        }
    }

    pub fn grid_layout_mode(&self) -> GridLayoutMode {
        use gtk4::subclass::prelude::*;
        self.grid.imp().layout_mode.get()
    }

    pub fn grid_density(&self) -> GridDensity {
        use gtk4::subclass::prelude::*;
        self.grid.imp().density.get()
    }

    pub fn mark_viewed(&self, wallpaper_id: &str) {
        for w in self.all_items.borrow_mut().iter_mut() {
            if w.id == wallpaper_id {
                w.is_viewed = true;
            }
        }
        for w in self.filtered_items.borrow_mut().iter_mut() {
            if w.id == wallpaper_id {
                w.is_viewed = true;
            }
        }
        self.grid.mark_viewed(wallpaper_id);
    }
}
