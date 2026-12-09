use crate::components::build_empty_state;
use crate::services::{
    sample_widgets_leftmost_thirds, CancelToken, ImageLoaderService, TextureKind,
};
use crate::utils::diagnostics::format_bytes;
use crate::wallpaper::DownloadRecord;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub type RenderedCardsCallback = Rc<dyn Fn(&[(gtk4::Widget, String, PathBuf)])>;

#[derive(Clone)]
pub struct DownloadsDashboard {
    pub root: gtk4::Box,
    pub scrolled: gtk4::ScrolledWindow,
    stack: gtk4::Stack,
    list_box: gtk4::Box,
    summary_lbl: gtk4::Label,
    rendered_cards: Rc<RefCell<Vec<(gtk4::Widget, String, PathBuf)>>>,
    last_snapshot: Rc<RefCell<Option<Vec<(DownloadRecord, bool)>>>>,
    on_cards_rendered: Rc<RefCell<Option<RenderedCardsCallback>>>,
    loader: ImageLoaderService,
    on_remove: Rc<dyn Fn(String)>,
    on_apply_path: Rc<dyn Fn(PathBuf, String)>,
    on_preview_record: Rc<dyn Fn(DownloadRecord)>,
}

impl DownloadsDashboard {
    pub fn new(
        loader: ImageLoaderService,
        on_remove: Rc<dyn Fn(String)>,
        on_apply_path: Rc<dyn Fn(PathBuf, String)>,
        on_preview_record: Rc<dyn Fn(DownloadRecord)>,
        on_browse_explore: Rc<dyn Fn()>,
    ) -> Self {
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .hexpand(true)
            .vexpand(true)
            .build();

        let top = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .margin_top(12)
            .margin_start(18)
            .margin_end(18)
            .build();

        let summary_lbl = gtk4::Label::new(Some("0 downloaded wallpapers"));
        summary_lbl.add_css_class("dim-label");
        summary_lbl.set_xalign(0.0);
        summary_lbl.set_hexpand(true);
        top.append(&summary_lbl);

        let list_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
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
            .child(&list_box)
            .build();

        let stack = gtk4::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        stack.add_named(&scrolled, Some("list"));

        let empty = build_empty_state(
            "wallex-downloads-symbolic",
            "No downloaded wallpapers yet",
            "Open any wallpaper preview and click Download to save a copy to your Pictures/Wallex directory.",
            Some("Explore Wallpapers"),
            Some(Box::new(move || on_browse_explore())),
        );
        stack.add_named(&empty, Some("empty"));

        root.append(&top);
        root.append(&stack);

        Self {
            root,
            scrolled,
            stack,
            list_box,
            summary_lbl,
            rendered_cards: Rc::new(RefCell::new(Vec::new())),
            last_snapshot: Rc::new(RefCell::new(None)),
            on_cards_rendered: Rc::new(RefCell::new(None)),
            loader,
            on_remove,
            on_apply_path,
            on_preview_record,
        }
    }

    pub fn set_on_cards_rendered(&self, cb: RenderedCardsCallback) {
        *self.on_cards_rendered.borrow_mut() = Some(cb);
    }

    pub fn sample_leftmost_thirds(&self) -> Vec<(String, PathBuf)> {
        let cards = self.rendered_cards.borrow();
        sample_widgets_leftmost_thirds(&cards, &self.list_box, &self.scrolled)
    }

    pub fn set_downloads(&self, records: Vec<DownloadRecord>) {
        let checked: Vec<(DownloadRecord, bool)> = records
            .into_iter()
            .map(|r| {
                let exists = Path::new(&r.file_path).exists();
                (r, exists)
            })
            .collect();
        self.set_downloads_checked(checked);
    }

    pub fn set_downloads_checked(&self, records: Vec<(DownloadRecord, bool)>) {
        if self.last_snapshot.borrow().as_ref() == Some(&records) {
            return;
        }
        *self.last_snapshot.borrow_mut() = Some(records.clone());

        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        let total_bytes: u64 = records.iter().map(|(r, _)| r.file_size_bytes).sum();
        self.summary_lbl.set_text(&format!(
            "{} file{} · {}",
            records.len(),
            if records.len() == 1 { "" } else { "s" },
            format_bytes(total_bytes)
        ));

        if records.is_empty() {
            self.rendered_cards.borrow_mut().clear();
            self.stack.set_visible_child_name("empty");
            if let Some(cb) = self.on_cards_rendered.borrow().as_ref().cloned() {
                cb(&[]);
            }
            return;
        }
        self.stack.set_visible_child_name("list");

        let mut cards = Vec::new();
        for (rec, exists) in records {
            let row = self.build_download_row(&rec, exists);
            if exists {
                let p = PathBuf::from(&rec.file_path);
                let key = if !rec.wallpaper_id.is_empty() {
                    rec.wallpaper_id.clone()
                } else {
                    format!("dlimg:{}", crate::utils::crypto::sha256_hex(rec.file_path.as_bytes()))
                };
                cards.push((row.clone().upcast::<gtk4::Widget>(), key, p));
            }
            self.list_box.append(&row);
        }
        *self.rendered_cards.borrow_mut() = cards.clone();
        if let Some(cb) = self.on_cards_rendered.borrow().as_ref().cloned() {
            cb(&cards);
        }
    }

