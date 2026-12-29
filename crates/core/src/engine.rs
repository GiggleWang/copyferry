//! Turns clipboard events into history and answers clients.

use std::path::{Path, PathBuf};

use base64::{Engine as _, prelude::BASE64_STANDARD as BASE64};

use crate::Result;
use crate::clipboard::{ClipEvent, Clipboard};
use crate::config::Config;
use crate::content::{Content, Skip};
use crate::history::{History, Limits};
use crate::protocol::{Host, Reply, Request, Status};

const HOUR: i64 = 60 * 60 * 1000;
/// A larger step between two looks at the clock is a jump, or a long sleep.
const JUMP: i64 = 24 * HOUR;
/// How long the clock must be steady before entries expire by age. Time
/// servers have corrected a wrong clock by then.
const STEADY: i64 = 10 * 60 * 1000;
/// How long the clipboard may take to report back what we wrote ourselves.
const OWN_WRITE_WINDOW: i64 = 2000;

pub struct Engine {
    /// Reported in the status.
    pub host: Host,
    dir: PathBuf,
    device: String,
    clipboard: Box<dyn Clipboard>,
    history: History,
    config: Config,
    /// Why the clipboard is unavailable.
    trouble: Option<String>,
    /// About the latest copy. Cleared by the next one that is recorded.
    notice: Option<String>,
    own_write: Option<([u8; 32], i64)>,
    revision: u64,
    last_prune: i64,
    last_seen: i64,
    /// From this time on, the clock is trusted.
    steady_from: i64,
}

impl Engine {
    pub fn new(
        dir: &Path,
        device: String,
        clipboard: Box<dyn Clipboard>,
        now: i64,
    ) -> Result<Self> {
        let config = Config::load(dir)?;
        let mut history = History::open(dir)?;
        history.prune(&without_age(config.limits()), now)?;
        Ok(Self {
            host: Host::default(),
            dir: dir.to_owned(),
            device,
            clipboard,
            history,
            config,
            trouble: Some("正在连接".into()),
            notice: None,
            own_write: None,
            revision: 0,
            last_prune: i64::MIN,
            last_seen: now,
            steady_from: now + STEADY,
        })
    }

