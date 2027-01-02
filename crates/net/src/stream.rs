//! Moonlight on one computer, Sunshine on the other. Programs that connect to
//! the ports of Sunshine here (`guest`) reach the ports there (`host`).
//!
//! Every line has a connection of its own, which the guest opens while it is
//! in use. TCP connections travel as streams that start with the port. UDP
//! packets travel as datagrams that start with the port and the number of a
//! flow, which stands for one local address. Those that are too large for the
//! line travel as two halves. The guest picks the line. The host answers on
//! the one that the last packet came from.

mod guest;
mod host;

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{BufMut, Bytes, BytesMut};
use copyferry_core::link::StreamState;
use iroh::EndpointAddr;
use iroh::endpoint::{Connection, Endpoint, Path, PathId, ReadError};
use tokio::net::TcpStream;
use tokio::sync::{Notify, watch};

use crate::ground::Ground;
use crate::hub::is_relayed;
use crate::lock;
use crate::session::{Meeting, end};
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
/// Set in all ports of UDP. A half is marked by its absence.
const WHOLE: u16 = 0x8000;
/// Halves that wait for their other one. Networks deliver hundreds of packets
/// in the wrong order.
const HALVES: usize = 512;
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
    pub meeting: Meeting,
}

#[derive(Default)]
pub struct Ways {
    pub all: Vec<Way>,
    /// Also the lines that need a public server now. Connections on them stay,
    /// because they may have a direct path still, or again soon. Without one
    /// they carry no picture and no sound.
    pub open: Vec<(Ground, Meeting)>,
    /// The one to use.
    pub best: Option<Ground>,
    /// There is only a line through a public server.
    pub relayed: bool,
}

impl Ways {
    pub fn differs(&self, other: &Self) -> bool {
        let key = |w: &Self| {
            let all = (w.all.iter()).map(|w| (w.ground.clone(), w.to.clone(), w.meeting));
            (all.collect::<Vec<_>>(), w.best.clone(), w.relayed)
        };
        self.open != other.open || key(self) != key(other)
    }

