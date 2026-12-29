//! The list of transfers: what waits, what moves, and how it ended.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use copyferry_core::link::{Transfer, TransferState};
use tokio::sync::{Notify, watch};

use crate::lock;

/// How long those that ended stay in the list, for whoever wants to know.
const KEEP: Duration = Duration::from_secs(60);
const MAX_ENDED: usize = 400;
const MAX_ACTIVE: usize = 1000;

#[derive(Default)]
pub struct Board {
    book: Mutex<Book>,
    /// Something began or ended.
    pub news: Notify,
    /// Something is ready to be sent.
    pub queued: Notify,
}

#[derive(Default)]
struct Book {
    last_id: u64,
    items: Vec<Item>,
}

struct Item {
    transfer: Transfer,
    /// The same on both sides, and for every attempt.
    key: u64,
    /// The file to send.
    from: PathBuf,
    attempt: u32,
    stop: watch::Sender<bool>,
    ended: Option<Instant>,
}

/// Allows one attempt to report about a transfer.
#[derive(Clone)]
pub struct Handle {
    id: u64,
    attempt: u32,
    stop: watch::Receiver<bool>,
}

impl Handle {
    /// Completes when this attempt is no longer wanted.
    pub async fn stopped(&self) {
        // Without a sender, the item is gone.
        let _ = self.stop.clone().wait_for(|stop| *stop).await;
    }
}

/// A file to send.
pub struct Job {
    pub handle: Handle,
    pub key: u64,
    pub name: String,
    pub from: PathBuf,
}

pub struct Outgoing {
    pub from: PathBuf,
    pub name: String,
    pub size: u64,
}

pub enum Arrival {
    New(Handle),
    /// It is here already, but the other side has not heard that.
    Known,
    /// Nobody here wants it any more.
    Unwanted,
}

/// How a transfer ended.
#[derive(Clone)]
pub enum End {
    /// With the name and the path of a file that was received.
    Done(Option<(String, String)>),
    /// By this side, or for the reason given.
    Cancelled(Option<String>),
    Failed(String),
}

impl Book {
    fn tidy(&mut self) {
        let ended = |i: &Item| i.ended.is_some();
        let mut surplus =
            (self.items.iter().filter(|i| ended(i)).count()).saturating_sub(MAX_ENDED);
        self.items.retain(|i| {
            let old = i.ended.is_some_and(|t| t.elapsed() >= KEEP);
            let extra = ended(i) && surplus > 0;
            surplus -= usize::from(extra);
            !old && !extra
        });
    }

    fn add(&mut self, key: u64, from: PathBuf, name: String, size: u64, incoming: bool) -> u64 {
        self.last_id += 1;
        self.items.push(Item {
            transfer: Transfer {
                id: self.last_id,
                name,
                incoming,
                size,
                done: 0,
                state: TransferState::Waiting,
                why: None,
                path: None,
            },
            key,
            from,
            attempt: 0,
            stop: watch::Sender::new(false),
            ended: None,
        });
        self.last_id
    }

    fn of(&mut self, handle: &Handle) -> Option<&mut Item> {
        let current = |i: &&mut Item| i.transfer.id == handle.id && i.attempt == handle.attempt;
        self.items.iter_mut().find(current)
    }
}

impl Item {
    /// Whatever an earlier attempt still does no longer counts.
    fn begin(&mut self) -> Handle {
        self.stop.send_replace(true);
        self.stop = watch::Sender::new(false);
        self.attempt += 1;
        self.transfer.state = TransferState::Running;
        self.transfer.done = 0;
        self.ended = None;
        self.transfer.why = None;
        Handle {
            id: self.transfer.id,
            attempt: self.attempt,
            stop: self.stop.subscribe(),
        }
    }

    fn end(&mut self, end: End) {
        // A file that is there is there, even if somebody cancelled it in the
        // last moment.
        if self.ended.is_some() && !matches!(end, End::Done(_)) {
            return;
        }
        let t = &mut self.transfer;
        t.why = None;
        match end {
            End::Done(file) => {
                t.state = TransferState::Done;
                t.done = t.size;
                if let Some((name, path)) = file {
                    t.name = name;
                    t.path = Some(path);
                }
            }
            End::Cancelled(why) => {
                t.state = TransferState::Cancelled;
                t.why = why;
            }
            End::Failed(why) => {
                t.state = TransferState::Failed;
                t.why = Some(why);
            }
        }
        self.ended = Some(Instant::now());
        self.stop.send_replace(true);
    }
}

impl Board {
    pub fn list(&self) -> Vec<Transfer> {
        let mut book = lock(&self.book);
        book.tidy();
        book.items.iter().map(|i| i.transfer.clone()).collect()
    }

    pub fn is_busy(&self) -> bool {
        let book = lock(&self.book);
        book.items.iter().any(|i| i.transfer.state.is_active())
    }

    pub fn queue(&self, files: Vec<Outgoing>) -> Result<Vec<u64>, String> {
        let mut book = lock(&self.book);
        book.tidy();
        let active = book.items.iter().filter(|i| i.ended.is_none()).count();
        if active + files.len() > MAX_ACTIVE {
            return Err("等待发送的文件太多，请稍后再试".into());
        }
        let add = |f: Outgoing| book.add(rand::random(), f.from, f.name, f.size, false);
        let ids = files.into_iter().map(add).collect();
        drop(book);
        self.queued.notify_one();
        self.news.notify_one();
        Ok(ids)
    }