    /// Differs after anything a person could see has changed.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn on_event(&mut self, e: ClipEvent, now: i64) {
        self.look_at_clock(now);
        match e {
            ClipEvent::Available => self.trouble = None,
            ClipEvent::Unavailable(why) => self.trouble = Some(why),
            ClipEvent::Skipped(why) => {
                let notice = match why {
                    Skip::TooLarge => "内容过大，未记录",
                    Skip::TimedOut => "来源应用没有及时给出内容，未记录",
                    _ => return,
                };
                if self.config.paused(now) {
                    return;
                }
                self.notice = Some(notice.into());
            }
            ClipEvent::Copied { content, app } => {
                if self.config.paused(now)
                    || app.is_some_and(|a| self.is_ignored(&a))
                    || self.is_own_write(&content, now)
                {
                    return;
                }
                self.notice = self
                    .record(&content, now)
                    .err()
                    .map(|e| format!("未能记录：{e}"));
            }
        }
        self.revision += 1;
    }

    pub fn handle(&mut self, r: Request, now: i64) -> Reply {
        let looks_only = matches!(
            r,
            Request::List { .. }
                | Request::Search { .. }
                | Request::Show { .. }
                | Request::Thumbnail { .. }
                | Request::Settings
                | Request::Status
                | Request::Wait { .. }
        );
        let reply = self
            .answer(r, now)
            .unwrap_or_else(|e| Reply::Error(e.to_string()));
        if !looks_only && !matches!(reply, Reply::Error(_)) {
            self.revision += 1;
        }
        reply
    }

    /// Call this regularly. It removes expired entries once an hour.
    pub fn tick(&mut self, now: i64) {
        self.look_at_clock(now);
        let recent = (0..HOUR).contains(&now.saturating_sub(self.last_prune));
        if recent || now < self.steady_from {
            return;
        }
        self.last_prune = now;
        match self.history.prune(&self.limits(now), now) {
            Ok(0) => return,
            Ok(_) => {}
            Err(e) => self.notice = Some(format!("未能清理历史：{e}")),
        }
        self.revision += 1;
    }

    fn record(&mut self, content: &Content, now: i64) -> Result<()> {
        self.history.record(content, &self.device, now)?;
        self.history.prune(&self.limits(now), now)?;
        Ok(())
    }

    fn look_at_clock(&mut self, now: i64) {
        // Small steps back are ordinary corrections.
        if !(-HOUR..=JUMP).contains(&(now - self.last_seen)) {
            self.steady_from = now + STEADY;
        }
        self.last_seen = now;
    }

    fn limits(&self, now: i64) -> Limits {
        let limits = self.config.limits();
        if now < self.steady_from {
            without_age(limits)
        } else {
            limits
        }
    }

    fn is_ignored(&self, app: &str) -> bool {
        self.config
            .ignored_apps
            .iter()
            .any(|a| a.eq_ignore_ascii_case(app))
    }

    fn is_own_write(&self, content: &Content, now: i64) -> bool {
        self.own_write.is_some_and(|(digest, at)| {
            (0..=OWN_WRITE_WINDOW).contains(&(now - at)) && digest == content.digest()
        })
    }

    fn answer(&mut self, r: Request, now: i64) -> Result<Reply> {
        let done_or_missing = |found, id| if found { Reply::Done } else { missing(id) };
        Ok(match r {
            Request::List { limit } => Reply::Entries(self.history.list(limit)?),
            Request::Search { query, limit } => Reply::Entries(self.history.search(&query, limit)?),
            Request::Show { id } => match self.history.content(id)? {
                None => missing(id),
                Some(Content::Text(t)) => Reply::Text(t),
                Some(Content::Image(i)) => Reply::Image {
                    png_base64: BASE64.encode(i.png),
                },
            },
            Request::Copy { id } => match self.history.content(id)? {
                None => missing(id),
                Some(content) => {
                    // Set first: the clipboard may report the write immediately.
                    self.own_write = Some((content.digest(), now));
                    if let Err(e) = self.clipboard.write(&content) {
                        self.own_write = None;
                        return Err(e);
                    }
                    self.history.touch(id, now)?;
                    Reply::Done
                }
            },
            Request::Pin { id, on } => done_or_missing(self.history.set_pinned(id, on)?, id),
            Request::Delete { id } => done_or_missing(self.history.delete(id)?, id),
            Request::Clear { all } => Reply::Cleared(self.history.clear(all)?),
            Request::Pause { minutes } => self.pause_until(Some(match minutes {
                Some(m) => now.saturating_add(i64::from(m) * 60_000),
                None => i64::MAX,
            }))?,
            Request::Resume => self.pause_until(None)?,
            Request::Status => Reply::Status(self.status(now)?),
            Request::Thumbnail { id } => match self.history.thumbnail(id)? {
                None => missing(id),
                Some(png) => Reply::Image {
                    png_base64: BASE64.encode(png),
                },
            },
            // The service waits. The engine only knows the present.
            Request::Wait { .. } => Reply::Revision(self.revision),
            Request::Settings => Reply::Settings(self.config.settings()),
            Request::Configure(settings) => {
                self.change_config(|c| c.apply(settings))?;
                self.history.prune(&self.limits(now), now)?;
                Reply::Done
            }
        })
    }

    fn pause_until(&mut self, until: Option<i64>) -> Result<Reply> {
        self.change_config(|c| c.paused_until = until)?;
        Ok(Reply::Done)
    }

    fn change_config(&mut self, change: impl FnOnce(&mut Config)) -> Result<()> {
        // Start from the file, to keep settings edited since we read it.
        let mut config = Config::load(&self.dir)?;
        change(&mut config);
        config.save(&self.dir)?;
        self.config = config;
        Ok(())
    }

    fn status(&self, now: i64) -> Result<Status> {
        let rebuilt = self
            .history
            .recovered()
            .map(|p| format!(
                "历史记录曾损坏并重建，原文件保留在 {}，执行 copyferry clear --all 会连同全部历史一起删除",
                p.display()
            ));
        let notices: Vec<String> = rebuilt.into_iter().chain(self.notice.clone()).collect();
        Ok(Status {
            version: env!("CARGO_PKG_VERSION").into(),
            device: self.device.clone(),
            clipboard: self.trouble.clone(),
            paused_until: self.config.paused_until.filter(|_| self.config.paused(now)),
            stats: self.history.stats()?,
            notice: (!notices.is_empty()).then(|| notices.join("；")),
            host: self.host,
        })
    }
}

