use crate::wallpaper::{
    CategoryInfo, ExploreSourceFilter, GridDensity, GridLayoutMode, SortOrder,
};
use gtk4::prelude::*;
use std::rc::Rc;

#[derive(Clone)]
pub struct FloatingBottomToolbar {
    pub root: gtk4::Box,
    pub search_entry: gtk4::SearchEntry,
    pub category_btn: gtk4::MenuButton,
    pub category_popover_box: gtk4::Box,
    pub source_btn: gtk4::MenuButton,
    pub selection_label: gtk4::Label,
    pub preview_btn: gtk4::Button,
    pub apply_btn: gtk4::Button,
}

impl FloatingBottomToolbar {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        on_search: Rc<dyn Fn(String)>,
        on_category: Rc<dyn Fn(Option<String>)>,
        on_source: Rc<dyn Fn(ExploreSourceFilter)>,
        on_sort: Rc<dyn Fn(SortOrder)>,
        on_layout: Rc<dyn Fn(GridLayoutMode)>,
        on_density: Rc<dyn Fn(GridDensity)>,
        on_apply: Rc<dyn Fn()>,
        on_preview_selected: Rc<dyn Fn()>,
    ) -> Self {
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(12)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::End)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();

        // Left floating dock pill
        let left_dock = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .valign(gtk4::Align::Center)
            .build();
        left_dock.add_css_class("floating-dock");

        let spark_icon = gtk4::Image::from_icon_name("wallex-mymedia-symbolic");
        spark_icon.set_pixel_size(15);
        spark_icon.set_margin_start(6);

        let selection_label = gtk4::Label::new(Some("Select a wallpaper"));
        selection_label.add_css_class("caption");
        selection_label.set_max_width_chars(22);
        selection_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);

        let preview_btn = gtk4::Button::with_label("Preview");
        preview_btn.add_css_class("pill-btn");
        preview_btn.set_sensitive(false);
        let p_cb = on_preview_selected.clone();
        preview_btn.connect_clicked(move |_| p_cb());

        left_dock.append(&spark_icon);
        left_dock.append(&selection_label);
        left_dock.append(&preview_btn);

        // Right floating dock pill (Search, Source filter, Category filter, Sort, Grid layout, Apply CTA)
        let right_dock = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .valign(gtk4::Align::Center)
            .build();
        right_dock.add_css_class("floating-dock");

        let search_entry = gtk4::SearchEntry::new();
        search_entry.set_placeholder_text(Some("Search wallpapers..."));
        search_entry.add_css_class("floating-search");
        let s_cb = on_search.clone();
        search_entry.connect_search_changed(move |entry| {
            s_cb(entry.text().to_string());
        });

        // Source Filter Popover (All / Curated / Community / My Media)
        let src_pop = gtk4::Popover::new();
        let src_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(3)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        for filter in [
            ExploreSourceFilter::All,
            ExploreSourceFilter::Curated,
            ExploreSourceFilter::Community,
            ExploreSourceFilter::MyMedia,
        ] {
            let b = gtk4::Button::with_label(filter.label());
            b.add_css_class("flat");
            let cb = on_source.clone();
            let pop_ref = src_pop.clone();
            b.connect_clicked(move |_| {
                cb(filter);
                pop_ref.popdown();
            });
            src_box.append(&b);
        }
        src_pop.set_child(Some(&src_box));
        let source_btn = gtk4::MenuButton::builder()
            .icon_name("wallex-mymedia-symbolic")
            .tooltip_text("Filter by Source (Curated, Community, My Media)")
            .popover(&src_pop)
            .build();
        source_btn.add_css_class("icon-pill-btn");

        // Category Filter Popover
        let cat_pop = gtk4::Popover::new();
        let category_popover_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(2)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        let cat_scroll = gtk4::ScrolledWindow::builder()
            .max_content_height(320)
            .propagate_natural_height(true)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(&category_popover_box)
            .build();
        cat_pop.set_child(Some(&cat_scroll));

        let category_btn = gtk4::MenuButton::builder()
            .icon_name("wallex-tag-symbolic")
            .tooltip_text("Filter by Category")
            .popover(&cat_pop)
            .build();
        category_btn.add_css_class("icon-pill-btn");

        // Sort Popover
        let sort_pop = gtk4::Popover::new();
        let sort_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(3)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        for order in [
            SortOrder::Featured,
            SortOrder::MostLiked,
            SortOrder::TitleAsc,
            SortOrder::HighestRes,
        ] {
            let b = gtk4::Button::with_label(order.label());
            b.add_css_class("flat");
            let cb = on_sort.clone();
            let pop_ref = sort_pop.clone();
            b.connect_clicked(move |_| {
                cb(order);
                pop_ref.popdown();
            });
            sort_box.append(&b);
        }
        sort_pop.set_child(Some(&sort_box));
        let sort_btn = gtk4::MenuButton::builder()
            .icon_name("wallex-sort-symbolic")
            .tooltip_text("Sort Wallpapers")
            .popover(&sort_pop)
            .build();
        sort_btn.add_css_class("icon-pill-btn");

        // Grid Layout & Density Popover
        let layout_pop = gtk4::Popover::new();
        let layout_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(4)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(8)
            .margin_end(8)
            .build();

        let mode_hdr = gtk4::Label::new(Some("Grid Layout"));
        mode_hdr.set_xalign(0.0);
        mode_hdr.add_css_class("caption-heading");
        layout_box.append(&mode_hdr);

        for mode in [GridLayoutMode::AdaptiveAspect, GridLayoutMode::UniformGrid] {
            let b = gtk4::Button::with_label(mode.label());
            b.add_css_class("flat");
            let cb = on_layout.clone();
            let pop_ref = layout_pop.clone();
            b.connect_clicked(move |_| {
                cb(mode);
                pop_ref.popdown();
            });
            layout_box.append(&b);
        }

        layout_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        let dens_hdr = gtk4::Label::new(Some("Tile Size"));
        dens_hdr.set_xalign(0.0);
        dens_hdr.add_css_class("caption-heading");
        layout_box.append(&dens_hdr);

        for density in [GridDensity::Compact, GridDensity::Balanced, GridDensity::Large] {
            let b = gtk4::Button::with_label(density.label());
            b.add_css_class("flat");
            let cb = on_density.clone();
            let pop_ref = layout_pop.clone();
            b.connect_clicked(move |_| {
                cb(density);
                pop_ref.popdown();
            });
            layout_box.append(&b);
        }

        layout_pop.set_child(Some(&layout_box));
        let layout_btn = gtk4::MenuButton::builder()
            .icon_name("wallex-layout-symbolic")
            .tooltip_text("Grid Layout & Density")
            .popover(&layout_pop)
            .build();
        layout_btn.add_css_class("icon-pill-btn");

        let apply_btn = gtk4::Button::with_label("Apply");
        apply_btn.add_css_class("pill-accent");
        apply_btn.set_sensitive(false);
        apply_btn.set_tooltip_text(Some("Apply selected wallpaper to desktop"));
        let a_cb = on_apply.clone();
        apply_btn.connect_clicked(move |_| a_cb());

        right_dock.append(&search_entry);
        right_dock.append(&source_btn);
        right_dock.append(&category_btn);
        right_dock.append(&sort_btn);
        right_dock.append(&layout_btn);
        right_dock.append(&apply_btn);

        root.append(&left_dock);
        root.append(&right_dock);

        let toolbar = Self {
            root,
            search_entry,
            category_btn,
            category_popover_box,
            source_btn,
            selection_label,
            preview_btn,
            apply_btn,
        };
        toolbar.populate_categories(&[], on_category);
        toolbar
    }

    pub fn populate_categories(
        &self,
        categories: &[CategoryInfo],
        on_category: Rc<dyn Fn(Option<String>)>,
    ) {
        while let Some(child) = self.category_popover_box.first_child() {
            self.category_popover_box.remove(&child);
        }

        let pop = self.category_btn.popover();

        let all_btn = gtk4::Button::with_label("All Categories");
        all_btn.add_css_class("flat");
        let cb_all = on_category.clone();
        let pop_all = pop.clone();
        all_btn.connect_clicked(move |_| {
            cb_all(None);
            if let Some(p) = pop_all.as_ref() {
                p.popdown();
            }
        });
        self.category_popover_box.append(&all_btn);

        for cat in categories {
            let label = format!("{} ({})", cat.name, cat.wallpaper_count);
            let b = gtk4::Button::with_label(&label);
            b.add_css_class("flat");
            let cb = on_category.clone();
            let name = cat.name.clone();
            let pop_ref = pop.clone();
            b.connect_clicked(move |_| {
                cb(Some(name.clone()));
                if let Some(p) = pop_ref.as_ref() {
                    p.popdown();
                }
            });
            self.category_popover_box.append(&b);
        }
    }

    pub fn set_selected_wallpaper(&self, title: Option<&str>) {
        if let Some(t) = title {
            self.selection_label.set_text(t);
            self.preview_btn.set_sensitive(true);
            self.apply_btn.set_sensitive(true);
        } else {
            self.selection_label.set_text("Select a wallpaper");
            self.preview_btn.set_sensitive(false);
            self.apply_btn.set_sensitive(false);
        }
    }
}
