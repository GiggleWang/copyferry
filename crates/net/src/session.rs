//! From a connection to a session: who is there, and do we talk to them.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use iroh::endpoint::{Connection, ConnectionError, Endpoint, Incoming, SendStream, VarInt};
use iroh::{EndpointAddr, EndpointId};
use tokio::sync::watch;
use tokio::time::{timeout, timeout_at};

use crate::code::Secret;
use crate::steady::Switch;
use crate::wire::{self, About, Hello, Lines, close};
use crate::{ground, lock, stream};

/// For everything between the first packet and the end of the introductions.
const INTRODUCTION: Duration = Duration::from_secs(5);
/// Computers that are switched off do not answer at all.
const DIAL: Duration = Duration::from_secs(10);
pub const OFFER: Duration = Duration::from_secs(10 * 60);

/// Two computers that have introduced themselves.
pub struct Session {
    pub conn: Connection,
    pub about: About,
    pub tx: SendStream,
    pub rx: Lines,
    /// The other side is new and had the right code.
    pub joins: bool,
}

/// Decides who may come in. Shared by all endpoints.
pub struct Gate {
    pub peer: Option<EndpointId>,
    pub offer: Option<Offer>,
    /// What we tell about ourselves.
    pub about: About,
}

/// A pairing code that someone may use.
pub struct Offer {
    secret: Secret,
    until: Instant,
    /// The first with the right secret. It may come again, on another line or
    /// because something went wrong. Nobody else may.
    taken_by: Option<EndpointId>,
}

impl Offer {
    pub fn new(secret: Secret, now: Instant) -> Self {
        Self {
            secret,
            until: now + OFFER,
            taken_by: None,
        }
    }

    #[cfg(test)]
    pub fn age(&mut self) {
        self.until = Instant::now();
    }

    fn accepts(&self, id: EndpointId, secret: &Secret, now: Instant) -> bool {
        now < self.until && equal(&self.secret, secret) && self.taken_by.is_none_or(|t| t == id)
    }
}

/// Takes the same time wherever the first difference is.
fn equal(a: &Secret, b: &Secret) -> bool {
    let difference = a.iter().zip(b).fold(0, |d, (a, b)| d | (a ^ b));
    std::hint::black_box(difference) == 0
}

enum Entry {
    Known,
    Joins,
    No,
}

impl Gate {
    /// Whether to listen to it at all.
    fn hears(&self, id: EndpointId, now: Instant) -> bool {
        self.peer == Some(id) || self.offer.as_ref().is_some_and(|o| now < o.until)
    }

    fn admit(&mut self, id: EndpointId, secret: Option<&Secret>, now: Instant) -> Entry {
        if let (Some(offer), Some(secret)) = (&mut self.offer, secret)
            && offer.accepts(id, secret, now)
        {
            offer.taken_by = Some(id);
            return Entry::Joins;
        }
        if self.peer == Some(id) {
            Entry::Known
        } else {
            Entry::No
        }
    }
}

/// Why there is no session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Nobody there, or gone in the middle of it.
    Lost,
    Refused,
    /// The other side is of this version.
    Version(u32),
}

pub fn end(conn: &Connection, code: u32, reason: &[u8]) {
    conn.close(VarInt::from_u32(code), reason);
}

/// The code that the other side gave when it closed the connection.
pub fn code_of(e: &ConnectionError) -> Option<u32> {
    match e {
        ConnectionError::ApplicationClosed(c) => c.error_code.into_inner().try_into().ok(),
        _ => None,
    }
}

pub async fn dial(
    endpoint: Endpoint,
    to: EndpointAddr,
    secret: Option<Secret>,
    about: About,
) -> Result<Session, Failure> {
    let conn = timeout(DIAL, endpoint.connect(to, wire::ALPN)).await;
    let conn = conn
        .map_err(|_| Failure::Lost)?
        .map_err(|_| Failure::Lost)?;
    let introduction = async {
        let (mut tx, rx) = conn.open_bi().await.ok()?;
        let mut rx = Lines::new(rx);
        let version = wire::VERSION;
        wire::write(&mut tx, &Hello { version, secret }).await?;
        let theirs: Hello = wire::read(&mut rx).await?;
        if theirs.version != wire::VERSION {
            return None;
        }
        // Only now, because it is meant for a computer that knows us.
        wire::write(&mut tx, &about).await?;
        let about: About = wire::read(&mut rx).await?;
        Some((tx, rx, about.tidy()))
    };
    match timeout(INTRODUCTION, introduction).await {
        Ok(Some((tx, rx, about))) => Ok(Session {
            conn,
            about,
            tx,
            rx,
            joins: false,
        }),
        _ => Err(why(&conn).await),
    }
}

