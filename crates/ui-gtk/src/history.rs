//! The history window. What it decides is in `copyferry_view::history`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use copyferry_core::Error;
use copyferry_core::content::Kind;
use copyferry_core::history::Entry;
use copyferry_core::now_ms;
use copyferry_core::protocol::{Reply, Request};
use copyferry_view::history::History;
use copyferry_view::wording;
use gtk::{gdk, gio, glib};
use jiff::tz::TimeZone;

use crate::preview::{Preview, texture};
use crate::service::{ask, changes, start};

#[derive(Clone)]
pub struct HistoryWindow(Rc<Parts>);

struct Parts {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    search: gtk::SearchEntry,
    pages: gtk::Stack,
    list: gtk::ListView,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    preview: Preview,
    count: gtk::Label,
    trouble: adw::StatusPage,
    start: gtk::Button,
    model: RefCell<History>,
    /// The rows that exist right now, by entry.
    rows: RefCell<HashMap<i64, Row>>,
    /// The second half of a double click must not copy again.
    copying: Cell<bool>,
    /// The list is being filled, so its selection means nothing.
    filling: Cell<bool>,
    /// Where the pointer was. Scrolling moves rows under a resting pointer.
    pointer: Cell<(f64, f64)>,
}

impl HistoryWindow {
    pub fn new(app: &adw::Application) -> Self {
        let search = gtk::SearchEntry::builder()
            .placeholder_text("搜索剪贴板历史")
            .width_request(380)
            .build();
        let header = adw::HeaderBar::builder().title_widget(&search).build();

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::builder()
            .model(&store)
            .autoselect(false)
            .can_unselect(true)
            .build();
        let list = gtk::ListView::builder()
            .model(&selection)
            .css_classes(["history-list"])
            .focusable(false)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .width_request(340)
            .margin_top(6)
            .build();
        let preview = Preview::new();
        let columns = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        columns.append(&scroll);
        columns.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        columns.append(preview.widget());

        let empty = adw::StatusPage::builder()
            .icon_name("edit-paste-symbolic")
            .title("还没有记录")
            .description("复制文字或图片后，会显示在这里。")
            .build();
        let not_found = adw::StatusPage::builder()
            .icon_name("edit-find-symbolic")
            .title("没有找到")
            .description("搜索只匹配文字内容，不包括图片。")
            .build();
        let start = gtk::Button::builder()
            .label("启动")
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        let trouble = adw::StatusPage::builder()
            .icon_name("dialog-warning-symbolic")
            .child(&start)
            .build();
        let pages = gtk::Stack::builder().vexpand(true).build();
        pages.add_named(&gtk::Box::default(), Some("nothing"));
        pages.add_named(&columns, Some("list"));
        pages.add_named(&empty, Some("empty"));
        pages.add_named(&not_found, Some("not-found"));
        pages.add_named(&trouble, Some("trouble"));

        let keys = gtk::Label::builder()
            .label("↑↓ 选择　回车 复制　Esc 关闭")
            .xalign(0.0)
            .hexpand(true)
            .build();
        let count = gtk::Label::new(None);
        let footer = gtk::Box::builder()
            .css_classes(["footer", "dim-label"])
            .build();
        footer.append(&keys);
        footer.append(&count);

        let body = adw::ToolbarView::builder()
            .content(&pages)
            .top_bar_style(adw::ToolbarStyle::RaisedBorder)
            .bottom_bar_style(adw::ToolbarStyle::RaisedBorder)
            .build();
        body.add_top_bar(&header);
        body.add_bottom_bar(&footer);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&body));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("剪贴板历史")
            .default_width(800)
            .default_height(540)
            .content(&toasts)
            .build();

        let this = Self(Rc::new(Parts {
            window,
            toasts,
            search,
            pages,
            list,
            store,
            selection,
            preview,
            count,
            trouble,
            start,
            model: RefCell::new(History::open()),
            rows: RefCell::default(),
            copying: Cell::default(),
            filling: Cell::default(),
            pointer: Cell::new((-1.0, -1.0)),
        }));
        this.connect();
        this.follow();
        this
    }

    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.0.window
    }

    /// As if just opened.
    pub fn reset(&self) {
        self.0.model.borrow_mut().reopen();
        self.0.search.set_text("");
        self.0.search.grab_focus();
        self.load();
    }

    /// Handlers hold weak references, or the window would never go away.
    fn weak(&self) -> impl Fn() -> Option<Self> + Clone + use<> {
        let weak = Rc::downgrade(&self.0);
        move || weak.upgrade().map(Self)
    }

    fn connect(&self) {
        let p = &self.0;
        let get = self.weak();
        p.search.connect_changed({
            let get = get.clone();
            move |search| {
                let Some(this) = get() else { return };
                if this.0.model.borrow_mut().set_query(&search.text()) {
                    this.load();
                }
            }
        });
        p.search.connect_activate({
            let get = get.clone();
            move |_| {
                let Some(this) = get() else { return };
                let id = this.0.model.borrow_mut().press_return();
                if let Some(id) = id {
                    this.copy(id);
                }
            }
        });
        p.search.connect_stop_search({
            let get = get.clone();
            move |_| {
                if let Some(this) = get() {
                    this.0.window.close();
                }
            }
        });
        // After the text field and its input method, which may need the arrows
        // to choose characters.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Bubble);
        keys.connect_key_pressed({
            let get = get.clone();
            move |_, key, _, _| {
                let by = match key {
                    gdk::Key::Up | gdk::Key::KP_Up => -1,
                    gdk::Key::Down | gdk::Key::KP_Down => 1,
                    gdk::Key::Page_Up | gdk::Key::KP_Page_Up => -10,
                    gdk::Key::Page_Down | gdk::Key::KP_Page_Down => 10,
                    _ => return glib::Propagation::Proceed,
                };
                if let Some(this) = get() {
                    this.0.model.borrow_mut().step(by);
                    this.show_selection(true);
                }
                glib::Propagation::Stop
            }
        });
        p.window.add_controller(keys);
        // After a click elsewhere, typing still searches.
        p.search.set_key_capture_widget(Some(&p.window));
        // Input methods only work in a field that has the keyboard.
        p.search.connect_search_started(|search| {
            search.grab_focus();
        });
        // Escape also works when a button or the list has the keyboard.
        let escape = gtk::EventControllerKey::new();
        escape.connect_key_pressed({
            let get = get.clone();
            move |_, key, _, _| match get() {
                Some(this) if key == gdk::Key::Escape => {
                    this.0.window.close();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        p.window.add_controller(escape);

        p.selection.connect_selected_notify({
            let get = get.clone();
            move |selection| {
                let Some(this) = get() else { return };
                if this.0.filling.get() {
                    return;
                }
                let Some(entry) = selection.selected_item().as_ref().map(entry_of) else {
                    return;
                };
                if this.0.model.borrow().selection() != Some(entry.id) {
                    this.0.model.borrow_mut().select(entry.id);
                    this.show_selection(false);
                }
            }
        });
        p.list.connect_activate({
            let get = get.clone();
            move |_, _| {
                if let Some(this) = get() {
                    this.copy_selected();
                }
            }
        });
        p.list.set_factory(Some(&self.factory()));
        p.start.connect_clicked({
            let get = get.clone();
            move |button| {
                let Some(this) = get() else { return };
                button.set_sensitive(false);
                let button = button.clone();
                glib::spawn_future_local(async move {
                    if let Err(e) = start().await {
                        this.tell(&e.to_string());
                    }
                    button.set_sensitive(true);
                });
            }
        });
        p.window.connect_show({
            let get = get.clone();
            move |_| {
                if let Some(this) = get() {
                    this.0.search.grab_focus();
                }
            }
        });
    }

    fn follow(&self) {
        let get = self.weak();
        glib::spawn_future_local(async move {
            let changes = changes();
            while changes.recv().await.is_ok() {
                let Some(this) = get() else { return };
                this.load();
            }
        });
    }

    fn load(&self) {
        let (generation, request) = self.0.model.borrow_mut().request();
        let get = self.weak();
        glib::spawn_future_local(async move {
            let mut reply = ask(request.clone()).await;
            if matches!(&reply, Err(e) if !matches!(e, Error::NotRunning)) {
                // Perhaps cut off by a service that is just ending.
                glib::timeout_future(Duration::from_millis(500)).await;
                reply = ask(request).await;
            }
            let Some(this) = get() else { return };
            if this.0.model.borrow_mut().answer(generation, reply) {
                this.show();
                let id = this.0.model.borrow_mut().take_awaited();
                if let Some(id) = id {
                    this.copy(id);
                }
            }
        });
    }

    // Showing

    fn show(&self) {
        let p = &self.0;
        let model = p.model.borrow();
        let page = match model.problem() {
            Some(why) => {
                // The usual message is meant for the command line.
                let stopped = why == Error::NotRunning.to_string();
                let (title, why) = match stopped {
                    true => ("copyferry 没有运行", "现在复制的内容不会被记录。"),
                    false => ("无法显示历史", why),
                };
                p.trouble.set_title(title);
                p.trouble
                    .set_description(Some(&glib::markup_escape_text(why)));
                p.start.set_visible(stopped);
                "trouble"
            }
            None if !model.entries().is_empty() => "list",
            None if !model.is_loaded() => "nothing",
            None if model.query().is_empty() => "empty",
            None => "not-found",
        };
        p.filling.set(true);
        fill(&p.store, model.entries());
        p.filling.set(false);
        p.pages.set_visible_child_name(page);
        p.count.set_label(&match model.entries().len() {
            0 => String::new(),
            n => format!("{n} 条"),
        });
        drop(model);
        self.show_selection(false);
    }

    fn show_selection(&self, scroll: bool) {
        let p = &self.0;
        let model = p.model.borrow();
        let place = model
            .entries()
            .iter()
            .position(|e| Some(e.id) == model.selection())
            .map_or(gtk::INVALID_LIST_POSITION, |i| i as u32);
        p.filling.set(true);
        p.selection.set_selected(place);
        p.filling.set(false);
        if scroll && place != gtk::INVALID_LIST_POSITION {
            p.list.scroll_to(place, gtk::ListScrollFlags::NONE, None);
        }
        p.preview.show(model.selected());
        for (id, row) in &*p.rows.borrow() {
            row.set_state(
                model.selection() == Some(*id),
                model.confirming() == Some(*id),
            );
        }
    }

    fn tell(&self, text: &str) {
        self.0.toasts.add_toast(
            adw::Toast::builder()
                .title(glib::markup_escape_text(text))
                .build(),
        );
    }

    // Actions

    fn copy_selected(&self) {
        let id = self.0.model.borrow().selection();
        if let Some(id) = id {
            self.copy(id);
        }
    }

    fn copy(&self, id: i64) {
        if self.0.copying.replace(true) {
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            match ask(Request::Copy { id }).await {
                Ok(_) => this.0.window.close(),
                Err(e) => {
                    this.0.copying.set(false);
                    this.tell(&e.to_string());
                }
            }
        });
    }

    /// The list follows by itself.
    fn change(&self, request: Request) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            if let Err(e) = ask(request).await {
                this.tell(&e.to_string());
            }
        });
    }

    fn toggle_pin(&self, id: i64) {
        let pinned = {
            let model = self.0.model.borrow();
            model
                .entries()
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.pinned)
        };
        if let Some(pinned) = pinned {
            self.change(Request::Pin { id, on: !pinned });
        }
    }

    fn click_delete(&self, id: i64) {
        let now = self.0.model.borrow_mut().click_delete(id);
        if now {
            self.change(Request::Delete { id });
        }
        self.show_selection(false);
    }

    fn hover(&self, id: i64, place: (f64, f64)) {
        if self.0.pointer.replace(place) == place || self.0.model.borrow().selection() == Some(id) {
            return;
        }
        self.0.model.borrow_mut().select(id);
        self.show_selection(false);
    }

    // Rows

    fn factory(&self) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        let get = self.weak();
        factory.connect_setup({
            let get = get.clone();
            move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
                // The keyboard stays with the search.
                item.set_focusable(false);
                let row = Row::new();
                let id = row.id.clone();
                let on = |act: fn(&Self, i64)| {
                    let (get, id) = (get.clone(), id.clone());
                    move || {
                        if let Some(this) = get() {
                            act(&this, id.get());
                        }
                    }
                };
                let pin = on(Self::toggle_pin);
                row.pin.connect_clicked(move |_| pin());
                let delete = on(Self::click_delete);
                row.delete.connect_clicked(move |_| delete());
                let copy = on(Self::copy);
                let click = gtk::GestureClick::new();
                click.connect_released(move |_, _, _, _| copy());
                row.root.add_controller(click);
                let motion = gtk::EventControllerMotion::new();
                let (get, id) = (get.clone(), id.clone());
                motion.connect_motion(move |motion, _, _| {
                    let place = motion.current_event().and_then(|e| e.position());
                    if let (Some(this), Some(place)) = (get(), place) {
                        this.hover(id.get(), place);
                    }
                });
                row.root.add_controller(motion);
                item.set_child(Some(&row.root));
                // SAFETY: only read below, as the same type.
                unsafe { item.set_data("row", row) };
            }
        });
        factory.connect_bind({
            let get = get.clone();
            move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
                let (Some(this), Some(row), Some(entry)) = (get(), row_of(item), item.item())
                else {
                    return;
                };
                let entry = entry_of(&entry);
                item.set_accessible_label(&description(&entry));
                row.show(&entry);
                let model = this.0.model.borrow();
                let selected = model.selection() == Some(entry.id);
                row.set_state(selected, model.confirming() == Some(entry.id));
                this.0.rows.borrow_mut().insert(entry.id, row);
            }
        });
        factory.connect_unbind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            if let (Some(this), Some(row)) = (get(), row_of(item)) {
                let id = row.id.replace(-1);
                row.image.set_paintable(gdk::Paintable::NONE);
                // A new row for the same entry may exist already.
                let mut rows = this.0.rows.borrow_mut();
                if rows.get(&id).is_some_and(|r| r.root == row.root) {
                    rows.remove(&id);
                }
            }
        });
        factory
    }
}

