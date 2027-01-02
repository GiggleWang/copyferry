//! Two computers on this one, with a fake clipboard each. All sockets are
//! bound to 127.0.0.1 and nothing outside is contacted.

mod streams;

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use copyferry_core::clipboard::{ClipEvent, FakeClipboard};
use copyferry_core::content::{self, Content};
use copyferry_core::link::TransferState::{self, Cancelled, Done, Failed, Running as Moving};
use copyferry_core::link::{Line, Link, LinkRequest, LinkSettings, LinkStatus, Transfer};
use copyferry_core::protocol::{Host, Reply, Request};
use copyferry_core::service::Service;
use iroh::endpoint::{Connection, ConnectionError, Endpoint, presets};
use iroh::{EndpointAddr, RelayMode, SecretKey, TransportAddr};
use tempfile::TempDir;

use crate::code::Code;
use crate::ground::{Ground, Surroundings};
use crate::hub::Pace;
use crate::identity::identity;
use crate::stream::Ports;
use crate::wire::{self, About, Hello, Lines, Message};
use crate::{Net, Options};

/// Which network each port belongs to. The same number is the same network.
type Networks = Arc<Mutex<HashMap<u16, usize>>>;

const CARD: usize = 0;

/// Not from the range of the system, which would give a port that is free for a
/// moment to somebody else.
fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let base = 20_000 + (std::process::id() % 20) as u16 * 500;
    loop {
        let port = base + NEXT.fetch_add(1, Ordering::Relaxed) % 500;
        if UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
            return port;
        }
    }
}

#[derive(Clone)]
struct Place {
    networks: Networks,
    grounds: Arc<Mutex<Vec<(usize, Ground)>>>,
}

impl Place {
    fn new(networks: &Networks, of: &[usize]) -> Self {
        let place = Self {
            networks: networks.clone(),
            grounds: Arc::default(),
        };
        of.iter().for_each(|n| place.join(*n));
        place
    }

    fn join(&self, network: usize) {
        self.join_at(network, free_port());
    }

    fn join_at(&self, network: usize, port: u16) {
        self.networks.lock().unwrap().insert(port, network);
        let at = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        let ground = match network {
            CARD => Ground::Card {
                v4: Some(at),
                v6: None,
            },
            _ => Ground::Tunnel(at.into()),
        };
        self.grounds.lock().unwrap().push((network, ground));
    }

    fn leave(&self, network: usize) {
        self.grounds.lock().unwrap().retain(|(n, _)| *n != network);
    }

    fn at(&self, network: usize) -> SocketAddr {
        let grounds = self.grounds.lock().unwrap();
        match grounds.iter().find(|(n, _)| *n == network).unwrap().1 {
            Ground::Card { v4, .. } => v4.unwrap().into(),
            Ground::Tunnel(at) => at,
        }
    }
}

impl Surroundings for Place {
    fn grounds(&self) -> Vec<Ground> {
        let grounds = self.grounds.lock().unwrap();
        grounds.iter().map(|(_, g)| g.clone()).collect()
    }

    fn towards(&self, to: SocketAddr) -> Option<Ground> {
        let network = *self.networks.lock().unwrap().get(&to.port())?;
        let grounds = self.grounds.lock().unwrap();
        let found = grounds.iter().find(|(n, _)| *n == network);
        found.map(|(_, g)| g.clone())
    }
}

struct Computer {
    name: &'static str,
    dir: TempDir,
    place: Place,
    /// Where the ports for streams are.
    ports: Ports,
    running: Option<Running>,
}

struct Running {
    service: Service,
    net: Arc<Net>,
    events: Sender<ClipEvent>,
    written: Arc<Mutex<Vec<Content>>>,
}

fn quick() -> Pace {
    Pace {
        ping: Duration::from_millis(200),
        patience: Duration::from_secs(1),
        silence: Duration::from_secs(6),
        retries: &[50, 100, 200],
        wish: Duration::from_millis(300),
        look: Duration::from_secs(1),
        stream: Duration::from_millis(200),
    }
}

impl Computer {
    fn new(name: &'static str, networks: &Networks, of: &[usize]) -> Self {
        let mut computer = Self {
            name,
            dir: tempfile::tempdir().unwrap(),
            place: Place::new(networks, of),
            ports: streams::free_ports(),
            running: None,
        };
        computer.start();
        computer
    }

    fn start(&mut self) {
        let (tx, rx) = channel();
        let clipboard = FakeClipboard::default();
        let written = clipboard.written.clone();
        let service = Service::start(
            self.dir.path(),
            Host::Daemon,
            Box::new(move |events| {
                tx.send(events).unwrap();
                Box::new(clipboard)
            }),
            || {},
        );
        let service = service.unwrap();
        let options = Options {
            name: self.name.into(),
            surroundings: Box::new(self.place.clone()),
            public: false,
            pace: quick(),
            downloads: Some(self.downloads()),
            ports: self.ports,
        };
        let net = Net::start(self.dir.path(), service.inlet(), options);
        service.attach(net.clone());
        self.running = Some(Running {
            service,
            net,
            events: rx.recv().unwrap(),
            written,
        });
    }

    fn stop(&mut self) {
        let running = self.running.take().unwrap();
        let start = Instant::now();
        running.net.stop();
        running.service.stop().unwrap();
        assert!(start.elapsed() < Duration::from_secs(2), "stops quickly");
    }

    fn on(&self) -> &Running {
        self.running.as_ref().unwrap()
    }

    fn link(&self, r: LinkRequest) -> Reply {
        self.on().service.handle(Request::Link(r))
    }

    fn status(&self) -> LinkStatus {
        self.on().net.status()
    }

    fn net_looks_around(&self) {
        self.on().net.look_around();
    }

    fn code(&self) -> String {
        match self.link(LinkRequest::PairCode) {
            Reply::Text(code) => code,
            other => panic!("{}", explain(&other)),
        }
    }

    fn pair(&self, code: &str) -> Reply {
        self.link(LinkRequest::Pair { code: code.into() })
    }

    fn configure(&self, change: impl FnOnce(&mut LinkSettings)) {
        let mut settings = self.status().settings;
        change(&mut settings);
        assert!(self.link(LinkRequest::Configure(settings)) == Reply::Done);
    }

    fn copy(&self, content: &Content) {
        let event = ClipEvent::Copied {
            content: content.clone(),
            app: None,
        };
        self.on().events.send(event).unwrap();
    }

    fn copy_text(&self, s: &str) {
        self.copy(&text(s));
    }

    /// What the channel put on the clipboard.
    fn received(&self) -> Vec<Content> {
        self.on().written.lock().unwrap().clone()
    }

    fn history(&self) -> usize {
        match self.on().service.handle(Request::List { limit: 1000 }) {
            Reply::Entries(e) => e.len(),
            other => panic!("{}", explain(&other)),
        }
    }

    /// What a person would paste now.
    fn latest(&self) -> String {
        match self.on().service.handle(Request::List { limit: 1 }) {
            Reply::Entries(e) => e[0].preview.clone(),
            other => panic!("{}", explain(&other)),
        }
    }

    fn lines(&self) -> Vec<Line> {
        self.status().lines.into_iter().map(|l| l.line).collect()
    }

    fn uses(&self, line: &Line) -> bool {
        self.status().active.is_some_and(|a| a.line == *line)
    }

    fn connected(&self) -> bool {
        self.status().active.is_some()
    }

    fn downloads(&self) -> PathBuf {
        self.dir.path().join("downloads")
    }

