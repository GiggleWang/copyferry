//! The status icon on Linux. A thread of the service that talks D-Bus and
//! asks the service through its socket, like every other client. Whatever
//! happens here, the recording goes on.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use copyferry_core::content::Kind;
use copyferry_core::history::Entry;
use copyferry_core::link::{LinkRequest, LinkSettings};
use copyferry_core::protocol::{Reply, Request};
use copyferry_core::{Error, Result, ipc, now_ms};
use copyferry_view::overview::{Line, Mood, State};
use copyferry_view::transfer::{self, Announcer};
use copyferry_view::wording;
use jiff::tz::TimeZone;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, MenuItem, RadioGroup, RadioItem, StandardItem, Submenu};

/// How often to look for D-Bus when there is none.
const RETRY: Duration = Duration::from_secs(60);
const WIDTH: usize = 40;

enum Event {
    Changed,
    Ask(Request),
    Open {
        window: &'static str,
        /// Lets the window take the keyboard. Without it, GNOME only says
        /// that the window is ready.
        token: Option<String>,
    },
    Quit,
}

/// Tells the icon that something changed. Cheap, and never fails.
#[derive(Clone)]
pub struct Notifier(Sender<Event>);

impl Notifier {
    pub fn changed(&self) {
        let _ = self.0.send(Event::Changed);
    }
}

/// Prepares the icon. It appears with `run`, once there is something to ask.
pub struct Tray {
    dir: PathBuf,
    events: Receiver<Event>,
    icon: Icon,
}

impl Tray {
    pub fn new(dir: PathBuf) -> (Notifier, Self) {
        let (sender, events) = channel();
        let icon = Icon {
            state: State::default(),
            events: sender.clone(),
        };
        (Notifier(sender), Self { dir, events, icon })
    }

    /// Runs until the process ends. "退出" sets `quit`.
    pub fn run(self, quit: Arc<AtomicBool>) {
        let Self { dir, events, icon } = self;
        std::thread::spawn(move || follow(&dir, &events, &icon, &quit));
    }
}

fn follow(dir: &std::path::Path, events: &Receiver<Event>, icon: &Icon, quit: &AtomicBool) {
    let ask = |r: Request| ipc::call(dir, &r);
    let mut state = State::read(&ask, &State::default());
    let mut shown: Option<Handle<Icon>> = None;
    let mut complained = false;
    let mut announcer = Announcer::default();
    loop {
        if shown.as_ref().is_none_or(Handle::is_stopped) {
            let icon = Icon {
                state: state.clone(),
                events: icon.events.clone(),
            };
            // At login, the desktop may still be starting.
            shown = match icon.assume_sni_available(true).spawn() {
                Ok(handle) => Some(handle),
                Err(e) => {
                    // Once, not every minute.
                    if !std::mem::replace(&mut complained, true) {
                        eprintln!("状态栏图标暂时无法显示：{e}");
                    }
                    None
                }
            };
        }
        let now = now_ms();
        let pause = state.paused_until(now).filter(|end| *end != i64::MAX);
        let mut wait = Duration::MAX;
        if shown.is_none() {
            wait = RETRY;
        }
        if let Some(end) = pause {
            wait = wait.min(Duration::from_millis((end - now) as u64 + 100));
        }
        let event = if wait == Duration::MAX {
            events.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            events.recv_timeout(wait)
        };
        match event {
            Err(RecvTimeoutError::Disconnected) => return,
            // A pause ended, or it is time to look for D-Bus again.
            Err(RecvTimeoutError::Timeout) | Ok(Event::Changed) => {}
            Ok(Event::Ask(request)) => {
                let reply = match ask(request) {
                    Ok(Reply::Error(why)) => Err(Error::Remote(why)),
                    other => other,
                };
                if let Err(e) = reply {
                    tell("没有完成", &e.to_string());
                }
                continue;
            }
            Ok(Event::Open { window, token }) => {
                if let Err(e) = open(window, token) {
                    tell("无法打开窗口", &e.to_string());
                }
                continue;
            }
            Ok(Event::Quit) => {
                quit.store(true, Ordering::Relaxed);
                continue;
            }
        }
        state = State::read(&ask, &state);
        let link = state.status.as_ref().and_then(|s| s.link.as_deref());
        if let Some(link) = link {
            let peer = link.peer.as_ref().map_or("", |p| &p.name);
            for news in announcer.news(&link.transfers, peer) {
                let icon = if news.failed { WARNING } else { "emblem-ok" };
                notify(icon, &news.title, &news.text);
            }
        }
        if let Some(shown) = &shown {
            shown.update(|icon| icon.state = state.clone());
        }
    }
}

