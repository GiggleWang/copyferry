//! The selected entry in full, with what is known about it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use base64::{Engine as _, prelude::BASE64_STANDARD as BASE64};
use copyferry_core::content::Kind;
use copyferry_core::history::Entry;
use copyferry_core::now_ms;
use copyferry_core::protocol::{Reply, Request};
use copyferry_view::wording;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use jiff::tz::TimeZone;

use crate::service::ask;

const LONGEST_LINE: usize = 2000;

#[derive(Clone)]
pub struct Preview(Rc<Parts>);

struct Parts {
    root: gtk::Box,
    pages: gtk::Stack,
    text: gtk::TextView,
    scroll: gtk::ScrolledWindow,
    image: gtk::Picture,
    details: gtk::Grid,
    values: [gtk::Label; 4],
    shown: RefCell<Option<Entry>>,
    /// Counts entries, so that a late answer to an older one can be dropped.
    generation: Cell<u64>,
}

impl Preview {
    pub fn new() -> Self {
        let text = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            // The keyboard stays with the search.
            .focusable(false)
            .wrap_mode(gtk::WrapMode::WordChar)
            .left_margin(14)
            .right_margin(14)
            .top_margin(12)
            .bottom_margin(12)
            .css_classes(["full-text"])
            .build();
        let scroll = gtk::ScrolledWindow::builder().child(&text).build();
        let image = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::ScaleDown)
            .margin_start(14)
            .margin_end(14)
            .margin_top(14)
            .margin_bottom(14)
            .build();
        let missing = gtk::Label::builder()
            .label("无法读取内容")
            .css_classes(["dim-label"])
            .build();
        let pages = gtk::Stack::builder().vexpand(true).hexpand(true).build();
        pages.add_named(&gtk::Box::default(), Some("nothing"));
        pages.add_named(&scroll, Some("text"));
        pages.add_named(&image, Some("image"));
        pages.add_named(&missing, Some("missing"));

        let details = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(3)
            .css_classes(["details"])
            .build();
        let values = ["来源", "时间", "大小", "复制"].map(|name| {
            let row = details.child_at(0, 0).map_or(0, |_| rows(&details));
            let name = gtk::Label::builder()
                .label(name)
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build();
            let value = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            details.attach(&name, 0, row, 1, 1);
            details.attach(&value, 1, row, 1, 1);
            value
        });

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&pages);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&details);
        Self(Rc::new(Parts {
            root,
            pages,
            text,
            scroll,
            image,
            details,
            values,
            shown: RefCell::default(),
            generation: Cell::default(),
        }))
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.0.root
    }

    pub fn show(&self, entry: Option<&Entry>) {
        let p = &self.0;
        self.describe(entry);
        let same = p.shown.borrow().as_ref().map(|e| e.id) == entry.map(|e| e.id);
        *p.shown.borrow_mut() = entry.cloned();
        if same {
            return;
        }
        let generation = p.generation.get() + 1;
        p.generation.set(generation);
        // Never leave what another entry left behind: Return copies this one.
        p.pages.set_visible_child_name("nothing");
        p.image.set_paintable(gdk::Paintable::NONE);
        let Some(entry) = entry else { return };
        let (id, kind) = (entry.id, entry.kind);
        let this = self.clone();
        glib::spawn_future_local(async move {
            if kind == Kind::Image {
                // Passing by with the arrow keys should not read every image.
                glib::timeout_future(Duration::from_millis(60)).await;
            }
            if this.0.generation.get() != generation {
                return;
            }
            let content = load(id).await;
            if this.0.generation.get() == generation {
                this.fill(content);
            }
        });
    }

    fn fill(&self, content: Content) {
        let p = &self.0;
        let page = match content {
            Content::Text(text) => {
                p.text
                    .buffer()
                    .set_text(&wording::broken(&text, LONGEST_LINE));
                p.scroll.vadjustment().set_value(0.0);
                "text"
            }
            Content::Image(texture) => {
                p.image.set_paintable(Some(&texture));
                "image"
            }
            Content::Missing => "missing",
        };
        p.pages.set_visible_child_name(page);
    }

    fn describe(&self, entry: Option<&Entry>) {
        let p = &self.0;
        p.details.set_visible(entry.is_some());
        let Some(e) = entry else { return };
        let size = match e.kind {
            Kind::Image => format!("{}，{}", wording::dimensions(e), wording::size(e.bytes)),
            Kind::Text => wording::size(e.bytes),
        };
        let time = wording::time(e.copied_at, now_ms(), &TimeZone::system());
        let uses = format!("{} 次", e.uses);
        for (label, text) in p.values.iter().zip([&e.source, &time, &size, &uses]) {
            label.set_label(text);
        }
    }
}

/// How many rows a grid has.
fn rows(grid: &gtk::Grid) -> i32 {
    (0..)
        .find(|row| grid.child_at(0, *row).is_none())
        .unwrap_or(0)
}

enum Content {
    Text(String),
    Image(gdk::Texture),
    Missing,
}

async fn load(id: i64) -> Content {
    match ask(Request::Show { id }).await {
        Ok(Reply::Text(text)) => Content::Text(text),
        Ok(Reply::Image { png_base64 }) => texture(png_base64)
            .await
            .map_or(Content::Missing, Content::Image),
        _ => Content::Missing,
    }
}

/// Decodes on another thread. A large screenshot takes a while.
pub async fn texture(png_base64: String) -> Option<gdk::Texture> {
    let decode = move || {
        let png = BASE64.decode(png_base64).ok()?;
        gdk::Texture::from_bytes(&glib::Bytes::from_owned(png)).ok()
    };
    gio::spawn_blocking(decode).await.ok().flatten()
}