    /// What is in the downloads folder, hidden files too.
    fn files(&self) -> Vec<String> {
        let Ok(all) = std::fs::read_dir(self.downloads()) else {
            return vec![];
        };
        let name = |e: std::io::Result<std::fs::DirEntry>| e.unwrap().file_name();
        let mut all: Vec<_> = all.map(|e| name(e).into_string().unwrap()).collect();
        all.sort();
        all
    }

    /// Makes a file to send.
    fn file(&self, name: &str, content: &[u8]) -> PathBuf {
        let dir = self.dir.path().join("out");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), content).unwrap();
        dir.join(name)
    }

    /// Makes a file that takes a while, but no space.
    fn long_file(&self, name: &str) -> PathBuf {
        let path = self.file(name, b"");
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_len(4 << 30).unwrap();
        path
    }

    fn try_send(&self, files: &[&Path]) -> Reply {
        let path = |p: &&Path| p.to_str().unwrap().to_owned();
        self.link(LinkRequest::Send {
            paths: files.iter().map(path).collect(),
        })
    }

    #[track_caller]
    fn send(&self, files: &[&Path]) -> Vec<u64> {
        match self.try_send(files) {
            Reply::Sending(ids) => ids,
            other => panic!("{}", explain(&other)),
        }
    }

    fn cancel(&self, id: u64) {
        assert!(self.link(LinkRequest::Cancel { ids: vec![id] }) == Reply::Done);
    }

    fn transfers(&self) -> Vec<Transfer> {
        self.status().transfers
    }

    /// The states of all transfers, oldest first.
    fn states(&self) -> Vec<TransferState> {
        self.transfers().iter().map(|t| t.state).collect()
    }

    /// Whether the first transfer has begun to move.
    fn moves(&self) -> bool {
        let all = self.transfers();
        all.first().is_some_and(|t| t.state == Moving && t.done > 0)
    }

    fn key(&self) -> SecretKey {
        identity(self.dir.path()).unwrap()
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        if let Some(r) = &self.running {
            r.net.stop();
        }
    }
}

fn explain(r: &Reply) -> String {
    match r {
        Reply::Error(e) => e.clone(),
        Reply::Done => "done".into(),
        _ => "something else".into(),
    }
}

fn error(r: &Reply) -> &str {
    match r {
        Reply::Error(e) => e,
        _ => panic!("no error"),
    }
}

fn text(s: &str) -> Content {
    content::text(s.into()).unwrap()
}

/// Does not compress, so that it takes a while.
fn picture(side: u32) -> Content {
    let mut bmp = Vec::new();
    let size = side * side * 4;
    bmp.extend(b"BM");
    bmp.extend((54 + size).to_le_bytes());
    bmp.extend([0; 4]);
    bmp.extend(54u32.to_le_bytes());
    bmp.extend(40u32.to_le_bytes());
    bmp.extend(side.to_le_bytes());
    bmp.extend(side.to_le_bytes());
    bmp.extend(1u16.to_le_bytes());
    bmp.extend(32u16.to_le_bytes());
    bmp.extend([0; 24]);
    let mut x = 1u32;
    bmp.extend((0..size).map(|_| {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (x >> 24) as u8
    }));
    content::image(&bmp).unwrap()
}

#[track_caller]
fn until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Long enough for anything on its way to arrive.
fn settle() {
    std::thread::sleep(Duration::from_millis(400));
}

fn line(c: &Computer, network: usize) -> Line {
    Line::Address(c.place.at(network).to_string())
}

/// Two computers that share these networks, paired and connected on all.
fn paired(of: &[usize]) -> (Computer, Computer) {
    let networks = Networks::default();
    let a = Computer::new("a", &networks, of);
    let b = Computer::new("b", &networks, of);
    let reply = b.pair(&a.code());
    assert!(reply == Reply::Done, "{}", explain(&reply));
    until("connected", || {
        a.status().lines.len() == of.len() && b.status().lines.len() == of.len()
    });
    (a, b)
}

// Pairing

#[test]
fn a_code_pairs_two_computers_for_good() {
    let (mut a, mut b) = paired(&[1]);
    assert_eq!(a.status().peer.unwrap().name, "b");
    assert_eq!(b.status().peer.unwrap().name, "a");
    assert_eq!(a.status().peer.unwrap().id, b.key().public().to_string());
    a.stop();
    until("b notices", || !b.connected());
    b.stop();
    b.start();
    a.start();
    until("again", || a.connected() && b.connected());
}

#[test]
fn a_code_works_once_and_not_for_long() {
    let networks = Networks::default();
    let [a, b, c] = ["a", "b", "c"].map(|n| Computer::new(n, &networks, &[1]));
    let first = a.code();
    let code = a.code();
    assert!(error(&b.pair(&first)).contains("重新生成"), "replaced");
    assert!(b.pair(&code) == Reply::Done);
    assert!(error(&c.pair(&code)).contains("重新生成"), "used");
    assert_eq!(a.status().peer.unwrap().name, "b");
    assert!(c.status().peer.is_none());

    let code = a.code();
    a.on().net.age_offer();
    assert!(error(&c.pair(&code)).contains("重新生成"), "expired");
    assert!(b.pair(&a.code()) == Reply::Done, "again with the same one");
}

#[test]
fn useless_codes_are_explained() {
    let networks = Networks::default();
    let a = Computer::new("a", &networks, &[1]);
    assert!(error(&a.pair("copyferry-abc")).contains("配对码"));
    assert!(error(&a.pair(&a.code())).contains("这台电脑"));
}

#[test]
fn a_new_partner_replaces_the_old_one() {
    let networks = Networks::default();
    let [a, b, c] = ["a", "b", "c"].map(|n| Computer::new(n, &networks, &[1]));
    assert!(b.pair(&a.code()) == Reply::Done);
    until("connected", || a.connected() && b.connected());
    assert!(c.pair(&a.code()) == Reply::Done);
    until("changed", || {
        a.status().peer.is_some_and(|p| p.name == "c") && b.status().peer.is_none()
    });
    until("connected", || a.connected() && c.connected());
    a.copy_text("for c");
    until("arrives", || c.received().len() == 1);
    assert!(b.received().is_empty());
}

#[test]
fn unpairing_reaches_the_other_side() {
    let (a, b) = paired(&[1, 2]);
    assert!(a.link(LinkRequest::Unpair) == Reply::Done);
    until("both", || {
        a.status().peer.is_none() && b.status().peer.is_none()
    });
    assert!(b.status().trouble.unwrap().contains("取消了配对"));
    settle();
    assert!(!a.connected() && !b.connected());
    a.copy_text("private");
    settle();
    assert!(b.received().is_empty());
}

#[test]
fn unpairing_while_the_other_side_is_away() {
    let (a, mut b) = paired(&[1]);
    b.stop();
    assert!(a.link(LinkRequest::Unpair) == Reply::Done);
    b.start();
    // Nobody listens there any more.
    settle();
    assert!(!b.connected() && b.status().peer.is_some());
    // Until it is ready to be paired again. A dial that was under way keeps
    // the usual port for a moment.
    until("free", || UdpSocket::bind(a.place.at(1)).is_ok());
    a.code();
    until("explained", || {
        b.status().trouble.is_some_and(|t| t.contains("重新配对"))
    });
}

// Strangers and partners that misbehave

type Control = (iroh::endpoint::SendStream, Lines);

struct Stranger {
    runtime: tokio::runtime::Runtime,
    endpoint: Endpoint,
}

impl Stranger {
    fn new(key: SecretKey) -> Self {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let endpoint = runtime.block_on(async {
            Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .secret_key(key)
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")
                .unwrap()
                .bind()
                .await
                .unwrap()
        });
        Self { runtime, endpoint }
    }

