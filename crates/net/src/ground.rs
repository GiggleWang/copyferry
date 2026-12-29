//! The places on this computer where lines start. Each has its own endpoint,
//! because an endpoint of iroh keeps only one direct path to a computer.

use std::net::{IpAddr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::sync::Mutex;
use std::time::Duration;

use copyferry_core::link::{PublicServer, is_tailscale};
use iroh::endpoint::{
    Builder, Endpoint, PortmapperConfig, QuicTransportConfig, QuicTransportConfigBuilder, VarInt,
    presets,
};
use iroh::{RelayMode, RelayUrl, SecretKey, TransportAddr};

use crate::interfaces::Local;
use crate::{files, lock, stream, wire};

/// Of the network card.
pub const CARD_PORT: u16 = 47651;
/// Of each tunnel.
pub const TUNNEL_PORT: u16 = 47650;

const PORT_TRIES: u32 = 8;
const PORT_PAUSE: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ground {
    /// Bound to the addresses of the card, so that it bypasses a proxy that
    /// takes over the default route. Punches holes and uses public servers.
    Card {
        v4: Option<SocketAddrV4>,
        v6: Option<SocketAddrV6>,
    },
    /// Tailscale, homescale and the like.
    Tunnel(SocketAddr),
}

/// What this computer is connected to.
pub trait Surroundings: Send {
    /// Looks anew.
    fn grounds(&self) -> Vec<Ground>;
    /// From which of the grounds seen last an address can be reached, if any.
    fn towards(&self, to: SocketAddr) -> Option<Ground>;
}

#[derive(Default)]
pub struct System {
    seen: Mutex<Local>,
}

impl Surroundings for System {
    fn grounds(&self) -> Vec<Ground> {
        let local = Local::now();
        let all = grounds(&local);
        *lock(&self.seen) = local;
        all
    }

    fn towards(&self, to: SocketAddr) -> Option<Ground> {
        let local = lock(&self.seen).clone();
        let from = tunnel_towards(&local, to.ip()).or_else(|| local.towards(to.ip()))?;
        let has = |g: &Ground| match g {
            Ground::Card { v4, v6 } => {
                v4.is_some_and(|a| *a.ip() == from) || v6.is_some_and(|a| *a.ip() == from)
            }
            Ground::Tunnel(a) => a.ip() == from,
        };
        grounds(&local).into_iter().find(has)
    }
}

/// Tailscale needs no look at the routes, which a proxy may have changed.
fn tunnel_towards(local: &Local, to: IpAddr) -> Option<IpAddr> {
    let ours = || local.tunnels.iter().find(|ip| is_tailscale(**ip)).copied();
    is_tailscale(to).then(ours).flatten()
}

fn grounds(local: &Local) -> Vec<Ground> {
    let v4 = local.v4.map(|ip| SocketAddrV4::new(ip, CARD_PORT));
    let v6 = local.v6.map(|ip| SocketAddrV6::new(ip, CARD_PORT, 0, 0));
    let card = (v4.is_some() || v6.is_some()).then_some(Ground::Card { v4, v6 });
    let tunnels = local.tunnels.iter();
    let tunnels = tunnels.map(|ip| Ground::Tunnel(SocketAddr::new(*ip, TUNNEL_PORT)));
    card.into_iter().chain(tunnels).collect()
}

/// Stands in for tunnels on one computer, for tests with whole programs. The
/// last digit of a port says which network it belongs to.
#[cfg(feature = "test-util")]
pub struct Loopback(pub Vec<u16>);

#[cfg(feature = "test-util")]
impl Surroundings for Loopback {
    fn grounds(&self) -> Vec<Ground> {
        let local = |port: &u16| Ground::Tunnel(([127, 0, 0, 1], *port).into());
        self.0.iter().map(local).collect()
    }

    fn towards(&self, to: SocketAddr) -> Option<Ground> {
        let same = |port: &&u16| **port % 10 == to.port() % 10;
        let port = self.0.iter().find(same)?;
        Some(Ground::Tunnel(([127, 0, 0, 1], *port).into()))
    }
}

/// How far an endpoint may go to find the other computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Only to the addresses it is given.
    Given,
    /// Also through this public server.
    Public(PublicServer),
}

impl Reach {
    pub fn is_public(&self) -> bool {
        matches!(
            self,
            Self::Public(PublicServer::Default | PublicServer::Custom(_))
        )
    }
}

pub async fn open(ground: &Ground, key: &SecretKey, reach: &Reach) -> Result<Endpoint, String> {
    let addresses: Vec<SocketAddr> = match ground {
        Ground::Card { v4, v6 } => (v4.iter().map(|a| SocketAddr::V4(*a)))
            .chain(v6.iter().map(|a| SocketAddr::V6(*a)))
            .collect(),
        Ground::Tunnel(at) => vec![*at],
    };
    // An endpoint that was closed just now may hold the port a little longer.
    // Firewalls know only the usual one, so it is worth waiting for.
    for _ in 0..PORT_TRIES {
        if let Ok(endpoint) = bind(&addresses, key, reach).await {
            return Ok(endpoint);
        }
        tokio::time::sleep(PORT_PAUSE).await;
    }
    // Taken by somebody else. The other side learns which one we use.
    let free = addresses.iter().map(|a| SocketAddr::new(a.ip(), 0));
    bind(&free.collect::<Vec<_>>(), key, reach).await
}

