//! Files on their way, on a connection of their own, so that clipboard content
//! never waits for them. One stream for each file, one file at a time.
//!
//! The sender offers a file. Once the other side has room for it, the content
//! follows, and its SHA-256. The other side confirms when the file has its
//! name. A stream that breaks together with its connection is tried again from
//! the beginning, and both sides know it by its key.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use copyferry_core::link::Inlet;
use iroh::EndpointAddr;
use iroh::endpoint::{Connection, Endpoint, ReadError, SendStream, VarInt};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::spawn_blocking;
use tokio::time::{sleep, timeout};

use crate::board::{Arrival, Board, End, Handle, Job};
use crate::ground::Ground;
use crate::lock;
use crate::names;
use crate::session::{Meeting, end, outlived};
use crate::store::{self, CHUNK, DIGEST, Piece, Store};
use crate::wire::{self, Lines, close};

pub const ALPN: &[u8] = b"copyferry-files/1";

/// Why a stream was ended early.
const CANCELLED: u32 = 1;
const BROKEN: u32 = 2;

const TRIES: u32 = 3;
/// For a line to come back.
const WAIT_FOR_ROAD: Duration = Duration::from_secs(10);
const DIAL: Duration = Duration::from_secs(10);
/// Without any progress. Whether the other computer is there at all is found
/// out sooner by the session on the same line.
const STALLED: Duration = Duration::from_secs(60);
/// A person may have to allow access to a folder first.
const ANSWER: Duration = Duration::from_secs(180);
/// For the sender to come back after a break.
const RETURN: Duration = Duration::from_secs(30);
/// From the same computer. More would be a mistake.
const MAX_CONNECTIONS: usize = 4;
/// How long a connection stays open without work.
const LINGER: Duration = Duration::from_secs(5);
const TELL: Duration = Duration::from_secs(1);

const LOST: &str = "与对方的连接断开了";
const THEY_CANCELLED: &str = "对方已取消";

#[derive(Serialize, Deserialize)]
struct Offer {
    key: u64,
    name: String,
    size: u64,
}

/// To an offer, and again when the file is there.
#[derive(Serialize, Deserialize)]
struct Answer {
    /// Why not.
    why: Option<String>,
    /// Nothing more is needed.
    #[serde(default)]
    saved: bool,
}

/// The way to the other computer that is in use now.
#[derive(Clone)]
pub struct Road {
    pub ground: Ground,
    pub endpoint: Endpoint,
    pub to: EndpointAddr,
}

#[derive(Default)]
pub struct Roads {
    pub best: Option<Road>,
    /// All that work, or all there are if none does.
    pub open: Vec<(Ground, Meeting)>,
}

impl Roads {
    pub fn differs(&self, other: &Self) -> bool {
        let key = |r: &Self| r.best.as_ref().map(|b| (b.ground.clone(), b.to.clone()));
        self.open != other.open || key(self) != key(other)
    }
}

pub struct Files {
    pub board: Board,
    pub roads: watch::Sender<Roads>,
    store: Arc<Store>,
    /// Those that others opened, oldest first.
    guests: Mutex<Vec<(Ground, Connection)>>,
    /// The one that we opened.
    own: Mutex<Option<(Ground, Connection)>>,
}

fn code(n: u32) -> VarInt {
    VarInt::from_u32(n)
}

/// What the other side says is shown as it is, but not all of it.
fn tidy(why: String) -> String {
    let printable = |c: &char| !c.is_control();
    why.chars().filter(printable).take(100).collect()
}

/// How an attempt went.
enum Step {
    End(End),
    /// The connection broke. Another one may help.
    Lost,
}

/// There is no line to the other computer.
struct NoRoad;

fn failed(why: impl Into<String>) -> Step {
    Step::End(End::Failed(why.into()))
}

impl Files {
    pub fn new(downloads: Option<PathBuf>, notes: PathBuf) -> Self {
        Self {
            board: Board::default(),
            roads: watch::Sender::default(),
            store: Arc::new(Store { downloads, notes }),
            guests: Mutex::default(),
            own: Mutex::default(),
        }
    }

    pub fn sweep(&self) {
        self.store.sweep();
    }

