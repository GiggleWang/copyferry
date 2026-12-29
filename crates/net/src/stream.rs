//! Moonlight on one computer, Sunshine on the other. Programs that connect to
//! the ports of Sunshine here (`guest`) reach the ports there (`host`).
//!
//! Every line has a connection of its own, which the guest opens while it is
//! in use. TCP connections travel as streams that start with the port. UDP
//! packets travel as datagrams that start with the port and the number of a
//! flow, which stands for one local address. The guest picks the line. The
//! host answers on the one that the last packet came from.

mod guest;
mod host;

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{BufMut, Bytes, BytesMut};
use copyferry_core::link::StreamState;
use iroh::EndpointAddr;
use iroh::endpoint::{Connection, Endpoint, ReadError};
use tokio::net::TcpStream;
use tokio::sync::{Notify, watch};

use crate::ground::Ground;
use crate::hub::is_relayed;
use crate::lock;
use crate::session::end;
use crate::wire::close;

pub const ALPN: &[u8] = b"copyferry-stream/1";

const FIRST: u16 = 47984;
/// Not 47990, where Sunshine can be configured.
const TCP: [u16; 3] = [47984, 47989, 48010];
const VIDEO: u16 = 47998;
/// Video, control, sound, microphone, and the start of a session.
const UDP: [u16; 5] = [VIDEO, 47999, 48000, 48002, 48010];

/// Why a stream was ended early: nothing listens there, or it is not a port
/// for others.
const NOBODY: u32 = 1;
const NO_SUCH_PORT: u32 = 2;

/// How long connections and flows are kept without use.
const IDLE: Duration = Duration::from_secs(60);
/// The picture is gone when nothing came for so long.
const STILL: Duration = Duration::from_secs(3);
const TICK: Duration = Duration::from_secs(1);
/// Tells wireless networks to treat the packets as video (DSCP AF41).
const VIDEO_CLASS: u8 = 0x88;

/// At each end, for one port at the other.
const MAX_FLOWS: usize = 64;
const HEADER: usize = 4;
/// Larger than any packet on a network.
const PACKET: usize = 2048;
const BATCH: usize = 64;
/// For a picture that arrives at once.
const SOCKET_BUFFER: usize = 4 << 20;

/// Where the ports of Sunshine are on this computer. Shifted only in tests.
#[derive(Clone, Copy)]
pub struct Ports {
    first: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Self { first: FIRST }
    }
}

impl Ports {
    #[cfg(any(test, feature = "test-util"))]
    pub fn from(first: u16) -> Self {
        Self { first }
    }

    pub fn at(self, port: u16) -> SocketAddr {
        (Ipv4Addr::LOCALHOST, self.first + (port - FIRST)).into()
    }
}

/// A line that works, for a connection to be made.
#[derive(Clone)]
pub struct Way {
    pub ground: Ground,
    pub endpoint: Endpoint,
    /// Never a public server, which a stream would overload.
    pub to: EndpointAddr,
}

#[derive(Default)]
pub struct Ways {
    pub all: Vec<Way>,
    /// The one to use.
    pub best: Option<Ground>,
    /// There is only a line through a public server.
    pub relayed: bool,
}

impl Ways {
    pub fn differs(&self, other: &Self) -> bool {
        let key = |w: &Self| {
            let all = w.all.iter().map(|w| (w.ground.clone(), w.to.clone()));
            (all.collect::<Vec<_>>(), w.best.clone(), w.relayed)
        };
        key(self) != key(other)
    }
}

type Connections = Mutex<Vec<(Ground, Connection)>>;

pub struct Streams {
    ports: Ports,
    pub ways: watch::Sender<Ways>,
    /// The state may have changed.
    pub news: Notify,
    /// Something is to be tended before the usual time.
    wake: Notify,
    video: Video,
    host: host::Host,
    guest: guest::Guest,
}

impl Streams {
    pub fn new(ports: Ports) -> Self {
        Self {
            ports,
            ways: watch::Sender::default(),
            news: Notify::default(),
            wake: Notify::default(),
            video: Video::new(),
            host: host::Host::default(),
            guest: guest::Guest::default(),
        }
    }

    pub fn state(&self) -> StreamState {
        let running = self.video.is_running();
        if let Some(port) = self.guest.taken() {
            StreamState::Taken(port)
        } else if !self.guest.is_offered() {
            if running {
                StreamState::Running
            } else {
                StreamState::Off
            }
        } else if self.ways.borrow().relayed {
            StreamState::Relayed
        } else if running {
            StreamState::Running
        } else if self.guest.found_nobody() {
            StreamState::NoHost
        } else {
            StreamState::Ready
        }
    }

    pub fn is_running(&self) -> bool {
        self.video.is_running()
    }

    /// Ends everything, because the other computer is no longer ours.
    pub fn part(&self) {
        self.offered(false);
        self.host.end_all();
    }

    /// How much has arrived over this ground.
    pub fn heard(&self, ground: &Ground) -> u64 {
        [&self.host.connections, &self.guest.connections]
            .into_iter()
            .map(|all| {
                let all = lock(all);
                let here = all.iter().filter(|(g, _)| g == ground);
                here.map(|(_, conn)| conn.stats().udp_rx.datagrams)
                    .sum::<u64>()
            })
            .sum()
    }