/// Starts the program with the windows. It is installed next to this one.
fn open(window: &str, token: Option<String>) -> Result<()> {
    let program = std::env::current_exe()?.with_file_name("copyferry-ui");
    if !program.exists() {
        return Err(Error::Remote(format!(
            "找不到 {}，请重新安装 copyferry",
            program.display()
        )));
    }
    // systemd ends everything that belongs to a service together with it. A
    // window should survive a restart, so it gets a scope of its own.
    let mut scoped = Command::new("systemd-run");
    scoped.args(["--user", "--scope", "--quiet", "--collect", "--"]);
    scoped.arg(&program);
    let mut ways = vec![Command::new(program)];
    if std::env::var_os("INVOCATION_ID").is_some() {
        ways.insert(0, scoped);
    }
    for command in &mut ways {
        command.arg(window);
        if let Some(token) = &token {
            command.env("XDG_ACTIVATION_TOKEN", token);
        }
    }
    std::thread::spawn(move || {
        if let Err(why) = first_that_works(ways) {
            tell("无法打开窗口", &why);
        }
    });
    Ok(())
}

/// Tries the next command when one fails right away. Ends with the program.
fn first_that_works(ways: Vec<Command>) -> std::result::Result<(), String> {
    let mut why = String::new();
    for mut command in ways {
        let start = Instant::now();
        match command.status() {
            // Later, the window was there, and its end is not our business.
            Ok(status) if status.success() || start.elapsed() > Duration::from_secs(3) => {
                return Ok(());
            }
            Ok(status) => why = format!("copyferry-ui 没有正常启动（{status}）"),
            Err(e) => why = e.to_string(),
        }
    }
    Err(why)
}

const WARNING: &str = "dialog-warning";

/// Shows a notification, because the menu is gone by now.
fn tell(title: &str, text: &str) {
    if !notify(WARNING, title, text) {
        eprintln!("{title}：{text}");
    }
}

fn notify(icon: &str, title: &str, text: &str) -> bool {
    let shown = Command::new("notify-send")
        .args(["--app-name=copyferry", "--icon", icon, "--"])
        .args([title, text])
        .status();
    shown.is_ok_and(|s| s.success())
}

struct Icon {
    state: State,
    events: Sender<Event>,
}

impl ksni::Tray for Icon {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "copyferry".into()
    }

    fn title(&self) -> String {
        match self.state.mood(now_ms()) {
            Mood::Recording => "copyferry",
            Mood::Apart => "copyferry：未连接到另一台电脑",
            Mood::Paused => "copyferry：已暂停记录",
            Mood::Broken => "copyferry：剪贴板不可用",
        }
        .into()
    }

    fn icon_name(&self) -> String {
        match self.state.mood(now_ms()) {
            Mood::Recording => "edit-paste-symbolic",
            Mood::Apart => "network-offline-symbolic",
            Mood::Paused => "media-playback-pause-symbolic",
            Mood::Broken => "dialog-warning-symbolic",
        }
        .into()
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let lines = slots(self.state.menu(now_ms()));
        let items = lines.into_iter().map(|(line, visible)| {
            let mut item = self.item(line);
            match &mut item {
                MenuItem::Standard(i) => i.visible = visible,
                MenuItem::Checkmark(i) => i.visible = visible,
                MenuItem::Submenu(i) => i.visible = visible,
                _ => {}
            }
            item
        });
        items.collect()
    }
}

