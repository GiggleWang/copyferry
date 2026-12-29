//! Clipboard content on its way: one stream for each copy.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use copyferry_core::content::{self, Content, Format, Kind};
use copyferry_core::link::Inlet;
use iroh::endpoint::{Connection, RecvStream, VarInt};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, BufReader};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use crate::lock;
use crate::wire::{self, Message};

/// A transfer without progress for this long is given up.
const STALLED: Duration = Duration::from_secs(20);

#[derive(Serialize, Deserialize)]
struct Header {
    /// Counts the copies on the side that sends.
    seq: u64,
    /// The latest copy from this side that the sender had dealt with before.
    after: u64,
    kind: Kind,
    size: u64,
}

/// Where outgoing and incoming copies meet, to keep them in order.
///
/// When both sides copy at the same time, each keeps its own: whoever receives
/// a copy that was made without knowledge of the own latest one drops it.
#[derive(Default)]
pub struct Desk {
    book: Mutex<Book>,
    pub fresh: Notify,
}

#[derive(Default)]
struct Book {
    waiting: Option<Copy>,
    /// Counts the copies made here.
    seq: u64,
    /// The latest of them that the other side got or will get.
    sent: u64,
    /// The latest copy of the other side that has been dealt with.
    handled: u64,
    /// The start of the program there that `handled` belongs to.
    run: u64,
}

/// Something that was copied here.
#[derive(Clone)]
pub struct Copy {
    pub seq: u64,
    after: u64,
    pub content: Arc<Content>,
}

impl Desk {
    /// Replaces what has not been taken yet. Only the latest copy matters.
    pub fn put(&self, content: &Content) {
        let mut book = lock(&self.book);
        book.seq += 1;
        book.sent = book.seq;
        book.waiting = Some(Copy {
            seq: book.seq,
            after: book.handled,
            content: Arc::new(content.clone()),
        });
        drop(book);
        self.fresh.notify_one();
    }

    pub fn take(&self) -> Option<Copy> {
        lock(&self.book).waiting.take()
    }

    /// This copy will not reach the other side.
    pub fn forget(&self, seq: u64) {
        let mut book = lock(&self.book);
        if book.sent == seq {
            book.sent = 0;
        }
    }

    /// The other program started anew and counts from the beginning.
    pub fn meet(&self, run: u64) {
        let mut book = lock(&self.book);
        if book.run != run {
            book.run = run;
            book.handled = 0;
            // It knows nothing of our copies either.
            book.sent = 0;
        }
    }

    /// Whether the sender knew our latest copy.
    fn follows(&self, header: &Header) -> bool {
        header.after >= lock(&self.book).sent
    }

    /// False if this copy or a later one has been here before.
    fn handle(&self, seq: u64) -> bool {
        let mut book = lock(&self.book);
        let new = seq > book.handled;
        book.handled = book.handled.max(seq);
        new
    }
}

/// Sends one copy, until `cancel` is dropped or used.
pub async fn send(conn: Connection, copy: Copy, cancel: oneshot::Receiver<()>) {
    let Ok(mut tx) = conn.open_uni().await else {
        return;
    };
    // Questions whether the other side is alive go first.
    let _ = tx.set_priority(-1);
    let body = copy.content.bytes();
    let header = Header {
        seq: copy.seq,
        after: copy.after,
        kind: copy.content.kind(),
        size: body.len() as u64,
    };
    let work = async {
        wire::write(&mut tx, &header).await?;
        tx.write_all(body).await.ok()
    };
    tokio::select! {
        done = work => if done.is_some() {
            let _ = tx.finish();
        },
        _ = cancel => {
            let _ = tx.reset(VarInt::from_u32(0));
        }
    }
}

/// Receives copies for as long as the connection lasts.
pub async fn receive(
    conn: Connection,
    from: String,
    desk: Arc<Desk>,
    inlet: Inlet,
    accepts: Arc<Mutex<(bool, bool)>>,
    replies: mpsc::Sender<Message>,
) {
    while let Ok(rx) = conn.accept_uni().await {
        let mut rx = BufReader::new(rx);
        let header = timeout(STALLED, wire::read::<Header>(&mut rx)).await;
        let Ok(Some(header)) = header else {
            let _ = rx.get_mut().stop(VarInt::from_u32(0));
            continue;
        };
        let seq = header.seq;
        let (text, images) = *lock(&accepts);
        let wanted = match header.kind {
            Kind::Text => text,
            Kind::Image => images,
        };
        let settled = if wanted && desk.follows(&header) {
            take(header, &mut rx, &from, &desk, &inlet).await
        } else {
            desk.handle(seq);
            true
        };
        let _ = rx.get_mut().stop(VarInt::from_u32(0));
        if settled && replies.send(Message::Got { seq }).await.is_err() {
            return;
        }
    }
}

