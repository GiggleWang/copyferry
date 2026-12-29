//! The settings window. Everything applies at once.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use copyferry_core::protocol::{Reply, Request, Settings};
use copyferry_core::{Error, Result, data_dir};
use copyferry_view::settings::{choices, deletes_entries};
use gtk::{gio, glib};

use crate::devices::Devices;
use crate::service::{ask, changes, command, start, starts_at_login};

const DAYS: &[u32] = &[1, 3, 7, 14, 30, 90, 365];
const ENTRIES: &[usize] = &[100, 200, 500, 1000, 2000, 5000];
const IMAGE_MB: &[u64] = &[100, 250, 500, 1000, 2000, 5000];

struct Parts {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    stopped: adw::Banner,
    login: adw::SwitchRow,
    days: adw::ComboRow,
    entries: adw::ComboRow,
    image_mb: adw::ComboRow,
    limits: adw::PreferencesGroup,
    /// In effect.
    settings: RefCell<Option<Settings>>,
    devices: Rc<Devices>,
    /// The widgets are being filled, so their changes mean nothing.
    filling: Cell<bool>,
}

pub fn window(app: &adw::Application) -> adw::ApplicationWindow {
    let login = adw::SwitchRow::builder()
        .title("登录时启动")
        .sensitive(false)
        .build();
    let general = adw::PreferencesGroup::builder().title("常规").build();
    general.add(&login);

    let combo = |title: &str| adw::ComboRow::builder().title(title).build();
    let (days, entries, image_mb) = (combo("保留时间"), combo("最多条数"), combo("图片最多占用"));
    let limits = adw::PreferencesGroup::builder()
        .title("历史")
        .description("置顶的内容不受这些限制。")
        .sensitive(false)
        .build();
    let clear = button("清空…", &["destructive-action"]);
    let clear_row = adw::ActionRow::builder().title("已保存的历史").build();
    clear_row.add_suffix(&clear);
    for row in [&days, &entries, &image_mb] {
        limits.add(row);
    }
    limits.add(&clear_row);

    let about = adw::PreferencesGroup::builder()
        .title("关于")
        .description("历史保存在这台电脑上，没有加密。以你的账户运行的程序可以读取它。")
        .build();
    let version = adw::ActionRow::builder().title("版本").build();
    version.add_suffix(&gtk::Label::new(Some(env!("CARGO_PKG_VERSION"))));
    let folder = button("打开", &[]);
    let place = adw::ActionRow::builder().title("数据位置").build();
    place.add_suffix(&folder);
    about.add(&version);
    about.add(&place);

    // Shown once it is filled. Before that, the first row that can take the
    // keyboard is somewhere in the middle, and the window would scroll there.
    let page = adw::PreferencesPage::builder().visible(false).build();
    let toasts = adw::ToastOverlay::new();
    let devices = Devices::new({
        let toasts = toasts.downgrade();
        move |text| {
            if let Some(toasts) = toasts.upgrade() {
                toast(&toasts, text);
            }
        }
    });
    for group in [&general, &devices.group, &limits, &about] {
        page.add(group);
    }
    let body = adw::ToolbarView::builder().content(&page).build();
    body.add_top_bar(&adw::HeaderBar::new());
    let stopped = adw::Banner::builder()
        .title("copyferry 没有运行，现在复制的内容不会被记录")
        .button_label("启动")
        .build();
    body.add_top_bar(&stopped);
    toasts.set_child(Some(&body));
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("copyferry 设置")
        .default_width(520)
        .default_height(640)
        .content(&toasts)
        .build();

    let parts = Rc::new(Parts {
        window: window.clone(),
        toasts,
        stopped,
        login,
        days,
        entries,
        image_mb,
        limits,
        settings: RefCell::default(),
        devices,
        filling: Cell::default(),
    });
    parts.connect(&clear, &folder);
    let weak = Rc::downgrade(&parts);
    glib::spawn_future_local(async move {
        let changes = changes();
        while changes.recv().await.is_ok() {
            let Some(parts) = weak.upgrade() else { return };
            parts.read(false).await;
            parts.devices.refresh().await;
            parts.read_login().await;
            page.set_visible(true);
        }
    });
    // The handlers hold weak references. The window keeps the parts alive.
    window.connect_destroy(move |_| {
        let _ = &parts;
    });
    window
}

pub fn button(label: &str, classes: &[&str]) -> gtk::Button {
    gtk::Button::builder()
        .label(label)
        .valign(gtk::Align::Center)
        .css_classes(classes.to_vec())
        .build()
}