fn row_of(item: &gtk::ListItem) -> Option<Row> {
    // SAFETY: `setup` is the only place that stores it, with this type.
    unsafe { item.data::<Row>("row").map(|row| row.as_ref().clone()) }
}

fn entry_of(item: &glib::Object) -> Entry {
    let boxed = item.downcast_ref::<glib::BoxedAnyObject>();
    boxed.expect("an entry").borrow::<Entry>().clone()
}

fn description(e: &Entry) -> String {
    let pinned = if e.pinned { "已置顶，" } else { "" };
    let time = wording::time(e.copied_at, now_ms(), &TimeZone::system());
    format!("{pinned}{}，{time}", wording::title(e, 200))
}

/// Replaces only what differs, so the list keeps its place.
fn fill(store: &gio::ListStore, new: &[Entry]) {
    let old: Vec<Entry> = store
        .iter::<glib::Object>()
        .flatten()
        .map(|o| entry_of(&o))
        .collect();
    let same = |(a, b): &(&Entry, &Entry)| a == b;
    let start = old.iter().zip(new).take_while(same).count();
    let (old, new) = (&old[start..], &new[start..]);
    let end = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(same)
        .count();
    let added: Vec<_> = new[..new.len() - end]
        .iter()
        .map(|e| glib::BoxedAnyObject::new(e.clone()))
        .collect();
    store.splice(start as u32, (old.len() - end) as u32, &added);
}

