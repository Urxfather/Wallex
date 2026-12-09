use crate::components::build_empty_state;
use crate::gallery::WallexGalleryGrid;
use crate::services::ImageLoaderService;
use crate::utils::diagnostics::format_bytes;
use crate::utils::paths::AppPaths;
use crate::wallpaper::{GridDensity, GridLayoutMode, Wallpaper};
use gtk4::gio;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommunityTab {
    AllCommunity,
    MyMedia,
    DharmX,
    CreativeCommons,
}

#[derive(Clone)]
pub struct CommunityDashboard {
    pub root: gtk4::Box,
    pub grid: WallexGalleryGrid,
    pub scrolled: gtk4::ScrolledWindow,
    stack: gtk4::Stack,
    empty_wrap: gtk4::Box,
    search_entry: gtk4::SearchEntry,
    my_media_bar: gtk4::Box,
    my_media_meta_lbl: gtk4::Label,
    my_media_remove_btn: gtk4::Button,
    my_media_tab_btn: gtk4::Button,
    tab: Rc<RefCell<CommunityTab>>,
    community_items: Rc<RefCell<Vec<Wallpaper>>>,
    my_media_items: Rc<RefCell<Vec<Wallpaper>>>,
    filtered_items: Rc<RefCell<Vec<Wallpaper>>>,
    selected_my_media_id: Rc<RefCell<Option<String>>>,
    on_import_paths: Rc<dyn Fn(Vec<PathBuf>)>,
    on_remove_my_media: Rc<dyn Fn(String)>,
}

