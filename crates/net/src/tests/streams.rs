//! Streams, with a stand-in for Sunshine and for Moonlight.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64};

use copyferry_core::link::StreamState::{self, NoHost, Off, Ready, Running, Taken};
use iroh::endpoint::ReadError;

use super::*;
use crate::ground::{self, Reach};
use crate::stream;

const HTTP: u16 = 47989;
const VIDEO: u16 = 47998;
const CONTROL: u16 = 47999;
const TCP: [u16; 3] = [47984, 47989, 48010];
const UDP: [u16; 5] = [47998, 47999, 48000, 48002, 48010];

/// A range that is free. Not from the range of the system either.
pub fn free_ports() -> Ports {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let base = 10_000 + (std::process::id() % 3) as u16 * 3300;
    loop {
        let ports = Ports::from(base + NEXT.fetch_add(1, Ordering::Relaxed) % 110 * 30);
        let free = |p: &u16| UdpSocket::bind(ports.at(*p)).is_ok();
        if UDP.iter().all(free) && TCP.iter().all(|p| TcpListener::bind(ports.at(*p)).is_ok()) {
            return ports;
        }
    }
}

/// Sends everything back, with the port in front.
struct Sunshine {
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Sunshine {
    fn start(ports: Ports) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = vec![];
        for port in TCP {
            let door = TcpListener::bind(ports.at(port)).unwrap();
            door.set_nonblocking(true).unwrap();
            let stop = stop.clone();
            threads.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match door.accept() {
                        Ok((visitor, _)) => {
                            std::thread::spawn(move || echo(visitor, port));
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            }));
        }
        for port in UDP {
            let door = UdpSocket::bind(ports.at(port)).unwrap();
            door.set_read_timeout(Some(Duration::from_millis(50)))
                .unwrap();
            let stop = stop.clone();
            threads.push(std::thread::spawn(move || {
                let mut packet = [0; 2048];
                while !stop.load(Ordering::Relaxed) {
                    if let Ok((n, from)) = door.recv_from(&mut packet[2..]) {
                        packet[..2].copy_from_slice(&port.to_be_bytes());
                        let _ = door.send_to(&packet[..n + 2], from);
                    }
                }
            }));
        }
        Self { stop, threads }
    }
}

impl Drop for Sunshine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.threads.drain(..).for_each(|t| t.join().unwrap());
    }
}

/// Answers after everything has arrived.
fn echo(mut visitor: TcpStream, port: u16) {
    visitor.set_nonblocking(false).unwrap();
    let mut all = port.to_be_bytes().to_vec();
    if visitor.read_to_end(&mut all).is_ok() {
        let _ = visitor.write_all(&all);
    }
}

/// Asks like Moonlight, and says what came back.
fn ask(ports: Ports, port: u16, question: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut visitor = TcpStream::connect(ports.at(port))?;
    visitor.set_read_timeout(Some(Duration::from_secs(8)))?;
    visitor.write_all(question)?;
    visitor.shutdown(Shutdown::Write)?;
    let mut answer = vec![];
    visitor.read_to_end(&mut answer)?;
    Ok(answer)
}

fn answers(ports: Ports) -> bool {
    ask(ports, HTTP, b"?").is_ok_and(|a| a.ends_with(b"?"))
}

struct Player(UdpSocket);

