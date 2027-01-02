//! Next to Moonlight.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use iroh::endpoint::{ConnectOptions, Connection};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use super::{
    ALPN, BATCH, Connections, Flow, HEADER, IDLE, MAX_FLOWS, NOBODY, PACKET, Streams, TCP, TICK,
    UDP, VIDEO, Way, Ways, close_all, enlarge, join, receive,
};
use crate::ground::{self, Ground};
use crate::hub::is_relayed;
use crate::lock;
use crate::session::{end, outlived};
use crate::steady::Switch;
use crate::wire::close;

const DIAL: Duration = Duration::from_secs(10);
/// How long a program waits for a connection.
const WAIT_FOR_LINE: Duration = Duration::from_secs(5);
/// Before looking whether a port is free now.
const RETRY: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Guest {
    /// Whether the other computer lets us use its Sunshine.
    offered: watch::Sender<bool>,
    /// A port here that belongs to another program.
    taken: Mutex<Option<u16>>,
    /// Sunshine does not run there.
    nobody: AtomicBool,
    pub(super) connections: Connections,
    dialling: Mutex<Vec<Ground>>,
    /// The one to use now.
    current: watch::Sender<Option<Connection>>,
    /// Programs that are connected.
    programs: AtomicUsize,
    used: Mutex<Option<Instant>>,
    doors: Mutex<Vec<Arc<Door>>>,
    next: AtomicU16,
}

/// A UDP port here that stands for the same one there.
struct Door {
    port: u16,
    socket: UdpSocket,
    visitors: Mutex<Vec<Visitor>>,
}

/// A local address that sends to the port.
struct Visitor {
    number: u16,
    at: SocketAddr,
    seen: Instant,
}

impl Guest {
    pub(super) fn is_offered(&self) -> bool {
        *self.offered.borrow()
    }

    pub(super) fn taken(&self) -> Option<u16> {
        *lock(&self.taken)
    }

    pub(super) fn found_nobody(&self) -> bool {
        self.nobody.load(Ordering::Relaxed)
    }

    fn is_in_use(&self) -> bool {
        let lately = lock(&self.used).is_some_and(|t| t.elapsed() < IDLE);
        self.is_offered() && (lately || self.programs.load(Ordering::Relaxed) > 0)
    }

    #[cfg(test)]
    pub(super) fn pretend_use(&self) {
        self.offered.send_replace(true);
        lock(&self.used).replace(Instant::now());
    }

    #[cfg(test)]
    pub(super) fn uses(&self, conn: &Connection) -> bool {
        let current = self.current.borrow();
        current.as_ref().map(Connection::stable_id) == Some(conn.stable_id())
    }

    /// Gives every address a number of its own.
    fn number(&self, door: &Door, at: SocketAddr) -> u16 {
        let now = Instant::now();
        let mut visitors = lock(&door.visitors);
        if let Some(v) = visitors.iter_mut().find(|v| v.at == at) {
            v.seen = now;
            return v.number;
        }
        if visitors.len() >= MAX_FLOWS {
            let oldest = (0..visitors.len()).min_by_key(|i| visitors[*i].seen);
            oldest.map(|i| visitors.swap_remove(i));
        }
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        visitors.push(Visitor {
            number,
            at,
            seen: now,
        });
        number
    }
}

impl Streams {
    pub fn offered(&self, offered: bool) {
        let changed = |o: &mut bool| std::mem::replace(o, offered) != offered;
        if !self.guest.offered.send_if_modified(changed) {
            return;
        }
        if !offered {
            close_all(&self.guest.connections, close::LEAVING);
            self.guest.current.send_replace(None);
            self.guest.nobody.store(false, Ordering::Relaxed);
        }
        self.wake.notify_one();
        self.news.notify_one();
    }

