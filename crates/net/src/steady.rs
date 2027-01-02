//! Connections that do not slow down when packets are lost. A stream chooses
//! its own rate and repairs small losses. Slowing down would only make its
//! packets wait here, for hundreds of milliseconds.
//!
//! Their packets also never take a public server, not even those that wait
//! while the direct path is given up.
//!
//! The side that dials knows what the connection is for. The other side learns
//! it only after the handshake, so there each connection gets a switch.

use std::any::Any;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use iroh::endpoint::{
    Connection, Controller, ControllerFactory, ControllerMetrics, QuicTransportConfig,
    QuicTransportConfigBuilder, RttEstimator, VarInt,
};
use noq_proto::congestion::CubicConfig;

/// On their way at the same time. Enough for 300 Mbit/s and 200 ms.
const WINDOW: u64 = 8 << 20;
/// Waiting here because of a burst. The oldest are dropped first.
const WAITING: usize = 2 << 20;
/// Programs connect to the streaming host this many times at once.
const STREAMS: u32 = 64;

/// iroh gives every way that is not an IP address one from this network, which
/// exists only inside the program: fd15:70a:510b::/48.
const NOT_DIRECT: [u8; 6] = [0xfd, 0x15, 0x07, 0x0a, 0x51, 0x0b];

fn is_direct(remote: SocketAddr) -> bool {
    match remote.ip() {
        IpAddr::V4(_) => true,
        IpAddr::V6(ip) => !ip.octets().starts_with(&NOT_DIRECT),
    }
}

/// Makes one connection steady once it is on.
#[derive(Clone, Default)]
pub struct Switch(Arc<AtomicBool>);

impl Switch {
    pub fn on() -> Self {
        Self(Arc::new(true.into()))
    }

    pub fn prepare(&self, transport: QuicTransportConfigBuilder) -> QuicTransportConfig {
        transport
            .datagram_send_buffer_size(WAITING)
            .datagram_receive_buffer_size(Some(WAITING))
            .congestion_controller_factory(Arc::new(Factory(self.clone())))
            .build()
    }

    pub fn turn_on(&self, conn: &Connection) {
        self.0.store(true, Ordering::Relaxed);
        conn.set_max_concurrent_bi_streams(VarInt::from_u32(STREAMS));
    }
}

struct Factory(Switch);

impl ControllerFactory for Factory {
    fn build(self: Arc<Self>, now: Instant, mtu: u16) -> Box<dyn Controller> {
        Box::new(Switched {
            steady: self.0.clone(),
            usual: Arc::new(CubicConfig::default()).build(now, mtu),
        })
    }
}

struct Switched {
    steady: Switch,
    usual: Box<dyn Controller>,
}

impl std::fmt::Debug for Switched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.usual.fmt(f)
    }
}

impl Switched {
    fn is_steady(&self) -> bool {
        self.steady.0.load(Ordering::Relaxed)
    }
}

/// Passes everything on, and changes only the window and where packets go.
impl Controller for Switched {
    fn on_sent(&mut self, now: Instant, bytes: u64, largest_pn: u64) {
        self.usual.on_sent(now, bytes, largest_pn);
    }

    fn on_packet_sent(&mut self, now: Instant, bytes: u16, pn: u64) {
        self.usual.on_packet_sent(now, bytes, pn);
    }

    fn on_cwnd_limited(&mut self) {
        self.usual.on_cwnd_limited();
    }

    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        pn: u64,
        app_limited: bool,
        rtt: &RttEstimator,
    ) {
        self.usual.on_ack(now, sent, bytes, pn, app_limited, rtt);
    }

    fn on_end_acks(
        &mut self,
        now: Instant,
        in_flight: u64,
        app_limited: bool,
        largest: Option<u64>,
    ) {
        self.usual.on_end_acks(now, in_flight, app_limited, largest);
    }

    fn on_congestion_event(
        &mut self,
        now: Instant,
        sent: Instant,
        is_persistent: bool,
        is_ecn: bool,
        lost_bytes: u64,
        largest_lost: u64,
    ) {
        self.usual
            .on_congestion_event(now, sent, is_persistent, is_ecn, lost_bytes, largest_lost);
    }

    fn on_packet_lost(&mut self, lost_bytes: u16, pn: u64, now: Instant) {
        self.usual.on_packet_lost(lost_bytes, pn, now);
    }

    fn on_spurious_congestion_event(&mut self) {
        self.usual.on_spurious_congestion_event();
    }

    fn on_mtu_update(&mut self, mtu: u16) {
        self.usual.on_mtu_update(mtu);
    }

    fn on_ack_frequency_update(&mut self, threshold: u64, delay: Duration) {
        self.usual.on_ack_frequency_update(threshold, delay);
    }

    fn window(&self) -> u64 {
        if self.is_steady() {
            WINDOW
        } else {
            self.usual.window()
        }
    }

    fn allows_datagrams(&self, remote: SocketAddr) -> bool {
        !self.is_steady() || is_direct(remote)
    }

    fn metrics(&self) -> ControllerMetrics {
        let mut metrics = self.usual.metrics();
        if self.is_steady() {
            metrics.congestion_window = WINDOW;
            metrics.pacing_rate = None;
            metrics.send_quantum = None;
        }
        metrics
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(Self {
            steady: self.steady.clone(),
            usual: self.usual.clone_box(),
        })
    }

    fn initial_window(&self) -> u64 {
        self.usual.initial_window()
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ground::{self, Ground, Reach};
    use crate::{files, session, stream};
    use iroh::endpoint::{ConnectOptions, PathId};
    use iroh::{EndpointAddr, SecretKey};

    #[tokio::test]
    async fn only_streams_ignore_losses_on_both_sides() {
        let open = async |n: u8| {
            let ground = Ground::Tunnel("127.0.0.1:0".parse().unwrap());
            let key = SecretKey::from_bytes(&[n; 32]);
            ground::open(&ground, &key, &Reach::Given).await.unwrap()
        };
        let (here, there) = (open(1).await, open(2).await);
        let to = EndpointAddr::from_parts(there.id(), there.addr().addrs);
        for (alpn, steady) in [(stream::ALPN, true), (files::ALPN, false)] {
            let accepted = async {
                let incoming = there.accept().await.unwrap();
                session::accept(&there, incoming).await.unwrap()
            };
            let dialled = async {
                let mut options = ConnectOptions::new();
                if steady {
                    options =
                        options.with_transport_config(Switch::on().prepare(ground::transport()));
                }
                let conn = here.connect_with_opts(to.clone(), alpn, options).await;
                conn.unwrap().await.unwrap()
            };
            let (accepted, dialled) = tokio::join!(accepted, dialled);
            for conn in [accepted, dialled] {
                let window = conn.congestion_state(PathId::ZERO).unwrap().window();
                assert_eq!(window == WINDOW, steady, "{:?} {window}", conn.side());
            }
        }
    }
}