    /// Ends everything, because the other computer is no longer ours.
    pub fn part(&self) {
        self.board.cancel_all("配对已取消");
        let guests = std::mem::take(&mut *lock(&self.guests));
        let own = lock(&self.own).take();
        for (_, conn) in guests.iter().chain(&own) {
            end(conn, close::UNPAIRED, b"");
        }
    }

    /// How much has arrived from the other side over this ground. If it grows,
    /// somebody is there, even if answers wait behind the content of a file.
    pub fn heard(&self, ground: &Ground) -> u64 {
        let guests = lock(&self.guests);
        let own = lock(&self.own);
        let all = guests.iter().chain(own.iter());
        let here = all.filter(|(g, _)| g == ground);
        here.map(|(_, conn)| conn.stats().udp_rx.datagrams).sum()
    }

    /// Tells everyone who watches: soon when something begins or ends, and now
    /// and then how far it is.
    pub async fn tell(self: Arc<Self>, inlet: Inlet) {
        loop {
            if self.board.is_busy() {
                let _ = timeout(TELL, self.board.news.notified()).await;
            } else {
                self.board.news.notified().await;
            }
            inlet.changed();
            // Many small files are not worth a message each.
            sleep(TELL / 10).await;
        }
    }

    // Sending

    /// Sends what is in the queue, for as long as the program runs.
    pub async fn send(self: Arc<Self>) {
        loop {
            let Some(job) = self.board.next() else {
                // The end of the last stream may still be on its way, and there
                // may be more to send.
                let more = timeout(LINGER, self.board.queued.notified()).await;
                if more.is_err() {
                    if let Some((_, conn)) = lock(&self.own).take() {
                        end(&conn, close::LEAVING, b"");
                    }
                    self.board.queued.notified().await;
                }
                continue;
            };
            let result = self.carry(&job).await;
            self.board.end(&job.handle, result);
        }
    }

    async fn carry(&self, job: &Job) -> End {
        for n in 1..=TRIES {
            let conn = tokio::select! {
                conn = self.connect() => conn,
                () = job.handle.stopped() => return End::Cancelled(None),
            };
            let step = match conn {
                Err(NoRoad) => {
                    self.board.fail_queue(LOST);
                    break;
                }
                Ok(Some((ground, conn))) => {
                    let gone = async {
                        let meeting = |roads: &Roads| {
                            let here = roads.open.iter().find(|(g, _)| *g == ground);
                            here.map(|(_, meeting)| *meeting)
                        };
                        outlived(&conn, self.roads.subscribe(), meeting).await;
                        // The stream learns it from the connection.
                        end(&conn, close::SILENT, b"");
                        std::future::pending::<()>().await;
                    };
                    tokio::select! {
                        step = self.offer(&conn, job) => step,
                        () = gone => Step::Lost,
                    }
                }
                Ok(None) => Step::Lost,
            };
            match step {
                Step::End(end) => return end,
                Step::Lost if n < TRIES => {
                    self.board.progress(&job.handle, 0);
                    sleep(Duration::from_millis(200)).await;
                }
                Step::Lost => {}
            }
        }
        End::Failed(LOST.into())
    }

    /// The connection for the line in use. The one from before, if it is on it.
    async fn connect(&self) -> Result<Option<(Ground, Connection)>, NoRoad> {
        let mut roads = self.roads.subscribe();
        let found = timeout(WAIT_FOR_ROAD, roads.wait_for(|r| r.best.is_some())).await;
        let road = found.map_or(None, |r| r.ok()?.best.clone());
        let road = road.ok_or(NoRoad)?;
        let before = lock(&self.own).take();
        if let Some((ground, conn)) = before {
            if ground == road.ground && conn.close_reason().is_none() {
                *lock(&self.own) = Some((ground.clone(), conn.clone()));
                return Ok(Some((ground, conn)));
            }
            end(&conn, close::REPLACED, b"");
        }
        let conn = timeout(DIAL, road.endpoint.connect(road.to, ALPN)).await;
        let Ok(Ok(conn)) = conn else {
            return Ok(None);
        };
        *lock(&self.own) = Some((road.ground.clone(), conn.clone()));
        Ok(Some((road.ground, conn)))
    }