/// Gives every line a fixed place and hides the places that are not needed.
/// The extension of Ubuntu mixes up the order when items move or change their
/// kind while the icon is shown.
fn slots(lines: Vec<Line>) -> Vec<(Line, bool)> {
    let note = || Line::Note(String::new());
    let entry = Line::Entry(Entry {
        id: 0,
        kind: Kind::Text,
        preview: String::new(),
        bytes: 0,
        width: None,
        height: None,
        copied_at: 0,
        source: String::new(),
        uses: 0,
        pinned: false,
    });
    let sync = Line::Sync {
        on: false,
        change: LinkSettings::default(),
    };
    let transfer = Line::Transfer {
        ids: vec![],
        text: String::new(),
    };
    let mut places: Vec<Line> = std::iter::repeat_with(&note).take(6).collect();
    places.extend(std::iter::repeat_n(transfer, transfer::ROWS));
    // That there are no entries.
    places.push(note());
    places.extend(std::iter::repeat_n(entry, 5));
    places.extend([Line::Separator, Line::History, Line::SendFiles]);
    places.extend([Line::Route(vec![]), sync, Line::Pause]);
    places.extend([Line::Resume { until: None }, Line::Separator]);
    places.extend([Line::Settings, Line::Quit]);

    // Separators can't be hidden. Notes are grey, so they need none.
    let after_notes = lines
        .windows(2)
        .position(|w| matches!(w, [Line::Separator, Line::Entry(_) | Line::Note(_)]));
    let mut lines = lines
        .into_iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != after_notes)
        .map(|(_, line)| line)
        .peekable();
    let mut all: Vec<_> = places
        .into_iter()
        .map(|place| {
            let same = |l: &Line| std::mem::discriminant(l) == std::mem::discriminant(&place);
            match lines.next_if(same) {
                Some(line) => (line, true),
                None => (place, false),
            }
        })
        .collect();
    all.extend(lines.map(|line| (line, true)));
    all
}

impl Icon {
    fn item(&self, line: Line) -> MenuItem<Self> {
        let ask = |label: &str, request: Request| {
            action(label, move |_| Event::Ask(request.clone())).into()
        };
        match line {
            Line::Separator => MenuItem::Separator,
            Line::Note(text) => StandardItem {
                label: label(&short(&text)),
                enabled: false,
                ..Default::default()
            }
            .into(),
            Line::Entry(e) => {
                let request = Request::Copy { id: e.id };
                let mut item = action(&wording::title(&e, WIDTH), move |_| {
                    Event::Ask(request.clone())
                });
                if let Some(png) = self.state.thumbnails.get(&e.id) {
                    item.icon_data = png.clone();
                }
                item.into()
            }
            Line::History => action("打开剪贴板历史", |token| Event::Open {
                window: "history",
                token,
            })
            .into(),
            Line::SendFiles => action("发送文件…", |token| Event::Open {
                window: "send",
                token,
            })
            .into(),
            Line::Transfer { ids, text } => Submenu {
                label: label(&text),
                submenu: vec![ask("取消", Request::Link(LinkRequest::Cancel { ids }))],
                ..Default::default()
            }
            .into(),
            Line::Route(routes) => {
                let options = routes.iter().map(|r| RadioItem {
                    label: label(&r.text),
                    ..Default::default()
                });
                let group = RadioGroup {
                    selected: routes.iter().position(|r| r.chosen).unwrap_or(0),
                    options: options.collect(),
                    select: Box::new(move |icon: &mut Icon, chosen, _| {
                        if let Some(route) = routes.get(chosen) {
                            let request = LinkRequest::Configure(route.change.clone());
                            let _ = icon.events.send(Event::Ask(Request::Link(request)));
                        }
                    }),
                };
                Submenu {
                    label: "线路".into(),
                    submenu: vec![group.into()],
                    ..Default::default()
                }
                .into()
            }
            Line::Sync { on, change } => CheckmarkItem {
                label: "同步剪贴板".into(),
                checked: on,
                activate: Box::new(move |icon: &mut Icon, _| {
                    let request = LinkRequest::Configure(change.clone());
                    let _ = icon.events.send(Event::Ask(Request::Link(request)));
                }),
                ..Default::default()
            }
            .into(),
            Line::Pause => Submenu {
                label: "暂停记录".into(),
                submenu: [
                    ("15 分钟", Some(15)),
                    ("1 小时", Some(60)),
                    ("直到手动恢复", None),
                ]
                .map(|(label, minutes)| ask(label, Request::Pause { minutes }))
                .into(),
                ..Default::default()
            }
            .into(),
            Line::Resume { until: None } => ask("恢复记录", Request::Resume),
            Line::Resume { until: Some(end) } => {
                let end = wording::clock(end, &TimeZone::system());
                ask(&format!("恢复记录（{end}自动恢复）"), Request::Resume)
            }
            Line::Settings => action("设置…", |token| Event::Open {
                window: "settings",
                token,
            })
            .into(),
            Line::Quit => action("退出 copyferry", |_| Event::Quit).into(),
        }
    }
}