    /// Opens the ports while they lead somewhere.
    pub(super) async fn mirror(self: Arc<Self>) {
        // Not where the program before a restart may have been.
        self.guest.next.store(rand::random(), Ordering::Relaxed);
        let mut offered = self.guest.offered.subscribe();
        while offered.wait_for(|o| *o).await.is_ok() {
            let opened = self.open_doors().await;
            let taken = opened.as_ref().err().copied();
            if std::mem::replace(&mut *lock(&self.guest.taken), taken) != taken {
                self.news.notify_one();
            }
            let work = async {
                match opened {
                    Ok(mut doors) => while doors.join_next().await.is_some() {},
                    Err(_) => sleep(RETRY).await,
                }
            };
            tokio::select! {
                () = work => {}
                _ = offered.wait_for(|o| !*o) => {
                    lock(&self.guest.taken).take();
                    self.news.notify_one();
                }
            }
            lock(&self.guest.doors).clear();
        }
    }

    /// Returns what serves the ports, or the one that is taken.
    async fn open_doors(self: &Arc<Self>) -> Result<JoinSet<()>, u16> {
        let mut listeners = vec![];
        for port in TCP {
            let listener = TcpListener::bind(self.ports.at(port)).await;
            listeners.push((port, listener.map_err(|_| port)?));
        }
        let mut doors = vec![];
        for port in UDP {
            let socket = UdpSocket::bind(self.ports.at(port)).await;
            let socket = socket.map_err(|_| port)?;
            enlarge(&socket);
            doors.push(Arc::new(Door {
                port,
                socket,
                visitors: Mutex::default(),
            }));
        }
        doors.clone_into(&mut lock(&self.guest.doors));
        let mut tasks = JoinSet::new();
        for (port, listener) in listeners {
            let this = self.clone();
            tasks.spawn(async move {
                loop {
                    match listener.accept().await {
                        Ok((local, _)) => {
                            tokio::spawn(this.clone().connect(port, local));
                        }
                        // Such as too many open files.
                        Err(_) => sleep(Duration::from_millis(100)).await,
                    }
                }
            });
        }
        for door in doors {
            tasks.spawn(self.clone().take_along(door));
        }
        Ok(tasks)
    }

    /// Something here wants to go there.
    fn use_it(&self) {
        let before = lock(&self.guest.used).replace(Instant::now());
        if before.is_none_or(|t| t.elapsed() >= IDLE) {
            self.wake.notify_one();
        }
    }

    /// Connects a program here with Sunshine.
    async fn connect(self: Arc<Self>, port: u16, local: TcpStream) {
        self.guest.programs.fetch_add(1, Ordering::Relaxed);
        self.use_it();
        let result = async {
            let mut current = self.guest.current.subscribe();
            let conn = timeout(WAIT_FOR_LINE, current.wait_for(Option::is_some)).await;
            let conn = conn.ok()?.ok()?.clone()?;
            let (mut tx, rx) = conn.open_bi().await.ok()?;
            tx.write_u16(port).await.ok()?;
            Some(join(local, tx, rx).await)
        };
        let result = result.await;
        self.use_it();
        self.guest.programs.fetch_sub(1, Ordering::Relaxed);
        if let Some(result) = result {
            // However it ended, somebody was there.
            self.found(result != Err(Some(NOBODY)));
        }
    }

    /// Whether Sunshine runs there.
    fn found(&self, somebody: bool) {
        if self.guest.nobody.swap(!somebody, Ordering::Relaxed) == somebody {
            self.news.notify_one();
        }
    }

