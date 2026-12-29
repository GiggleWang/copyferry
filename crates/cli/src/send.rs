//! `copyferry send`: hands files to the service and shows how far they are.

use std::collections::BTreeMap;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use copyferry_core::link::{LinkRequest, Transfer, TransferState};
use copyferry_core::protocol::{Reply, Request};
use copyferry_core::{Error, Result};
use copyferry_view::transfer;
use signal_hook::consts::{SIGINT, SIGTERM};

use crate::render::printable;
use crate::{ask, link, print, unexpected};

const LOOK: Duration = Duration::from_millis(200);

pub fn send(files: &[PathBuf]) -> Result<()> {
    let path = |file: &PathBuf| {
        let path = std::path::absolute(file)?;
        path.into_os_string()
            .into_string()
            .map_err(|_| Error::Remote(format!("{}：文件名不是 UTF-8", file.display())))
    };
    let paths = files.iter().map(path).collect::<Result<_>>()?;
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM] {
        signal_hook::flag::register(signal, stop.clone())?;
    }
    let Reply::Sending(ids) = ask(&Request::Link(LinkRequest::Send { paths }))? else {
        return unexpected();
    };
    let total = ids.len();
    let mut left = ids;
    let mut failed = 0;
    let mut speed = Speed::default();
    let mut line = Progress::new();
    while !left.is_empty() {
        if stop.load(Ordering::Relaxed) {
            line.clear();
            ask(&Request::Link(LinkRequest::Cancel { ids: left }))?;
            return Err(Error::Remote("已取消".into()));
        }
        let transfers = link()?.transfers;
        let known: BTreeMap<u64, Transfer> = transfers.into_iter().map(|t| (t.id, t)).collect();
        let mut waiting = vec![];
        for id in left {
            let Some(t) = known.get(&id).filter(|t| !t.incoming) else {
                line.clear();
                return Err(Error::Remote("copyferry 重新启动了，没有发送完".into()));
            };
            let name = printable(&t.name);
            match t.state {
                TransferState::Waiting | TransferState::Running => waiting.push(id),
                TransferState::Done => {
                    line.clear();
                    print(&format!("已发送 {name}\n"))?;
                }
                TransferState::Cancelled | TransferState::Failed => {
                    line.clear();
                    failed += 1;
                    let why = t.why.as_deref().unwrap_or("已取消");
                    eprintln!("{name} 未能发送：{}", printable(why));
                }
            }
        }
        left = waiting;
        if let Some(t) = left.first().and_then(|id| known.get(id)) {
            let mut text = printable(&transfer::progress(t));
            if let Some(speed) = speed.of(t) {
                text += &format!(" · {}/s", copyferry_view::wording::size(speed));
            }
            if total > 1 {
                text += &format!(" · 第 {} 个，共 {total} 个", total - left.len() + 1);
            }
            line.show(&text);
            std::thread::sleep(LOOK);
        }
    }
    match failed {
        0 => Ok(()),
        _ if total == 1 => Err(Error::Remote("没有发送".into())),
        n => Err(Error::Remote(format!("{n} 个文件没有发送"))),
    }
}

/// The average since a transfer was first seen to move.
#[derive(Default)]
struct Speed {
    since: Option<(u64, Instant, u64)>,
}

impl Speed {
    fn of(&mut self, t: &Transfer) -> Option<u64> {
        if t.done == 0 {
            self.since = None;
            return None;
        }
        let same = |s: &(u64, Instant, u64)| s.0 == t.id && s.2 <= t.done;
        // Another file, or the same from the beginning after a break.
        if !self.since.as_ref().is_some_and(same) {
            self.since = Some((t.id, Instant::now(), t.done));
        }
        let (_, since, from) = self.since?;
        let time = since.elapsed().as_secs_f64();
        (time > 0.1).then(|| ((t.done - from) as f64 / time) as u64)
    }
}

/// One line on a terminal that changes. Elsewhere nothing.
struct Progress {
    terminal: bool,
    shown: bool,
}

impl Progress {
    fn new() -> Self {
        Self {
            terminal: io::stderr().is_terminal(),
            shown: false,
        }
    }

    fn show(&mut self, text: &str) {
        if self.terminal {
            // Without wrapping, which would leave parts of it behind.
            eprint!("\r\x1b[K\x1b[?7l{text}\x1b[?7h");
            let _ = io::stderr().flush();
            self.shown = true;
        }
    }

    fn clear(&mut self) {
        if std::mem::take(&mut self.shown) {
            eprint!("\r\x1b[K");
        }
    }
}
