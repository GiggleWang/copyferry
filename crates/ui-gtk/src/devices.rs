//! The other computer, in the settings window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use copyferry_core::link::{
    Line, LinkRequest, LinkSettings, LinkStatus, Peer, PublicServer, address_of,
};
use copyferry_core::protocol::{Reply, Request};
use copyferry_core::{Error, Result};
use copyferry_view::link::{choices, way, wording};
use gtk::{gdk, glib};

use crate::service::ask;

const SERVERS: [&str; 3] = ["默认", "不使用", "自己的服务器"];

pub struct Devices {
    pub group: adw::PreferencesGroup,
    trouble: adw::ActionRow,
    // Without a partner.
    own_code: adw::ActionRow,
    their_code: adw::EntryRow,
    // With one.
    peer: adw::ActionRow,
    on: adw::SwitchRow,
    text: adw::SwitchRow,
    images: adw::SwitchRow,
    stream: adw::SwitchRow,
    line: adw::ComboRow,
    addresses: adw::ExpanderRow,
    new_address: adw::EntryRow,
    address_rows: RefCell<Vec<adw::ActionRow>>,
    // Always.
    server: adw::ComboRow,
    server_url: adw::EntryRow,
    /// What the rows show.
    shown: RefCell<Option<LinkStatus>>,
    /// The rows are being filled, so their changes mean nothing.
    filling: Cell<bool>,
    /// Shows a message in the window.
    tell: Box<dyn Fn(&str)>,
}

impl Devices {
    pub fn new(tell: impl Fn(&str) + 'static) -> Rc<Self> {
        let entry = |title: &str| {
            adw::EntryRow::builder()
                .title(title)
                .show_apply_button(true)
                .build()
        };
        let row = |title: &str| adw::ActionRow::builder().title(title).build();
        let combo = |title: &str| adw::ComboRow::builder().title(title).build();
        let trouble = row("");
        trouble.set_use_markup(false);
        trouble.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
        let peer = row("");
        peer.set_use_markup(false);
        let addresses = adw::ExpanderRow::builder()
            .title("对方的其他地址")
            .subtitle("通常不需要。用于没有自动找到的网络。")
            .build();
        let server = combo("公共服务器");
        server.set_subtitle("帮两台电脑互相找到对方，直连不通时负责中转。它看不到内容。");
        server.set_model(Some(&gtk::StringList::new(&SERVERS)));
        let this = Rc::new(Self {
            group: adw::PreferencesGroup::builder()
                .title("另一台电脑")
                .description("配对后，在一台电脑上复制，在另一台上就能粘贴。")
                .visible(false)
                .build(),
            trouble,
            own_code: row("这台电脑的配对码"),
            their_code: entry("粘贴另一台电脑的配对码"),
            peer,
            on: adw::SwitchRow::builder().title("同步剪贴板").build(),
            text: adw::SwitchRow::builder().title("同步文字").build(),
            images: adw::SwitchRow::builder().title("同步图片").build(),
            stream: adw::SwitchRow::builder()
                .title("允许串流")
                .subtitle("让另一台电脑上的 Moonlight 连接这台的 Sunshine。在 Moonlight 里添加主机 127.0.0.1。")
                .build(),
            line: combo("线路"),
            addresses,
            new_address: entry("添加 IP 地址"),
            address_rows: RefCell::default(),
            server,
            server_url: entry("服务器地址，以 https:// 开头"),
            shown: RefCell::default(),
            filling: Cell::default(),
            tell: Box::new(tell),
        });
        this.own_code.set_subtitle(OWN_CODE);
        this.addresses.add_row(&this.new_address);
        let rows: [&gtk::Widget; 12] = [
            this.trouble.upcast_ref(),
            this.own_code.upcast_ref(),
            this.their_code.upcast_ref(),
            this.peer.upcast_ref(),
            this.on.upcast_ref(),
            this.text.upcast_ref(),
            this.images.upcast_ref(),
            this.stream.upcast_ref(),
            this.line.upcast_ref(),
            this.addresses.upcast_ref(),
            this.server.upcast_ref(),
            this.server_url.upcast_ref(),
        ];
        rows.into_iter().for_each(|r| this.group.add(r));
        this.connect();
        this
    }