#[derive(Clone)]
struct Row {
    root: gtk::Box,
    frame: adw::Clamp,
    image: gtk::Picture,
    title: gtk::Label,
    pinned: gtk::Image,
    time: gtk::Label,
    pin: gtk::Button,
    delete: gtk::Button,
    /// The entry it shows.
    id: Rc<Cell<i64>>,
    is_pinned: Rc<Cell<bool>>,
}

impl Row {
    fn new() -> Self {
        let root = gtk::Box::builder()
            .spacing(8)
            .css_classes(["history-row"])
            .build();
        let image = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .can_shrink(true)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        // Pictures of every shape get the same width.
        let frame = adw::Clamp::builder()
            .maximum_size(64)
            .width_request(64)
            .child(&image)
            .build();
        let title = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .single_line_mode(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let pinned = gtk::Image::from_icon_name("view-pin-symbolic");
        let time = gtk::Label::builder()
            .css_classes(["meta", "dim-label"])
            .build();
        let button = || {
            gtk::Button::builder()
                .css_classes(["flat"])
                .valign(gtk::Align::Center)
                .focus_on_click(false)
                .build()
        };
        let (pin, delete) = (button(), button());
        root.append(&frame);
        root.append(&title);
        root.append(&pinned);
        root.append(&time);
        root.append(&pin);
        root.append(&delete);
        Self {
            root,
            frame,
            image,
            title,
            pinned,
            time,
            pin,
            delete,
            id: Rc::new(Cell::new(-1)),
            is_pinned: Rc::default(),
        }
    }

    fn show(&self, e: &Entry) {
        self.id.set(e.id);
        self.is_pinned.set(e.pinned);
        let is_image = e.kind == Kind::Image;
        self.frame.set_visible(is_image);
        if is_image {
            self.root.add_css_class("image");
            self.title.set_label(&wording::dimensions(e));
            self.load_thumbnail(e.id);
        } else {
            self.root.remove_css_class("image");
            self.title.set_label(&wording::title(e, 200));
        }
        self.time
            .set_label(&wording::time(e.copied_at, now_ms(), &TimeZone::system()));
        self.pin.set_icon_name("view-pin-symbolic");
        let name = if e.pinned {
            self.pin.add_css_class("pinned");
            "取消置顶"
        } else {
            self.pin.remove_css_class("pinned");
            "置顶"
        };
        self.pin.set_tooltip_text(Some(name));
    }

    fn load_thumbnail(&self, id: i64) {
        let row = self.clone();
        glib::spawn_future_local(async move {
            let Ok(Reply::Image { png_base64 }) = ask(Request::Thumbnail { id }).await else {
                return;
            };
            let texture = texture(png_base64).await;
            // The row may show another entry by now.
            if row.id.get() == id {
                row.image.set_paintable(texture.as_ref());
            }
        });
    }

    fn set_state(&self, selected: bool, confirming: bool) {
        self.pin.set_visible(selected);
        self.delete.set_visible(selected);
        self.time.set_visible(!selected && !self.is_pinned.get());
        self.pinned.set_visible(!selected && self.is_pinned.get());
        if confirming {
            self.delete.set_label("确认删除");
            self.delete.remove_css_class("flat");
            self.delete.add_css_class("destructive-action");
        } else {
            self.delete.set_icon_name("user-trash-symbolic");
            self.delete.set_tooltip_text(Some("删除"));
            self.delete.remove_css_class("destructive-action");
            self.delete.add_css_class("flat");
        }
    }
}