async fn bind(
    addresses: &[SocketAddr],
    key: &SecretKey,
    reach: &Reach,
) -> Result<Endpoint, String> {
    let mut builder = builder(reach)?
        .secret_key(key.clone())
        .alpns(alpns())
        .transport_config(transport().build())
        .clear_ip_transports();
    for a in addresses {
        builder = builder.bind_addr(*a).map_err(|e| e.to_string())?;
    }
    builder.bind().await.map_err(|e| e.to_string())
}

fn builder(reach: &Reach) -> Result<Builder, String> {
    let alone = || {
        Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .portmapper_config(PortmapperConfig::Disabled)
    };
    Ok(match reach {
        Reach::Given | Reach::Public(PublicServer::Off) => alone(),
        // Also publishes which server we use, so that a paired computer finds
        // us after both have moved.
        Reach::Public(PublicServer::Default) => Endpoint::builder(presets::N0),
        Reach::Public(PublicServer::Custom(url)) => {
            let url: RelayUrl = url.parse().map_err(|_| format!("{url} 不是有效的地址"))?;
            Endpoint::builder(presets::Minimal).relay_mode(RelayMode::custom([url]))
        }
    })
}

pub fn alpns() -> Vec<Vec<u8>> {
    [wire::ALPN, files::ALPN, stream::ALPN]
        .map(<[u8]>::to_vec)
        .into()
}

pub fn transport() -> QuicTransportConfigBuilder {
    QuicTransportConfig::builder()
        // Limits what a partner that misbehaves can make us keep.
        .receive_window(VarInt::from_u32(4 << 20))
        .stream_receive_window(VarInt::from_u32(2 << 20))
        .send_window(4 << 20)
        .max_concurrent_uni_streams(VarInt::from_u32(4))
        // One is in use, but the end of the last one takes a moment to arrive,
        // which many small files would have to wait for.
        .max_concurrent_bidi_streams(VarInt::from_u32(4))
}

/// Where others can reach this endpoint: its addresses and its public server.
pub fn reachable_at(endpoint: &Endpoint) -> (Vec<SocketAddr>, Option<RelayUrl>) {
    let mut addresses = Vec::new();
    let mut relay = None;
    for a in endpoint.addr().addrs {
        match a {
            TransportAddr::Ip(a) => addresses.push(a),
            TransportAddr::Relay(url) => relay = Some(url),
            _ => {}
        }
    }
    for a in endpoint.bound_sockets() {
        if !addresses.contains(&a) {
            addresses.push(a);
        }
    }
    (addresses, relay)
}

/// An address that was entered, with the ports it may mean.
pub fn entered(address: &str) -> Vec<SocketAddr> {
    if let Ok(exact) = address.parse() {
        return vec![exact];
    }
    let ip: Result<IpAddr, _> = address.parse();
    ip.map_or(vec![], |ip| {
        [TUNNEL_PORT, CARD_PORT]
            .map(|port| SocketAddr::new(ip, port))
            .into()
    })
}

/// How an address is shown and chosen: without a port if it is the usual one.
pub fn label(at: SocketAddr) -> String {
    if at.port() == TUNNEL_PORT {
        at.ip().to_string()
    } else {
        at.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn every_way_out_is_a_ground() {
        assert!(grounds(&Local::default()).is_empty());
        let local = Local {
            v4: Some(Ipv4Addr::new(192, 168, 0, 2)),
            v6: None,
            tunnels: vec!["100.64.0.2".parse().unwrap(), "10.88.0.2".parse().unwrap()],
        };
        let expected = [
            Ground::Card {
                v4: Some("192.168.0.2:47651".parse().unwrap()),
                v6: None,
            },
            Ground::Tunnel("100.64.0.2:47650".parse().unwrap()),
            Ground::Tunnel("10.88.0.2:47650".parse().unwrap()),
        ];
        assert_eq!(grounds(&local), expected);
        let to = "100.99.0.1".parse().unwrap();
        assert_eq!(tunnel_towards(&local, to), Some(local.tunnels[0]));
        assert_eq!(tunnel_towards(&local, local.tunnels[1]), None);
    }

    #[test]
    fn ports_are_optional() {
        assert_eq!(entered("10.88.0.1:9"), ["10.88.0.1:9".parse().unwrap()]);
        assert_eq!(
            entered("10.88.0.1"),
            ["10.88.0.1:47650", "10.88.0.1:47651"].map(|a| a.parse().unwrap())
        );
        assert_eq!(label("10.88.0.1:47650".parse().unwrap()), "10.88.0.1");
        assert_eq!(label("10.88.0.1:9".parse().unwrap()), "10.88.0.1:9");
    }
}
