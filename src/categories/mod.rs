use crate::services::{
    sample_widgets_leftmost_thirds, CancelToken, ImageLoaderService, TextureKind,
};
use crate::utils::paths::AppPaths;
use crate::wallpaper::CategoryInfo;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

pub type RenderedCardsCallback = Rc<dyn Fn(&[(gtk4::Widget, String, PathBuf)])>;

#[derive(Clone)]
pub struct CategoriesDashboard {
    pub root: gtk4::Box,
    pub scrolled: gtk4::ScrolledWindow,
    flow: gtk4::FlowBox,
    search_entry: gtk4::SearchEntry,
    categories: Rc<RefCell<Vec<CategoryInfo>>>,
    rendered_cards: Rc<RefCell<Vec<(gtk4::Widget, String, PathBuf)>>>,
    on_cards_rendered: Rc<RefCell<Option<RenderedCardsCallback>>>,
    loader: ImageLoaderService,
    paths: AppPaths,
    on_select_category: Rc<dyn Fn(String)>,
}

impl CategoriesDashboard {
    pub fn new(
        loader: ImageLoaderService,
        paths: AppPaths,
        on_select_category: Rc<dyn Fn(String)>,
    ) -> Self {
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .hexpand(true)
            .vexpand(true)
            .build();

        // Top sub-bar for search within categories
        let top = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(12)
            .margin_top(10)
            .margin_start(18)
            .margin_end(18)
            .build();

        let lead_lbl = gtk4::Label::new(Some(
            "Data-driven categories dynamically backed by the local catalog repository.",
        ));
        lead_lbl.add_css_class("dim-label");
        lead_lbl.set_xalign(0.0);
        lead_lbl.set_hexpand(true);

        let search_entry = gtk4::SearchEntry::new();
        search_entry.set_placeholder_text(Some("Filter categories..."));
        search_entry.add_css_class("floating-search");

        top.append(&lead_lbl);
        top.append(&search_entry);

        let flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .column_spacing(12)
            .row_spacing(12)
            .min_children_per_line(2)
            .max_children_per_line(5)
            .homogeneous(true)
            .margin_top(4)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .build();

        let scrolled = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&flow)
            .build();

        root.append(&top);
        root.append(&scrolled);

        let dash = Self {
            root,
            scrolled,
            flow,
            search_entry: search_entry.clone(),
            categories: Rc::new(RefCell::new(Vec::new())),
            rendered_cards: Rc::new(RefCell::new(Vec::new())),
            on_cards_rendered: Rc::new(RefCell::new(None)),
            loader,
            paths,
            on_select_category,
        };

        let d_search = dash.clone();
        search_entry.connect_search_changed(move |_| d_search.render());