/// False if the content broke off. It will come again on another line, or
/// something newer will.
async fn take(
    header: Header,
    rx: &mut BufReader<RecvStream>,
    from: &str,
    desk: &Arc<Desk>,
    inlet: &Inlet,
) -> bool {
    // Before the content, to notice what is copied here in the meantime.
    let ticket = {
        let inlet = inlet.clone();
        spawn_blocking(move || inlet.begin()).await.ok().flatten()
    };
    let Some(ticket) = ticket else {
        desk.handle(header.seq);
        return true;
    };
    let limit = content::limit(match header.kind {
        Kind::Text => Format::Text,
        Kind::Image => Format::Png,
    });
    let size = usize::try_from(header.size).unwrap_or(usize::MAX);
    if size > limit {
        desk.handle(header.seq);
        return true;
    }
    let bytes = match body(rx, size).await {
        Body::Whole(bytes) => bytes,
        Body::Broken => return false,
        Body::Wrong => {
            desk.handle(header.seq);
            return true;
        }
    };
    // Checking a large picture takes a while.
    let (desk, inlet, from) = (desk.clone(), inlet.clone(), from.to_owned());
    let work = move || {
        let content = match header.kind {
            Kind::Text => content::text(bytes),
            Kind::Image => content::image(&bytes),
        };
        // Before it is delivered: a copy made here from now on comes later.
        if desk.handle(header.seq)
            && let Ok(content) = content
        {
            inlet.deliver(ticket, &content, &from);
        }
    };
    let _ = spawn_blocking(work).await;
    true
}

enum Body {
    Whole(Vec<u8>),
    Broken,
    /// Longer or shorter than announced.
    Wrong,
}

async fn body(rx: &mut BufReader<RecvStream>, size: usize) -> Body {
    // Grows with what arrives, not with what is announced.
    let mut bytes = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        match timeout(STALLED, rx.read(&mut chunk)).await {
            Ok(Ok(0)) if bytes.len() == size => return Body::Whole(bytes),
            Ok(Ok(0)) => return Body::Wrong,
            Ok(Ok(n)) if bytes.len() + n <= size => bytes.extend_from_slice(&chunk[..n]),
            Ok(Ok(_)) => return Body::Wrong,
            Ok(Err(_)) | Err(_) => return Body::Broken,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(seq: u64, after: u64) -> Header {
        Header {
            seq,
            after,
            kind: Kind::Text,
            size: 1,
        }
    }

    fn copy(desk: &Desk) -> Copy {
        desk.put(&content::text("x".into()).unwrap());
        desk.take().unwrap()
    }

    #[test]
    fn copies_at_the_same_time_stay_apart() {
        let (a, b) = (Desk::default(), Desk::default());
        let (x, y) = (copy(&a), copy(&b));
        assert!(!b.follows(&header(x.seq, x.after)));
        assert!(!a.follows(&header(y.seq, y.after)));
        // Also after each side heard that its copy was dealt with.
        b.handle(x.seq);
        a.handle(y.seq);
        assert!(!a.follows(&header(y.seq, y.after)));
        // The next one is known to be later.
        let z = copy(&b);
        assert!(a.follows(&header(z.seq, z.after)));
    }

    #[test]
    fn what_never_left_does_not_count() {
        let (a, b) = (Desk::default(), Desk::default());
        let x = copy(&a);
        a.forget(x.seq);
        let y = copy(&b);
        assert!(a.follows(&header(y.seq, y.after)));
    }

    #[test]
    fn each_copy_counts_once_until_the_other_side_restarts() {
        let desk = Desk::default();
        desk.meet(1);
        assert!(desk.handle(2));
        assert!(!desk.handle(2) && !desk.handle(1));
        desk.meet(1);
        assert!(!desk.handle(2));
        desk.meet(2);
        assert!(desk.handle(1));
    }

    #[test]
    fn a_restart_there_does_not_make_it_look_ignorant() {
        let desk = Desk::default();
        desk.meet(1);
        copy(&desk);
        assert!(!desk.follows(&header(1, 0)));
        desk.meet(2);
        assert!(desk.follows(&header(1, 0)));
    }

    #[test]
    fn only_the_latest_copy_waits() {
        let desk = Desk::default();
        desk.put(&content::text("a".into()).unwrap());
        desk.put(&content::text("b".into()).unwrap());
        assert_eq!(desk.take().unwrap().content.bytes(), b"b");
        assert!(desk.take().is_none());
    }
}