    fn connect(&self, to: &Computer, network: usize) -> Connection {
        let at = TransportAddr::Ip(to.place.at(network));
        let addr = EndpointAddr::from_parts(to.key().public(), [at]);
        let connect = self.endpoint.connect(addr, wire::ALPN);
        self.runtime.block_on(connect).unwrap()
    }

    fn connect_for_files(&self, to: &Computer, network: usize) -> Connection {
        let at = TransportAddr::Ip(to.place.at(network));
        let addr = EndpointAddr::from_parts(to.key().public(), [at]);
        let connect = self.endpoint.connect(addr, crate::files::ALPN);
        self.runtime.block_on(connect).unwrap()
    }

    /// Offers a file with this body and returns the last answer.
    fn offer(&self, conn: &Connection, offer: &str, body: &[u8]) -> Option<String> {
        self.runtime.block_on(async {
            let (mut tx, rx) = conn.open_bi().await.ok()?;
            let mut rx = Lines::new(rx);
            tx.write_all(offer.as_bytes()).await.ok()?;
            tx.write_all(b"\n").await.ok()?;
            let first: serde_json::Value = wire::read(&mut rx).await?;
            if first["why"].is_string() {
                return Some(first["why"].as_str()?.to_owned());
            }
            if first["saved"] == true {
                return Some("saved".into());
            }
            let _ = tx.write_all(body).await;
            let _ = tx.finish();
            let last: serde_json::Value = wire::read(&mut rx).await?;
            Some(last["why"].as_str().unwrap_or("saved").to_owned())
        })
    }

    /// Everything the other side says before it ends the connection.
    fn listen(&self, conn: &Connection, hello: Option<&Hello>) -> (Vec<u8>, ConnectionError) {
        self.runtime.block_on(async {
            let mut heard = Vec::new();
            if let Ok((mut tx, mut rx)) = conn.open_bi().await {
                if let Some(hello) = hello {
                    wire::write(&mut tx, hello).await;
                }
                while let Ok(Some(chunk)) = rx.read_chunk(1000).await {
                    heard.extend_from_slice(&chunk);
                }
            }
            (heard, conn.closed().await)
        })
    }

    /// Introduces itself like a computer that is paired.
    fn enter(&self, conn: &Connection) -> Control {
        self.enter_as(conn, &about("evil"))
    }

    fn enter_as(&self, conn: &Connection, who: &About) -> Control {
        let hello = Hello {
            version: wire::VERSION,
            secret: None,
        };
        self.introduce(conn, hello, who)
    }

    fn introduce(&self, conn: &Connection, hello: Hello, who: &About) -> Control {
        self.runtime.block_on(async {
            let (mut tx, rx) = conn.open_bi().await.unwrap();
            let mut rx = Lines::new(rx);
            wire::write(&mut tx, &hello).await.unwrap();
            wire::write(&mut tx, who).await.unwrap();
            wire::read::<Hello>(&mut rx).await.unwrap();
            wire::read::<About>(&mut rx).await.unwrap();
            (tx, rx)
        })
    }

    /// Enters a code of this computer, which then has no other partner.
    fn join(&self, to: &Computer, network: usize) -> (Connection, Control) {
        let code = Code::parse(&to.code()).unwrap();
        let conn = self.connect(to, network);
        let hello = Hello {
            version: wire::VERSION,
            secret: Some(code.secret),
        };
        let control = self.introduce(&conn, hello, &about("other"));
        (conn, control)
    }

    /// Asks whether the other side is there, and waits for the answer.
    fn ask(&self, control: &mut Control) -> Option<()> {
        self.runtime.block_on(async {
            wire::write(&mut control.0, &Message::Ping).await?;
            while !matches!(wire::read(&mut control.1).await?, Message::Pong) {}
            Some(())
        })
    }

    /// Introduces itself and answers when asked whether it is there.
    fn stay(&self, conn: &Connection) {
        self.stay_as(conn, &about("evil"));
    }

    fn stay_as(&self, conn: &Connection, who: &About) {
        let (mut tx, mut rx) = self.enter_as(conn, who);
        self.runtime.spawn(async move {
            while let Some(message) = wire::read(&mut rx).await {
                if matches!(message, Message::Ping) {
                    wire::write(&mut tx, &Message::Pong).await;
                }
            }
        });
    }

    fn send(&self, conn: &Connection, bytes: &[u8]) {
        self.runtime.block_on(async {
            let mut tx = conn.open_uni().await.unwrap();
            // The other side may stop reading.
            let _ = tx.write_all(bytes).await;
            let _ = tx.finish();
            let _ = tx.stopped().await;
        });
    }
}

fn about(name: &str) -> About {
    About {
        name: name.into(),
        run: 1,
        edition: 1,
        addresses: vec![],
        direct: vec![],
        relay: None,
        text: true,
        images: true,
        files: true,
        stream: false,
    }
}

fn code_of(e: &ConnectionError) -> u64 {
    match e {
        ConnectionError::ApplicationClosed(c) => c.error_code.into_inner(),
        other => panic!("{other}"),
    }
}

#[test]
fn strangers_learn_nothing() {
    let (a, _b) = paired(&[1]);
    let stranger = Stranger::new(SecretKey::from_bytes(&[1; 32]));
    let hello = |version, secret| Hello { version, secret };
    let ask = |h: &Hello| {
        let conn = stranger.connect(&a, 1);
        let (heard, end) = stranger.listen(&conn, Some(h));
        assert!(heard.is_empty(), "{}", heard.len());
        assert_eq!(code_of(&end), u64::from(wire::close::REFUSED));
        let ConnectionError::ApplicationClosed(c) = end else {
            unreachable!()
        };
        assert!(c.reason.is_empty());
    };
    ask(&hello(1, None));
    ask(&hello(99, None));
    // Also while a code is out.
    let code = Code::parse(&a.code()).unwrap();
    let mut wrong = code.secret;
    wrong[15] ^= 1;
    ask(&hello(1, None));
    ask(&hello(99, Some(wrong)));
    ask(&hello(1, Some(wrong)));
    assert_eq!(a.status().peer.unwrap().name, "b");
}

#[test]
fn silent_strangers_do_not_keep_others_out() {
    let networks = Networks::default();
    let a = Computer::new("a", &networks, &[1]);
    let b = Computer::new("b", &networks, &[1]);
    let code = a.code();
    let stranger = Stranger::new(SecretKey::from_bytes(&[1; 32]));
    // They say nothing, in the hope to be waited for.
    let silent: Vec<_> = (0..20)
        .filter_map(|_| {
            let at = TransportAddr::Ip(a.place.at(1));
            let addr = EndpointAddr::from_parts(a.key().public(), [at]);
            let connect = stranger.endpoint.connect(addr, wire::ALPN);
            stranger.runtime.block_on(connect).ok()
        })
        .collect();
    assert!(silent.len() <= 8, "{}", silent.len());
    let gone = |c: &Connection| c.close_reason().is_some();
    until("sent away", || silent.iter().all(gone));
    // A paired computer that is only slow must not be told to pair again.
    for c in &silent {
        assert_eq!(code_of(&c.close_reason().unwrap()), 0);
    }
    assert!(b.pair(&code) == Reply::Done);
}

#[test]
fn another_version_is_explained_on_both_sides() {
    let (a, mut b) = paired(&[1]);
    b.stop();
    let other = Stranger::new(b.key());
    let conn = other.connect(&a, 1);
    let hello = Hello {
        version: wire::VERSION + 1,
        secret: None,
    };
    let (_, end) = other.listen(&conn, Some(&hello));
    assert_eq!(code_of(&end), u64::from(wire::close::VERSION));
    let ConnectionError::ApplicationClosed(c) = end else {
        unreachable!()
    };
    assert_eq!(c.reason, wire::VERSION.to_string().as_bytes());
    until("explained", || {
        a.status()
            .trouble
            .is_some_and(|t| t.contains("这台电脑上的 copyferry 需要更新"))
    });
}

