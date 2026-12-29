//! Wording for files on their way, and when to tell about them.

use copyferry_core::link::{Transfer, TransferState};
use unicode_segmentation::UnicodeSegmentation;

/// How many lines there can be in a menu.
pub const ROWS: usize = 4;
/// What a menu line has room for.
const NAME: usize = 32;

/// Shortens a name in the middle, because the end says what kind it is.
pub fn short(name: &str) -> String {
    let clean: String = (name.chars())
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let all: Vec<&str> = clean.graphemes(true).collect();
    if all.len() <= NAME {
        return clean;
    }
    let tail = 10;
    let head = NAME - tail - 1;
    all[..head].concat() + "…" + &all[all.len() - tail..].concat()
}

pub fn percent(t: &Transfer) -> u64 {
    match t.size {
        0 => 0,
        // Only what is safely there is complete.
        size => (t.done.saturating_mul(100) / size).min(99),
    }
}

/// One line for a menu.
pub fn progress(t: &Transfer) -> String {
    let name = short(&t.name);
    match (t.state, t.incoming) {
        (TransferState::Waiting, false) => format!("等待发送 {name}"),
        (TransferState::Waiting, true) => format!("等待重新连接 · {name}"),
        (_, false) => format!("正在发送 {name} · {}%", percent(t)),
        (_, true) => format!("正在接收 {name} · {}%", percent(t)),
    }
}

/// A line of the menu, and the transfers that it cancels.
pub type Row = (Vec<u64>, String);

/// Everything on its way, short enough for a menu.
pub fn rows(all: &[Transfer]) -> Vec<Row> {
    let of = |state| all.iter().filter(move |t| t.state == state);
    let mut rows: Vec<Row> = of(TransferState::Running)
        .take(ROWS - 1)
        .map(|t| (vec![t.id], progress(t)))
        .collect();
    let waiting: Vec<_> = of(TransferState::Waiting).collect();
    match waiting[..] {
        [] => {}
        [one] => rows.push((vec![one.id], progress(one))),
        _ => {
            let ids = waiting.iter().map(|t| t.id).collect();
            rows.push((ids, format!("另有 {} 个文件在等待", waiting.len())));
        }
    }
    rows
}

/// Something to notify about.
#[derive(Clone, PartialEq, Eq)]
pub struct News {
    pub title: String,
    pub text: String,
    pub failed: bool,
    /// The first of the files that arrived.
    pub path: Option<String>,
}

/// Decides when to tell about transfers: once all in a direction have ended.
#[derive(Default)]
pub struct Announcer {
    /// Ended and noted, for as long as they are listed.
    noted: Vec<u64>,
    /// Outgoing and incoming ones that nobody was told about.
    ended: [Vec<Transfer>; 2],
}

impl Announcer {
    /// Call with every change.
    pub fn news(&mut self, all: &[Transfer], peer: &str) -> Vec<News> {
        // One that failed may come back and arrive after all.
        let active = |id: u64| all.iter().any(|t| t.id == id && t.state.is_active());
        (self.ended.iter_mut()).for_each(|ended| ended.retain(|t| !active(t.id)));
        let listed = |id: u64| all.iter().any(|t| t.id == id);
        self.noted.retain(|id| listed(*id) && !active(*id));
        for t in all.iter().filter(|t| !t.state.is_active()) {
            if !self.noted.contains(&t.id) {
                self.noted.push(t.id);
                self.ended[usize::from(t.incoming)].push(t.clone());
            }
        }
        let mut news = vec![];
        for incoming in [false, true] {
            let busy = |t: &Transfer| t.incoming == incoming && t.state.is_active();
            if !all.iter().any(busy) {
                let ended = std::mem::take(&mut self.ended[usize::from(incoming)]);
                news.extend(told(&ended, incoming, peer));
            }
        }
        news
    }
}