    /// Keeps connections and flows in order, for as long as the program runs.
    pub async fn run(self: Arc<Self>) {
        tokio::spawn(self.clone().mirror());
        let mut ways = self.ways.subscribe();
        loop {
            if self.video.ended() {
                noq_udp::mark(0);
                self.news.notify_one();
            }
            let flows = self.host.sweep();
            let in_use = self.arrange();
            let busy = flows || in_use || self.video.is_running();
            tokio::select! {
                () = tokio::time::sleep(TICK), if busy => {}
                () = self.wake.notified() => {}
                _ = ways.changed() => {}
            }
        }
    }

    /// A part of the picture passed.
    fn picture(&self) {
        if self.video.seen() {
            noq_udp::mark(VIDEO_CLASS);
            self.wake.notify_one();
            self.news.notify_one();
        }
    }
}

/// Notices when a picture begins and ends.
struct Video {
    start: Instant,
    /// Milliseconds since then.
    last: AtomicU64,
    running: AtomicBool,
}

impl Video {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            last: AtomicU64::new(0),
            running: AtomicBool::new(false),
        }
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    /// Returns whether it has just begun.
    fn seen(&self) -> bool {
        self.last.store(self.now(), Ordering::Relaxed);
        !self.running.swap(true, Ordering::Relaxed)
    }

    /// Returns whether it has just ended.
    fn ended(&self) -> bool {
        let still = self.now() - self.last.load(Ordering::Relaxed).min(self.now());
        still > STILL.as_millis() as u64 && self.running.swap(false, Ordering::Relaxed)
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }
}

fn close_all(connections: &Connections, code: u32) {
    for (_, conn) in std::mem::take(&mut *lock(connections)) {
        end(&conn, code, b"");
    }
}

/// Which way a packet goes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Flow {
    port: u16,
    number: u16,
}

impl Flow {
    fn write(self, to: &mut BytesMut) {
        to.put_u16(self.port);
        to.put_u16(self.number);
    }

    fn read(packet: &mut Bytes) -> Option<Self> {
        if packet.len() < HEADER {
            return None;
        }
        let head = packet.split_to(HEADER);
        let flow = Self {
            port: u16::from_be_bytes([head[0], head[1]]),
            number: u16::from_be_bytes([head[2], head[3]]),
        };
        UDP.contains(&flow.port).then_some(flow)
    }
}

/// Sends what fits into the packets of this line. The oldest ones that still
/// wait are dropped if there are too many.
fn send(conn: &Connection, packets: &mut Vec<Bytes>) {
    // A line may fall back to a public server at any time, before it is
    // replaced by another one.
    if is_relayed(conn) {
        packets.clear();
        return;
    }
    let most = conn.max_datagram_size().unwrap_or(0);
    packets.retain(|p| p.len() <= most);
    let _ = conn.send_many_datagrams(packets);
    packets.clear();
}

/// Hands on all packets that arrive, until the connection ends.
async fn receive(conn: &Connection, mut take: impl FnMut(Flow, Bytes)) {
    let mut packets = vec![Bytes::new(); BATCH];
    while let Ok(n) = conn.read_many_datagrams(&mut packets).await {
        for packet in &mut packets[..n] {
            let mut packet = std::mem::take(packet);
            if let Some(flow) = Flow::read(&mut packet) {
                take(flow, packet);
            }
        }
        // Others have work too, such as sending these.
        tokio::task::yield_now().await;
    }
}

fn enlarge(socket: &impl std::os::fd::AsFd) {
    // As much as the system allows.
    for size in [SOCKET_BUFFER, SOCKET_BUFFER / 4] {
        if rustix::net::sockopt::set_socket_recv_buffer_size(socket, size).is_ok() {
            break;
        }
    }
    let _ = rustix::net::sockopt::set_socket_send_buffer_size(socket, SOCKET_BUFFER / 4);
}

/// Joins a local connection and a stream until both directions have ended.
async fn join(
    mut local: TcpStream,
    tx: iroh::endpoint::SendStream,
    rx: iroh::endpoint::RecvStream,
) -> Result<(), Option<u32>> {
    let _ = local.set_nodelay(true);
    let mut remote = tokio::io::join(rx, tx);
    let result = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
    let Err(e) = result else {
        return Ok(());
    };
    // Otherwise it would look as if everything had been sent.
    let (_, mut tx) = remote.into_inner();
    let _ = tx.reset(close::LEAVING.into());
    let source = e.get_ref().and_then(|e| e.downcast_ref::<ReadError>());
    Err(match source {
        Some(ReadError::Reset(code)) => code.into_inner().try_into().ok(),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::endpoint::presets;
    use iroh::tls::CaTlsConfig;
    use iroh::{RelayMode, test_utils::run_relay_server};
    use tokio::time::timeout;

    #[tokio::test]
    async fn nothing_goes_through_a_public_server() {
        let (map, url, _server) = run_relay_server().await.unwrap();
        let open = || {
            Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Custom(map.clone()))
                .ca_tls_config(CaTlsConfig::insecure_skip_verify())
                .alpns(vec![ALPN.to_vec()])
                .clear_ip_transports()
                .bind()
        };
        let (here, there) = (open().await.unwrap(), open().await.unwrap());
        there.online().await;
        let to = EndpointAddr::new(there.id()).with_relay_url(url);
        let accepted = async { there.accept().await.unwrap().await.unwrap() };
        let (conn, other) = tokio::join!(here.connect(to, ALPN), accepted);
        let conn = conn.unwrap();
        assert!(is_relayed(&conn));
        let mut packets = vec![Bytes::from_static(b"\xbb\x7e\0\x01picture")];
        send(&conn, &mut packets);
        assert!(packets.is_empty());
        let arrived = timeout(Duration::from_secs(1), other.read_datagram()).await;
        assert!(arrived.is_err(), "it was sent");
    }
}