        dash
    }

    pub fn set_categories(&self, cats: Vec<CategoryInfo>) {
        if *self.categories.borrow() == cats {
            return;
        }
        *self.categories.borrow_mut() = cats;
        self.render();
    }

    pub fn set_on_cards_rendered(&self, cb: RenderedCardsCallback) {
        *self.on_cards_rendered.borrow_mut() = Some(cb);
    }

    pub fn sample_leftmost_thirds(&self) -> Vec<(String, PathBuf)> {
        let cards = self.rendered_cards.borrow();
        sample_widgets_leftmost_thirds(&cards, &self.flow, &self.scrolled)
    }

    fn render(&self) {
        while let Some(child) = self.flow.first_child() {
            self.flow.remove(&child);
        }
        let mut new_cards = Vec::new();

        let q = self.search_entry.text().trim().to_ascii_lowercase();
        let cats = self.categories.borrow();
        for cat in cats.iter() {
            if !q.is_empty()
                && !cat.name.to_ascii_lowercase().contains(&q)
                && !cat.description.to_ascii_lowercase().contains(&q)
            {
                continue;
            }
            let card = self.build_category_card(cat);
            if let Some(cover) = &cat.cover_filename {
                let p = self.paths.wallpaper_file(cover);
                let key = format!("catimg:{}", crate::utils::crypto::sha256_hex(cover.as_bytes()));
                new_cards.push((card.clone().upcast::<gtk4::Widget>(), key, p));
            }
            self.flow.insert(&card, -1);
        }
        *self.rendered_cards.borrow_mut() = new_cards.clone();
        if let Some(cb) = self.on_cards_rendered.borrow().as_ref().cloned() {
            cb(&new_cards);
        }
    }

    fn build_category_card(&self, cat: &CategoryInfo) -> gtk4::Button {
        let btn = gtk4::Button::new();
        btn.add_css_class("category-card");
        btn.set_has_frame(false);
        btn.set_overflow(gtk4::Overflow::Hidden);
        btn.set_cursor_from_name(Some("pointer"));

        let overlay = gtk4::Overlay::new();
        overlay.set_size_request(220, 156);

        let pic = gtk4::Picture::new();
        pic.set_content_fit(gtk4::ContentFit::Cover);
        pic.set_can_shrink(true);
        pic.set_hexpand(true);
        pic.set_vexpand(true);
        overlay.set_child(Some(&pic));

        if let Some(cover) = &cat.cover_filename {
            let path = self.paths.wallpaper_file(cover);
            if let Some(tex) = self.loader.get_cached(&path, TextureKind::Thumbnail) {
                pic.set_paintable(Some(&tex));
            } else {
                let tok = CancelToken::new();
                let rx = self
                    .loader
                    .request_texture(path.clone(), TextureKind::Thumbnail, tok);
                let loader = self.loader.clone();
                let pic_c = pic.clone();
                glib::spawn_future_local(async move {
                    if let Ok(Ok(tex)) = rx.recv().await {
                        loader.store_cached(&path, TextureKind::Thumbnail, tex.clone());
                        pic_c.set_paintable(Some(&tex));
                    }
                });
            }
        } else if cat.accent_hex.len() == 7
            && cat.accent_hex.starts_with('#')
            && cat.accent_hex[1..].chars().all(|c| c.is_ascii_hexdigit())
        {
            let provider = gtk4::CssProvider::new();
            provider.load_from_data(&format!(
                ".cat-accent-bg {{ background: linear-gradient(135deg, {}55 0%, rgba(18, 18, 24, 0.92) 100%); }}",
                cat.accent_hex
            ));
            overlay.add_css_class("cat-accent-bg");
            #[allow(deprecated)]
            overlay.style_context().add_provider(&provider, gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }

        // Gradient scrim + metadata overlay
        let scrim = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .valign(gtk4::Align::End)
            .spacing(4)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(14)
            .margin_end(14)
            .build();

        let scrim_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        scrim_wrap.set_hexpand(true);
        scrim_wrap.set_vexpand(true);
        scrim_wrap.set_valign(gtk4::Align::Fill);
        scrim_wrap.add_css_class("cat-scrim-wrap");

        let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        spacer.set_vexpand(true);
        scrim_wrap.append(&spacer);

        let title_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let icon = gtk4::Image::from_icon_name(&cat.icon_name);
        icon.set_pixel_size(16);
        let name_lbl = gtk4::Label::new(Some(&cat.name));
        name_lbl.add_css_class("title-4");
        name_lbl.set_xalign(0.0);
        name_lbl.set_hexpand(true);

        let count_pill = gtk4::Label::new(Some(&format!("{} walls", cat.wallpaper_count)));
        count_pill.add_css_class("badge-chip");

        title_row.append(&icon);
        title_row.append(&name_lbl);
        title_row.append(&count_pill);

        let desc_lbl = gtk4::Label::new(Some(&cat.description));
        desc_lbl.set_xalign(0.0);
        desc_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        desc_lbl.add_css_class("caption");
        desc_lbl.set_opacity(0.76);

        scrim.append(&title_row);
        scrim.append(&desc_lbl);
        scrim_wrap.append(&scrim);
        overlay.add_overlay(&scrim_wrap);

        btn.set_child(Some(&overlay));

        let cb = self.on_select_category.clone();
        let cat_name = cat.name.clone();
        btn.connect_clicked(move |_| cb(cat_name.clone()));
        btn
    }
}