impl Player {
    fn new(ports: Ports, port: u16) -> Self {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        socket.connect(ports.at(port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        Self(socket)
    }

    fn hears(&self) -> Option<Vec<u8>> {
        let mut packet = [0; 2048];
        let n = self.0.recv(&mut packet).ok()?;
        Some(packet[..n].to_vec())
    }

    /// Whether an answer to this comes back at all. Packets may be lost.
    #[track_caller]
    fn exchange(&self, port: u16, words: &[u8]) {
        let expected = [&port.to_be_bytes(), words].concat();
        for _ in 0..25 {
            let _ = self.0.send(words);
            if let Some(answer) = self.hears() {
                assert!(answer == expected, "port {port}: {} bytes", answer.len());
                return;
            }
        }
        panic!("no answer on {port}");
    }
}

/// The first has Moonlight, the other one Sunshine.
fn ready(of: &[usize]) -> (Computer, Computer) {
    let (a, b) = paired(of);
    assert_eq!(a.stream(), Off);
    b.configure(|s| s.stream = true);
    until("the stream is ready", || a.stream() == Ready);
    until("the ports are open", || {
        TcpStream::connect(a.ports.at(HTTP)).is_ok()
    });
    (a, b)
}

impl Computer {
    fn stream(&self) -> StreamState {
        self.status().stream
    }
}

#[test]
fn moonlight_reaches_the_other_computer() {
    let (a, b) = ready(&[1]);
    let _sunshine = Sunshine::start(b.ports);
    let picture = noise(3_000_000);
    for port in TCP {
        let answer = ask(a.ports, port, &picture).unwrap();
        assert!(answer[..2] == port.to_be_bytes() && answer[2..] == picture);
    }
    // Nothing is lost when a conversation begins.
    let mut packet = [0; 9];
    for port in UDP {
        let player = Player::new(a.ports, port);
        player.0.send(b"hello").unwrap();
        let answer = player.0.recv(&mut packet);
        assert_eq!(answer.map(|n| n - 2).ok(), Some(5), "port {port}");
    }
    let first: Vec<_> = UDP.map(|p| (p, Player::new(a.ports, p))).into();
    let second: Vec<_> = UDP.map(|p| (p, Player::new(a.ports, p))).into();
    for ((port, one), (_, two)) in first.iter().zip(&second) {
        one.exchange(*port, &[1; 1050]);
        two.exchange(*port, &[2; 1]);
        // Moonlight takes 127.0.0.1 for a fast network and asks for packets
        // of 1408 bytes, which no line takes at once.
        let large: Vec<u8> = (0..2000).map(|n| (n % 251) as u8).collect();
        for size in [1160, 1408, 2000] {
            two.exchange(*port, &large[..size]);
        }
        one.exchange(*port, &[3; 100]);
    }
    until("both know that it runs", || {
        a.stream() == Running && b.stream() == Running
    });
    assert_eq!(b.status().settings.line, Line::Auto);
    until("and that it has ended", || {
        a.stream() == Ready && b.stream() == Off
    });
}

#[test]
fn nothing_is_open_unless_allowed() {
    let (a, b) = paired(&[1]);
    let _sunshine = Sunshine::start(b.ports);
    settle();
    assert_eq!(a.stream(), Off);
    let refused = |c: &Computer| {
        TcpStream::connect(c.ports.at(HTTP))
            .is_err_and(|e| e.kind() == ErrorKind::ConnectionRefused)
    };
    assert!(refused(&a));
    // Neither for a partner that does not ask first.
    assert!(visit(&a, &b, |conn| async move {
        conn.closed().await;
        true
    }));

    b.configure(|s| s.stream = true);
    // Nor for one that does not leave when it should.
    let host = &b;
    assert!(visit(&a, &b, |conn| async move {
        settle();
        assert!(conn.close_reason().is_none());
        host.configure(|s| s.stream = false);
        code_of(&conn.closed().await) == u64::from(wire::close::REFUSED)
    }));
    b.configure(|s| s.stream = true);
    until("it is allowed", || answers(a.ports));
    let mut visitor = TcpStream::connect(a.ports.at(HTTP)).unwrap();
    visitor.write_all(b"?").unwrap();
    settle();
    b.configure(|s| s.stream = false);
    visitor
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let ended = match visitor.read(&mut [0; 9]) {
        Ok(n) => n == 0,
        Err(e) => e.kind() == ErrorKind::ConnectionReset,
    };
    assert!(ended, "it ends what was going on");
    until("the ports are closed", || refused(&a));
    assert_eq!(a.stream(), Off);

    b.configure(|s| s.stream = true);
    until("it is allowed again", || answers(a.ports));
    assert!(a.link(LinkRequest::Unpair) == Reply::Done);
    until("nothing is left without a partner", || refused(&a));
}

/// Connects to `b` with the key of `a`, which is offline meanwhile, and
/// returns what `act` finds.
fn visit<F: Future<Output = bool>>(
    a: &Computer,
    b: &Computer,
    act: impl FnOnce(Connection) -> F,
) -> bool {
    visit_as(a.key(), b, act)
}

fn visit_as<F: Future<Output = bool>>(
    key: SecretKey,
    b: &Computer,
    act: impl FnOnce(Connection) -> F,
) -> bool {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(key)
            .relay_mode(RelayMode::Disabled)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap();
        let at = TransportAddr::Ip(b.place.at(1));
        let to = EndpointAddr::from_parts(b.key().public(), [at]);
        let conn = endpoint.connect(to, stream::ALPN).await.unwrap();
        let limit = Duration::from_secs(10);
        let found = tokio::time::timeout(limit, act(conn)).await.unwrap();
        endpoint.close().await;
        found
    })
}