    /// The session that this line has now.
    fn meeting(&self, ground: &Ground) -> Option<Meeting> {
        let line = self.open.iter().find(|(g, _)| g == ground);
        line.map(|(_, meeting)| *meeting)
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
    /// The number of the next packet that is sent as two halves.
    split: AtomicU16,
    heard: Mutex<HashMap<Ground, Count<(usize, PathId)>>>,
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
            split: AtomicU16::new(0),
            heard: Mutex::default(),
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

    /// How much has arrived over this ground, without what came through a
    /// public server, which says nothing about the direct way.
    pub fn heard(&self, ground: &Ground) -> u64 {
        let mut paths = vec![];
        for all in [&self.host.connections, &self.guest.connections] {
            for (_, conn) in lock(all).iter().filter(|(g, _)| g == ground) {
                let open = conn.paths();
                let direct = open.iter().filter(Path::is_ip);
                paths.extend(direct.map(|p| {
                    let arrived = p.stats().udp_rx.datagrams;
                    ((conn.stable_id(), p.id()), arrived)
                }));
            }
        }
        let mut heard = lock(&self.heard);
        if paths.is_empty() {
            heard.remove(ground);
            return 0;
        }
        heard.entry(ground.clone()).or_default().update(paths)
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
}

/// Halves with the same number belong together.
fn split(packet: &Bytes, number: u16) -> [Bytes; 2] {
    let (head, content) = packet.split_at(HEADER);
    let port = u16::from_be_bytes([head[0], head[1]]);
    let (first, second) = content.split_at(content.len().div_ceil(2));
    [(first, 0), (second, 1)].map(|(content, which)| {
        let mut half = BytesMut::with_capacity(HEADER + 2 + content.len());
        half.put_u16(port & !WHOLE);
        half.put_slice(&head[2..]);
        half.put_u16(number << 1 | which);
        half.put_slice(content);
        half.freeze()
    })
}

/// Joins what was split.
#[derive(Default)]
struct Halves {
    waiting: VecDeque<(Flow, u16, Bytes)>,
}

impl Halves {
    /// Returns a packet once it is complete, and where it goes.
    fn read(&mut self, packet: &mut Bytes) -> Option<(Flow, Bytes)> {
        if packet.len() < HEADER {
            return None;
        }
        let head = packet.split_to(HEADER);
        let port = u16::from_be_bytes([head[0], head[1]]);
        let flow = Flow {
            port: port | WHOLE,
            number: u16::from_be_bytes([head[2], head[3]]),
        };
        if !UDP.contains(&flow.port) {
            return None;
        }
        if port & WHOLE != 0 {
            return Some((flow, std::mem::take(packet)));
        }
        if packet.len() < 2 {
            return None;
        }
        let number = packet.split_to(2);
        let number = u16::from_be_bytes([number[0], number[1]]);
        let same = |(f, n, _): &(Flow, u16, Bytes)| *f == flow && *n == number ^ 1;
        // Usually it came just before.
        let Some(at) = self.waiting.iter().rposition(same) else {
            if self.waiting.len() == HALVES {
                self.waiting.pop_front();
            }
            let half = std::mem::take(packet);
            self.waiting.push_back((flow, number, half));
            return None;
        };
        let (_, _, other) = self.waiting.remove(at)?;
        let (first, second) = if number & 1 == 0 {
            (&packet[..], &other[..])
        } else {
            (&other[..], &packet[..])
        };
        Some((flow, [first, second].concat().into()))
    }
}

impl Streams {
    /// Sends packets on this line. The oldest ones that still wait are dropped
    /// if there are too many.
    fn send(&self, conn: &Connection, packets: &mut Vec<Bytes>) {
        // A line may fall back to a public server at any time, before it is
        // replaced by another one.
        if is_relayed(conn) {
            packets.clear();
            return;
        }
        let most = conn.max_datagram_size().unwrap_or(0);
        if packets.iter().any(|p| p.len() > most) {
            let mut fitting = Vec::with_capacity(packets.len() * 2);
            for packet in packets.drain(..) {
                if packet.len() <= most {
                    fitting.push(packet);
                } else {
                    let number = self.split.fetch_add(1, Ordering::Relaxed);
                    fitting.extend(split(&packet, number));
                }
            }
            fitting.retain(|p| p.len() <= most);
            let _ = conn.send_many_datagrams(&fitting);
        } else {
            let _ = conn.send_many_datagrams(packets);
            packets.clear();
        }
    }
}

/// Hands on all packets that arrive, until the connection ends.
async fn receive(conn: &Connection, mut take: impl FnMut(Flow, Bytes)) {
    let mut packets = vec![Bytes::new(); BATCH];
    let mut halves = Halves::default();
    while let Ok(n) = conn.read_many_datagrams(&mut packets).await {
        for packet in &mut packets[..n] {
            if let Some((flow, packet)) = halves.read(&mut std::mem::take(packet)) {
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

/// Counts packets on paths that come and go.
struct Count<K> {
    total: u64,
    /// What each path had counted when we last looked.
    seen: HashMap<K, u64>,
}

impl<K> Default for Count<K> {
    fn default() -> Self {
        Self {
            total: 0,
            seen: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash> Count<K> {
    /// Takes what each path that is open now has counted so far, and returns
    /// the sum of all there ever were.
    fn update(&mut self, paths: impl IntoIterator<Item = (K, u64)>) -> u64 {
        let before = std::mem::take(&mut self.seen);
        for (path, n) in paths {
            self.total += n.saturating_sub(before.get(&path).copied().unwrap_or(0));
            self.seen.insert(path, n);
        }
        self.total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::endpoint::presets;
    use iroh::tls::CaTlsConfig;
    use iroh::{RelayMode, test_utils::run_relay_server};
    use tokio::io::AsyncWriteExt;
    use tokio::net::UdpSocket;
    use tokio::time::timeout;

    #[test]
    fn halves_find_each_other() {
        let flow = |number| Flow {
            port: VIDEO,
            number,
        };
        let whole = |flow: Flow, content: &[u8]| {
            let mut packet = BytesMut::new();
            flow.write(&mut packet);
            packet.extend_from_slice(content);
            packet.freeze()
        };
        let contents: Vec<Vec<u8>> = (0..600).map(|n| vec![n as u8; 1001 + n % 2]).collect();
        let split = |n: usize| split(&whole(flow(n as u16 % 2), &contents[n]), n as u16);
        let mut halves = Halves::default();
        let mut take = |mut packet: Bytes| {
            let (flow, packet) = halves.read(&mut packet)?;
            Some((flow.number, packet.to_vec()))
        };
        let expected = |n: usize| Some((n as u16 % 2, contents[n].clone()));
        // Whole ones pass.
        assert_eq!(take(whole(flow(7), b"a")), Some((7, b"a".to_vec())));
        // In order, turned around, and twice.
        let [a, b] = split(0);
        assert!(a.len().abs_diff(b.len()) <= 1 && a.len() < 520);
        assert_eq!(take(a), None);
        assert_eq!(take(b), expected(0));
        let [a, b] = split(1);
        assert_eq!(take(b.clone()), None);
        assert_eq!(take(b), None);
        assert_eq!(take(a), expected(1));
        // Hundreds of others in between, and one that never comes.
        let (first, second): (Vec<_>, Vec<_>) = (2..402).map(|n| split(n).into()).unzip();
        let _ = first
            .into_iter()
            .skip(1)
            .map(&mut take)
            .filter(Option::is_some)
            .count();
        for (n, half) in (2..402).zip(second) {
            assert_eq!(take(half), if n == 2 { None } else { expected(n) }, "{n}");
        }
        assert!(halves.waiting.len() <= HALVES);
        // Nonsense.
        for packet in [
            &[0x3b, 0x7e][..],
            &[0x3b, 0x7e, 0, 0, 0],
            &[0x3b, 0x86, 0, 0, 0, 0, 1],
        ] {
            assert!(halves.read(&mut Bytes::copy_from_slice(packet)).is_none());
        }
    }

    #[test]
    fn a_path_that_ends_takes_nothing_away() {
        let mut count = Count::default();
        assert_eq!(count.update([(1, 100), (2, 5)]), 105);
        // One is replaced by another, and that one again.
        assert_eq!(count.update([(2, 5), (3, 20)]), 125);
        assert_eq!(count.update([(2, 5), (4, 1)]), 126);
        // Silence.
        assert_eq!(count.update([(2, 5), (4, 1)]), 126);
        assert_eq!(count.update([(2, 5)]), 126);
        assert_eq!(count.update([(2, 6)]), 127);
    }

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
        Streams::new(Ports::default()).send(&conn, &mut packets);
        assert!(packets.is_empty());
        let arrived = timeout(Duration::from_secs(1), other.read_datagram()).await;
        assert!(arrived.is_err(), "it was sent");
        // Nor does it look as if the direct way worked.
        let streams = Streams::new(Ports::default());
        let ground = Ground::Tunnel("127.0.0.1:1".parse().unwrap());
        let on_it = (ground.clone(), conn.clone());
        lock(&streams.guest.connections).push(on_it);
        assert!(conn.stats().udp_rx.datagrams > 0);
        assert_eq!(streams.heard(&ground), 0);
    }

    /// Both ends of a connection without a public server.
    async fn direct() -> (Connection, Connection, [Endpoint; 2]) {
        let open = async |at: &str| {
            let ground = Ground::Tunnel(at.parse().unwrap());
            let key = iroh::SecretKey::generate();
            let reach = crate::ground::Reach::Given;
            crate::ground::open(&ground, &key, &reach).await.unwrap()
        };
        let (here, there) = (open("127.0.0.1:0").await, open("127.0.0.1:0").await);
        let at = iroh::TransportAddr::Ip(there.bound_sockets()[0]);
        let to = EndpointAddr::from_parts(there.id(), [at]);
        let accepted = async { there.accept().await.unwrap().await.unwrap() };
        let (conn, other) = tokio::join!(here.connect(to, ALPN), accepted);
        (conn.unwrap(), other, [here, there])
    }

    #[tokio::test]
    async fn packets_on_a_direct_way_are_heard() {
        let (conn, other, _ends) = direct().await;
        let streams = Streams::new(Ports::default());
        let ground = Ground::Tunnel("127.0.0.1:1".parse().unwrap());
        lock(&streams.guest.connections).push((ground.clone(), conn.clone()));
        let before = streams.heard(&ground);
        other.send_datagram(Bytes::from_static(b"picture")).unwrap();
        conn.read_datagram().await.unwrap();
        assert!(streams.heard(&ground) > before);
        let elsewhere = Ground::Tunnel("127.0.0.1:2".parse().unwrap());
        assert_eq!(streams.heard(&elsewhere), 0);
    }

    /// After a silence the new session may begin through a public server,
    /// while the connection of the stream works directly.
    #[tokio::test]
    async fn a_direct_connection_stays_while_its_line_finds_its_way() {
        let (conn, _other, _ends) = direct().await;
        let streams = Arc::new(Streams::new(Ports::default()));
        let ground = Ground::Tunnel("127.0.0.1:1".parse().unwrap());
        let meeting = Meeting { id: 2, run: 1 };
        lock(&streams.guest.connections).push((ground.clone(), conn.clone()));
        streams.guest.pretend_use();
        streams.ways.send_modify(|w| {
            w.open = vec![(ground.clone(), meeting)];
            w.relayed = true;
        });
        assert!(streams.arrange());
        assert!(conn.close_reason().is_none(), "it was closed");
        assert!(streams.guest.uses(&conn));
        assert_eq!(streams.ways.borrow().meeting(&ground), Some(meeting));
        // The line is gone.
        streams.ways.send_modify(|w| w.open.clear());
        streams.arrange();
        assert!(conn.close_reason().is_some());
    }

    /// Passes packets on between a new address, which it returns, and this one
    /// until it is cut.
    async fn road(to: SocketAddr, cut: Arc<AtomicBool>) -> SocketAddr {
        let near = UdpSocket::bind("[::1]:0").await.unwrap();
        let far = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let at = near.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut there, mut back) = ([0; PACKET], [0; PACKET]);
            let mut from = at;
            loop {
                tokio::select! {
                    Ok((n, a)) = near.recv_from(&mut there) => {
                        from = a;
                        if !cut.load(Ordering::Relaxed) {
                            let _ = far.send_to(&there[..n], to).await;
                        }
                    }
                    Ok((n, _)) = far.recv_from(&mut back) => {
                        if !cut.load(Ordering::Relaxed) {
                            let _ = near.send_to(&back[..n], from).await;
                        }
                    }
                }
            }
        });
        at
    }

    /// Nor what still waits when the direct way is given up.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_waits_does_not_take_the_public_server() {
        let (map, url, _server) = run_relay_server().await.unwrap();
        // One has only IPv6 and the other only IPv4, so the road is the only
        // direct way.
        let open = |at: &'static str| {
            Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Custom(map.clone()))
                .ca_tls_config(CaTlsConfig::insecure_skip_verify())
                .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
                .alpns(crate::ground::alpns())
                .clear_ip_transports()
                .bind_addr(at)
                .unwrap()
                .bind()
        };
        let (here, there) = (
            open("[::1]:0").await.unwrap(),
            open("127.0.0.1:0").await.unwrap(),
        );
        there.online().await;
        let cut = Arc::new(AtomicBool::new(false));
        let road = road(there.bound_sockets()[0], cut.clone()).await;
        let to = EndpointAddr::new(there.id())
            .with_relay_url(url)
            .with_ip_addr(road);
        let quickly = crate::ground::transport()
            .default_path_max_idle_timeout(Duration::from_secs(2))
            .default_path_keep_alive_interval(Duration::from_millis(500));
        let options = iroh::endpoint::ConnectOptions::new()
            .with_transport_config(crate::steady::Switch::on().prepare(quickly));
        let accepted = async {
            let incoming = there.accept().await.unwrap();
            crate::session::accept(&there, incoming).await.unwrap()
        };
        let dialled = async {
            let conn = here.connect_with_opts(to, ALPN, options).await.unwrap();
            conn.await.unwrap()
        };
        let (conn, other) = tokio::join!(dialled, accepted);
        let both = || {
            let has = |c: &Connection, relay| c.paths().iter().any(|p| p.is_relay() == relay);
            let ready = |c: &Connection| has(c, true) && has(c, false) && !is_relayed(c);
            ready(&conn) && ready(&other)
        };
        let until = async |what: &str, condition: &dyn Fn() -> bool| {
            let begin = Instant::now();
            while !condition() {
                assert!(begin.elapsed().as_secs() < 15, "{what}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        until("both ways are open", &both).await;
        let streams = Streams::new(Ports::default());
        let send = |n: usize| {
            for _ in 0..n {
                let mut packets = vec![Bytes::from_static(&[7; 1000])];
                streams.send(&other, &mut packets);
            }
        };
        send(1);
        let first = timeout(Duration::from_secs(5), conn.read_datagram()).await;
        assert!(first.is_ok_and(|p| p.is_ok()), "it goes directly");

        cut.store(true, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(300)).await;
        // More than may be on its way.
        for _ in 0..120 {
            send(100);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(!is_relayed(&other), "nobody knows yet");
        assert!(other.datagram_send_buffer_space() < 100_000, "many wait");
        until("the direct way is given up", &|| is_relayed(&other)).await;
        let arrived = timeout(Duration::from_secs(2), conn.read_datagram()).await;
        assert!(arrived.is_err(), "the public server got some");
        // Everything else may take it, and nobody is busy with what waits.
        let question = async {
            let (mut tx, _rx) = other.open_bi().await.unwrap();
            tx.write_u16(47989).await.unwrap();
            let (_tx, mut rx) = conn.accept_bi().await.unwrap();
            tokio::io::AsyncReadExt::read_u16(&mut rx).await.unwrap()
        };
        let question = timeout(Duration::from_secs(5), question).await;
        assert_eq!(question, Ok(47989));
    }
}