#[test]
fn damaged_content_costs_nothing_but_itself() {
    let (a, mut b) = paired(&[1]);
    b.stop();
    until("a is alone", || !a.connected());
    let evil = Stranger::new(b.key());
    let conn = evil.connect(&a, 1);
    evil.stay(&conn);
    until("a believes it", || a.connected());

    let clip = |seq: u64, kind: &str, size: u64, body: &[u8]| {
        let mut all =
            format!(r#"{{"seq":{seq},"after":0,"kind":"{kind}","size":{size}}}"#).into_bytes();
        all.push(b'\n');
        all.extend(body);
        evil.send(&conn, &all);
    };
    let Content::Image(real) = picture(100) else {
        unreachable!()
    };
    // Claims 60000 x 60000 pixels.
    let mut huge = real.png.clone();
    huge[16..24].copy_from_slice(&[0, 0, 0xea, 0x60, 0, 0, 0xea, 0x60]);
    clip(1, "text", 1 << 60, b"x");
    clip(2, "text", 2 << 20, &vec![b'a'; 2 << 20]);
    clip(3, "text", 0, b"");
    clip(4, "text", 5, b"abc");
    clip(5, "text", 3, b"abcdef");
    clip(6, "text", 2, &[0xff, 0xfe]);
    clip(7, "image", huge.len() as u64, &huge);
    clip(8, "image", 9, b"no image!");
    clip(9, "film", 1, b"x");
    evil.send(&conn, b"no json\n");
    evil.send(&conn, &vec![b'x'; 100_000]);
    evil.send(&conn, b"");
    settle();
    assert!(a.received().is_empty());
    clip(20, "text", 4, b"good");
    until("still works", || a.received() == [text("good")]);
    clip(20, "text", 5, b"twice");
    clip(19, "text", 5, b"older");
    settle();
    assert_eq!(a.received().len(), 1);
    assert_eq!(a.history(), 1);
    assert!(conn.close_reason().is_none());
}

#[test]
fn a_flood_of_messages_ends_only_that_connection() {
    let (a, mut b) = paired(&[1]);
    b.stop();
    let evil = Stranger::new(b.key());
    let conn = evil.connect(&a, 1);
    let (mut tx, _rx) = evil.enter(&conn);
    evil.runtime.block_on(async {
        // Never reads the answers.
        for _ in 0..20_000 {
            if wire::write(&mut tx, &Message::Ping).await.is_none() {
                break;
            }
        }
        let _ = tx.write_all(&vec![b'x'; 100_000]).await;
    });
    until("ended", || conn.close_reason().is_some());
    b.start();
    until("the real one is back", || a.connected() && b.connected());
}

// Lines

#[test]
fn another_line_takes_over() {
    let (a, b) = paired(&[1, 2]);
    a.configure(|s| s.line = line(&b, 1));
    until("as wished", || a.uses(&line(&b, 1)));
    b.place.leave(1);
    b.on().net.look_around();
    until("the other", || a.uses(&line(&b, 2)));
    a.copy_text("x");
    until("arrives", || b.received().len() == 1);
}

#[test]
fn the_wished_line_comes_back() {
    let (a, b) = paired(&[1, 2]);
    let wish = line(&b, 2);
    a.configure(|s| s.line = wish.clone());
    until("as wished", || a.uses(&wish));
    assert_eq!(a.status().trouble, None);
    let port = b.place.at(2).port();
    b.place.leave(2);
    b.on().net.look_around();
    until("explained", || {
        a.uses(&line(&b, 1)) && a.status().trouble.is_some_and(|t| t.contains("线路"))
    });
    b.place.join_at(2, port);
    b.on().net.look_around();
    until("back", || a.uses(&wish) && a.status().trouble.is_none());
}

#[test]
fn the_network_card_is_a_line_too() {
    let (a, b) = paired(&[CARD, 1]);
    a.configure(|s| s.line = Line::Direct);
    until("direct", || a.uses(&Line::Direct));
    let active = a.status().active.unwrap();
    assert!(!active.relayed && active.rtt_ms.is_some());
    a.copy_text("x");
    until("arrives", || b.received().len() == 1);
}

#[test]
fn a_new_address_is_followed() {
    let (a, b) = paired(&[1, 2]);
    // Both sides learn about a third network through the others.
    a.place.join(3);
    b.place.join(3);
    a.on().net.look_around();
    b.on().net.look_around();
    until("three", || a.lines().contains(&line(&b, 3)));
    for network in [1, 2] {
        b.place.leave(network);
    }
    b.on().net.look_around();
    until("one", || a.lines() == [line(&b, 3)]);
    let known = || a.on().service.inlet().peer().unwrap().addresses;
    until("remembered", || known() == [b.place.at(3).to_string()]);
}

#[test]
fn old_news_does_not_replace_newer() {
    let (a, mut b) = paired(&[1]);
    b.stop();
    let other = Stranger::new(b.key());
    let first = other.connect(&a, 1);
    let mut control = other.enter(&first);
    let news = About {
        edition: 5,
        addresses: vec!["127.0.0.1:5".parse().unwrap()],
        ..about("new name")
    };
    other.runtime.block_on(async {
        wire::write(&mut control.0, &Message::About(news)).await;
    });
    let name = || a.status().peer.unwrap().name;
    until("news", || name() == "new name");
    // Introduced itself on another line before that, but slowly.
    let second = other.connect(&a, 1);
    let _control = other.enter(&second);
    settle();
    assert_eq!(name(), "new name");
}

/// The other side may get to know the new session much later. Until then it
/// has only the old one.
#[test]
fn a_session_stays_until_the_next_one_is_heard() {
    for smaller in [true, false] {
        let a = Computer::new("a", &Networks::default(), &[1]);
        // After that, it has a key.
        a.code();
        let ours = *a.key().public().as_bytes();
        let keys = (0..=255).map(|n| SecretKey::from_bytes(&[n; 32]));
        let mut keys = keys.filter(|k| (ours < *k.public().as_bytes()) == smaller);
        let other = Stranger::new(keys.next().unwrap());
        let (first, mut old) = other.join(&a, 1);
        other.ask(&mut old).unwrap();

        let second = other.connect(&a, 1);
        let mut new = other.enter_as(&second, &about("other"));
        settle();
        assert!(first.close_reason().is_none(), "smaller: {smaller}");
        other.ask(&mut old).unwrap();
        // Now the other side has it too.
        other.ask(&mut new).unwrap();
        if smaller {
            until("the old one ends", || first.close_reason().is_some());
            let why = first.close_reason().unwrap();
            assert_eq!(code_of(&why), u64::from(wire::close::REPLACED));
        } else {
            settle();
            assert!(first.close_reason().is_none(), "the other side decides");
        }
        other.ask(&mut new).unwrap();
        assert!(second.close_reason().is_none());
    }
}

/// Or the tries are used up before a line comes back.
#[test]
fn a_copy_is_not_sent_again_on_a_quiet_line() {
    let a = Computer::new("a", &Networks::default(), &[1]);
    let other = Stranger::new(SecretKey::generate());
    let (conn, mut control) = other.join(&a, 1);
    other.ask(&mut control).unwrap();
    until("connected", || a.connected());
    // From now on it says nothing.
    a.copy_text("once");
    let copies = Arc::new(Mutex::new(vec![]));
    other.runtime.spawn({
        let (conn, copies) = (conn.clone(), copies.clone());
        async move {
            while let Ok(copy) = conn.accept_uni().await {
                copies.lock().unwrap().push(copy);
            }
        }
    });
    until("it is noticed", || !a.connected());
    settle();
    assert!(conn.close_reason().is_none());
    assert_eq!(copies.lock().unwrap().len(), 1);
}

#[test]
fn an_entered_address_is_tried() {
    let (a, b) = paired(&[1]);
    // Only b's side of the second network is known to a, by hand.
    b.place.join(2);
    a.place.join(2);
    let address = b.place.at(2).to_string();
    b.on().net.look_around();
    a.on().net.look_around();
    a.configure(|s| s.addresses = vec![address.clone()]);
    until("two", || {
        a.lines().contains(&Line::Address(address.clone()))
    });
}

#[test]
fn an_occupied_port_is_no_obstacle() {
    let networks = Networks::default();
    let place = Place::new(&networks, &[1]);
    let _occupied = UdpSocket::bind(place.at(1)).unwrap();
    let mut a = Computer {
        name: "a",
        dir: tempfile::tempdir().unwrap(),
        ports: streams::free_ports(),
        place,
        running: None,
    };
    a.start();
    let b = Computer::new("b", &networks, &[1]);
    let code = a.code();
    let port = Code::parse(&code).unwrap().addresses[0].port();
    assert_ne!(port, a.place.at(1).port());
    networks.lock().unwrap().insert(port, 1);
    assert!(b.pair(&code) == Reply::Done);
}

#[test]
fn without_a_network_there_is_a_reason_and_later_a_connection() {
    let networks = Networks::default();
    let a = Computer::new("a", &networks, &[]);
    let b = Computer::new("b", &networks, &[1]);
    assert!(error(&a.link(LinkRequest::PairCode)).contains("网络"));
    assert!(error(&a.pair(&b.code())).contains("网络"));
    a.copy_text("x");
    until("recorded", || a.history() == 1);
    // Nobody reports it here.
    a.place.join(1);
    let code = b.code();
    until("online", || a.pair(&code) == Reply::Done);
}

#[test]
fn without_a_partner_nothing_is_open() {
    let networks = Networks::default();
    let a = Computer::new("a", &networks, &[CARD, 1]);
    let b = Computer::new("b", &networks, &[CARD, 1]);
    let open = |c: &Computer| {
        let is_open = |n| UdpSocket::bind(c.place.at(n)).is_err();
        [is_open(CARD), is_open(1)]
    };
    settle();
    a.net_looks_around();
    settle();
    assert_eq!(open(&a), [false; 2]);
    // A code that nobody uses.
    a.code();
    assert_eq!(open(&a), [true; 2]);
    a.on().net.age_offer();
    until("closed again", || open(&a) == [false; 2]);

    assert!(b.pair(&a.code()) == Reply::Done);
    until("paired", || a.connected());
    a.on().net.age_offer();
    settle();
    assert_eq!((open(&a), open(&b)), ([true; 2], [true; 2]));
    assert!(a.link(LinkRequest::Unpair) == Reply::Done);
    until("closed", || {
        open(&a) == [false; 2] && open(&b) == [false; 2]
    });
    let told = b.status().trouble;
    assert!(told.is_some_and(|t| t.contains("取消")), "says why");
}

#[test]
fn a_damaged_key_stops_only_the_channel() {
    let networks = Networks::default();
    let mut a = Computer::new("a", &networks, &[1]);
    a.stop();
    std::fs::write(a.dir.path().join("device.key"), "short").unwrap();
    a.start();
    until("explained", || {
        a.status().trouble.is_some_and(|t| t.contains("device.key"))
    });
    assert!(error(&a.link(LinkRequest::PairCode)).contains("device.key"));
    a.copy_text("x");
    until("recorded", || a.history() == 1);
}

// Clipboard

#[test]
fn copies_arrive_and_do_not_come_back() {
    let (a, b) = paired(&[1]);
    let big = text(&"汉字 abc\n".repeat(1_048_576 / 11));
    for content in [text("hello"), picture(300), big] {
        let (before_a, before_b) = (a.received().len(), b.received().len());
        a.copy(&content);
        until("arrives", || b.received().len() == before_b + 1);
        assert!(b.received().last() == Some(&content));
        // The clipboard of b reports what was written.
        b.copy(&content);
        settle();
        assert_eq!(a.received().len(), before_a);
        assert_eq!(b.received().len(), before_b + 1);
    }
    let Reply::Entries(entries) = b.on().service.handle(Request::List { limit: 9 }) else {
        panic!()
    };
    assert_eq!(entries.len(), 3);
    assert!(entries.iter().all(|e| e.source == "a"));
}

#[test]
fn choosing_from_the_history_is_a_copy() {
    let (a, b) = paired(&[1]);
    a.copy_text("one");
    a.copy_text("two");
    until("both", || {
        b.received().last() == Some(&text("two")) && a.history() == 2
    });
    let Reply::Entries(entries) = a.on().service.handle(Request::List { limit: 9 }) else {
        panic!()
    };
    let before = b.received().len();
    let reply = a.on().service.handle(Request::Copy { id: entries[1].id });
    assert!(reply == Reply::Done);
    until("arrives", || b.received().len() == before + 1);
    assert_eq!(b.received().last(), Some(&text("one")));
}

#[test]
fn copying_on_both_sides_at_once_changes_neither() {
    let (a, b) = paired(&[1]);
    for i in 0..30 {
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            for c in [&a, &b] {
                let barrier = &barrier;
                s.spawn(move || {
                    barrier.wait();
                    c.copy_text(&format!("{} {i}", c.name));
                });
            }
        });
        std::thread::sleep(Duration::from_millis(100));
        // Truly at once, each keeps its own. One after the other, both have
        // the later one. Never the wrong way round.
        let have = (a.latest(), b.latest());
        let (x, y) = (format!("a {i}"), format!("b {i}"));
        assert!(have == (x, y.clone()) || have.0 == have.1, "{have:?}");
    }
}

