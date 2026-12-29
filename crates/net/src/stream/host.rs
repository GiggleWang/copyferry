//! Next to Sunshine.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bytes::{Bytes, BytesMut};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpStream, UdpSocket};
use tokio::task::AbortHandle;
use tokio::time::timeout;

use super::{
    BATCH, Connections, Flow, HEADER, IDLE, MAX_FLOWS, NO_SUCH_PORT, NOBODY, PACKET, Streams, TCP,
    UDP, VIDEO, close_all, enlarge, join, receive, send,
};
use crate::ground::Ground;
use crate::lock;
use crate::session::end;
use crate::wire::close;

/// From the same computer, on all lines. More would be a mistake.
const MAX_CONNECTIONS: usize = 16;

#[derive(Default)]
pub(super) struct Host {
    allowed: AtomicBool,
    pub(super) connections: Connections,
    flows: Mutex<HashMap<Flow, Outlet>>,
    /// Where the last packet came from.
    back: Mutex<Option<Connection>>,
}

/// What stands for one local address of the other computer.
struct Outlet {
    /// Not that of the runtime, which refuses the first packet because it does
    /// not know yet that there is room.
    socket: std::net::UdpSocket,
    used: Instant,
    task: AbortHandle,
}

impl Drop for Outlet {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Host {
    pub(super) fn end_all(&self) {
        close_all(&self.connections, close::REFUSED);
        lock(&self.flows).clear();
        lock(&self.back).take();
    }

    /// Forgets flows without use. Returns whether there are any left.
    pub(super) fn sweep(&self) -> bool {
        let mut flows = lock(&self.flows);
        flows.retain(|_, outlet| outlet.used.elapsed() < IDLE);
        !flows.is_empty()
    }
}

impl Streams {
    /// Whether the other computer may use Sunshine here.
    pub fn allow(&self, allowed: bool) {
        self.host.allowed.store(allowed, Ordering::Relaxed);
        if !allowed {
            self.host.end_all();
        }
    }

    /// Serves a connection of the paired computer until it ends.
    pub async fn serve(self: Arc<Self>, ground: Ground, conn: Connection) {
        {
            let mut all = lock(&self.host.connections);
            if !self.host.allowed.load(Ordering::Relaxed) {
                end(&conn, close::REFUSED, b"");
                return;
            }
            all.retain(|(_, c)| c.close_reason().is_none());
            if all.len() >= MAX_CONNECTIONS {
                end(&all.remove(0).1, close::REPLACED, b"");
            }
            all.push((ground, conn.clone()));
        }
        let streams = async {
            while let Ok((tx, rx)) = conn.accept_bi().await {
                tokio::spawn(self.clone().answer(tx, rx));
            }
        };
        let packets = receive(&conn, |flow, packet| self.deliver(&conn, flow, &packet));
        tokio::join!(streams, packets);
        let id = conn.stable_id();
        lock(&self.host.connections).retain(|(_, c)| c.stable_id() != id);
        lock(&self.host.back).take_if(|c| c.stable_id() == id);
    }

    /// Connects a program there with Sunshine.
    async fn answer(self: Arc<Self>, mut tx: SendStream, mut rx: RecvStream) {
        let Ok(Ok(port)) = timeout(super::TICK * 5, rx.read_u16()).await else {
            return;
        };
        let local = if TCP.contains(&port) {
            let local = TcpStream::connect(self.ports.at(port)).await;
            local.map_err(|_| NOBODY)
        } else {
            Err(NO_SUCH_PORT)
        };
        match local {
            Ok(local) => {
                let _ = join(local, tx, rx).await;
            }
            Err(why) => {
                let _ = tx.reset(why.into());
                let _ = rx.stop(why.into());
            }
        }
    }

    fn deliver(self: &Arc<Self>, conn: &Connection, flow: Flow, packet: &Bytes) {
        {
            let mut back = lock(&self.host.back);
            let same = back
                .as_ref()
                .is_some_and(|b| b.stable_id() == conn.stable_id());
            if !same {
                *back = Some(conn.clone());
            }
        }
        let mut flows = lock(&self.host.flows);
        // Not after everything was ended.
        if !self.host.allowed.load(Ordering::Relaxed) {
            return;
        }
        if !flows.contains_key(&flow) {
            if flows.len() >= MAX_FLOWS * UDP.len() {
                let oldest = flows.iter().min_by_key(|(_, o)| o.used).map(|(f, _)| *f);
                oldest.and_then(|f| flows.remove(&f));
            }
            let Ok(outlet) = self.open(flow) else {
                return;
            };
            flows.insert(flow, outlet);
            self.wake.notify_one();
        }
        if let Some(outlet) = flows.get_mut(&flow) {
            outlet.used = Instant::now();
            // The first may only report that an earlier one was not wanted.
            if outlet.socket.send(packet).is_err() {
                let _ = outlet.socket.send(packet);
            }
        }
    }

    fn open(self: &Arc<Self>, flow: Flow) -> std::io::Result<Outlet> {
        let socket = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        socket.connect(self.ports.at(flow.port))?;
        socket.set_nonblocking(true)?;
        enlarge(&socket);
        let answers = UdpSocket::from_std(socket.try_clone()?)?;
        let task = tokio::spawn(self.clone().bring_back(flow, answers));
        Ok(Outlet {
            socket,
            used: Instant::now(),
            task: task.abort_handle(),
        })
    }

    /// Sends what Sunshine says on this flow to the other computer.
    async fn bring_back(self: Arc<Self>, flow: Flow, socket: UdpSocket) {
        let mut packets = Vec::with_capacity(BATCH);
        let mut buffer = BytesMut::new();
        loop {
            if socket.readable().await.is_err() {
                return;
            }
            while packets.len() < BATCH {
                buffer.reserve(HEADER + PACKET);
                flow.write(&mut buffer);
                if socket.try_recv_buf(&mut buffer).is_err() {
                    // Nothing more, or an earlier packet was not wanted.
                    buffer.clear();
                    break;
                }
                packets.push(buffer.split().freeze());
            }
            if packets.is_empty() {
                continue;
            }
            if flow.port == VIDEO {
                self.picture();
            }
            let back = lock(&self.host.back).clone();
            match back {
                Some(conn) => send(&conn, &mut packets),
                None => packets.clear(),
            }
            tokio::task::yield_now().await;
        }
    }
}