#[test]
fn only_the_streaming_ports_are_open() {
    let (a, b) = ready(&[1]);
    // Next to the ones that are allowed.
    let secret = TcpListener::bind(b.ports.at(47990)).unwrap();
    secret.set_nonblocking(true).unwrap();
    let quiet = UdpSocket::bind(b.ports.at(47990)).unwrap();
    quiet
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    assert!(visit(&a, &b, |conn| async move {
        for port in [47990_u16, 22, 0, u16::MAX] {
            let (mut tx, mut rx) = conn.open_bi().await.unwrap();
            tx.write_all(&port.to_be_bytes()).await.unwrap();
            let end = rx.read(&mut [0; 9]).await;
            assert!(matches!(end, Err(ReadError::Reset(c)) if c == 2_u32.into()));
            let packet = [&port.to_be_bytes()[..], &[0, 1, 65]].concat();
            conn.send_datagram(packet.into()).unwrap();
        }
        for nonsense in [&b""[..], b"a", b"abc"] {
            conn.send_datagram(nonsense.into()).unwrap();
        }
        // Still there.
        conn.open_bi().await.is_ok()
    }));
    assert!(secret.accept().is_err(), "nobody came");
    assert!(quiet.recv(&mut [0; 9]).is_err(), "nothing came");
}

#[test]
fn strangers_cannot_stream() {
    let (_a, b) = ready(&[1]);
    let _sunshine = Sunshine::start(b.ports);
    assert!(visit_as(
        SecretKey::from_bytes(&[9; 32]),
        &b,
        |conn| async move { code_of(&conn.closed().await) == u64::from(wire::close::REFUSED) }
    ));
}

