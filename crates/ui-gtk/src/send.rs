//! The window to send files: choose them or drop them here.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use copyferry_core::link::{LinkRequest, LinkStatus};
use copyferry_core::protocol::{Reply, Request};
use copyferry_view::transfer::{Row, rows};
use gtk::{gdk, gio, glib};

use crate::service::{ask, changes};
use crate::settings::{button, toast};

struct Parts {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    page: adw::StatusPage,
    choose: gtk::Button,
    list: gtk::ListBox,
    shown: RefCell<Vec<Row>>,
}

pub fn window(app: &adw::Application) -> adw::ApplicationWindow {
    let choose = button("选择文件…", &["suggested-action", "pill"]);
    choose.set_halign(gtk::Align::Center);
    let page = adw::StatusPage::builder()
        .icon_name("document-send-symbolic")
        .title("把文件拖到这里")
        .child(&choose)
        .vexpand(true)
        .build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .margin_start(18)
        .margin_end(18)
        .margin_bottom(18)
        .visible(false)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&page);
    content.append(&list);
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&content));
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&toasts));
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("发送文件")
        .default_width(440)
        .default_height(420)
        .content(&view)
        .build();
    window.set_default_widget(Some(&choose));
    gtk::prelude::GtkWindowExt::set_focus(&window, Some(&choose));
    let parts = Rc::new(Parts {
        window: window.clone(),
        toasts,
        page,
        choose,
        list,
        shown: RefCell::default(),
    });
    parts.connect();
    window
}

impl Parts {
    fn connect(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        self.choose.connect_clicked(move |_| {
            if let Some(this) = this.upgrade() {
                glib::spawn_future_local(async move { this.choose().await });
            }
        });
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let this = Rc::downgrade(self);
        drop.connect_drop(move |_, value, _, _| {
            let (Some(this), Ok(files)) = (this.upgrade(), value.get::<gdk::FileList>()) else {
                return false;
            };
            glib::spawn_future_local(async move { this.send(&files.files()).await });
            true
        });
        self.window.add_controller(drop);

        // Holds the parts for as long as the window is open.
        let this = self.clone();
        let changes = changes();
        let follow = glib::spawn_future_local(async move {
            this.refresh().await;
            while changes.recv().await.is_ok() {
                this.refresh().await;
            }
        });
        self.window.connect_destroy(move |_| follow.abort());
    }

    async fn choose(&self) {
        let dialog = gtk::FileDialog::builder()
            .title("选择要发送的文件")
            .accept_label("发送")
            .modal(true)
            .build();
        // An error means that nothing was chosen.
        let Ok(files) = dialog.open_multiple_future(Some(&self.window)).await else {
            return;
        };
        let files: Vec<_> = files.iter::<gio::File>().flatten().collect();
        self.send(&files).await;
    }

    async fn send(&self, files: &[gio::File]) {
        let paths: Vec<Option<PathBuf>> = files.iter().map(|f| f.path()).collect();
        let text = |p: Option<PathBuf>| p?.into_os_string().into_string().ok();
        let paths: Option<Vec<String>> = paths.into_iter().map(text).collect();
        let Some(paths) = paths else {
            return toast(&self.toasts, "只能发送这台电脑上的文件");
        };
        if let Err(e) = ask(Request::Link(LinkRequest::Send { paths })).await {
            toast(&self.toasts, &e.to_string());
        }
    }

    async fn refresh(self: &Rc<Self>) {
        let link = match ask(Request::Status).await {
            Ok(Reply::Status(s)) => s.link.map(|l| *l).unwrap_or_default(),
            _ => LinkStatus::default(),
        };
        let where_to = match (&link.peer, &link.active) {
            (None, _) => "先在设置中与另一台电脑配对".to_owned(),
            (Some(p), None) => format!("未连接到 {}", p.name),
            (Some(p), Some(_)) => format!("发送到 {} 的「下载」文件夹", p.name),
        };
        let ready = link.peer.is_some() && link.active.is_some();
        self.page
            .set_description(Some(&glib::markup_escape_text(&where_to)));
        self.choose.set_sensitive(ready);
        self.show(rows(&link.transfers));
    }

    /// Changes the text of lines that are there already, so that nothing moves
    /// away from under the pointer.
    fn show(self: &Rc<Self>, new: Vec<Row>) {
        let old = self.shown.replace(new.clone());
        let same = old.len() == new.len() && old.iter().zip(&new).all(|(a, b)| a.0 == b.0);
        if same {
            for (n, (_, text)) in new.iter().enumerate() {
                let row = self.list.row_at_index(n as i32);
                if let Some(row) = row.and_downcast::<adw::ActionRow>() {
                    row.set_title(text);
                }
            }
            return;
        }
        self.list.remove_all();
        self.list.set_visible(!new.is_empty());
        for (ids, text) in new {
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(text)
                .build();
            let cancel = button("取消", &[]);
            let this = Rc::downgrade(self);
            cancel.connect_clicked(move |_| {
                let Some(this) = this.upgrade() else { return };
                let request = Request::Link(LinkRequest::Cancel { ids: ids.clone() });
                glib::spawn_future_local(async move {
                    if let Err(e) = ask(request).await {
                        toast(&this.toasts, &e.to_string());
                    }
                });
            });
            row.add_suffix(&cancel);
            self.list.append(&row);
        }
    }
}