/// The reason follows a moment after the failure.
async fn why(conn: &Connection) -> Failure {
    let Ok(e) = timeout(Duration::from_millis(500), conn.closed()).await else {
        end(conn, close::LEAVING, b"");
        return Failure::Lost;
    };
    match (code_of(&e), e) {
        (Some(close::REFUSED), _) => Failure::Refused,
        (Some(close::VERSION), ConnectionError::ApplicationClosed(c)) => {
            let version = std::str::from_utf8(&c.reason).ok();
            Failure::Version(version.and_then(|v| v.parse().ok()).unwrap_or(0))
        }
        _ => Failure::Lost,
    }
}

/// Completes a connection from outside. What it is for shows only then.
pub async fn accept(at: &Endpoint, incoming: Incoming) -> Option<Connection> {
    let steady = Switch::default();
    let config = at
        .create_server_config_builder(ground::alpns())
        .set_transport_config(steady.prepare(ground::transport()));
    let accepting = incoming.accept_with(Arc::new(config.build())).ok()?;
    let conn = timeout(INTRODUCTION, accepting).await.ok()?.ok()?;
    if conn.alpn() == stream::ALPN {
        steady.turn_on(&conn);
    }
    Some(conn)
}

/// Answers a connection from outside. `None` if it was a stranger, who gets no
/// answer but the end of the connection.
pub async fn receive(
    conn: Connection,
    gate: Arc<Mutex<Gate>>,
) -> Option<(EndpointId, Result<Session, Failure>)> {
    let id = conn.remote_id();
    let refuse = || end(&conn, close::REFUSED, b"");
    if !lock(&gate).hears(id, Instant::now()) {
        refuse();
        return None;
    }
    let hello = async {
        let (tx, rx) = conn.accept_bi().await.ok()?;
        let mut rx = Lines::new(rx);
        let hello: Hello = wire::read(&mut rx).await?;
        Some((tx, rx, hello))
    };
    let Ok(Some((mut tx, mut rx, hello))) = timeout(INTRODUCTION, hello).await else {
        // Not a refusal: a paired computer may just be slow.
        end(&conn, close::LEAVING, b"");
        return None;
    };
    let entry = lock(&gate).admit(id, hello.secret.as_ref(), Instant::now());
    let joins = match entry {
        Entry::Known => false,
        Entry::Joins => true,
        Entry::No => {
            refuse();
            return None;
        }
    };
    if hello.version != wire::VERSION {
        end(&conn, close::VERSION, wire::VERSION.to_string().as_bytes());
        return Some((id, Err(Failure::Version(hello.version))));
    }
    let introduction = async {
        let version = wire::VERSION;
        let hello = Hello {
            version,
            secret: None,
        };
        let about = lock(&gate).about.clone();
        wire::write(&mut tx, &hello).await?;
        wire::write(&mut tx, &about).await?;
        let about: About = wire::read(&mut rx).await?;
        Some(about.tidy())
    };
    let Ok(Some(about)) = timeout(INTRODUCTION, introduction).await else {
        end(&conn, close::LEAVING, b"");
        return Some((id, Err(Failure::Lost)));
    };
    let session = Session {
        conn,
        about,
        tx,
        rx,
        joins,
    };
    Some((id, Ok(session)))
}

/// How long a connection may take to show that it still works.
const DOUBT: Duration = Duration::from_secs(3);

/// The session that a line has now. Other connections on the line belong to
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meeting {
    pub id: u64,
    /// The start of the program at the other end.
    pub run: u64,
}