/// Moonlight with a picture that never stops.
struct Picture {
    /// The longest time without a packet, in milliseconds.
    gap: Arc<AtomicU64>,
    arrived: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Picture {
    fn start(ports: Ports) -> Self {
        let player = Player::new(ports, VIDEO);
        player.exchange(VIDEO, b"start");
        let limit = Duration::from_millis(5);
        player.0.set_read_timeout(Some(limit)).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (gap, arrived): (Arc<AtomicU64>, Arc<AtomicU64>) = Default::default();
        let thread = std::thread::spawn({
            let (stop, gap, arrived) = (stop.clone(), gap.clone(), arrived.clone());
            move || {
                let mut last = Instant::now();
                while !stop.load(Ordering::Relaxed) {
                    let _ = player.0.send(&[7; 1000]);
                    if player.hears().is_some() {
                        last = Instant::now();
                        arrived.fetch_add(1, Ordering::Relaxed);
                    }
                    gap.fetch_max(last.elapsed().as_millis() as u64, Ordering::Relaxed);
                }
            }
        });
        Self {
            gap,
            arrived,
            stop,
            thread: Some(thread),
        }
    }

    /// How long it takes from now until something arrives.
    #[track_caller]
    fn is_back(&self, what: &str, limit: u64) {
        let (start, before) = (Instant::now(), self.arrived.load(Ordering::Relaxed));
        while self.arrived.load(Ordering::Relaxed) == before {
            assert!(start.elapsed().as_secs() < 30, "{what}: nothing comes");
            std::thread::sleep(Duration::from_millis(1));
        }
        let time = start.elapsed().as_millis() as u64;
        println!("{what}: back after {time} ms");
        assert!(time < limit, "{what}: back after {time} ms");
        self.gap.store(0, Ordering::Relaxed);
    }

    /// Watches a little longer. Then the picture must not have been still for
    /// more than this since the last time.
    #[track_caller]
    fn went_on(&self, what: &str, limit: u64) {
        std::thread::sleep(Duration::from_millis(1500));
        let longest = self.gap.swap(0, Ordering::Relaxed);
        println!("{what}: {longest} ms");
        assert!(longest < limit, "{what}: {longest} ms without a packet");
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.thread.take().unwrap().join();
    }
}

#[test]
fn a_stream_moves_to_another_line() {
    let (a, b) = ready(&[1, 2]);
    let _sunshine = Sunshine::start(b.ports);
    a.configure(|s| s.line = line(&b, 1));
    until("the first line is used", || a.uses(&line(&b, 1)));
    assert!(answers(a.ports));

    let picture = Picture::start(a.ports);
    picture.went_on("without a change", 300);
    a.configure(|s| s.line = line(&b, 2));
    until("the other line is used", || a.uses(&line(&b, 2)));
    picture.went_on("another line is chosen", 500);
    b.place.leave(2);
    b.net_looks_around();
    until("the first one takes over", || a.uses(&line(&b, 1)));
    picture.went_on("the line ends", 1000);
    assert_eq!(a.stream(), Running);
}

#[test]
fn a_stream_survives_a_line_that_falls_silent() {
    let (a, b, cut) = over_a_road(20_000_000.0, Duration::from_millis(100), &[2]);
    let _sunshine = Sunshine::start(b.ports);
    b.configure(|s| s.stream = true);
    until("both lines work", || a.lines().len() == 2);
    let road = a.lines().into_iter().find(|l| *l != line(&b, 2)).unwrap();
    a.configure(|s| s.line = road.clone());
    until("the road is used", || a.uses(&road));
    until("the stream is ready", || answers(a.ports));
    let picture = Picture::start(a.ports);
    picture.went_on("on the road", 300);
    // Nothing goes over a line that is not chosen any more.
    a.configure(|s| s.line = line(&b, 2));
    until("the other line is used", || a.uses(&line(&b, 2)));
    settle();
    cut.store(true, Ordering::Relaxed);
    picture.went_on("the road is not needed", 300);
    cut.store(false, Ordering::Relaxed);
    a.configure(|s| s.line = road.clone());
    until("the road is used again", || a.uses(&road));
    picture.went_on("on the road again", 500);
    cut.store(true, Ordering::Relaxed);
    until("the other line takes over", || a.uses(&line(&b, 2)));
    // 1.2 seconds until it is noticed, with the pace of these tests.
    picture.went_on("the road falls silent", 2000);
    assert_eq!(a.stream(), Running);
    cut.store(false, Ordering::Relaxed);
    until("the wished one comes back", || a.uses(&road));
    picture.went_on("the road is back", 500);
}

/// A conversation that began before the silence, and ends after it.
struct Talk(TcpStream);

impl Talk {
    fn begin(ports: Ports) -> Self {
        let mut visitor = TcpStream::connect(ports.at(HTTP)).unwrap();
        visitor.write_all(b"before ").unwrap();
        settle();
        Self(visitor)
    }

