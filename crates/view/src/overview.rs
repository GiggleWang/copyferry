//! What the status icon and its menu show.

use std::collections::BTreeMap;

use base64::{Engine as _, prelude::BASE64_STANDARD as BASE64};
use copyferry_core::content::Kind;
use copyferry_core::history::Entry;
use copyferry_core::link::{LinkSettings, LinkStatus};
use copyferry_core::protocol::{Reply, Request, Status};
use copyferry_core::{Error, Result};

use crate::{Ask, link, transfer};

const COUNT: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Recording,
    /// Records, but the paired computer can't be reached.
    Apart,
    Paused,
    Broken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Note(String),
    Entry(Entry),
    Separator,
    History,
    SendFiles,
    /// Files on their way. A click may cancel these.
    Transfer {
        ids: Vec<u64>,
        text: String,
    },
    /// The lines to the other computer, for a menu of their own.
    Route(Vec<link::Route>),
    /// Shared with the other computer, or not. Holds what a click asks for.
    Sync {
        on: bool,
        change: LinkSettings,
    },
    Pause,
    /// Without a time, paused until resumed.
    Resume {
        until: Option<i64>,
    },
    Settings,
    Quit,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct State {
    pub status: Option<Status>,
    /// Newest first, pinned or not.
    pub recent: Vec<Entry>,
    /// PNG data of the images among them.
    pub thumbnails: BTreeMap<i64, Vec<u8>>,
    /// Why the core does not answer.
    pub problem: Option<String>,
}

impl State {
    /// Takes thumbnails from `previous` where possible.
    pub fn read(ask: Ask, previous: &Self) -> Self {
        Self::try_read(ask, previous).unwrap_or_else(|e| Self {
            problem: Some(e.to_string()),
            ..Self::default()
        })
    }

    fn try_read(ask: Ask, previous: &Self) -> Result<Self> {
        let unexpected = |reply| match reply {
            Reply::Error(why) => Error::Remote(why),
            _ => Error::Remote("copyferry 的回复不完整".into()),
        };
        let status = match ask(Request::Status)? {
            Reply::Status(status) => status,
            other => return Err(unexpected(other)),
        };
        // Pinned entries come first, however old they are.
        let limit = COUNT + status.stats.pinned as usize;
        let mut recent = match ask(Request::List { limit })? {
            Reply::Entries(entries) => entries,
            other => return Err(unexpected(other)),
        };
        recent.sort_by_key(|e| std::cmp::Reverse(e.copied_at));
        recent.truncate(COUNT);
        let mut thumbnails = BTreeMap::new();
        for e in recent.iter().filter(|e| e.kind == Kind::Image) {
            let known = previous.thumbnails.get(&e.id).cloned();
            let png = known.or_else(|| match ask(Request::Thumbnail { id: e.id }) {
                Ok(Reply::Image { png_base64 }) => BASE64.decode(png_base64).ok(),
                _ => None,
            });
            thumbnails.extend(png.map(|png| (e.id, png)));
        }
        Ok(Self {
            status: Some(status),
            recent,
            thumbnails,
            problem: None,
        })
    }

    /// When the current pause ends. `i64::MAX` means until resumed.
    pub fn paused_until(&self, now: i64) -> Option<i64> {
        // The core announces nothing when the time is up.
        let until = self.status.as_ref()?.paused_until?;
        (until > now).then_some(until)
    }

    fn link(&self) -> Option<&LinkStatus> {
        self.status.as_ref()?.link.as_deref()
    }

    pub fn mood(&self, now: i64) -> Mood {
        let clipboard = self.status.as_ref().and_then(|s| s.clipboard.as_ref());
        if self.problem.is_some() || clipboard.is_some() {
            Mood::Broken
        } else if self.paused_until(now).is_some() {
            Mood::Paused
        } else if self.link().is_some_and(link::is_apart) {
            Mood::Apart
        } else {
            Mood::Recording
        }
    }