    async fn offer(&self, conn: &Connection, job: &Job) -> Step {
        let Ok(Ok((mut tx, rx))) = timeout(STALLED, conn.open_bi()).await else {
            return Step::Lost;
        };
        let mut rx = Lines::new(rx);
        let step = tokio::select! {
            step = self.talk(&mut tx, &mut rx, job) => step,
            () = job.handle.stopped() => Step::End(End::Cancelled(None)),
        };
        let reason = match &step {
            Step::End(End::Done(_)) => return step,
            Step::End(End::Cancelled(_)) => CANCELLED,
            _ => BROKEN,
        };
        let _ = tx.reset(code(reason));
        let _ = rx.get_mut().stop(code(reason));
        step
    }

    async fn talk(&self, tx: &mut SendStream, rx: &mut Lines, job: &Job) -> Step {
        let (to, mut pieces) = mpsc::channel(4);
        let from = job.from.clone();
        spawn_blocking(move || store::read(&from, &to));
        let mut done = 0;
        while let Some(piece) = pieces.recv().await {
            let sent = match piece {
                Piece::Size(size) => {
                    self.board.size(&job.handle, size);
                    let offer = Offer {
                        key: job.key,
                        name: job.name.clone(),
                        size,
                    };
                    // If this fails, there is an answer that says why.
                    let _ = wire::write(tx, &offer).await;
                    match hear(rx, ANSWER).await {
                        Ok(answer) if answer.saved => return Step::End(End::Done(None)),
                        Ok(_) => continue,
                        Err(step) => return step,
                    }
                }
                Piece::Content(chunk) => {
                    done += chunk.len() as u64;
                    let sent = timeout(STALLED, tx.write_chunk(chunk)).await;
                    self.board.progress(&job.handle, done);
                    sent
                }
                Piece::Digest(digest) => {
                    let sent = timeout(STALLED, tx.write_all(&digest)).await;
                    let _ = tx.finish();
                    sent
                }
                Piece::Trouble(why) => return failed(why),
            };
            match sent {
                Ok(Ok(())) => {}
                Ok(Err(_)) => break,
                Err(_) => return Step::Lost,
            }
        }
        match hear(rx, ANSWER).await {
            Ok(answer) if answer.saved => Step::End(End::Done(None)),
            Ok(_) => Step::Lost,
            Err(step) => step,
        }
    }

    // Receiving

    /// Takes files from the paired computer for as long as it stays.
    pub async fn receive(self: Arc<Self>, ground: Ground, conn: Connection) {
        {
            let mut guests = lock(&self.guests);
            guests.retain(|(_, c)| c.close_reason().is_none());
            if guests.len() >= MAX_CONNECTIONS {
                end(&guests.remove(0).1, close::REPLACED, b"");
            }
            guests.push((ground, conn.clone()));
        }
        while let Ok((mut tx, rx)) = conn.accept_bi().await {
            let mut rx = Lines::new(rx);
            let Ok(Some(offer)) = timeout(STALLED, wire::read::<Offer>(&mut rx)).await else {
                let _ = tx.reset(code(BROKEN));
                let _ = rx.get_mut().stop(code(BROKEN));
                continue;
            };
            let why = self.take(offer, &mut tx, &mut rx).await;
            match why {
                None => {
                    let _ = tx.finish();
                }
                Some(why) => {
                    let _ = tx.reset(code(why));
                }
            }
            let _ = rx.get_mut().stop(code(why.unwrap_or(BROKEN)));
        }
    }