/// Only passes the click on. Work here would block the menu.
fn action(
    text: &str,
    event: impl Fn(Option<String>) -> Event + Send + 'static,
) -> StandardItem<Icon> {
    StandardItem {
        label: label(text),
        activate: Box::new(move |icon: &mut Icon, token| {
            let _ = icon.events.send(event(token));
        }),
        ..Default::default()
    }
}

fn short(text: &str) -> String {
    match text.char_indices().nth(WIDTH) {
        Some((end, _)) => text[..end].to_owned() + "…",
        None => text.to_owned(),
    }
}

/// Keeps underscores visible. The specification wants every one doubled, but
/// the extension of Ubuntu only removes the first single one and leaves the
/// others alone. So give it one to remove.
fn label(text: &str) -> String {
    let removes = text
        .as_bytes()
        .windows(2)
        .any(|pair| pair[0] == b'_' && pair[1] != b'_');
    if removes {
        format!("_{text}")
    } else {
        text.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use copyferry_core::history::Stats;
    use copyferry_core::protocol::Status;
    use ksni::Tray as _;

    fn entry(id: i64, kind: Kind, preview: &str) -> Entry {
        Entry {
            id,
            kind,
            preview: preview.into(),
            bytes: 1,
            width: Some(6),
            height: Some(3),
            copied_at: id,
            source: "x".into(),
            uses: 1,
            pinned: false,
        }
    }

    #[test]
    fn every_line_has_its_place() {
        let note = |s: &str| Line::Note(s.into());
        let sync = Line::Sync {
            on: true,
            change: LinkSettings::default(),
        };
        let transfer = Line::Transfer {
            ids: vec![1],
            text: "x".into(),
        };
        let kinds = |all: &[(Line, bool)]| {
            let kind = |(l, _): &(Line, bool)| std::mem::discriminant(l);
            all.iter().map(kind).collect::<Vec<_>>()
        };
        let menus = [
            vec![note("empty"), Line::Separator, Line::History, Line::Pause],
            vec![
                note("a"),
                note("b"),
                Line::Separator,
                note("empty"),
                Line::Separator,
                Line::History,
                sync.clone(),
                Line::Resume { until: Some(1) },
            ],
            vec![
                note("a"),
                transfer.clone(),
                transfer,
                Line::Separator,
                note("empty"),
                Line::Separator,
                Line::History,
                Line::SendFiles,
                Line::Route(vec![]),
                sync,
                Line::Pause,
            ],
            vec![
                note("a"),
                Line::Separator,
                Line::Entry(entry(1, Kind::Text, "x")),
                Line::Entry(entry(2, Kind::Text, "y")),
                Line::Separator,
                Line::History,
                Line::Pause,
            ],
        ];
        let end = [Line::Separator, Line::Settings, Line::Quit];
        let first = slots(menus[0].iter().chain(&end).cloned().collect());
        for menu in menus {
            let menu: Vec<_> = menu.into_iter().chain(end.clone()).collect();
            let all = slots(menu.clone());
            assert_eq!(kinds(&all), kinds(&first));
            let shown = all.into_iter().filter(|(_, visible)| *visible);
            let shown: Vec<_> = shown.map(|(line, _)| line).collect();
            // All of it, in the same order, but for the line after the notes.
            let has_two = menu.iter().filter(|l| **l == Line::Separator).count() > 2;
            let place = menu.iter().position(|l| *l == Line::Separator);
            let mut expected = menu;
            if has_two {
                expected.remove(place.unwrap());
            }
            assert_eq!(shown, expected);
        }
    }

    fn icon() -> (Icon, Receiver<Event>) {
        let (events, received) = channel();
        let status = Status {
            version: "1".into(),
            device: "x".into(),
            clipboard: None,
            paused_until: None,
            stats: Stats::default(),
            notice: Some("很长".repeat(40)),
            host: Default::default(),
            link: None,
        };
        let state = State {
            status: Some(status),
            recent: vec![
                entry(2, Kind::Image, ""),
                entry(1, Kind::Text, "snake_case_name"),
            ],
            thumbnails: [(2, vec![1, 2])].into(),
            problem: None,
        };
        (Icon { state, events }, received)
    }

    /// What Ubuntu's extension displays: label.replace(/_([^_])/, '$1')
    fn displayed(label: &str) -> String {
        let b = label.as_bytes();
        let place = (1..b.len()).find(|i| b[i - 1] == b'_' && b[*i] != b'_');
        match place {
            Some(i) => format!("{}{}", &label[..i - 1], &label[i..]),
            None => label.to_owned(),
        }
    }

    #[test]
    fn underscores_stay_visible() {
        for text in ["a_b_c", "__init__", "_a", "a_", "___", "没有", "中_文_"] {
            assert_eq!(displayed(&label(text)), text);
        }
    }

    /// The items that are not hidden.
    fn shown(icon: &Icon) -> Vec<MenuItem<Icon>> {
        let mut menu = icon.menu();
        menu.retain(|item| match item {
            MenuItem::Standard(i) => i.visible,
            MenuItem::Checkmark(i) => i.visible,
            MenuItem::Submenu(i) => i.visible,
            _ => true,
        });
        menu
    }

    #[test]
    fn the_menu_says_what_the_state_says() {
        let (icon, _) = icon();
        let lines: Vec<String> = shown(&icon)
            .iter()
            .map(|item| match item {
                MenuItem::Standard(i) if i.enabled => displayed(&i.label),
                MenuItem::Standard(i) => format!("({})", i.label),
                MenuItem::Submenu(s) => format!("{} > {}", s.label, s.submenu.len()),
                MenuItem::Separator => "-".into(),
                _ => "?".into(),
            })
            .collect();
        assert_eq!(
            lines,
            [
                &format!("({}…)", "很长".repeat(20)),
                "图片 6×3",
                "snake_case_name",
                "-",
                "打开剪贴板历史",
                "暂停记录 > 3",
                "-",
                "设置…",
                "退出 copyferry",
            ]
        );
        assert!(matches!(&shown(&icon)[1], MenuItem::Standard(i) if i.icon_data == [1, 2]));
    }

    #[test]
    fn clicks_are_passed_on() {
        let (mut icon, events) = icon();
        let mut click = |place: usize| {
            let menu = shown(&icon);
            let MenuItem::Standard(item) = &menu[place] else {
                panic!("not an item");
            };
            (item.activate)(&mut icon, Some("token".into()));
            events.try_recv().unwrap()
        };
        assert!(matches!(click(2), Event::Ask(Request::Copy { id: 1 })));
        assert!(matches!(
            click(4),
            Event::Open { window: "history", token: Some(t) } if t == "token"
        ));
        assert!(matches!(
            click(7),
            Event::Open {
                window: "settings",
                ..
            }
        ));
        assert!(matches!(click(8), Event::Quit));
    }

    #[test]
    fn a_transfer_can_be_cancelled() {
        let (mut icon, events) = icon();
        let item = icon.item(Line::Transfer {
            ids: vec![3, 4],
            text: "正在发送 a_b · 1%".into(),
        });
        let MenuItem::Submenu(menu) = item else {
            panic!("not a submenu");
        };
        assert_eq!(displayed(&menu.label), "正在发送 a_b · 1%");
        let [MenuItem::Standard(cancel)] = &menu.submenu[..] else {
            panic!("not one item");
        };
        (cancel.activate)(&mut icon, None);
        let Event::Ask(Request::Link(asked)) = events.try_recv().unwrap() else {
            panic!("not a request");
        };
        assert!(asked == LinkRequest::Cancel { ids: vec![3, 4] });
    }

    #[test]
    fn the_icon_shows_the_mood() {
        let (mut icon, _) = icon();
        let recording = icon.icon_name();
        icon.state.status.as_mut().unwrap().paused_until = Some(i64::MAX);
        let paused = icon.icon_name();
        icon.state = State {
            problem: Some("x".into()),
            ..State::default()
        };
        let broken = icon.icon_name();
        assert!(recording != paused && paused != broken && broken != recording);
    }
}