    /// Sends what programs here send to this port.
    async fn take_along(self: Arc<Self>, door: Arc<Door>) {
        let mut packets = Vec::with_capacity(BATCH);
        let mut buffer = BytesMut::new();
        loop {
            if door.socket.readable().await.is_err() {
                sleep(Duration::from_millis(100)).await;
                continue;
            }
            while packets.len() < BATCH {
                buffer.reserve(HEADER + PACKET);
                // The number follows once it is known who sent it.
                Flow { port: 0, number: 0 }.write(&mut buffer);
                let Ok((_, at)) = door.socket.try_recv_buf_from(&mut buffer) else {
                    buffer.clear();
                    break;
                };
                let number = self.guest.number(&door, at);
                buffer[..2].copy_from_slice(&door.port.to_be_bytes());
                buffer[2..HEADER].copy_from_slice(&number.to_be_bytes());
                packets.push(buffer.split().freeze());
            }
            if packets.is_empty() {
                continue;
            }
            self.use_it();
            let current = self.guest.current.borrow().clone();
            match current {
                Some(conn) => self.send(&conn, &mut packets),
                None => packets.clear(),
            }
            tokio::task::yield_now().await;
        }
    }

    fn bring_home(&self, flow: Flow, packet: &Bytes) {
        self.found(true);
        let doors = lock(&self.guest.doors);
        let Some(door) = doors.iter().find(|d| d.port == flow.port) else {
            return;
        };
        let visitors = lock(&door.visitors);
        let Some(v) = visitors.iter().find(|v| v.number == flow.number) else {
            return;
        };
        let _ = door.socket.try_send_to(packet, v.at);
        if flow.port == VIDEO {
            self.picture();
        }
    }

    /// Opens and closes connections until they match the lines that work, and
    /// picks the one to use. Returns whether anything needs them.
    pub(super) fn arrange(self: &Arc<Self>) -> bool {
        let in_use = self.guest.is_in_use();
        let ways = self.ways.borrow();
        let mut connections = lock(&self.guest.connections);
        connections.retain(|(ground, conn)| {
            let stays = in_use && ways.meeting(ground).is_some();
            if !stays {
                end(conn, close::LEAVING, b"");
            }
            stays && conn.close_reason().is_none()
        });
        for way in ways.all.iter().filter(|_| in_use) {
            let mut dialling = lock(&self.guest.dialling);
            let connected = connections.iter().any(|(g, _)| *g == way.ground);
            if !connected && !dialling.contains(&way.ground) {
                dialling.push(way.ground.clone());
                tokio::spawn(self.clone().dial(way.clone()));
            }
        }
        let direct = || connections.iter().filter(|(_, c)| !is_relayed(c));
        let best = direct().find(|(g, _)| Some(g) == ways.best.as_ref());
        let best = best.or_else(|| direct().next()).map(|(_, c)| c.clone());
        self.guest.current.send_if_modified(|current| {
            let id = |c: &Option<Connection>| c.as_ref().map(Connection::stable_id);
            let differs = id(current) != id(&best);
            if differs {
                *current = best;
            }
            differs
        });
        in_use
    }

    async fn dial(self: Arc<Self>, way: Way) {
        let transport = Switch::on().prepare(ground::transport());
        let options = ConnectOptions::new().with_transport_config(transport);
        let conn = async {
            let conn = way.endpoint.connect_with_opts(way.to, ALPN, options).await;
            conn.ok()?.await.ok()
        };
        let conn = timeout(DIAL, conn).await.ok().flatten();
        let ground = way.ground.clone();
        let stays = {
            let mut connections = lock(&self.guest.connections);
            lock(&self.guest.dialling).retain(|g| *g != way.ground);
            conn.filter(|conn| {
                let wanted = self.guest.is_offered();
                if wanted {
                    connections.push((way.ground, conn.clone()));
                } else {
                    end(conn, close::LEAVING, b"");
                }
                wanted
            })
        };
        if let Some(conn) = stays {
            self.wake.notify_one();
            let since = Instant::now();
            let packets = receive(&conn, |flow, packet| self.bring_home(flow, &packet));
            let meeting = |ways: &Ways| ways.meeting(&ground);
            tokio::select! {
                () = packets => {}
                () = outlived(&conn, self.ways.subscribe(), meeting) => {
                    end(&conn, close::SILENT, b"");
                }
            }
            // Find another one soon, unless we are turned away.
            if since.elapsed() > TICK {
                self.wake.notify_one();
            }
        }
    }
}