fn told(ended: &[Transfer], incoming: bool, peer: &str) -> Vec<News> {
    let (done, rest): (Vec<_>, Vec<_>) = (ended.iter())
        // What was cancelled here needs no news.
        .filter(|t| t.state != TransferState::Cancelled || t.why.is_some())
        .partition(|t| t.state == TransferState::Done);
    let what = |files: &[&Transfer]| match files {
        [one] => short(&one.name),
        _ => format!("{} 个文件", files.len()),
    };
    let mut news = vec![];
    if let Some(first) = done.first() {
        let what = what(&done);
        news.push(News {
            title: if incoming {
                format!("收到 {what}")
            } else {
                format!("已发送 {what}")
            },
            text: if incoming {
                format!("来自 {peer}，已存入「下载」文件夹")
            } else {
                format!("到 {peer}")
            },
            failed: false,
            path: first.path.clone(),
        });
    }
    if let Some(first) = rest.first() {
        let verb = if incoming { "接收" } else { "发送" };
        news.push(News {
            title: format!("{} 未能{verb}", what(&rest)),
            text: first.why.clone().unwrap_or_default(),
            failed: true,
            path: None,
        });
    }
    news
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn transfer(id: u64, name: &str, incoming: bool, state: TransferState) -> Transfer {
        Transfer {
            id,
            name: name.into(),
            incoming,
            size: 200,
            done: 86,
            state,
            why: None,
            path: None,
        }
    }

    use TransferState::*;

    #[test]
    fn a_menu_line_says_how_far_it_is() {
        let line = |incoming, state| progress(&transfer(1, "a.zip", incoming, state));
        assert_eq!(line(false, Running), "正在发送 a.zip · 43%");
        assert_eq!(line(true, Running), "正在接收 a.zip · 43%");
        assert_eq!(line(false, Waiting), "等待发送 a.zip");
        assert_eq!(line(true, Waiting), "等待重新连接 · a.zip");
        let mut t = transfer(1, "a", false, Running);
        (t.size, t.done) = (0, 0);
        assert_eq!(percent(&t), 0);
        (t.size, t.done) = (5, 5);
        assert_eq!(percent(&t), 99, "the other side has not confirmed it");
        assert_eq!(short(&format!("{}.tar.gz", "长".repeat(80))), {
            format!("{}…长长长.tar.gz", "长".repeat(21))
        });
        assert_eq!(short("a\nb"), "a b");
    }

    #[test]
    fn many_files_need_few_lines() {
        let mut all = vec![
            transfer(1, "a", false, Done),
            transfer(2, "b", false, Running),
            transfer(3, "c", false, Waiting),
        ];
        let expected = [
            (vec![2], "正在发送 b · 43%".to_owned()),
            (vec![3], "等待发送 c".into()),
        ];
        assert_eq!(rows(&all), expected);
        all.push(transfer(4, "d", false, Waiting));
        assert_eq!(rows(&all)[1], (vec![3, 4], "另有 2 个文件在等待".into()));
    }

    fn texts(news: &[News]) -> Vec<(&str, &str, bool)> {
        let text = |n: &'_ News| -> (&'static str, &'static str, bool) {
            let leak = |s: &str| &*Box::leak(s.to_owned().into_boxed_str());
            (leak(&n.title), leak(&n.text), n.failed)
        };
        news.iter().map(text).collect()
    }

    #[test]
    fn news_comes_once_when_all_have_ended() {
        let mut a = Announcer::default();
        let mut one = transfer(1, "a.zip", true, Running);
        assert!(a.news(&[one.clone()], "desk").is_empty());
        one.state = Done;
        one.path = Some("/d/a.zip".into());
        let two = transfer(2, "b.zip", true, Running);
        assert!(a.news(&[one.clone(), two.clone()], "desk").is_empty());
        // The first is no longer listed when the second ends.
        let two = Transfer { state: Done, ..two };
        let news = a.news(std::slice::from_ref(&two), "desk");
        let expected = ("收到 2 个文件", "来自 desk，已存入「下载」文件夹", false);
        assert_eq!(texts(&news), [expected]);
        assert_eq!(news[0].path.as_deref(), Some("/d/a.zip"));
        assert!(a.news(&[two], "desk").is_empty());

        let sent = transfer(3, "c.zip", false, Done);
        assert_eq!(
            texts(&a.news(&[sent], "desk")),
            [("已发送 c.zip", "到 desk", false)]
        );
    }

    #[test]
    fn a_failure_that_turns_out_well_is_news_again() {
        let mut a = Announcer::default();
        let mut one = transfer(1, "a.zip", true, Failed);
        assert!(a.news(std::slice::from_ref(&one), "desk")[0].failed);
        one.state = Running;
        assert!(a.news(std::slice::from_ref(&one), "desk").is_empty());
        one.state = Done;
        assert!(!a.news(std::slice::from_ref(&one), "desk")[0].failed);
        // Nor is a failure mentioned that nobody was told about yet.
        let other = transfer(2, "b", true, Running);
        let mut two = transfer(3, "c", true, Failed);
        assert!(a.news(&[other.clone(), two.clone()], "desk").is_empty());
        two.state = Running;
        assert!(a.news(&[other.clone(), two.clone()], "desk").is_empty());
        two.state = Done;
        let other = Transfer {
            state: Done,
            ..other
        };
        let news = a.news(&[other, two], "desk");
        assert_eq!(news.len(), 1);
        assert_eq!(news[0].title, "收到 2 个文件");
    }

    #[test]
    fn failures_are_told_apart_and_own_decisions_are_not_news() {
        let mut a = Announcer::default();
        let because = |t: Transfer, why: &str| Transfer {
            why: Some(why.into()),
            ..t
        };
        let all = [
            transfer(1, "a", false, Done),
            because(transfer(2, "b", false, Failed), "磁盘空间不足"),
            transfer(3, "c", false, Cancelled),
        ];
        let expected = [
            ("已发送 a", "到 desk", false),
            ("b 未能发送", "磁盘空间不足", true),
        ];
        assert_eq!(texts(&a.news(&all, "desk")), expected);
        let theirs = [because(transfer(4, "d", true, Cancelled), "对方已取消")];
        let expected = [("d 未能接收", "对方已取消", true)];
        assert_eq!(texts(&a.news(&theirs, "desk")), expected);
    }
}
