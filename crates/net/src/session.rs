//! From a connection to a session: who is there, and do we talk to them.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iroh::endpoint::{Connection, ConnectionError, Endpoint, Incoming, SendStream, VarInt};
use iroh::{EndpointAddr, EndpointId};
use tokio::time::timeout;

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

/// Notices when the other side no longer answers.
pub struct Pulse {
    heard: Instant,
    asked: Option<Instant>,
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
        }
    }

    pub fn heard(&mut self, now: Instant) {
        self.heard = now;
        self.asked = None;
    }

    pub fn check(&mut self, now: Instant, every: Duration, patience: Duration) -> Beat {
        match self.asked {
            Some(asked) if now >= asked + patience => Beat::Dead,
            Some(asked) => Beat::Later(asked + patience),
            None if now >= self.heard + every => self.ask(now),
            None => Beat::Later(self.heard + every),
        }
    }

    /// Without waiting for the usual time, when it matters.
    pub fn ask(&mut self, now: Instant) -> Beat {
        self.asked.get_or_insert(now);
        Beat::Ask
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    #[test]
    fn silence_is_noticed() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut pulse = Pulse::new(start);
        let check =
            |p: &mut Pulse, s| p.check(at(s), Duration::from_secs(5), Duration::from_secs(3));
        assert_eq!(check(&mut pulse, 1), Beat::Later(at(5)));
        assert_eq!(check(&mut pulse, 5), Beat::Ask);
        assert_eq!(check(&mut pulse, 6), Beat::Later(at(8)));
        pulse.heard(at(7));
        assert_eq!(check(&mut pulse, 8), Beat::Later(at(12)));
        assert_eq!(check(&mut pulse, 12), Beat::Ask);
        // Asking again does not give it more time.
        pulse.ask(at(14));
        assert_eq!(check(&mut pulse, 15), Beat::Dead);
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