    fn build_download_row(&self, rec: &DownloadRecord, exists: bool) -> gtk4::Box {
        let card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(14)
            .build();
        card.add_css_class("surface-card");

        let frame = gtk4::Frame::new(None);
        frame.set_size_request(140, 84);
        let pic = gtk4::Picture::new();
        pic.set_content_fit(gtk4::ContentFit::Cover);
        pic.set_size_request(140, 84);
        pic.set_can_shrink(true);
        frame.set_child(Some(&pic));

        let path = PathBuf::from(&rec.file_path);
        if exists {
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
        }

        let col = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(4)
            .hexpand(true)
            .valign(gtk4::Align::Center)
            .build();

        let title_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let title_lbl = gtk4::Label::new(Some(&rec.title));
        title_lbl.add_css_class("title-4");
        title_lbl.set_xalign(0.0);

        let status_lbl = gtk4::Label::new(Some(if exists {
            rec.status.as_str()
        } else {
            "File Moved/Missing"
        }));
        status_lbl.add_css_class(if exists {
            "badge-chip-live"
        } else {
            "badge-chip-demo"
        });

        let res_lbl = gtk4::Label::new(Some(&format!(
            "{} × {} · {}",
            rec.width,
            rec.height,
            format_bytes(rec.file_size_bytes)
        )));
        res_lbl.add_css_class("badge-chip");

        title_row.append(&title_lbl);
        title_row.append(&status_lbl);
        title_row.append(&res_lbl);

        let loc_lbl = gtk4::Label::new(Some(&rec.file_path));
        loc_lbl.set_xalign(0.0);
        loc_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        loc_lbl.add_css_class("caption");
        loc_lbl.set_opacity(0.72);

        col.append(&title_row);
        col.append(&loc_lbl);

        let actions = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .valign(gtk4::Align::Center)
            .build();

        let preview_btn = gtk4::Button::with_label("Preview");
        preview_btn.add_css_class("pill-btn");
        preview_btn.set_sensitive(exists);
        let rec_clone = rec.clone();
        let cb_prev = self.on_preview_record.clone();
        preview_btn.connect_clicked(move |_| cb_prev(rec_clone.clone()));

        let apply_btn = gtk4::Button::with_label("Apply");
        apply_btn.add_css_class("pill-accent");
        apply_btn.set_sensitive(exists);
        let apply_path = PathBuf::from(&rec.file_path);
        let apply_title = rec.title.clone();
        let cb_apply = self.on_apply_path.clone();
        apply_btn.connect_clicked(move |_| cb_apply(apply_path.clone(), apply_title.clone()));

        let open_btn = gtk4::Button::with_label("Open Folder");
        open_btn.add_css_class("pill-btn");
        let open_path = rec.file_path.clone();
        let card_weak = card.downgrade();
        open_btn.connect_clicked(move |_| {
            let p = Path::new(&open_path);
            let target = if p.exists() {
                gio::File::for_path(p)
            } else if let Some(parent) = p.parent() {
                gio::File::for_path(parent)
            } else {
                return;
            };
            let launcher = gtk4::FileLauncher::new(Some(&target));
            let win = card_weak
                .upgrade()
                .and_then(|w| w.root())
                .and_then(|r| r.downcast::<gtk4::Window>().ok());
            if p.exists() {
                launcher.open_containing_folder(win.as_ref(), gio::Cancellable::NONE, |_| {});
            } else {
                launcher.launch(win.as_ref(), gio::Cancellable::NONE, |_| {});
            }
        });

        let remove_btn = gtk4::Button::from_icon_name("wallex-trash-symbolic");
        remove_btn.add_css_class("icon-pill-btn");
        remove_btn.set_tooltip_text(Some("Remove download entry"));
        let rid = rec.id.clone();
        let cb_rem = self.on_remove.clone();
        remove_btn.connect_clicked(move |_| cb_rem(rid.clone()));

        actions.append(&preview_btn);
        actions.append(&apply_btn);
        actions.append(&open_btn);
        actions.append(&remove_btn);

        card.append(&frame);
        card.append(&col);
        card.append(&actions);
        card
    }
}