    pub fn menu(&self, now: i64) -> Vec<Line> {
        let mut lines: Vec<Line> = self.problem.iter().cloned().map(Line::Note).collect();
        if let Some(s) = &self.status {
            let clipboard = s.clipboard.iter().map(|why| format!("剪贴板不可用：{why}"));
            lines.extend(clipboard.chain(s.notice.clone()).map(Line::Note));
        }
        if let Some(l) = self.link() {
            lines.extend(link::summary(l).map(Line::Note));
            lines.extend(l.trouble.clone().map(Line::Note));
            lines.extend(link::stream_note(l).map(Line::Note));
            let transfers = transfer::rows(&l.transfers).into_iter();
            lines.extend(transfers.map(|(ids, text)| Line::Transfer { ids, text }));
        }
        if !lines.is_empty() {
            lines.push(Line::Separator);
        }
        if self.recent.is_empty() {
            lines.push(Line::Note("还没有记录".into()));
        }
        lines.extend(self.recent.iter().cloned().map(Line::Entry));
        lines.extend([Line::Separator, Line::History]);
        if let Some(l) = self.link().filter(|l| l.peer.is_some()) {
            lines.push(Line::SendFiles);
            lines.push(Line::Route(link::routes(l)));
            lines.push(Line::Sync {
                on: link::is_syncing(&l.settings),
                change: link::switched(l.settings.clone()),
            });
        }
        lines.push(match self.paused_until(now) {
            None => Line::Pause,
            Some(i64::MAX) => Line::Resume { until: None },
            until => Line::Resume { until },
        });
        lines.extend([Line::Separator, Line::Settings, Line::Quit]);
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wording::tests::entry;
    use copyferry_core::Error;
    use copyferry_core::clipboard::FakeClipboard;
    use copyferry_core::content;
    use copyferry_core::engine::Engine;
    use copyferry_core::history::{History, Stats};
    use copyferry_core::protocol::{Reply, Request};
    use std::cell::RefCell;

    fn status() -> Status {
        Status {
            version: "1".into(),
            device: "linux".into(),
            clipboard: None,
            paused_until: None,
            stats: Stats::default(),
            notice: None,
            host: Default::default(),
            link: None,
        }
    }

    fn state(status: Status) -> State {
        State {
            status: Some(status),
            ..State::default()
        }
    }

    #[test]
    fn the_other_computer_is_in_the_menu() {
        use crate::link::tests::connected;
        use copyferry_core::link::Line as Way;
        let with = |l: LinkStatus| {
            state(Status {
                link: Some(Box::new(l)),
                ..status()
            })
        };
        let s = with(connected(Way::Tailscale));
        assert_eq!(s.mood(0), Mood::Recording);
        let menu = s.menu(0);
        assert_eq!(menu[0], Line::Note("desk · Tailscale · 5 毫秒".into()));
        let change = |menu: &[Line]| {
            let found = menu.iter().find_map(|l| match l {
                Line::Sync { on, change } => Some((*on, change.clone())),
                _ => None,
            });
            found.unwrap()
        };
        let (on, off) = change(&menu);
        assert!(on && !off.on);
        assert!(menu.contains(&Line::SendFiles));
        assert!(!state(status()).menu(0).contains(&Line::SendFiles));

        let mut l = connected(Way::Tailscale);
        let running = copyferry_core::link::TransferState::Running;
        let transfer = crate::transfer::tests::transfer(3, "a.zip", false, running);
        l.transfers.push(transfer);
        let expected = Line::Transfer {
            ids: vec![3],
            text: "正在发送 a.zip · 43%".into(),
        };
        assert_eq!(with(l).menu(0)[1], expected);

        let mut l = connected(Way::Tailscale);
        l.stream = copyferry_core::link::StreamState::Running;
        let menu = with(l.clone()).menu(0);
        assert_eq!(menu[1], Line::Note("正在串流".into()));
        assert!(menu.contains(&Line::Route(crate::link::routes(&l))));

        // One kind is enough to count as on.
        let mut l = connected(Way::Tailscale);
        l.settings.images = false;
        assert!(change(&with(l.clone()).menu(0)).0);
        l.active = None;
        l.trouble = Some("要更新".into());
        let s = with(l.clone());
        assert_eq!(s.mood(0), Mood::Apart);
        assert_eq!(
            s.menu(0)[..3],
            [
                Line::Note("desk · 未连接".into()),
                Line::Note("要更新".into()),
                Line::Separator
            ]
        );
        l.settings.text = false;
        let s = with(l);
        assert_eq!(s.mood(0), Mood::Recording, "nothing is expected");
        let (on, change) = change(&s.menu(0));
        assert!(!on && change.text && change.images);

        // Without a partner there is nothing to say, except about trouble.
        let s = with(LinkStatus::default());
        assert_eq!(s.menu(0), state(status()).menu(0));
        let s = with(LinkStatus {
            trouble: Some("对方取消了配对".into()),
            ..LinkStatus::default()
        });
        assert_eq!(s.menu(0)[0], Line::Note("对方取消了配对".into()));
        assert_eq!(s.mood(0), Mood::Recording);
    }

    #[test]
    fn the_usual_menu() {
        let s = State {
            recent: vec![entry(2, "b"), entry(1, "a")],
            ..state(status())
        };
        assert_eq!(s.mood(0), Mood::Recording);
        assert_eq!(
            s.menu(0),
            [
                Line::Entry(entry(2, "b")),
                Line::Entry(entry(1, "a")),
                Line::Separator,
                Line::History,
                Line::Pause,
                Line::Separator,
                Line::Settings,
                Line::Quit,
            ]
        );
        assert_eq!(state(status()).menu(0)[0], Line::Note("还没有记录".into()));
    }

    #[test]
    fn pausing_is_replaced_by_resuming() {
        let mut s = state(Status {
            paused_until: Some(i64::MAX),
            ..status()
        });
        assert_eq!(s.mood(0), Mood::Paused);
        assert!(s.menu(0).contains(&Line::Resume { until: None }));
        assert!(!s.menu(0).contains(&Line::Pause));
        s.status.as_mut().unwrap().paused_until = Some(100);
        assert!(s.menu(99).contains(&Line::Resume { until: Some(100) }));
        // The core announces nothing when the time is up.
        assert_eq!(s.mood(100), Mood::Recording);
        assert!(s.menu(100).contains(&Line::Pause));
    }

    #[test]
    fn trouble_comes_first() {
        let s = state(Status {
            clipboard: Some("没有桌面".into()),
            notice: Some("太大".into()),
            ..status()
        });
        assert_eq!(s.mood(0), Mood::Broken);
        assert_eq!(
            s.menu(0)[..3],
            [
                Line::Note("剪贴板不可用：没有桌面".into()),
                Line::Note("太大".into()),
                Line::Separator,
            ]
        );
        let s = State {
            problem: Some("没有运行".into()),
            ..State::default()
        };
        assert_eq!(s.mood(0), Mood::Broken);
        assert_eq!(s.menu(0)[0], Line::Note("没有运行".into()));
        // A skipped copy is worth a note, but nothing is broken.
        let s = state(Status {
            notice: Some("太大".into()),
            ..status()
        });
        assert_eq!(s.mood(0), Mood::Recording);
    }

    #[test]
    fn reads_recent_entries_and_each_thumbnail_once() {
        let d = tempfile::tempdir().unwrap();
        let mut h = History::open(d.path()).unwrap();
        let text = |s: &str| content::text(s.into()).unwrap();
        let mut png = Vec::new();
        image::RgbaImage::new(300, 100)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        for (i, c) in ["1", "2", "3", "4", "5"].iter().enumerate() {
            let id = h.record(&text(c), "x", i as i64).unwrap();
            // First in the history, but not the most recent.
            h.set_pinned(id, true).unwrap();
        }
        let image = h.record(&content::image(&png).unwrap(), "x", 10).unwrap();
        h.record(&text("7"), "x", 11).unwrap();
        drop(h);
        let engine = Engine::new(d.path(), "x".into(), Box::new(FakeClipboard::default()), 20);
        let engine = RefCell::new(engine.unwrap());
        let thumbnails = RefCell::new(0);
        let ask = |r: Request| {
            if matches!(r, Request::Thumbnail { .. }) {
                *thumbnails.borrow_mut() += 1;
            }
            Ok(engine.borrow_mut().handle(r, 20))
        };
        let s = State::read(&ask, &State::default());
        let previews: Vec<_> = s.recent.iter().map(|e| e.preview.as_str()).collect();
        assert_eq!(previews, ["7", "", "5", "4", "3"]);
        assert_eq!(s.thumbnails.keys().copied().collect::<Vec<_>>(), [image]);
        assert!(State::read(&ask, &s) == s);
        assert_eq!(*thumbnails.borrow(), 1);

        let s = State::read(&|_| Err(Error::NotRunning), &s);
        assert!(s.problem.is_some() && s.recent.is_empty());
        let s = State::read(&|_| Ok(Reply::Error("x".into())), &s);
        assert_eq!(s.problem.as_deref(), Some("x"));
    }
}