    /// The next file to send.
    pub fn next(&self) -> Option<Job> {
        let mut book = lock(&self.book);
        let mut items = book.items.iter_mut();
        let item =
            items.find(|i| !i.transfer.incoming && i.transfer.state == TransferState::Waiting)?;
        let handle = item.begin();
        let job = Job {
            handle,
            key: item.key,
            name: item.transfer.name.clone(),
            from: item.from.clone(),
        };
        drop(book);
        self.news.notify_one();
        Some(job)
    }

    /// The other side offers a file.
    pub fn arrive(&self, key: u64, name: String, size: u64) -> Arrival {
        let mut book = lock(&self.book);
        book.tidy();
        let known = (book.items.iter()).position(|i| i.transfer.incoming && i.key == key);
        let at = match known {
            Some(at) => at,
            None => {
                book.add(key, PathBuf::new(), name, size, true);
                book.items.len() - 1
            }
        };
        let item = &mut book.items[at];
        match item.transfer.state {
            TransferState::Done => return Arrival::Known,
            TransferState::Cancelled => return Arrival::Unwanted,
            _ => {}
        }
        item.transfer.size = size;
        let handle = item.begin();
        drop(book);
        self.news.notify_one();
        Arrival::New(handle)
    }

    pub fn size(&self, handle: &Handle, size: u64) {
        if let Some(i) = lock(&self.book).of(handle) {
            i.transfer.size = size;
        }
    }

    pub fn progress(&self, handle: &Handle, done: u64) {
        if let Some(i) = lock(&self.book).of(handle) {
            i.transfer.done = done;
        }
    }

    /// The connection broke. The other side may try again.
    pub fn wait(&self, handle: &Handle) {
        if let Some(i) = lock(&self.book).of(handle)
            && i.ended.is_none()
        {
            i.transfer.state = TransferState::Waiting;
        }
        self.news.notify_one();
    }

    /// Fails if it still waits for the attempt after this one.
    pub fn give_up(&self, handle: &Handle, why: &str) {
        if let Some(i) = lock(&self.book).of(handle)
            && i.transfer.state == TransferState::Waiting
        {
            i.end(End::Failed(why.into()));
        }
        self.news.notify_one();
    }

    pub fn end(&self, handle: &Handle, end: End) {
        if let Some(i) = lock(&self.book).of(handle) {
            i.end(end);
        }
        self.news.notify_one();
    }

    /// None of those that wait can be sent now.
    pub fn fail_queue(&self, why: &str) {
        for i in &mut lock(&self.book).items {
            if !i.transfer.incoming && i.transfer.state == TransferState::Waiting {
                i.end(End::Failed(why.into()));
            }
        }
        self.news.notify_one();
    }

    pub fn cancel(&self, ids: &[u64]) {
        self.cancel_if(None, |t| ids.contains(&t.id));
    }

    pub fn cancel_all(&self, why: &str) {
        self.cancel_if(Some(why.into()), |_| true);
    }

    fn cancel_if(&self, why: Option<String>, which: impl Fn(&Transfer) -> bool) {
        for i in &mut lock(&self.book).items {
            if which(&i.transfer) {
                i.end(End::Cancelled(why.clone()));
            }
        }
        self.news.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outgoing(n: usize) -> Vec<Outgoing> {
        let one = |n: usize| Outgoing {
            from: PathBuf::new(),
            name: n.to_string(),
            size: 1,
        };
        (0..n).map(one).collect()
    }

    fn new(a: Arrival) -> Handle {
        match a {
            Arrival::New(handle) => handle,
            _ => panic!("not new"),
        }
    }

    #[test]
    fn an_earlier_attempt_no_longer_counts() {
        let board = Board::default();
        let first = new(board.arrive(5, "a".into(), 10));
        board.progress(&first, 9);
        let second = new(board.arrive(5, "a".into(), 10));
        assert!(*first.stop.borrow() && !*second.stop.borrow());
        board.progress(&second, 1);
        board.progress(&first, 10);
        board.end(&first, End::Failed("x".into()));
        board.wait(&first);
        let all = board.list();
        assert_eq!((all.len(), all[0].done), (1, 1));
        assert_eq!(all[0].state, TransferState::Running);
        board.wait(&second);
        board.give_up(&first, "x");
        assert_eq!(board.list()[0].state, TransferState::Waiting);
        board.give_up(&second, "x");
        assert_eq!(board.list()[0].state, TransferState::Failed);
        // It may come back even then.
        new(board.arrive(5, "a".into(), 10));
        assert_eq!(board.list()[0].why, None);
    }

    #[test]
    fn a_decision_stays_but_a_file_that_is_there_is_there() {
        let board = Board::default();
        let handle = new(board.arrive(5, "a".into(), 10));
        board.cancel(&[1]);
        board.end(&handle, End::Failed("x".into()));
        assert_eq!(board.list()[0].state, TransferState::Cancelled);
        assert!(matches!(board.arrive(5, "a".into(), 10), Arrival::Unwanted));
        board.end(&handle, End::Done(Some(("a (1)".into(), "/a (1)".into()))));
        assert_eq!(board.list()[0].name, "a (1)");
        assert!(matches!(board.arrive(5, "a".into(), 10), Arrival::Known));
    }

    #[test]
    fn the_list_stays_short() {
        let board = Board::default();
        for n in 0..MAX_ENDED as u64 + 50 {
            let handle = new(board.arrive(n, "a".into(), 1));
            board.end(&handle, End::Done(None));
        }
        assert_eq!(board.list().len(), MAX_ENDED);
        assert_eq!(board.list()[0].id, 51, "the oldest go first");
        assert!(board.queue(outgoing(MAX_ACTIVE)).is_ok());
        assert!(board.queue(outgoing(1)).is_err());
        board.cancel_all("x");
        assert!(!board.is_busy() && board.next().is_none());
        assert_eq!(board.list().len(), MAX_ENDED);
    }
}