#[test]
fn after_many_quick_copies_both_have_the_last() {
    let (a, b) = paired(&[1, 2]);
    for i in 0..50 {
        a.copy_text(&format!("copy {i}"));
    }
    until("last", || b.received().last() == Some(&text("copy 49")));
    settle();
    assert_eq!(b.received().last(), Some(&text("copy 49")));
    assert!(a.received().is_empty());
}

#[test]
fn a_line_that_breaks_during_a_transfer_loses_nothing() {
    for content in [text(&"x".repeat(1_000_000)), picture(1500)] {
        for wait in [0, 5, 20] {
            let (a, b) = paired(&[1, 2]);
            a.configure(|s| s.line = line(&b, 1));
            until("as wished", || a.uses(&line(&b, 1)));
            a.copy(&content);
            std::thread::sleep(Duration::from_millis(wait));
            b.place.leave(1);
            b.on().net.look_around();
            until("arrives", || b.received().len() == 1);
            settle();
            assert_eq!(b.received().len(), 1, "only once");
        }
    }
}

#[test]
fn a_copy_during_a_short_interruption_is_not_lost() {
    let (a, mut b) = paired(&[1]);
    b.stop();
    until("alone", || !a.connected());
    a.copy_text("meanwhile");
    b.start();
    until("arrives", || b.received() == [text("meanwhile")]);
}