    /// Runs `act` for a change by a person, not for one of ours.
    fn on<F: Future<Output = ()> + 'static>(
        self: &Rc<Self>,
        act: impl Fn(Rc<Self>) -> F + 'static,
    ) -> impl Fn() + 'static {
        let weak = Rc::downgrade(self);
        move || {
            if let Some(this) = weak.upgrade().filter(|t| !t.filling.get()) {
                glib::spawn_future_local(act(this));
            }
        }
    }

    fn connect(self: &Rc<Self>) {
        let generate = crate::settings::button("生成并复制", &[]);
        self.own_code.add_suffix(&generate);
        let act = self.on(|this| async move { this.offer().await });
        generate.connect_clicked(move |_| act());
        let act = self.on(|this| async move { this.pair().await });
        self.their_code.connect_apply(move |_| act());

        let unpair = crate::settings::button("取消配对…", &["destructive-action"]);
        self.peer.add_suffix(&unpair);
        let act = self.on(|this| async move { this.unpair().await });
        unpair.connect_clicked(move |_| act());
        for row in [&self.on, &self.text, &self.images] {
            let act = self.on(|this| async move {
                let on = this.on.is_active();
                let (text, images) = (this.text.is_active(), this.images.is_active());
                let change = |s: &mut LinkSettings| (s.on, s.text, s.images) = (on, text, images);
                this.change(change).await;
            });
            row.connect_active_notify(move |_| act());
        }
        let act = self.on(|this| async move {
            let on = this.stream.is_active();
            this.change(|s| s.stream = on).await;
        });
        self.stream.connect_active_notify(move |_| act());
        let act = self.on(|this| async move {
            let line = this.chosen_line();
            this.change(|s| s.line = line).await;
        });
        self.line.connect_selected_notify(move |_| act());
        let act = self.on(|this| async move { this.add_address().await });
        self.new_address.connect_apply(move |_| act());

        let act = self.on(|this| async move {
            let server = match this.server.selected() {
                0 => PublicServer::Default,
                1 => PublicServer::Off,
                // Nothing changes until there is an address.
                _ => {
                    this.server_url.set_visible(true);
                    this.server_url.grab_focus();
                    return;
                }
            };
            this.change(|s| s.public_server = server).await;
        });
        self.server.connect_selected_notify(move |_| act());
        let act = self.on(|this| async move {
            let url = this.server_url.text().trim().to_owned();
            match PublicServer::try_from(url) {
                Ok(server) => this.change(|s| s.public_server = server).await,
                Err(e) => (this.tell)(&e.to_string()),
            }
        });
        self.server_url.connect_apply(move |_| act());
    }

    /// Shows what is in effect. Rows that are the same already are left alone,
    /// because a person may be using one.
    pub fn show(self: &Rc<Self>, status: Option<LinkStatus>) {
        self.group.set_visible(status.is_some());
        let Some(new) = status else {
            return;
        };
        let old = self.shown.take();
        self.filling.set(true);
        self.fill(old.as_ref(), &new);
        self.filling.set(false);
        *self.shown.borrow_mut() = Some(new);
    }

    fn fill(self: &Rc<Self>, old: Option<&LinkStatus>, new: &LinkStatus) {
        let trouble = new.trouble.as_deref().unwrap_or_default();
        self.trouble.set_visible(!trouble.is_empty());
        self.trouble.set_title(trouble);

        let paired = new.peer.is_some();
        for row in [
            self.own_code.upcast_ref::<gtk::Widget>(),
            self.their_code.upcast_ref(),
        ] {
            row.set_visible(!paired);
        }
        let with_partner: [&gtk::Widget; 7] = [
            self.peer.upcast_ref(),
            self.on.upcast_ref(),
            self.text.upcast_ref(),
            self.images.upcast_ref(),
            self.stream.upcast_ref(),
            self.line.upcast_ref(),
            self.addresses.upcast_ref(),
        ];
        with_partner.iter().for_each(|r| r.set_visible(paired));
        if let Some(Peer { name, .. }) = &new.peer {
            self.peer.set_title(name);
            let how = new.active.as_ref().map_or("未连接".into(), way);
            self.peer.set_subtitle(&how);
            self.own_code.set_subtitle(OWN_CODE);
        }

        self.on.set_active(new.settings.on);
        self.text.set_sensitive(new.settings.on);
        self.images.set_sensitive(new.settings.on);
        self.text.set_active(new.settings.text);
        self.images.set_active(new.settings.images);
        self.stream.set_active(new.settings.stream);
        let lines = choices(new);
        if old.is_none_or(|o| choices(o) != lines || o.settings.line != new.settings.line) {
            let names: Vec<String> = lines.iter().map(wording).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            self.line.set_model(Some(&gtk::StringList::new(&names)));
            let place = lines.iter().position(|l| *l == new.settings.line);
            self.line.set_selected(place.unwrap_or(0) as u32);
        }
        if old.is_none_or(|o| o.settings.addresses != new.settings.addresses) {
            self.list_addresses(&new.settings.addresses);
        }
        if old.is_none_or(|o| o.settings.public_server != new.settings.public_server) {
            let (place, url) = match &new.settings.public_server {
                PublicServer::Default => (0, None),
                PublicServer::Off => (1, None),
                PublicServer::Custom(url) => (2, Some(url)),
            };
            self.server.set_selected(place);
            self.server_url.set_visible(url.is_some());
            self.server_url.set_text(url.map_or("", String::as_str));
        }
    }

    fn list_addresses(self: &Rc<Self>, addresses: &[String]) {
        for row in self.address_rows.take() {
            self.addresses.remove(&row);
        }
        let rows = addresses.iter().map(|address| {
            let row = adw::ActionRow::builder().title(address).build();
            let remove = gtk::Button::builder()
                .icon_name("list-remove-symbolic")
                .tooltip_text("删除")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            row.add_suffix(&remove);
            let address = address.clone();
            let act = self.on(move |this| {
                let address = address.clone();
                async move {
                    let change = |s: &mut LinkSettings| {
                        s.addresses.retain(|a| *a != address);
                        // It can't be used without being tried.
                        if s.line == Line::Address(address) {
                            s.line = Line::Auto;
                        }
                    };
                    this.change(change).await;
                }
            });
            remove.connect_clicked(move |_| act());
            self.addresses.add_row(&row);
            row
        });
        *self.address_rows.borrow_mut() = rows.collect();
    }

    fn chosen_line(&self) -> Line {
        let shown = self.shown.borrow();
        let lines = shown.as_ref().map(choices).unwrap_or_default();
        let chosen = lines.get(self.line.selected() as usize);
        chosen.cloned().unwrap_or(Line::Auto)
    }

    /// Starts from the settings in effect, which may be newer than the rows.
    async fn change(self: &Rc<Self>, change: impl FnOnce(&mut LinkSettings)) {
        let result = async {
            if let Some(mut link) = read().await? {
                change(&mut link.settings);
                request(LinkRequest::Configure(link.settings)).await?;
            }
            Ok(())
        };
        self.report(result.await);
        self.refresh().await;
    }

    pub async fn refresh(self: &Rc<Self>) {
        // The window says elsewhere that the service is not running.
        let link = read().await.unwrap_or_default();
        // A refused change must not stay visible.
        self.show(link);
    }

    fn report<T>(&self, result: Result<T>) -> Option<T> {
        result.map_err(|e| (self.tell)(&e.to_string())).ok()
    }

    async fn offer(self: &Rc<Self>) {
        // Takes a moment while the channel opens.
        self.own_code.set_sensitive(false);
        let reply = request(LinkRequest::PairCode).await;
        self.own_code.set_sensitive(true);
        if let Some(Reply::Text(code)) = self.report(reply) {
            copy_secret(&self.own_code, &code);
            self.own_code.set_subtitle(
                "已复制。在另一台电脑的设置里粘贴，10 分钟内有效，只能用一次。不要发给别人。",
            );
        }
    }

    async fn pair(self: &Rc<Self>) {
        let code = self.their_code.text().to_string();
        self.their_code.set_sensitive(false);
        self.their_code.set_title("正在连接…");
        let result = request(LinkRequest::Pair { code }).await;
        self.their_code.set_title("粘贴另一台电脑的配对码");
        self.their_code.set_sensitive(true);
        if self.report(result).is_some() {
            self.their_code.set_text("");
            (self.tell)("已配对，现在开始同步剪贴板");
        }
        self.refresh().await;
    }

    async fn unpair(self: &Rc<Self>) {
        let name = self.peer.title();
        let title = format!("取消与 {name} 的配对？");
        let dialog = adw::AlertDialog::new(
            Some(&title),
            Some("两台电脑不再同步。以后需要重新交换配对码。历史会保留。"),
        );
        dialog.add_responses(&[("cancel", "保持配对"), ("ok", "取消配对")]);
        dialog.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("cancel"));
        if dialog.choose_future(Some(&self.group)).await == "ok" {
            self.report(request(LinkRequest::Unpair).await);
            self.refresh().await;
        }
    }

    async fn add_address(self: &Rc<Self>) {
        let entered = self.new_address.text();
        let Some(address) = self.report(address_of(&entered)) else {
            return;
        };
        self.new_address.set_text("");
        self.change(|s| {
            if !s.addresses.contains(&address) {
                s.addresses.push(address);
            }
        })
        .await;
    }
}

const OWN_CODE: &str = "在另一台电脑上粘贴它，或者反过来，在下面粘贴另一台的。";

async fn read() -> Result<Option<LinkStatus>> {
    match ask(Request::Status).await? {
        Reply::Status(s) => Ok(s.link.map(|l| *l)),
        _ => Err(Error::Remote("copyferry 的回复不完整".into())),
    }
}

async fn request(r: LinkRequest) -> Result<Reply> {
    ask(Request::Link(r)).await
}

/// Copies so that clipboard managers, this one included, do not keep it.
fn copy_secret(widget: &impl IsA<gtk::Widget>, secret: &str) {
    let text = gdk::ContentProvider::for_value(&secret.to_value());
    let hint = glib::Bytes::from_static(b"secret");
    let hint = gdk::ContentProvider::for_bytes("x-kde-passwordManagerHint", &hint);
    let both = gdk::ContentProvider::new_union(&[text, hint]);
    let clipboard = widget.as_ref().clipboard();
    let _ = clipboard.set_content(Some(&both));
}