    /// Deals with one file. Returns why to give up the stream, if so.
    async fn take(
        self: &Arc<Self>,
        offer: Offer,
        tx: &mut SendStream,
        rx: &mut Lines,
    ) -> Option<u32> {
        let size = offer.size;
        let refusal = |why: String| Answer {
            why: Some(why),
            saved: false,
        };
        let Some(name) = names::tidy(&offer.name) else {
            let _ = wire::write(tx, &refusal("文件名无效".into())).await;
            return None;
        };
        if size > store::MAX_FILE {
            let _ = wire::write(tx, &refusal(store::TOO_LARGE.into())).await;
            return None;
        }
        let saved = Answer {
            why: None,
            saved: true,
        };
        let handle = match self.board.arrive(offer.key, name.clone(), size) {
            Arrival::New(handle) => handle,
            Arrival::Known => {
                let _ = wire::write(tx, &saved).await;
                return None;
            }
            Arrival::Unwanted => return Some(CANCELLED),
        };
        let step = tokio::select! {
            step = self.fill(name, size, &handle, tx, rx) => step,
            () = handle.stopped() => Step::End(End::Cancelled(None)),
        };
        match step {
            Step::Lost => {
                self.board.wait(&handle);
                let files = self.clone();
                tokio::spawn(async move {
                    sleep(RETURN).await;
                    files.board.give_up(&handle, LOST);
                });
                None
            }
            Step::End(how) => {
                self.board.end(&handle, how.clone());
                match how {
                    End::Done(_) => {
                        let _ = wire::write(tx, &saved).await;
                        None
                    }
                    End::Failed(why) => {
                        let _ = wire::write(tx, &refusal(why)).await;
                        None
                    }
                    End::Cancelled(_) => Some(CANCELLED),
                }
            }
        }
    }

    async fn fill(
        &self,
        name: String,
        size: u64,
        handle: &Handle,
        tx: &mut SendStream,
        rx: &mut Lines,
    ) -> Step {
        let store = self.store.clone();
        let part = match spawn_blocking(move || store.begin(size)).await {
            Ok(Ok(part)) => part,
            Ok(Err(why)) => return failed(why),
            Err(_) => return failed("copyferry 内部出错"),
        };
        let welcome = Answer {
            why: None,
            saved: false,
        };
        if wire::write(tx, &welcome).await.is_none() {
            return Step::Lost;
        }
        let (to, mut pieces) = mpsc::channel(4);
        let (result, written) = oneshot::channel();
        spawn_blocking(move || result.send(part.fill(&name, &mut pieces)));
        let mut done = 0;
        while done < size {
            let left = usize::try_from(size - done).unwrap_or(CHUNK);
            let mut chunk = vec![0; CHUNK.min(left)];
            match timeout(STALLED, rx.read_exact(&mut chunk)).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => return why(&e),
                Err(_) => return Step::Lost,
            }
            done += chunk.len() as u64;
            if to.send(Piece::Content(chunk.into())).await.is_err() {
                break;
            }
            self.board.progress(handle, done);
        }
        if done == size {
            let mut digest = [0; DIGEST];
            match timeout(STALLED, rx.read_exact(&mut digest)).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => return why(&e),
                Err(_) => return Step::Lost,
            }
            let _ = to.send(Piece::Digest(digest)).await;
        }
        drop(to);
        match written.await {
            Ok(Ok(file)) => Step::End(End::Done(Some(file))),
            Ok(Err(why)) => failed(why),
            Err(_) => failed("copyferry 内部出错"),
        }
    }
}

/// Why a stream from the other side ended early.
fn why(e: &io::Error) -> Step {
    if e.kind() == io::ErrorKind::UnexpectedEof {
        return failed("对方发送的内容不完整");
    }
    match e.get_ref().and_then(|e| e.downcast_ref()) {
        Some(ReadError::Reset(c)) if *c == code(CANCELLED) => {
            Step::End(End::Cancelled(Some(THEY_CANCELLED.into())))
        }
        Some(ReadError::Reset(_)) => failed("对方无法继续"),
        _ => Step::Lost,
    }
}

/// What the other side says about the file, if it goes on.
async fn hear(rx: &mut Lines, time: Duration) -> Result<Answer, Step> {
    match timeout(time, wire::hear::<Answer>(rx)).await {
        Ok(Ok(Some(Answer { why: Some(why), .. }))) => Err(failed(tidy(why))),
        Ok(Ok(Some(answer))) => Ok(answer),
        Ok(Ok(None)) => Err(Step::Lost),
        Ok(Err(e)) => Err(why(&e)),
        Err(_) => Err(failed("对方没有回应")),
    }
}