#[test]
fn text_and_images_can_be_switched_off_on_either_side() {
    let (a, b) = paired(&[1]);
    b.configure(|s| s.images = false);
    settle();
    a.copy(&picture(50));
    a.copy_text("one");
    until("text", || b.received() == [text("one")]);
    b.copy(&picture(60));
    b.copy_text("two");
    until("text", || a.received() == [text("two")]);
    b.configure(|s| {
        s.images = true;
        s.text = false;
    });
    settle();
    a.copy_text("three");
    settle();
    a.copy(&picture(70));
    until("image", || b.received().len() == 2);
    assert_eq!(b.received()[1], picture(70));
}

#[test]
fn sync_can_be_switched_off_on_either_side() {
    let (a, b) = paired(&[1]);
    b.configure(|s| s.on = false);
    settle();
    a.copy_text("one");
    b.copy_text("two");
    settle();
    a.copy(&picture(50));
    settle();
    assert!(a.received().is_empty() && b.received().is_empty());
    b.configure(|s| s.on = true);
    settle();
    a.copy_text("three");
    until("arrives", || b.received() == [text("three")]);
}

#[test]
fn while_paused_nothing_leaves_and_nothing_enters() {
    let (a, b) = paired(&[1]);
    let pause = Request::Pause { minutes: None };
    assert!(b.on().service.handle(pause) == Reply::Done);
    b.copy_text("private");
    a.copy_text("one");
    settle();
    assert!(a.received().is_empty() && b.received().is_empty());
    assert!(b.on().service.handle(Request::Resume) == Reply::Done);
    a.copy_text("two");
    until("arrives", || b.received() == [text("two")]);
    b.copy_text("three");
    until("arrives", || a.received() == [text("three")]);
}

#[test]
fn nothing_secret_is_printed() {
    let networks = Networks::default();
    let a = Computer::new("a", &networks, &[1]);
    let code = a.code();
    let secret = Code::parse(&code).unwrap().secret;
    let shown = format!(
        "{:?} {:?}",
        a.status(),
        LinkRequest::Pair { code: code.clone() }
    );
    assert!(!shown.contains(&code[20..60]) && !shown.contains(&format!("{secret:?}")));
    assert!(Path::new(a.dir.path()).join("device.key").exists());
}

// Files

fn noise(size: usize) -> Vec<u8> {
    let mut x = 7u32;
    let next = || {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (x >> 24) as u8
    };
    std::iter::repeat_with(next).take(size).collect()
}

fn digest(bytes: &[u8]) -> Vec<u8> {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes).to_vec()
}

#[test]
fn files_arrive_whole_and_replace_nothing() {
    let (a, b) = paired(&[1]);
    let big = noise(5_000_000);
    let files = [
        a.file("照片 1.png", &big),
        a.file("empty", b""),
        a.file("notes.txt", b"new"),
    ];
    std::fs::create_dir_all(b.downloads()).unwrap();
    std::fs::write(b.downloads().join("notes.txt"), "old").unwrap();
    let ids = a.send(&files.each_ref().map(|p| p.as_path()));
    assert_eq!(ids.len(), 3);
    until("all are there", || {
        a.states() == [Done; 3] && b.states() == [Done; 3]
    });
    let expected = ["empty", "notes (1).txt", "notes.txt", "照片 1.png"];
    assert_eq!(b.files(), expected);
    let read = |name: &str| std::fs::read(b.downloads().join(name)).unwrap();
    assert!(read("照片 1.png") == big);
    assert_eq!(read("notes.txt"), b"old");
    assert_eq!(read("notes (1).txt"), b"new");
    let there = b.transfers();
    assert!(there.iter().all(|t| t.incoming && t.done == t.size));
    assert_eq!(there[2].name, "notes (1).txt");
    let path = b.downloads().join("notes (1).txt");
    assert_eq!(there[2].path.as_deref(), path.to_str());
    assert!(
        a.transfers()
            .iter()
            .all(|t| !t.incoming && t.path.is_none())
    );
    // And the other way.
    b.send(&[&b.file("back", b"x")]);
    until("back", || a.files() == ["back"]);
    let left = std::fs::read_dir(b.dir.path().join("parts")).unwrap();
    assert_eq!(left.count(), 0);
}

#[test]
fn what_cannot_be_sent_is_said_at_once() {
    let (a, b) = paired(&[1]);
    let good = a.file("good", b"x");
    let says = |files: &[&Path], what: &str| {
        let reply = a.try_send(files);
        assert!(error(&reply).contains(what), "{}", explain(&reply));
    };
    says(&[&good, a.dir.path()], "文件夹");
    says(&[&good.with_file_name("nothing")], "找不到 nothing");
    says(&[Path::new("good")], "完整路径");
    says(&[Path::new("/dev/null")], "不是普通文件");
    says(&[], "没有");
    says(&vec![good.as_path(); 201], "200");
    let huge = a.long_file("huge");
    let file = std::fs::File::options().write(true).open(&huge).unwrap();
    // More than some file systems allow.
    if file.set_len((64 << 30) + 1).is_ok() {
        says(&[&huge], "64 GB");
    }
    assert!(a.transfers().is_empty(), "all or nothing");
    let networks = Networks::default();
    let alone = Computer::new("c", &networks, &[1]);
    let reply = alone.try_send(&[&good]);
    assert!(error(&reply).contains("配对"), "{}", explain(&reply));
    let mut b = b;
    b.stop();
    until("alone", || !a.connected());
    says(&[&good], "未连接");
}