    #[track_caller]
    fn end(mut self) {
        let limit = Some(Duration::from_secs(8));
        self.0.set_read_timeout(limit).unwrap();
        let mut answer = vec![];
        let result = (self.0.write_all(b"after"))
            .and_then(|()| self.0.shutdown(Shutdown::Write))
            .and_then(|()| self.0.read_to_end(&mut answer));
        assert!(result.is_ok(), "the conversation broke: {result:?}");
        assert!(answer.ends_with(b"before after"), "{} bytes", answer.len());
    }
}

/// Silences the roads for longer than it takes to notice.
fn interrupt(a: &Computer, b: &Computer, cut: &AtomicBool) {
    cut.store(true, Ordering::Relaxed);
    until("both notice", || !a.connected() && !b.connected());
    std::thread::sleep(Duration::from_secs(3));
}

#[test]
fn a_stream_goes_on_at_once_when_the_only_line_comes_back() {
    // Which side decides about two sessions depends on the keys.
    let mut left = vec![true, false];
    while let Some(smaller) = left.last().copied() {
        let (a, b, cut) = over_a_road(20_000_000.0, Duration::from_millis(100), &[]);
        let key = |c: &Computer| *c.key().public().as_bytes();
        if (key(&a) < key(&b)) != smaller {
            continue;
        }
        left.pop();
        let _sunshine = Sunshine::start(b.ports);
        b.configure(|s| s.stream = true);
        until("the stream is ready", || answers(a.ports));
        let picture = Picture::start(a.ports);
        picture.went_on("before", 300);
        let talk = Talk::begin(a.ports);
        interrupt(&a, &b, &cut);
        cut.store(false, Ordering::Relaxed);
        picture.is_back("the road", 500);
        until("connected again", || a.connected() && b.connected());
        // Meanwhile a session that was dialled in the silence replaces the old
        // one.
        for _ in 0..3 {
            picture.went_on("afterwards", 500);
        }
        talk.end();
    }
}

#[test]
fn a_stream_goes_on_when_all_lines_come_back() {
    let roads = (20_000_000.0, Duration::from_millis(100));
    let (a, b, cut) = over_roads(&[1, 2], roads.0, roads.1, &[]);
    let _sunshine = Sunshine::start(b.ports);
    b.configure(|s| s.stream = true);
    until("both lines work", || a.lines().len() == 2);
    until("the stream is ready", || answers(a.ports));
    let picture = Picture::start(a.ports);
    picture.went_on("before", 300);
    let talk = Talk::begin(a.ports);
    interrupt(&a, &b, &cut);
    cut.store(false, Ordering::Relaxed);
    picture.is_back("two roads", 500);
    talk.end();
    until("both lines work again", || a.lines().len() == 2);
    picture.went_on("afterwards", 500);
}

/// More is on its way than the connection allows when the road falls silent.
#[test]
fn a_heavy_picture_comes_back_soon() {
    let (a, b, cut) = over_a_road(20_000_000.0, Duration::from_millis(100), &[]);
    let web = TcpListener::bind(b.ports.at(HTTP)).unwrap();
    std::thread::spawn(move || {
        while let Ok((visitor, _)) = web.accept() {
            std::thread::spawn(move || echo(visitor, HTTP));
        }
    });
    b.configure(|s| s.stream = true);
    until("the stream is ready", || answers(a.ports));
    let sunshine = UdpSocket::bind(b.ports.at(VIDEO)).unwrap();
    let limit = Some(Duration::from_millis(5));
    sunshine.set_read_timeout(limit).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let camera = std::thread::spawn({
        let stop = stop.clone();
        move || {
            let (mut to, mut word) = (None, [0; 2048]);
            while !stop.load(Ordering::Relaxed) {
                if let Ok((_, from)) = sunshine.recv_from(&mut word) {
                    to = Some(from);
                }
                // 10 MB in a second.
                for _ in 0..50 {
                    let _ = to.map(|to| sunshine.send_to(&[1; 1050], to));
                }
            }
        }
    });
    let player = Player::new(a.ports, VIDEO);
    let begin = Instant::now();
    while player.hears().is_none() {
        assert!(begin.elapsed().as_secs() < 10);
        let _ = player.0.send(b"start");
    }
    std::thread::sleep(Duration::from_secs(1));
    let talk = Talk::begin(a.ports);
    interrupt(&a, &b, &cut);
    player.0.set_read_timeout(limit).unwrap();
    while player.hears().is_some() {}
    cut.store(false, Ordering::Relaxed);
    let begin = Instant::now();
    while player.hears().is_none() {
        // Like Moonlight, which goes on talking.
        let _ = player.0.send(b"still here");
        assert!(begin.elapsed().as_secs() < 30);
    }
    let time = begin.elapsed();
    println!("a heavy picture: back after {} ms", time.as_millis());
    stop.store(true, Ordering::Relaxed);
    camera.join().unwrap();
    talk.end();
    // The connection tries again about every 2 seconds.
    assert!(time < Duration::from_millis(3500), "{time:?}");
}

#[test]
fn a_partner_that_restarts_during_the_silence_is_found() {
    let (a, mut b, cut) = over_a_road(20_000_000.0, Duration::from_millis(100), &[]);
    let _sunshine = Sunshine::start(b.ports);
    b.configure(|s| s.stream = true);
    until("the stream is ready", || answers(a.ports));
    let picture = Picture::start(a.ports);
    picture.went_on("before", 300);
    cut.store(true, Ordering::Relaxed);
    until("it is noticed", || !a.connected());
    // Nobody hears the farewell.
    b.stop();
    b.start();
    cut.store(false, Ordering::Relaxed);
    picture.is_back("a restarted partner", 3000);
    until("connected again", || a.connected() && b.connected());
    picture.went_on("afterwards", 500);
}

/// The program goes on there, but its connections do not.
#[test]
fn a_partner_that_changes_its_network_during_the_silence_is_found() {
    let (a, b, cut) = over_a_road(20_000_000.0, Duration::from_millis(100), &[]);
    let _sunshine = Sunshine::start(b.ports);
    b.configure(|s| s.stream = true);
    until("the stream is ready", || answers(a.ports));
    let picture = Picture::start(a.ports);
    picture.went_on("before", 300);
    cut.store(true, Ordering::Relaxed);
    until("it is noticed", || !a.connected());
    let grounds = std::mem::take(&mut *b.place.grounds.lock().unwrap());
    b.net_looks_around();
    settle();
    *b.place.grounds.lock().unwrap() = grounds;
    b.net_looks_around();
    cut.store(false, Ordering::Relaxed);
    picture.is_back("a partner elsewhere", 6000);
    until("connected again", || a.connected() && b.connected());
    picture.went_on("afterwards", 500);
}

#[test]
fn a_taken_port_is_named() {
    let (a, b) = paired(&[1]);
    let other = UdpSocket::bind(a.ports.at(CONTROL)).unwrap();
    let _sunshine = Sunshine::start(b.ports);
    b.configure(|s| s.stream = true);
    until("it says which one", || a.stream() == Taken(CONTROL));
    let closed = TcpStream::connect(a.ports.at(HTTP)).is_err();
    assert!(closed, "all or nothing");
    drop(other);
    until("it works when the port is free", || answers(a.ports));
    assert_eq!(a.stream(), Ready);
}

#[test]
fn a_host_that_does_not_run_is_mentioned() {
    let (a, b) = ready(&[1]);
    assert!(!answers(a.ports));
    until("nobody is there", || a.stream() == NoHost);
    let _sunshine = Sunshine::start(b.ports);
    assert!(answers(a.ports));
    until("it runs now", || a.stream() == Ready);
}

#[test]
fn a_host_that_starts_late_is_noticed() {
    // By any sign of it, also by a conversation that ends badly.
    let signs: [fn(Ports); 2] = [
        |ports| Player::new(ports, CONTROL).exchange(CONTROL, b"hello"),
        |ports| {
            let mut visitor = TcpStream::connect(ports.at(HTTP)).unwrap();
            visitor.write_all(b"?").unwrap();
            std::thread::sleep(Duration::from_millis(500));
            let now = Some(Duration::ZERO);
            rustix::net::sockopt::set_socket_linger(&visitor, now).unwrap();
        },
    ];
    for sign in signs {
        let (a, b) = ready(&[1]);
        assert!(!answers(a.ports));
        until("nobody is there", || a.stream() == NoHost);
        let _sunshine = Sunshine::start(b.ports);
        sign(a.ports);
        until("it is noticed", || a.stream() == Ready);
    }
}

/// Carries packets between two sockets. One of those with a size like this
/// waits until another one has passed it. The first is number 1.
fn mixed_up_road(sizes: Range<usize>, waits: usize, until: usize) -> (SocketAddr, UdpSocket) {
    let near = UdpSocket::bind("[::1]:0").unwrap();
    let far = UdpSocket::bind("127.0.0.1:0").unwrap();
    let (at, there) = (near.local_addr().unwrap(), far.try_clone().unwrap());
    let back = near.try_clone().unwrap();
    let from: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
    let sender = from.clone();
    std::thread::spawn(move || {
        let (mut packet, mut late, mut count) = ([0; 2048], vec![], 0);
        while let Ok((n, at)) = near.recv_from(&mut packet) {
            *sender.lock().unwrap() = Some(at);
            if sizes.contains(&n) {
                count += 1;
                if count == waits {
                    late = packet[..n].to_vec();
                    continue;
                }
                if count == until {
                    let _ = far.send(&late);
                }
            }
            let _ = far.send(&packet[..n]);
        }
    });
    let answers = there.try_clone().unwrap();
    std::thread::spawn(move || {
        let mut packet = [0; 2048];
        loop {
            if let (Ok(n), Some(to)) = (answers.recv(&mut packet), *from.lock().unwrap()) {
                let _ = back.send_to(&packet[..n], to);
            }
        }
    });
    (at, there)
}

/// Tailscale delivers whole batches of packets in the wrong order. The first
/// thousand are left alone, because somewhere among them the keys change once,
/// and old keys are not kept for so long.
#[tokio::test]
async fn packets_that_arrive_late_are_not_lost() {
    let open = async |n: u8, at: &str| {
        let ground = Ground::Tunnel(at.parse().unwrap());
        let key = SecretKey::from_bytes(&[n; 32]);
        ground::open(&ground, &key, &Reach::Given).await.unwrap()
    };
    let (here, there) = (open(1, "[::1]:0").await, open(2, "127.0.0.1:0").await);
    let (road, end) = mixed_up_road(900..1000, 1500, 2000);
    end.connect(there.bound_sockets()[0]).unwrap();
    let to = EndpointAddr::from_parts(there.id(), [TransportAddr::Ip(road)]);
    let accepted = async { there.accept().await.unwrap().await.unwrap() };
    let (conn, other) = tokio::join!(here.connect(to, stream::ALPN), accepted);
    let conn = conn.unwrap();
    let (mut arrived, mut last) = (vec![false; 2500], 0);
    let mut late = 0;
    let mut take = |packet: bytes::Bytes| {
        let n = usize::from(u16::from_be_bytes([packet[0], packet[1]]));
        assert!(!std::mem::replace(&mut arrived[n], true), "{n} came twice");
        late = late.max(last - n.min(last));
        last = last.max(n);
    };
    for n in 0..2500_u16 {
        let packet = [&n.to_be_bytes()[..], &[7; 900]].concat();
        conn.send_datagram(packet.into()).unwrap();
        let wait = Duration::from_micros(if n % 10 == 9 { 2000 } else { 0 });
        while let Ok(packet) = tokio::time::timeout(wait, other.read_datagram()).await {
            take(packet.unwrap());
        }
    }
    let rest = Duration::from_millis(500);
    while let Ok(packet) = tokio::time::timeout(rest, other.read_datagram()).await {
        take(packet.unwrap());
    }
    let missing: Vec<_> = (0..2500).filter(|n| !arrived[*n]).collect();
    assert!(missing.is_empty(), "{missing:?}");
    assert!(late > 400, "the road is not mixed up: {late}");
}

#[test]
fn a_restarted_partner_goes_on() {
    let (mut a, mut b) = ready(&[1]);
    let _sunshine = Sunshine::start(b.ports);
    let player = Player::new(a.ports, CONTROL);
    player.exchange(CONTROL, b"one");
    b.stop();
    b.start();
    until("it answers again", || answers(a.ports));
    player.exchange(CONTROL, b"two");
    a.stop();
    a.start();
    until("the ports are open again", || answers(a.ports));
    player.exchange(CONTROL, b"three");
}

#[test]
fn more_than_the_line_takes_is_dropped() {
    let (a, b) = ready(&[1]);
    let sunshine = UdpSocket::bind(b.ports.at(VIDEO)).unwrap();
    let web = TcpListener::bind(b.ports.at(HTTP)).unwrap();
    std::thread::spawn(move || {
        while let Ok((visitor, _)) = web.accept() {
            std::thread::spawn(move || echo(visitor, HTTP));
        }
    });
    let player = Player::new(a.ports, VIDEO);
    // Without a connection, the first ones are lost.
    let mut from = None;
    sunshine
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    while from.is_none() {
        player.0.send(b"start").unwrap();
        from = sunshine.recv_from(&mut [0; 9]).ok().map(|(_, from)| from);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let flood = std::thread::spawn({
        let stop = stop.clone();
        move || {
            while !stop.load(Ordering::Relaxed) {
                let _ = sunshine.send_to(&[1; 1050], from.unwrap());
            }
        }
    });
    let start = Instant::now();
    std::thread::sleep(Duration::from_millis(500));
    b.copy_text("on the way");
    let begin = Instant::now();
    until("a copy arrives", || a.received().len() == 1);
    println!("a copy during a flood took {:?}", begin.elapsed());
    assert!(begin.elapsed() < Duration::from_secs(2));
    assert!(answers(a.ports), "other ports work too");
    assert!(player.hears().is_some(), "some of it arrives");
    while start.elapsed() < Duration::from_secs(3) {
        assert!(a.connected() && b.connected());
        std::thread::sleep(Duration::from_millis(50));
    }
    stop.store(true, Ordering::Relaxed);
    flood.join().unwrap();
}