impl CommunityDashboard {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        loader: ImageLoaderService,
        paths: AppPaths,
        on_open_preview: Rc<dyn Fn(Wallpaper, Vec<Wallpaper>)>,
        on_toggle_fav: Rc<dyn Fn(String)>,
        on_visible_changed: Rc<dyn Fn(Vec<(String, f32)>)>,
        on_import_paths: Rc<dyn Fn(Vec<PathBuf>)>,
        on_remove_my_media: Rc<dyn Fn(String)>,
    ) -> Self {
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .hexpand(true)
            .vexpand(true)
            .build();

        let community_items: Rc<RefCell<Vec<Wallpaper>>> = Rc::new(RefCell::new(Vec::new()));
        let my_media_items: Rc<RefCell<Vec<Wallpaper>>> = Rc::new(RefCell::new(Vec::new()));
        let filtered_items: Rc<RefCell<Vec<Wallpaper>>> = Rc::new(RefCell::new(Vec::new()));
        let tab: Rc<RefCell<CommunityTab>> = Rc::new(RefCell::new(CommunityTab::AllCommunity));
        let selected_my_media_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

        // Clean top filter & My Media tab bar (no "Community Showcase" banner!)
        let controls = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(7)
            .margin_top(10)
            .margin_start(16)
            .margin_end(16)
            .build();

        let btn_all = gtk4::Button::with_label("All Community");
        btn_all.add_css_class("pill-btn");
        btn_all.add_css_class("pill-active");

        let btn_my_media = gtk4::Button::with_label("My Media (0)");
        btn_my_media.add_css_class("pill-btn");

        let btn_dharmx = gtk4::Button::with_label("DharmX Samples");
        btn_dharmx.add_css_class("pill-btn");

        let btn_cc = gtk4::Button::with_label("CC-BY Creators");
        btn_cc.add_css_class("pill-btn");

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let search_entry = gtk4::SearchEntry::new();
        search_entry.set_placeholder_text(Some("Search community & My Media..."));
        search_entry.add_css_class("floating-search");

        controls.append(&btn_all);
        controls.append(&btn_my_media);
        controls.append(&btn_dharmx);
        controls.append(&btn_cc);
        controls.append(&spacer);
        controls.append(&search_entry);

        // Dedicated My Media action & metadata bar (visible when My Media tab is selected)
        let my_media_bar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .margin_start(16)
            .margin_end(16)
            .visible(false)
            .build();
        my_media_bar.add_css_class("surface-card");

        let add_files_btn = gtk4::Button::new();
        add_files_btn.add_css_class("pill-accent");
        let af_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        af_box.append(&gtk4::Image::from_icon_name("wallex-plus-symbolic"));
        af_box.append(&gtk4::Label::new(Some("Add Images")));
        add_files_btn.set_child(Some(&af_box));

        let add_folder_btn = gtk4::Button::new();
        add_folder_btn.add_css_class("pill-btn");
        let fd_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        fd_box.append(&gtk4::Image::from_icon_name("wallex-folder-symbolic"));
        fd_box.append(&gtk4::Label::new(Some("Add Collection Folder")));
        add_folder_btn.set_child(Some(&fd_box));

        let my_media_meta_lbl = gtk4::Label::new(Some(
            "Click a tile to preview or right-click to select · Local files stay on your device (never auto-uploaded).",
        ));
        my_media_meta_lbl.set_xalign(0.0);
        my_media_meta_lbl.set_hexpand(true);
        my_media_meta_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        my_media_meta_lbl.add_css_class("caption");
        my_media_meta_lbl.set_opacity(0.82);

        let my_media_remove_btn = gtk4::Button::new();
        my_media_remove_btn.add_css_class("pill-danger");
        my_media_remove_btn.set_sensitive(false);
        let rem_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(5)
            .build();
        rem_box.append(&gtk4::Image::from_icon_name("wallex-trash-symbolic"));
        rem_box.append(&gtk4::Label::new(Some("Remove")));
        my_media_remove_btn.set_child(Some(&rem_box));

        my_media_bar.append(&add_files_btn);
        my_media_bar.append(&add_folder_btn);
        my_media_bar.append(&my_media_meta_lbl);
        my_media_bar.append(&my_media_remove_btn);

        let f_open = filtered_items.clone();
        let grid_open = Rc::new(move |wp: Wallpaper| {
            let list = f_open.borrow().clone();
            on_open_preview(wp, list);
        });

        let meta_lbl_sel = my_media_meta_lbl.clone();
        let rem_btn_sel = my_media_remove_btn.clone();
        let sel_id_cell = selected_my_media_id.clone();
        let dash_sel_ref: Rc<RefCell<Option<CommunityDashboard>>> = Rc::new(RefCell::new(None));
        let d_sel_c = dash_sel_ref.clone();
        let grid_select: Rc<dyn Fn(Wallpaper)> = Rc::new(move |wp: Wallpaper| {
            if wp.collection == "my_media" {
                *sel_id_cell.borrow_mut() = Some(wp.id.clone());
                rem_btn_sel.set_sensitive(true);
                meta_lbl_sel.set_text(&format!(
                    "{} · {} ({}) · {} · {}",
                    wp.title,
                    wp.dimensions_label(),
                    wp.aspect_ratio,
                    format_bytes(wp.file_size_bytes),
                    wp.filename
                ));
            } else {
                *sel_id_cell.borrow_mut() = None;
                rem_btn_sel.set_sensitive(false);
            }
            if let Some(d) = d_sel_c.borrow().as_ref() {
                d.grid.set_selected_id(Some(wp.id));
            }
        });

        let grid = WallexGalleryGrid::new(
            loader,
            paths,
            grid_open,
            grid_select,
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

        root.append(&controls);
        root.append(&my_media_bar);
        root.append(&stack);

        let dash = Self {
            root,
            grid,
            scrolled,
            stack,
            empty_wrap,
            search_entry: search_entry.clone(),
            my_media_bar,
            my_media_meta_lbl,
            my_media_remove_btn: my_media_remove_btn.clone(),
            my_media_tab_btn: btn_my_media.clone(),
            tab,
            community_items,
            my_media_items,
            filtered_items,
            selected_my_media_id,
            on_import_paths,
            on_remove_my_media,
        };
        *dash_sel_ref.borrow_mut() = Some(dash.clone());

        // Wire Add Images (single or multi-select via GTK FileDialog)
        let d_add_img = dash.clone();
        add_files_btn.connect_clicked(move |btn| d_add_img.open_add_images_dialog(btn));

        // Wire Add Collection Folder
        let d_add_dir = dash.clone();
        add_folder_btn.connect_clicked(move |btn| d_add_dir.open_add_folder_dialog(btn));

        // Wire Remove Selected My Media
        let d_rem = dash.clone();
        my_media_remove_btn.connect_clicked(move |_| {
            let id_opt = d_rem.selected_my_media_id.borrow_mut().take();
            if let Some(id) = id_opt {
                d_rem.my_media_remove_btn.set_sensitive(false);
                d_rem
                    .my_media_meta_lbl
                    .set_text("Click a tile to preview or right-click to select · Local files stay on your device (never auto-uploaded).");
                (d_rem.on_remove_my_media)(id);
            }
        });

        let d1 = dash.clone();
        search_entry.connect_search_changed(move |_| d1.apply_filters());

        let tabs = [
            (btn_all.clone(), CommunityTab::AllCommunity),
            (btn_my_media.clone(), CommunityTab::MyMedia),
            (btn_dharmx.clone(), CommunityTab::DharmX),
            (btn_cc.clone(), CommunityTab::CreativeCommons),
        ];
        for (btn, target_tab) in tabs.iter() {
            let d = dash.clone();
            let t_val = *target_tab;
            let b_all = btn_all.clone();
            let b_mm = btn_my_media.clone();
            let b_dh = btn_dharmx.clone();
            let b_cc = btn_cc.clone();
            btn.connect_clicked(move |_| {
                *d.tab.borrow_mut() = t_val;
                for (b, t) in [
                    (&b_all, CommunityTab::AllCommunity),
                    (&b_mm, CommunityTab::MyMedia),
                    (&b_dh, CommunityTab::DharmX),
                    (&b_cc, CommunityTab::CreativeCommons),
                ] {
                    if t == t_val {
                        b.add_css_class("pill-active");
                    } else {
                        b.remove_css_class("pill-active");
                    }
                }
                d.my_media_bar.set_visible(t_val == CommunityTab::MyMedia);
                d.apply_filters();
                d.grid.emit_visible_palette_weights_force();
            });
        }

        dash
    }

    pub fn open_add_images_dialog(&self, anchor: &impl IsA<gtk4::Widget>) {
        let filter = gtk4::FileFilter::new();
        filter.set_name(Some("Supported Images (PNG, JPEG, WebP, BMP, GIF)"));
        for pat in [
            "*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP", "*.bmp",
            "*.BMP", "*.gif", "*.GIF",
        ] {
            filter.add_pattern(pat);
        }
        let filters = gio::ListStore::new::<gtk4::FileFilter>();
        filters.append(&filter);

        let dlg = gtk4::FileDialog::builder()
            .title("Add Wallpapers to My Media")
            .modal(true)
            .filters(&filters)
            .default_filter(&filter)
            .build();
        let win = anchor
            .root()
            .and_then(|r| r.downcast::<gtk4::Window>().ok());
        let cb = self.on_import_paths.clone();
        dlg.open_multiple(win.as_ref(), gio::Cancellable::NONE, move |res| {
            if let Ok(list) = res {
                let mut paths = Vec::new();
                for idx in 0..list.n_items() {
                    if let Some(obj) = list.item(idx) {
                        if let Ok(file) = obj.downcast::<gio::File>() {
                            if let Some(p) = file.path() {
                                paths.push(p);
                            }
                        }
                    }
                }
                if !paths.is_empty() {
                    cb(paths);
                }
            }
        });
    }

    pub fn open_add_folder_dialog(&self, anchor: &impl IsA<gtk4::Widget>) {
        let dlg = gtk4::FileDialog::builder()
            .title("Import Wallpaper Collection Folder")
            .modal(true)
            .build();
        let win = anchor
            .root()
            .and_then(|r| r.downcast::<gtk4::Window>().ok());
        let cb = self.on_import_paths.clone();
        dlg.select_folder(win.as_ref(), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res {
                if let Some(path) = file.path() {
                    cb(vec![path]);
                }
            }
        });
    }

    pub fn select_my_media_tab(&self) {
        self.my_media_tab_btn.emit_clicked();
    }

    pub fn set_items(&self, community: Vec<Wallpaper>, my_media: Vec<Wallpaper>) {
        self.my_media_tab_btn
            .set_label(&format!("My Media ({})", my_media.len()));
        *self.community_items.borrow_mut() = community;
        *self.my_media_items.borrow_mut() = my_media;
        self.apply_filters();
    }

    pub fn set_layout_preferences(&self, mode: GridLayoutMode, density: GridDensity, reduced: bool) {
        self.grid.set_layout_preferences(mode, density, reduced);
    }

    pub fn mark_viewed(&self, wallpaper_id: &str) {
        for list_cell in [&self.community_items, &self.my_media_items, &self.filtered_items] {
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
        let tab = *self.tab.borrow();

        let source_list: Vec<Wallpaper> = match tab {
            CommunityTab::MyMedia => self.my_media_items.borrow().clone(),
            CommunityTab::AllCommunity => {
                let mut combined = self.community_items.borrow().clone();
                combined.extend(self.my_media_items.borrow().iter().cloned());
                combined
            }
            CommunityTab::DharmX => self
                .community_items
                .borrow()
                .iter()
                .filter(|w| w.source_url.contains("dharmx"))
                .cloned()
                .collect(),
            CommunityTab::CreativeCommons => self
                .community_items
                .borrow()
                .iter()
                .filter(|w| w.license.contains("CC-BY"))
                .cloned()
                .collect(),
        };

        let list: Vec<Wallpaper> = source_list
            .into_iter()
            .filter(|w| {
                if q.is_empty() {
                    return true;
                }
                w.title.to_ascii_lowercase().contains(&q)
                    || w.author.to_ascii_lowercase().contains(&q)
                    || w.category.to_ascii_lowercase().contains(&q)
                    || w.source_name.to_ascii_lowercase().contains(&q)
                    || w.tags.iter().any(|t| t.to_ascii_lowercase().contains(&q))
            })
            .collect();

        let empty = list.is_empty();
        *self.filtered_items.borrow_mut() = list.clone();
        self.grid.set_wallpapers(list);

        if empty {
            while let Some(c) = self.empty_wrap.first_child() {
                self.empty_wrap.remove(&c);
            }
            let empty_widget = if tab == CommunityTab::MyMedia && q.is_empty() {
                let d_emp = self.clone();
                let root_ref = self.root.clone();
                build_empty_state(
                    "wallex-mymedia-symbolic",
                    "No personal wallpapers in My Media yet",
                    "Add single images, multiple files, or an existing wallpaper folder from your computer. Personal media stays strictly local.",
                    Some("Add Images from Computer"),
                    Some(Box::new(move || d_emp.open_add_images_dialog(&root_ref))),
                )
            } else {
                build_empty_state(
                    "wallex-community-symbolic",
                    "No matching items",
                    "Try adjusting your search query or switching tabs.",
                    None,
                    None,
                )
            };
            self.empty_wrap.append(&empty_widget);
            self.stack.set_visible_child_name("empty");
        } else {
            self.stack.set_visible_child_name("grid");
        }
    }
}