#[test]
fn copies_overtake_a_long_file() {
    let (a, b) = paired(&[1]);
    a.send(&[&a.long_file("long")]);
    until("on its way", || b.moves());
    for n in 0..5 {
        let start = Instant::now();
        a.copy_text(&format!("a{n}"));
        until("arrives", || b.received().contains(&text(&format!("a{n}"))));
        b.copy_text(&format!("b{n}"));
        until("arrives", || a.received().contains(&text(&format!("b{n}"))));
        let time = start.elapsed();
        assert!(time < Duration::from_secs(1), "{time:?}");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(a.connected() && b.connected());
    assert_eq!((a.states(), b.states()), (vec![Moving], vec![Moving]));
}

#[test]
fn either_side_can_cancel() {
    let (a, b) = paired(&[1]);
    let small = a.file("small", b"x");
    let ids = a.send(&[&a.long_file("1"), &a.long_file("2"), &small]);
    until("on its way", || b.moves());
    // One that has not begun.
    a.cancel(ids[1]);
    a.cancel(ids[0]);
    until("the rest goes on", || b.files() == ["small"]);
    // The file has its name a little before anyone is told.
    until("both know", || {
        a.states() == [Cancelled, Cancelled, Done] && b.states() == [Cancelled, Done]
    });
    assert_eq!(a.transfers()[0].why, None);
    assert_eq!(b.transfers()[0].why.as_deref(), Some("对方已取消"));

    a.send(&[&a.long_file("3"), &small]);
    until("on its way", || {
        b.transfers().get(2).is_some_and(|t| t.done > 0)
    });
    b.cancel(b.transfers()[2].id);
    until("the rest goes on", || b.files() == ["small", "small (1)"]);
    until("a knows", || a.states()[3..] == [Cancelled, Done]);
    assert_eq!(a.transfers()[3].why.as_deref(), Some("对方已取消"));
    assert_eq!(b.transfers()[2].why, None);
}

#[test]
fn a_line_that_breaks_during_a_file_is_replaced() {
    let (a, b) = paired(&[1, 2]);
    a.configure(|s| s.line = line(&b, 1));
    until("as wished", || a.uses(&line(&b, 1)));
    let content = noise(60_000_000);
    a.send(&[&a.file("f", &content), &a.file("g", b"x")]);
    until("on its way", || b.moves());
    b.place.leave(1);
    b.net_looks_around();
    until("arrives", || b.files() == ["f", "g"]);
    assert!(std::fs::read(b.downloads().join("f")).unwrap() == content);
    until("both know", || a.states() == [Done; 2]);
    assert_eq!(b.states(), [Done; 2], "it is still the same file");
}

#[test]
fn unpairing_and_leaving_end_transfers() {
    let (a, mut b) = paired(&[1]);
    a.send(&[&a.long_file("1"), &a.long_file("2")]);
    until("on its way", || b.moves());
    assert!(b.link(LinkRequest::Unpair) == Reply::Done);
    until("over", || {
        a.states() == [Cancelled; 2] && b.states() == [Cancelled]
    });
    until("nothing is left", || b.files().is_empty());

    assert!(a.pair(&b.code()) == Reply::Done);
    until("again", || a.connected() && b.connected());
    a.send(&[&a.long_file("3"), &a.long_file("4")]);
    until("on its way", || {
        a.transfers().get(2).is_some_and(|t| t.done > 0) && !b.files().is_empty()
    });
    b.stop();
    until("nothing is left", || b.files().is_empty());
    // Not for every file that waits.
    let start = Instant::now();
    while a.states()[2..] != [Failed; 2] {
        assert!(start.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(a.transfers()[3].why.as_ref().unwrap().contains("断开"));
}

#[test]
fn leftovers_of_a_crash_go_at_the_next_start() {
    let (_, mut b) = paired(&[1]);
    b.stop();
    std::fs::create_dir_all(b.downloads()).unwrap();
    let parts = b.dir.path().join("parts");
    std::fs::create_dir_all(&parts).unwrap();
    let left = b.downloads().join(".copyferry-1.part");
    let other = b.downloads().join("mine.part");
    for (n, path) in [&left, &other].into_iter().enumerate() {
        std::fs::write(path, "x").unwrap();
        std::fs::write(parts.join(n.to_string()), path.to_str().unwrap()).unwrap();
    }
    b.start();
    until("gone", || b.files() == ["mine.part"]);
    until("forgotten", || {
        std::fs::read_dir(&parts).unwrap().count() == 0
    });
}

#[test]
fn a_file_that_changes_on_the_way_does_not_arrive() {
    let (a, b) = paired(&[1]);
    let path = a.long_file("log");
    a.send(&[&path]);
    until("on its way", || b.moves());
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_len(1000).unwrap();
    until("noticed", || {
        a.states() == [Failed] && b.states() == [Failed]
    });
    assert!(a.transfers()[0].why.as_ref().unwrap().contains("变"));
    until("nothing is left", || b.files().is_empty());
}

#[test]
fn a_folder_that_cannot_be_written_is_explained_on_both_sides() {
    use std::os::unix::fs::PermissionsExt;
    let (a, b) = paired(&[1]);
    std::fs::create_dir_all(b.downloads()).unwrap();
    let allow = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(b.downloads(), mode).unwrap();
    };
    allow(0o500);
    a.send(&[&a.file("f", b"x")]);
    until("refused", || {
        a.states() == [Failed] && b.states() == [Failed]
    });
    allow(0o700);
    for c in [&a, &b] {
        assert!(c.transfers()[0].why.as_ref().unwrap().contains("权限"));
    }
    a.copy_text("still works");
    until("arrives", || b.received().len() == 1);
}

#[test]
fn a_partner_that_misbehaves_writes_nothing_harmful() {
    let (a, mut b) = paired(&[1]);
    b.stop();
    let evil = Stranger::new(b.key());
    let conn = evil.connect_for_files(&a, 1);
    let offer = |name: &str, size: u64, body: &[u8]| {
        static KEY: AtomicU16 = AtomicU16::new(0);
        let key = KEY.fetch_add(1, Ordering::Relaxed);
        let offer = serde_json::json!({ "key": key, "name": name, "size": size });
        evil.offer(&conn, &offer.to_string(), body)
    };
    let whole = |content: &[u8]| [content, &digest(content)].concat();
    for name in ["../up", "/etc/x", "a/b", "..", ".", "", "a\0b"] {
        assert_eq!(
            offer(name, 1, &whole(b"x")).as_deref(),
            Some("文件名无效"),
            "{name}"
        );
    }
    assert!(offer("huge", u64::MAX, b"").unwrap().contains("64 GB"));
    assert!(offer("large", 60 << 30, b"").is_none_or(|w| w != "saved"));
    assert!(offer("short", 10, &whole(b"x")).unwrap().contains("不完整"));
    assert!(offer("wrong", 1, &[0; 33]).unwrap().contains("校验"));
    assert_eq!(evil.offer(&conn, "no json", b""), None);
    assert_eq!(evil.offer(&conn, &"x".repeat(100_000), b""), None);
    assert!(a.files().is_empty());
    assert_eq!(
        offer("a\u{202e}b\n", 1, &whole(b"x")).as_deref(),
        Some("saved")
    );
    assert_eq!(a.files(), ["a_b_"]);
    let long = "长".repeat(200) + ".txt";
    for _ in 0..2 {
        assert_eq!(offer(&long, 1, &whole(b"x")).as_deref(), Some("saved"));
    }
    assert_eq!(a.files().len(), 3);
    assert!(a.files().iter().all(|f| f.len() <= 255));
    // Said again because the answer got lost.
    let twice = r#"{"key":70000,"name":"once","size":1}"#;
    for _ in 0..2 {
        assert_eq!(
            evil.offer(&conn, twice, &whole(b"x")).as_deref(),
            Some("saved")
        );
    }
    assert_eq!(a.files().len(), 4);
    // Many connections do not pile up.
    let more: Vec<_> = (0..20).map(|_| evil.connect_for_files(&a, 1)).collect();
    settle();
    let open = more.iter().filter(|c| c.close_reason().is_none()).count();
    assert!(open <= 4, "{open}");
}

#[test]
fn strangers_cannot_send_files() {
    let (a, _b) = paired(&[1]);
    let stranger = Stranger::new(SecretKey::from_bytes(&[9; 32]));
    let conn = stranger.connect_for_files(&a, 1);
    let end = stranger.runtime.block_on(conn.closed());
    assert_eq!(code_of(&end), u64::from(wire::close::REFUSED));
    assert!(a.transfers().is_empty() && a.files().is_empty());
}

#[test]
fn an_older_partner_is_not_sent_files() {
    let (a, mut b) = paired(&[1]);
    b.stop();
    let old = Stranger::new(b.key());
    let conn = old.connect(&a, 1);
    // `About` of the first version does not mention files.
    old.stay_as(
        &conn,
        &About {
            files: false,
            ..about("old")
        },
    );
    until("connected", || a.connected());
    let reply = a.try_send(&[&a.file("f", b"x")]);
    assert!(error(&reply).contains("更新"), "{}", explain(&reply));
}

/// On a slow line, answers wait behind the content of a file.
#[test]
fn a_file_that_moves_shows_that_the_other_side_is_there() {
    let (a, mut b) = paired(&[1]);
    b.stop();
    until("alone", || !a.connected());
    let slow = Stranger::new(b.key());
    let line = slow.connect(&a, 1);
    // Never answers when asked whether it is there.
    let _streams = slow.enter(&line);
    let files = slow.connect_for_files(&a, 1);
    slow.runtime.block_on(async {
        let (mut tx, rx) = files.open_bi().await.unwrap();
        let mut rx = Lines::new(rx);
        let offer = serde_json::json!({ "key": 1, "name": "f", "size": 1 << 30 });
        wire::write(&mut tx, &offer).await.unwrap();
        let _: serde_json::Value = wire::read(&mut rx).await.unwrap();
        for _ in 0..40 {
            tx.write_all(&[0; 1000]).await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    assert!(line.close_reason().is_none(), "while it moves");
    until("noticed later", || line.close_reason().is_some());
}

/// Passes packets on at a limited speed, with a long queue like many routers
/// at home. Drops what does not fit. Leads from the first address to `to`.
fn slow_road(
    from: std::net::UdpSocket,
    out: std::net::UdpSocket,
    to: Arc<Mutex<Option<SocketAddr>>>,
    back: Arc<Mutex<Option<SocketAddr>>>,
    speed: f64,
    queue: Duration,
    cut: Arc<AtomicBool>,
) {
    let (tx, rx) = channel::<(Instant, Vec<u8>)>();
    std::thread::spawn(move || {
        let mut free = Instant::now();
        let mut packet = [0; 65_536];
        while let Ok((n, sender)) = from.recv_from(&mut packet) {
            *back.lock().unwrap() = Some(sender);
            let now = Instant::now();
            free = free.max(now);
            if free - now < queue {
                free += Duration::from_secs_f64(n as f64 / speed);
                if tx.send((free, packet[..n].to_vec())).is_err() {
                    return;
                }
            }
        }
    });
    std::thread::spawn(move || {
        while let Ok((at, packet)) = rx.recv() {
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
            let to = *to.lock().unwrap();
            if let Some(to) = to.filter(|_| !cut.load(Ordering::Relaxed)) {
                let _ = out.send_to(&packet, to);
            }
        }
    });
}

/// Two computers with a slow road between them on the first network, which
/// falls silent when the switch is set, and nothing special on the others.
fn over_a_road(
    speed: f64,
    queue: Duration,
    others: &[usize],
) -> (Computer, Computer, Arc<AtomicBool>) {
    over_roads(&[1], speed, queue, others)
}

/// The same with a road on each of these networks. One switch is for all.
fn over_roads(
    roads: &[usize],
    speed: f64,
    queue: Duration,
    others: &[usize],
) -> (Computer, Computer, Arc<AtomicBool>) {
    // One side has only IPv6 and the other only IPv4, so there is no way
    // around the road.
    let networks = Networks::default();
    let mut a = Computer::new("a", &networks, others);
    let mut b = Computer::new("b", &networks, others);
    let v6 = |port| SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port));
    let v4 = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    a.stop();
    b.stop();
    let cut = Arc::new(AtomicBool::new(false));
    let mut doors = vec![];
    for network in roads {
        let (at_a, at_b) = (v6(free_port()), v4(free_port()));
        for (c, at) in [(&a, at_a), (&b, at_b)] {
            let mut grounds = c.place.grounds.lock().unwrap();
            grounds.push((*network, Ground::Tunnel(at)));
        }
        let near_b = UdpSocket::bind(v4(0)).unwrap();
        let near_a = UdpSocket::bind(v6(0)).unwrap();
        let door = near_b.local_addr().unwrap();
        networks.lock().unwrap().insert(door.port(), *network);
        doors.push(door);
        let a_is = Arc::new(Mutex::new(Some(at_a)));
        let b_is = Arc::new(Mutex::new(None));
        let copy = |s: &UdpSocket| s.try_clone().unwrap();
        let (from, out) = (copy(&near_b), copy(&near_a));
        let (to, back) = (a_is.clone(), b_is.clone());
        slow_road(from, out, to, back, speed, queue, cut.clone());
        slow_road(near_a, near_b, b_is, a_is, speed, queue, cut.clone());
    }
    a.start();
    b.start();
    let mut code = Code::parse(&a.code()).unwrap();
    code.addresses = doors.clone();
    let reply = b.pair(&code.to_text());
    assert!(reply == Reply::Done, "{}", explain(&reply));
    // The other side tells only its own address, which does not lead there.
    b.configure(|s| s.addresses = doors.iter().map(ToString::to_string).collect());
    until("connected", || a.connected() && b.connected());
    (a, b, cut)
}

#[test]
fn what_is_copied_during_the_silence_arrives_once() {
    let (a, b, cut) = over_a_road(20_000_000.0, Duration::from_millis(100), &[2]);
    until("both lines work", || a.lines().len() == 2);
    let road = a.lines().into_iter().find(|l| *l != line(&b, 2)).unwrap();
    a.configure(|s| s.line = road.clone());
    until("the road is used", || a.uses(&road));
    cut.store(true, Ordering::Relaxed);
    a.copy_text("over the other line");
    until("it arrives", || {
        b.received() == [text("over the other line")]
    });
    b.place.leave(2);
    b.net_looks_around();
    until("both notice", || !a.connected() && !b.connected());
    a.copy_text("later");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(b.received().len(), 1);
    cut.store(false, Ordering::Relaxed);
    until("it arrives too", || b.received().len() == 2);
    settle();
    assert_eq!(b.received().len(), 2);
    assert_eq!(b.latest(), "later");
}

#[test]
fn a_file_goes_on_after_the_silence() {
    let (a, mut b, cut) = over_a_road(1_000_000.0, Duration::from_millis(100), &[]);
    let content = noise(4_000_000);
    let on_its_way = || {
        let moving = |t: &Transfer| t.state == Moving && t.done > 0;
        a.transfers().into_iter().find(moving).map(|t| t.done)
    };
    let silence = || {
        until("on its way", || on_its_way().is_some());
        cut.store(true, Ordering::Relaxed);
        until("it is noticed", || !a.connected());
    };
    a.send(&[&a.file("one", &content)]);
    silence();
    let before = on_its_way().unwrap();
    assert!(before < 3_000_000, "{before}");
    cut.store(false, Ordering::Relaxed);
    // It does not begin anew, also not when the next session replaces this one.
    let mut done = before;
    while a.states() != [Done] {
        if let Some(now) = a.transfers().first().map(|t| t.done) {
            assert!(now >= done, "{done} and then {now}");
            done = now;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    a.send(&[&a.file("two", &content)]);
    silence();
    b.stop();
    b.start();
    cut.store(false, Ordering::Relaxed);
    until("it arrives after a restart", || a.states() == [Done, Done]);
    assert_eq!(b.files(), ["one", "two"]);
}

#[test]
fn a_change_shows_at_once() {
    let (a, _b) = paired(&[1]);
    for n in 0..300 {
        a.configure(|s| s.text = n % 2 == 0);
        assert_eq!(a.status().settings.text, n % 2 == 0, "change {n}");
    }
}

#[test]
fn a_slow_line_is_slow_but_does_not_break() {
    let (a, b, _) = over_a_road(1_000_000.0, Duration::from_secs(4), &[]);
    let content = noise(5_000_000);
    let start = Instant::now();
    a.send(&[&a.file("f", &content)]);
    until("on its way", || b.moves());
    let mut clips = 0;
    while a.states() != [Done] {
        assert!(
            a.connected() && b.connected(),
            "after {:?}",
            start.elapsed()
        );
        assert_eq!(a.states(), [Moving]);
        let next = text(&format!("clip {clips}"));
        if clips == 0 || b.received().len() >= clips {
            let asked = Instant::now();
            a.copy(&next);
            clips += 1;
            while b.received().len() < clips && a.states() != [Done] {
                assert!(
                    a.connected() && b.connected(),
                    "after {:?}",
                    start.elapsed()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            let time = asked.elapsed();
            assert!(time < Duration::from_secs(4), "{time:?}");
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    assert_eq!(b.states(), [Done]);
    assert!(std::fs::read(b.downloads().join("f")).unwrap() == content);
}