/// A wrong clock must not erase the history. The other limits do not need it.
fn without_age(limits: Limits) -> Limits {
    Limits {
        max_age_ms: i64::MAX,
        ..limits
    }
}

fn missing(id: i64) -> Reply {
    Reply::Error(format!("没有编号为 {id} 的记录"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use crate::clipboard::FakeClipboard;
    use crate::content::{self, tests::encode};
    use crate::history::Entry;
    use crate::protocol::Settings;

    const MIN: i64 = 60_000;

    fn start(dir: &Path) -> (Engine, FakeClipboard) {
        let clip = FakeClipboard::default();
        let e = Engine::new(dir, "mac".into(), Box::new(clip.clone()), 0).unwrap();
        (e, clip)
    }

    fn engine() -> (tempfile::TempDir, Engine, FakeClipboard) {
        let d = tempfile::tempdir().unwrap();
        let (e, clip) = start(d.path());
        (d, e, clip)
    }

    fn t(s: &str) -> Content {
        content::text(s.into()).unwrap()
    }

    fn copied(s: &str, app: Option<&str>) -> ClipEvent {
        ClipEvent::Copied {
            content: t(s),
            app: app.map(String::from),
        }
    }

    fn entries(e: &mut Engine) -> Vec<Entry> {
        match e.handle(Request::List { limit: 100 }, 0) {
            Reply::Entries(l) => l,
            _ => panic!("expected entries"),
        }
    }

    fn previews(e: &mut Engine) -> Vec<String> {
        entries(e).into_iter().map(|e| e.preview).collect()
    }

    fn id(e: &mut Engine, preview: &str) -> i64 {
        let l = entries(e);
        l.iter().find(|e| e.preview == preview).unwrap().id
    }

    fn status(e: &mut Engine, now: i64) -> Status {
        match e.handle(Request::Status, now) {
            Reply::Status(s) => s,
            _ => panic!("expected status"),
        }
    }

    fn is_done(r: Reply) -> bool {
        r == Reply::Done
    }

    #[test]
    fn copies_are_recorded_unless_ignored_or_paused() {
        let (_d, mut e, _) = engine();
        e.on_event(copied("a", None), 1);
        e.on_event(copied("secret", Some("com.apple.Passwords")), 2);
        e.on_event(copied("secret", Some("com.apple.passwords")), 2);
        e.handle(Request::Pause { minutes: Some(15) }, 3);
        e.on_event(copied("b", None), 4);
        e.on_event(copied("c", None), 3 + 15 * MIN);
        assert_eq!(previews(&mut e), ["c", "a"]);
        assert_eq!(status(&mut e, 4).paused_until, Some(3 + 15 * MIN));
        assert_eq!(status(&mut e, 3 + 15 * MIN).paused_until, None);
    }

    #[test]
    fn manual_pause_survives_restart() {
        let (d, mut e, _) = engine();
        assert!(is_done(e.handle(Request::Pause { minutes: None }, 1)));
        drop(e);
        let (mut e, _) = start(d.path());
        assert_eq!(status(&mut e, 2).paused_until, Some(i64::MAX));
        e.on_event(copied("a", None), 3);
        assert!(previews(&mut e).is_empty());
        assert!(is_done(e.handle(Request::Resume, 4)));
        e.on_event(copied("b", None), 5);
        assert_eq!(previews(&mut e), ["b"]);
    }

    #[test]
    fn pausing_keeps_settings_edited_while_running() {
        let (d, mut e, _) = engine();
        std::fs::write(d.path().join("config.toml"), "max_entries = 42\n").unwrap();
        e.handle(Request::Pause { minutes: None }, 1);
        assert_eq!(Config::load(d.path()).unwrap().max_entries, 42);
    }

    #[test]
    fn copy_writes_once_and_moves_entry_to_front() {
        let (_d, mut e, clip) = engine();
        e.on_event(copied("a", None), 1);
        e.on_event(copied("b", None), 2);
        let a = id(&mut e, "a");
        assert!(is_done(e.handle(Request::Copy { id: a }, 10)));
        e.on_event(copied("a", None), 10); // the clipboard reporting our own write
        assert!(*clip.written.lock().unwrap() == [t("a")]);
        assert_eq!(previews(&mut e), ["a", "b"]);
        assert_eq!(entries(&mut e)[0].uses, 2);
        e.on_event(copied("a", None), 10 + 2001); // a person copying it again
        assert_eq!(entries(&mut e)[0].uses, 3);
    }

    #[test]
    fn copy_works_while_paused() {
        let (_d, mut e, clip) = engine();
        e.on_event(copied("a", None), 1);
        e.handle(Request::Pause { minutes: None }, 2);
        let a = id(&mut e, "a");
        assert!(is_done(e.handle(Request::Copy { id: a }, 3)));
        assert!(*clip.written.lock().unwrap() == [t("a")]);
    }

    struct Broken;
    impl Clipboard for Broken {
        fn write(&self, _: &Content) -> Result<()> {
            Err(Error::Clipboard("未登录桌面".into()))
        }
    }

    #[test]
    fn a_failed_copy_changes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let mut e = Engine::new(d.path(), "mac".into(), Box::new(Broken), 0).unwrap();
        e.on_event(copied("a", None), 1);
        let a = id(&mut e, "a");
        let r = e.handle(Request::Copy { id: a }, 2);
        assert!(r == Reply::Error("剪贴板不可用：未登录桌面".into()));
        assert_eq!(entries(&mut e)[0].uses, 1);
    }

    #[test]
    fn missing_entry_and_clipboard_failures_are_errors() {
        let (_d, mut e, _) = engine();
        for r in [
            Request::Copy { id: 99 },
            Request::Show { id: 99 },
            Request::Pin { id: 99, on: true },
            Request::Delete { id: 99 },
        ] {
            let name = format!("{r:?}");
            let reply = e.handle(r, 1);
            assert!(
                reply == Reply::Error("没有编号为 99 的记录".into()),
                "{name}"
            );
        }
        e.on_event(ClipEvent::Unavailable("未登录桌面".into()), 1);
        assert_eq!(status(&mut e, 1).clipboard.as_deref(), Some("未登录桌面"));
        e.on_event(ClipEvent::Available, 2);
        assert_eq!(status(&mut e, 2).clipboard, None);
    }

    #[test]
    fn show_returns_the_original() {
        let (_d, mut e, _) = engine();
        e.on_event(copied("a\n b", None), 1);
        let png = encode(2, 2, image::ImageFormat::Png);
        let content = content::image(&png).unwrap();
        e.on_event(ClipEvent::Copied { content, app: None }, 2);
        let l = entries(&mut e);
        let Reply::Image { png_base64 } = e.handle(Request::Show { id: l[0].id }, 3) else {
            panic!()
        };
        assert!(BASE64.decode(png_base64).unwrap() == png);
        assert!(e.handle(Request::Show { id: l[1].id }, 3) == Reply::Text("a\n b".into()));
    }

    #[test]
    fn oversized_content_leaves_a_notice_until_the_next_record() {
        let (_d, mut e, _) = engine();
        e.on_event(ClipEvent::Skipped(Skip::TooLarge), 1);
        assert_eq!(
            status(&mut e, 1).notice.as_deref(),
            Some("内容过大，未记录")
        );
        e.on_event(ClipEvent::Skipped(Skip::Sensitive), 2);
        assert!(status(&mut e, 2).notice.is_some());
        e.on_event(copied("a", None), 3);
        assert_eq!(status(&mut e, 3).notice, None);
        e.on_event(ClipEvent::Skipped(Skip::TimedOut), 4);
        let notice = status(&mut e, 4).notice.unwrap();
        assert!(notice.contains("没有及时"), "{notice}");
    }

    #[test]
    fn a_rebuilt_history_is_announced_until_cleared() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("history.db"), b"junk that is not SQLite").unwrap();
        let (mut e, _) = start(d.path());
        e.on_event(copied("a", None), 1);
        assert!(
            status(&mut e, 1)
                .notice
                .unwrap()
                .contains("history.damaged-")
        );
        drop(e);
        let (mut e, _) = start(d.path());
        let notice = status(&mut e, 2).notice.unwrap();
        assert!(notice.contains("clear --all"), "{notice}");
        e.handle(Request::Clear { all: true }, 3);
        assert_eq!(status(&mut e, 3).notice, None);
    }

    #[test]
    fn limits_apply_on_record_and_every_hour() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("config.toml"),
            "max_entries = 2\nretention_days = 1\n",
        )
        .unwrap();
        let (mut e, _) = start(d.path());
        for (i, s) in ["a", "b", "c"].iter().enumerate() {
            e.on_event(copied(s, None), i as i64);
        }
        assert_eq!(previews(&mut e), ["c", "b"]);
        let mut now = 0;
        while now < 24 * 60 * MIN + 10 {
            now += 10 * MIN;
            e.tick(now);
        }
        let expired = now + 60 * MIN;
        e.tick(expired);
        assert!(previews(&mut e).is_empty());
        e.on_event(copied("d", None), 0);
        e.tick(expired + 1);
        assert_eq!(previews(&mut e), ["d"], "not due yet");
        e.tick(expired + 60 * MIN);
        assert!(previews(&mut e).is_empty());
    }

    const DAY: i64 = 24 * 60 * MIN;

    #[test]
    fn a_wrong_clock_does_not_erase_the_history() {
        let (d, mut e, _) = engine();
        e.on_event(copied("a", None), 1);
        e.on_event(copied("b", None), 30 * DAY); // the clock jumps
        e.tick(30 * DAY + 5 * MIN);
        e.on_event(copied("c", None), 20 * MIN); // and is corrected
        e.tick(90 * MIN);
        assert_eq!(previews(&mut e).len(), 3);
        drop(e);
        // The clock is wrong when the computer starts.
        let clip = Box::new(FakeClipboard::default());
        let mut e = Engine::new(d.path(), "mac".into(), clip, 60 * DAY).unwrap();
        e.on_event(copied("d", None), 60 * DAY + MIN);
        assert_eq!(previews(&mut e).len(), 4);
    }

    #[test]
    fn old_entries_expire_soon_after_a_long_absence() {
        let (_d, mut e, _) = engine();
        e.on_event(copied("a", None), 1);
        e.tick(8 * DAY);
        assert_eq!(previews(&mut e).len(), 1);
        e.tick(8 * DAY + 11 * MIN);
        assert_eq!(previews(&mut e).len(), 0);
    }

    #[test]
    fn every_change_is_counted() {
        let (_d, mut e, _) = engine();
        let changes = |e: &mut Engine, act: &dyn Fn(&mut Engine)| {
            let before = e.revision();
            act(e);
            e.revision() != before
        };
        assert!(changes(&mut e, &|e| e.on_event(ClipEvent::Available, 1)));
        assert!(changes(&mut e, &|e| e.on_event(copied("a", None), 1)));
        assert!(changes(&mut e, &|e| {
            e.on_event(ClipEvent::Skipped(Skip::TooLarge), 1);
        }));
        let a = id(&mut e, "a");
        for r in [
            Request::Pin { id: a, on: true },
            Request::Copy { id: a },
            Request::Pause { minutes: None },
            Request::Resume,
            Request::Delete { id: a },
            Request::Clear { all: true },
        ] {
            let name = format!("{r:?}");
            assert!(changes(&mut e, &|e| drop(e.handle(r.clone(), 2))), "{name}");
        }
        for r in [
            Request::List { limit: 1 },
            Request::Status,
            Request::Settings,
            Request::Delete { id: 99 },
        ] {
            let name = format!("{r:?}");
            assert!(
                !changes(&mut e, &|e| drop(e.handle(r.clone(), 2))),
                "{name}"
            );
        }
        assert!(!changes(&mut e, &|e| {
            e.on_event(ClipEvent::Skipped(Skip::Files), 3);
        }));
        assert!(!changes(&mut e, &|e| e.tick(3)));
    }

    #[test]
    fn thumbnail_is_small_and_missing_id_fails() {
        let (_d, mut e, _) = engine();
        let png = encode(600, 300, image::ImageFormat::Png);
        let content = content::image(&png).unwrap();
        e.on_event(ClipEvent::Copied { content, app: None }, 1);
        let id = entries(&mut e)[0].id;
        let Reply::Image { png_base64 } = e.handle(Request::Thumbnail { id }, 2) else {
            panic!()
        };
        let small = image::load_from_memory(&BASE64.decode(png_base64).unwrap()).unwrap();
        assert_eq!((small.width(), small.height()), (256, 128));
        assert!(matches!(
            e.handle(Request::Thumbnail { id: 99 }, 2),
            Reply::Error(_)
        ));
    }

    fn settings(e: &mut Engine) -> Settings {
        match e.handle(Request::Settings, 0) {
            Reply::Settings(s) => s,
            _ => panic!("expected settings"),
        }
    }

    #[test]
    fn configure_applies_at_once_and_keeps_the_pause() {
        let (d, mut e, _) = engine();
        for (i, s) in ["a", "b", "c"].iter().enumerate() {
            e.on_event(copied(s, None), i as i64);
        }
        e.handle(Request::Pause { minutes: None }, 5);
        let mut s = settings(&mut e);
        assert_eq!((s.retention_days, s.max_entries), (7, 500));
        s.max_entries = 2;
        s.ignored_apps = vec!["x.y".into()];
        assert!(is_done(e.handle(Request::Configure(s.clone()), 6)));
        assert_eq!(previews(&mut e), ["c", "b"]);
        assert_eq!(status(&mut e, 6).paused_until, Some(i64::MAX));
        e.handle(Request::Resume, 7);
        e.on_event(copied("d", Some("x.y")), 8);
        assert_eq!(previews(&mut e), ["c", "b"]);
        drop(e);
        let (mut e, _) = start(d.path());
        assert_eq!(settings(&mut e), s);
    }

    #[test]
    fn configure_rejects_zero() {
        let (_d, mut e, _) = engine();
        e.on_event(copied("a", None), 1);
        let good = settings(&mut e);
        for bad in [
            Settings {
                max_entries: 0,
                ..good.clone()
            },
            Settings {
                retention_days: 0,
                ..good.clone()
            },
        ] {
            assert!(matches!(
                e.handle(Request::Configure(bad), 2),
                Reply::Error(_)
            ));
        }
        assert_eq!(settings(&mut e), good);
        assert_eq!(previews(&mut e), ["a"]);
    }
}