impl Parts {
    fn connect(self: &Rc<Self>, clear: &gtk::Button, folder: &gtk::Button) {
        let weak = Rc::downgrade(self);
        for row in [&self.days, &self.entries, &self.image_mb] {
            let weak = weak.clone();
            row.connect_selected_notify(move |_| {
                if let Some(this) = weak.upgrade().filter(|p| !p.filling.get()) {
                    glib::spawn_future_local(async move { this.change().await });
                }
            });
        }
        self.login.connect_active_notify({
            let weak = weak.clone();
            move |row| {
                let Some(this) = weak.upgrade().filter(|p| !p.filling.get()) else {
                    return;
                };
                let on = row.is_active();
                glib::spawn_future_local(async move {
                    // The service that runs now keeps running.
                    this.login.set_sensitive(false);
                    let result = match on {
                        true => command(&["autostart", "on", "--keep-running"]).await,
                        false => command(&["autostart", "off", "--keep-running"]).await,
                    };
                    this.tell(result);
                    this.read_login().await;
                });
            }
        });
        self.stopped.connect_button_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(this) = weak.upgrade() {
                    glib::spawn_future_local(async move { this.tell(start().await) });
                }
            }
        });
        clear.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(this) = weak.upgrade() {
                    glib::spawn_future_local(async move { this.clear().await });
                }
            }
        });
        folder.connect_clicked(move |_| {
            let (Some(this), Ok(dir)) = (weak.upgrade(), data_dir()) else {
                return;
            };
            let file = gio::File::for_path(dir);
            gtk::FileLauncher::new(Some(&file)).launch(
                Some(&this.window),
                gio::Cancellable::NONE,
                |_| {},
            );
        });
    }

    fn tell<T>(&self, result: Result<T>) -> Option<T> {
        result.map_err(|e| self.toast(&e.to_string())).ok()
    }

    fn toast(&self, text: &str) {
        toast(&self.toasts, text);
    }

    /// Shows what is in effect. Changes elsewhere are rare, so without `reset`
    /// the same settings leave the widgets alone: one may be open.
    async fn read(&self, reset: bool) {
        let reply = ask(Request::Settings).await;
        let stopped = matches!(reply, Err(Error::NotRunning));
        self.stopped.set_revealed(stopped);
        self.limits.set_sensitive(reply.is_ok());
        if stopped {
            return;
        }
        let Some(Reply::Settings(s)) = self.tell(reply) else {
            return;
        };
        if !reset && self.settings.borrow().as_ref() == Some(&s) {
            return;
        }
        self.filling.set(true);
        fill(&self.days, DAYS, s.retention_days, |d| format!("{d} 天"));
        fill(&self.entries, ENTRIES, s.max_entries, |n| format!("{n} 条"));
        fill(&self.image_mb, IMAGE_MB, s.max_image_mb, |mb| {
            if mb >= 1000 && mb % 1000 == 0 {
                format!("{} GB", mb / 1000)
            } else {
                format!("{mb} MB")
            }
        });
        self.filling.set(false);
        *self.settings.borrow_mut() = Some(s);
    }

    async fn read_login(&self) {
        let Some(on) = self.tell(starts_at_login().await) else {
            return;
        };
        self.filling.set(true);
        self.login.set_active(on);
        self.filling.set(false);
        self.login.set_sensitive(true);
    }

    async fn change(&self) {
        let Some(old) = self.settings.borrow().clone() else {
            return;
        };
        let new = Settings {
            retention_days: chosen(&self.days, DAYS, old.retention_days),
            max_entries: chosen(&self.entries, ENTRIES, old.max_entries),
            max_image_mb: chosen(&self.image_mb, IMAGE_MB, old.max_image_mb),
            ignored_apps: old.ignored_apps.clone(),
        };
        if new == old {
            return;
        }
        let sure = !deletes_entries(&old, &new)
            || self
                .confirm(
                    "现在就删除超出新范围的记录？",
                    "置顶的内容会保留。删除后无法恢复。",
                    &[("ok", "删除并应用")],
                )
                .await
                == "ok";
        if sure {
            self.tell(ask(Request::Configure(new)).await);
        }
        self.read(true).await;
    }

    async fn clear(&self) {
        let answer = self
            .confirm(
                "清空剪贴板历史？",
                "清空后无法恢复。",
                &[("some", "清空，保留置顶"), ("all", "全部清空")],
            )
            .await;
        let all = match answer.as_str() {
            "some" => false,
            "all" => true,
            _ => return,
        };
        if let Some(Reply::Cleared(n)) = self.tell(ask(Request::Clear { all }).await) {
            self.toast(&format!("已删除 {n} 条"));
        }
    }

    async fn confirm(&self, title: &str, text: &str, actions: &[(&str, &str)]) -> glib::GString {
        let dialog = adw::AlertDialog::new(Some(title), Some(text));
        dialog.add_response("cancel", "取消");
        for (id, label) in actions {
            dialog.add_response(id, label);
            dialog.set_response_appearance(id, adw::ResponseAppearance::Destructive);
        }
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("cancel"));
        dialog.choose_future(Some(&self.window)).await
    }
}

pub fn toast(toasts: &adw::ToastOverlay, text: &str) {
    toasts.add_toast(adw::Toast::new(&glib::markup_escape_text(text)));
}

fn fill<T: Ord + Copy>(row: &adw::ComboRow, usual: &[T], current: T, name: fn(T) -> String) {
    let all = choices(usual, current);
    let names: Vec<String> = all.iter().map(|c| name(*c)).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    row.set_model(Some(&gtk::StringList::new(&names)));
    let place = all.iter().position(|c| *c == current).unwrap_or(0);
    row.set_selected(place as u32);
}

fn chosen<T: Ord + Copy>(row: &adw::ComboRow, usual: &[T], current: T) -> T {
    let all = choices(usual, current);
    all.get(row.selected() as usize).copied().unwrap_or(current)
}
