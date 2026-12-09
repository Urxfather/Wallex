use crate::components::build_empty_state;
use crate::gallery::WallexGalleryGrid;
use crate::services::ImageLoaderService;
use crate::utils::paths::AppPaths;
use crate::wallpaper::{GridDensity, GridLayoutMode, SortOrder, Wallpaper};
use gtk4::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
pub struct FavoritesDashboard {
    pub root: gtk4::Box,
    pub grid: WallexGalleryGrid,
    pub scrolled: gtk4::ScrolledWindow,
    stack: gtk4::Stack,
    search_entry: gtk4::SearchEntry,
    sort_order: Rc<RefCell<SortOrder>>,
    all_favs: Rc<RefCell<Vec<Wallpaper>>>,
    filtered_favs: Rc<RefCell<Vec<Wallpaper>>>,
    count_lbl: gtk4::Label,
}

impl FavoritesDashboard {
    pub fn new(
        loader: ImageLoaderService,
        paths: AppPaths,
        on_open_preview: Rc<dyn Fn(Wallpaper, Vec<Wallpaper>)>,
        on_toggle_fav: Rc<dyn Fn(String)>,
        on_browse_explore: Rc<dyn Fn()>,
        on_visible_changed: Rc<dyn Fn(Vec<(String, f32)>)>,
    ) -> Self {
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .hexpand(true)
            .vexpand(true)
            .build();

        let all_favs: Rc<RefCell<Vec<Wallpaper>>> = Rc::new(RefCell::new(Vec::new()));
        let filtered_favs: Rc<RefCell<Vec<Wallpaper>>> = Rc::new(RefCell::new(Vec::new()));
        let sort_order = Rc::new(RefCell::new(SortOrder::Featured));

        let bar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .margin_top(10)
            .margin_start(16)
            .margin_end(16)
            .build();

        let count_lbl = gtk4::Label::new(Some("0 saved wallpapers"));
        count_lbl.add_css_class("dim-label");
        count_lbl.set_xalign(0.0);
        count_lbl.set_hexpand(true);

        let search_entry = gtk4::SearchEntry::new();
        search_entry.set_placeholder_text(Some("Search favorites..."));
        search_entry.add_css_class("floating-search");

        let sort_pop = gtk4::Popover::new();
        let sort_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(3)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        let sort_btn = gtk4::MenuButton::builder()
            .icon_name("wallex-sort-symbolic")
            .label("Sort")
            .popover(&sort_pop)
            .build();
        sort_btn.add_css_class("pill-btn");

        bar.append(&count_lbl);
        bar.append(&search_entry);
        bar.append(&sort_btn);

        let f_open = filtered_favs.clone();
        let grid_open = Rc::new(move |wp: Wallpaper| {
            let list = f_open.borrow().clone();
            on_open_preview(wp, list);
        });

        let grid = WallexGalleryGrid::new(
            loader,
            paths,
            grid_open,
            Rc::new(|_| {}),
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

        let empty = build_empty_state(
            "wallex-favorites-symbolic",
            "No favorite wallpapers yet",
            "Tap the heart badge on any wallpaper in Explore or Preview to save it permanently across restarts.",
            Some("Discover Wallpapers"),
            Some(Box::new(move || on_browse_explore())),
        );
        stack.add_named(&empty, Some("empty"));

        root.append(&bar);
        root.append(&stack);

        let dash = Self {
            root,
            grid,
            scrolled,
            stack,
            search_entry: search_entry.clone(),
            sort_order,
            all_favs,
            filtered_favs,
            count_lbl,
        };

        for order in [
            SortOrder::Featured,
            SortOrder::MostLiked,
            SortOrder::TitleAsc,
            SortOrder::HighestRes,
        ] {
            let b = gtk4::Button::with_label(order.label());
            b.add_css_class("flat");
            let d = dash.clone();
            let pop = sort_pop.clone();
            b.connect_clicked(move |_| {
                *d.sort_order.borrow_mut() = order;
                d.apply_filters();
                pop.popdown();
            });
            sort_box.append(&b);
        }
        sort_pop.set_child(Some(&sort_box));

        let d_search = dash.clone();
        search_entry.connect_search_changed(move |_| d_search.apply_filters());

        dash
    }

    pub fn set_favorites(&self, items: Vec<Wallpaper>) {
        *self.all_favs.borrow_mut() = items;
        self.apply_filters();
    }

    pub fn set_layout_preferences(&self, mode: GridLayoutMode, density: GridDensity, reduced: bool) {
        self.grid.set_layout_preferences(mode, density, reduced);
    }

    pub fn mark_viewed(&self, wallpaper_id: &str) {
        for list_cell in [&self.all_favs, &self.filtered_favs] {
            for w in list_cell.borrow_mut().iter_mut() {
                if w.id == wallpaper_id {
                    w.is_viewed = true;
                }
            }
        }
        self.grid.mark_viewed(wallpaper_id);
    }

    pub fn apply_filters(&self) {
        let q = self.search_entry.text().trim().to_ascii_lowercase();
        let sort = *self.sort_order.borrow();
        let mut list: Vec<Wallpaper> = self
            .all_favs
            .borrow()
            .iter()
            .filter(|w| {
                if q.is_empty() {
                    return true;
                }
                w.title.to_ascii_lowercase().contains(&q)
                    || w.category.to_ascii_lowercase().contains(&q)
                    || w.tags.iter().any(|t| t.to_ascii_lowercase().contains(&q))
            })
            .cloned()
            .collect();

        match sort {
            SortOrder::Featured => list.sort_by_key(|w| w.sort_order),
            SortOrder::MostLiked => list.sort_by(|a, b| b.likes_count.cmp(&a.likes_count)),
            SortOrder::TitleAsc => list.sort_by(|a, b| a.title.cmp(&b.title)),
            SortOrder::HighestRes => list.sort_by(|a, b| {
                (b.width as u64 * b.height as u64).cmp(&(a.width as u64 * a.height as u64))
            }),
        }

        let total = self.all_favs.borrow().len();
        self.count_lbl.set_text(&format!("{total} saved wallpaper{}", if total == 1 { "" } else { "s" }));

        let is_empty = list.is_empty();
        *self.filtered_favs.borrow_mut() = list.clone();
        self.grid.set_wallpapers(list);
        self.stack
            .set_visible_child_name(if is_empty { "empty" } else { "grid" });
    }
}