/// Waits until this connection is of no use any more: its line is gone, or the
/// line has a new session and nothing comes from the old partner. That one may
/// have restarted or moved while nobody heard it.
pub async fn outlived<T>(
    conn: &Connection,
    mut lines: watch::Receiver<T>,
    meeting: impl Fn(&T) -> Option<Meeting>,
) {
    let heard = || conn.stats().udp_rx.datagrams;
    let Some(mut known) = meeting(&lines.borrow()) else {
        return;
    };
    let mut doubt: Option<(Instant, u64)> = None;
    loop {
        let change = lines.wait_for(|l| meeting(l) != Some(known));
        let changed = match doubt {
            Some((until, _)) => timeout_at(until.into(), change).await.ok(),
            None => Some(change.await),
        };
        if let Some(lines) = changed {
            let now = lines.ok().and_then(|l| meeting(&l));
            let Some(now) = now.filter(|m| m.run == known.run) else {
                return;
            };
            known = now;
            doubt.get_or_insert((Instant::now() + DOUBT, heard()));
            // Means nothing, but is confirmed.
            let _ = conn.send_datagram(Bytes::from_static(&[0]));
        } else if doubt.take().is_some_and(|(_, before)| heard() == before) {
            return;
        }
    }
}

/// Notices when the other side no longer answers.
pub struct Pulse {
    heard: Instant,
    /// The first time since then, and the last.
    asked: Option<(Instant, Instant)>,
    /// The first time since the last answer. Other connections on the line may
    /// have shown in between that it works.
    unanswered: Option<Instant>,
}

/// How long to wait for what.
#[derive(Clone, Copy)]
pub struct Waits {
    /// After a sign of life, before asking.
    pub ping: Duration,
    /// For an answer, before the line is quiet.
    pub patience: Duration,
    /// Between questions on a quiet line.
    pub again: Duration,
    /// For an answer, before the session is given up.
    pub silence: Duration,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Beat {
    Ask,
    Dead,
    /// Look again then.
    Later(Instant),
}

impl Pulse {
    pub fn new(now: Instant) -> Self {
        Self {
            heard: now,
            asked: None,
            unanswered: None,
        }
    }

    /// The session says something.
    pub fn heard(&mut self, now: Instant) {
        self.line_works(now);
        self.unanswered = None;
    }

    /// Something else came over the same line.
    pub fn line_works(&mut self, now: Instant) {
        self.heard = now;
        self.asked = None;
    }

    pub fn check(&mut self, now: Instant, waits: Waits) -> Beat {
        let given_up = self.unanswered.is_some_and(|t| now >= t + waits.silence);
        if given_up && self.is_quiet(now, waits.patience) {
            return Beat::Dead;
        }
        let due = match self.asked {
            Some((first, last)) => (first + waits.patience).max(last + waits.again),
            None => self.heard + waits.ping,
        };
        if now < due {
            // Not later than it takes to notice that it is quiet.
            let quiet = self.asked.map(|(first, _)| first + waits.patience);
            return Beat::Later(quiet.filter(|at| now < *at).unwrap_or(due));
        }
        self.ask(now);
        Beat::Ask
    }

    /// Without waiting for the usual time, when it matters.
    pub fn ask(&mut self, now: Instant) {
        self.asked.get_or_insert((now, now)).1 = now;
        self.unanswered.get_or_insert(now);
    }

    /// Whether an answer is overdue.
    pub fn is_quiet(&self, now: Instant, patience: Duration) -> bool {
        self.asked.is_some_and(|(first, _)| now >= first + patience)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;
    use tokio::time::sleep;

    #[test]
    fn silence_is_noticed() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut pulse = Pulse::new(start);
        let waits = Waits {
            ping: Duration::from_secs(5),
            patience: Duration::from_secs(3),
            again: Duration::from_secs(2),
            silence: Duration::from_secs(20),
        };
        let check = |p: &mut Pulse, s| p.check(at(s), waits);
        assert_eq!(check(&mut pulse, 1), Beat::Later(at(5)));
        assert_eq!(check(&mut pulse, 5), Beat::Ask);
        assert_eq!(check(&mut pulse, 6), Beat::Later(at(8)));
        pulse.heard(at(7));
        assert_eq!(check(&mut pulse, 8), Beat::Later(at(12)));
        assert_eq!(check(&mut pulse, 12), Beat::Ask);
        // Asking again does not give it more time.
        pulse.ask(at(14));
        assert!(!pulse.is_quiet(at(14), waits.patience));
        assert!(pulse.is_quiet(at(15), waits.patience));
        // It may come back, so the questions go on.
        assert_eq!(check(&mut pulse, 15), Beat::Later(at(16)));
        assert_eq!(check(&mut pulse, 16), Beat::Ask);
        assert_eq!(check(&mut pulse, 17), Beat::Later(at(18)));
        assert_eq!(check(&mut pulse, 31), Beat::Ask);
        assert_eq!(check(&mut pulse, 32), Beat::Dead);
        pulse.heard(at(32));
        assert!(!pulse.is_quiet(at(32), waits.patience));
        assert_eq!(check(&mut pulse, 33), Beat::Later(at(37)));
        // Others on the line keep a session alive while they are at work.
        assert_eq!(check(&mut pulse, 37), Beat::Ask);
        for s in (38..70).step_by(4) {
            pulse.line_works(at(s));
            assert_eq!(check(&mut pulse, s + 2), Beat::Later(at(s + 5)));
        }
        assert_eq!(check(&mut pulse, 71), Beat::Ask);
        assert_eq!(check(&mut pulse, 74), Beat::Dead);
    }

    #[test]
    fn a_connection_that_lost_its_partner_is_given_up() {
        let open = async |n: u8| {
            let ground = ground::Ground::Tunnel("127.0.0.1:0".parse().unwrap());
            let key = SecretKey::from_bytes(&[n; 32]);
            let reach = ground::Reach::Given;
            ground::open(&ground, &key, &reach).await.unwrap()
        };
        let [here, there] = [(); 2].map(|()| tokio::runtime::Runtime::new().unwrap());
        let (near, far) = (here.block_on(open(1)), there.block_on(open(2)));
        let to = EndpointAddr::from_parts(far.id(), far.addr().addrs);
        let accepted = there.spawn(async move {
            let conn = far.accept().await.unwrap().await.unwrap();
            (far, conn)
        });
        let conn = here.block_on(near.connect(to, wire::ALPN)).unwrap();
        let kept = there.block_on(accepted).unwrap();

        let meeting = |id, run| Some(Meeting { id, run });
        let (line, _) = watch::channel(meeting(1, 7));
        // Whether it is given up within this time after the change.
        let ends = |now: Option<Meeting>, within: Duration| {
            here.block_on(async {
                let watching = outlived(&conn, line.subscribe(), |m| *m);
                let change = async {
                    tokio::task::yield_now().await;
                    line.send_replace(now);
                    sleep(within).await;
                };
                tokio::select! {
                    biased;
                    () = watching => true,
                    () = change => false,
                }
            })
        };
        let soon = Duration::from_millis(200);
        // A new session, while everything still works but nothing is said:
        // right after one of the rare signs that both give by themselves.
        let heard = || conn.stats().udp_rx.datagrams;
        std::thread::sleep(Duration::from_secs(2));
        let before = heard();
        while heard() == before {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(soon);
        assert!(!ends(meeting(2, 7), DOUBT + soon));
        // Another program cannot know the connection.
        assert!(ends(meeting(3, 8), soon));
        assert!(ends(None, soon));
        // The partner vanishes without a farewell.
        line.send_replace(meeting(4, 8));
        there.shutdown_background();
        assert!(!ends(meeting(4, 8), soon), "nothing has changed");
        assert!(ends(meeting(5, 8), DOUBT + soon));
        drop(kept);
    }

    #[test]
    fn an_offer_is_for_one() {
        let [a, b] = [1, 2].map(|n| SecretKey::from_bytes(&[n; 32]).public());
        let now = Instant::now();
        let mut gate = Gate {
            peer: None,
            offer: Some(Offer::new([7; 16], now)),
            about: crate::hub::nobody(),
        };
        assert!(gate.hears(a, now));
        assert!(matches!(gate.admit(a, None, now), Entry::No));
        assert!(matches!(gate.admit(a, Some(&[8; 16]), now), Entry::No));
        assert!(matches!(gate.admit(a, Some(&[7; 16]), now), Entry::Joins));
        assert!(matches!(gate.admit(b, Some(&[7; 16]), now), Entry::No));
        assert!(matches!(gate.admit(a, Some(&[7; 16]), now), Entry::Joins));
        assert!(!gate.hears(a, now + OFFER));
        let late = gate.admit(a, Some(&[7; 16]), now + OFFER);
        assert!(matches!(late, Entry::No));
        gate.peer = Some(a);
        assert!(gate.hears(a, now + OFFER) && !gate.hears(b, now + OFFER));
        assert!(matches!(gate.admit(a, None, now), Entry::Known));
    }
}
