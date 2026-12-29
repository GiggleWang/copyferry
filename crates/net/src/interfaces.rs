//! Which addresses of this computer lines can start from.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

/// A network card or tunnel, reduced to what matters here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub up: bool,
    pub physical: bool,
    pub gateway: bool,
    pub addresses: Vec<IpAddr>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Local {
    /// Of the network card that leads to the internet. Sockets bound to these
    /// do not follow a proxy that takes over the default route.
    pub v4: Option<Ipv4Addr>,
    pub v6: Option<Ipv6Addr>,
    /// Of tunnels that may lead to the other computer, one each.
    pub tunnels: Vec<IpAddr>,
}

impl Local {
    pub fn now() -> Self {
        sort(&read())
    }

    /// The address among ours from which the system would reach `to`. `None`
    /// if it would go elsewhere, such as into a proxy.
    pub fn towards(&self, to: IpAddr) -> Option<IpAddr> {
        let from = source(to)?;
        self.all().find(|ip| *ip == from)
    }

    fn all(&self) -> impl Iterator<Item = IpAddr> {
        let card = [self.v4.map(IpAddr::V4), self.v6.map(IpAddr::V6)];
        card.into_iter().flatten().chain(self.tunnels.clone())
    }
}

/// Looks up a route. Sends nothing.
fn source(to: IpAddr) -> Option<IpAddr> {
    let any: IpAddr = match to {
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let socket = UdpSocket::bind((any, 0)).ok()?;
    socket.connect(SocketAddr::new(to, 9)).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

fn read() -> Vec<Interface> {
    let convert = |i: netdev::Interface| Interface {
        up: i.is_up(),
        physical: i.is_physical(),
        gateway: i.gateway.is_some(),
        addresses: (i.ipv4.iter().map(|n| IpAddr::V4(n.addr())))
            .chain(i.ipv6.iter().map(|n| IpAddr::V6(n.addr())))
            .collect(),
        name: i.name,
    };
    netdev::get_interfaces().into_iter().map(convert).collect()
}

fn sort(all: &[Interface]) -> Local {
    let up = || all.iter().filter(|i| i.up);
    let has_v4 = |i: &&Interface| i.addresses.iter().any(IpAddr::is_ipv4);
    // Cards without a router may still join two computers with one cable.
    let card = up()
        .filter(|i| i.physical && !i.addresses.is_empty())
        .max_by_key(|i| (i.gateway, has_v4(i)));
    let addresses = card.map_or(&[][..], |c| &c.addresses);
    Local {
        v4: addresses.iter().find_map(|ip| match ip {
            IpAddr::V4(ip) if !ip.is_link_local() => Some(*ip),
            _ => None,
        }),
        v6: addresses.iter().find_map(|ip| match ip {
            IpAddr::V6(ip) if is_global(ip) => Some(*ip),
            _ => None,
        }),
        tunnels: up()
            .filter(|i| !i.physical && !is_local_only(&i.name))
            .filter_map(|i| i.addresses.iter().find(|ip| is_tunnel(ip)))
            .copied()
            .collect(),
    }
}

fn is_global(ip: &Ipv6Addr) -> bool {
    ip.segments()[0] & 0xe000 == 0x2000
}

/// Networks between this computer and its own containers or virtual machines.
fn is_local_only(name: &str) -> bool {
    [
        "lo", "docker", "br-", "veth", "virbr", "vmnet", "vboxnet", "bridge", "lxc", "cni",
        "flannel", "podman",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

fn is_tunnel(ip: &IpAddr) -> bool {
    match ip {
        // Clash and similar proxies use 198.18.0.0/15 for themselves.
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            !ip.is_loopback() && !ip.is_link_local() && !(a == 198 && b & 0xfe == 18)
        }
        IpAddr::V6(_) => false,
    }
}

/// Tailscale gives every device an address from these ranges.
pub fn is_tailscale(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64,
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn i(name: &str, physical: bool, gateway: bool, addresses: &[&str]) -> Interface {
        Interface {
            name: name.into(),
            up: true,
            physical,
            gateway,
            addresses: addresses.iter().map(|a| a.parse().unwrap()).collect(),
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn a_mac_with_everything() {
        let local = sort(&[
            i("lo0", false, false, &["127.0.0.1", "::1"]),
            i("en5", true, false, &[]),
            i("llw0", true, false, &["fe80::1"]),
            i(
                "en0",
                true,
                true,
                &["10.181.0.9", "fe80::2", "2403:d400::9"],
            ),
            i("utun0", false, true, &["fe80::3"]),
            i("utun4", false, true, &["198.18.0.1", "fdfe:dcba:9876::1"]),
            i("utun7", false, true, &["100.94.0.9", "fd7a:115c:a1e0::9"]),
            i("utun10", false, false, &["10.88.0.2"]),
            i("bridge100", false, false, &["192.168.64.1"]),
        ]);
        let expected = Local {
            v4: Some("10.181.0.9".parse().unwrap()),
            v6: Some("2403:d400::9".parse().unwrap()),
            tunnels: vec![ip("100.94.0.9"), ip("10.88.0.2")],
        };
        assert_eq!(local, expected);
    }

    #[test]
    fn a_linux_computer_with_containers() {
        let mut down = i("tailscale0", false, false, &["100.126.0.1"]);
        down.up = false;
        let local = sort(&[
            i("eno1", true, true, &["192.168.0.102"]),
            i("wlp1s0", true, false, &["192.168.9.9"]),
            i("docker0", false, false, &["172.17.0.1"]),
            i("br-0a1b", false, false, &["172.18.0.1"]),
            i("Meta", false, true, &["198.18.0.1"]),
            i("homescale0", false, false, &["10.88.0.1", "fe80::1"]),
            down,
        ]);
        assert_eq!(local.v4, Some("192.168.0.102".parse().unwrap()));
        assert_eq!(local.v6, None);
        assert_eq!(local.tunnels, [ip("10.88.0.1")]);
    }

    #[test]
    fn offline_there_is_nothing() {
        let local = sort(&[i("lo", false, false, &["127.0.0.1"])]);
        assert_eq!(local, Local::default());
    }

    #[test]
    fn the_way_to_ourselves_is_not_a_line() {
        assert_eq!(Local::default().towards(ip("127.0.0.1")), None);
        let local = Local {
            tunnels: vec![ip("127.0.0.1")],
            ..Local::default()
        };
        assert_eq!(local.towards(ip("127.0.0.1")), Some(ip("127.0.0.1")));
    }

    #[test]
    fn tailscale_addresses() {
        for yes in ["100.64.0.1", "100.127.255.254", "fd7a:115c:a1e0::1"] {
            assert!(is_tailscale(ip(yes)), "{yes}");
        }
        for no in ["100.63.0.1", "100.128.0.1", "10.88.0.1", "fd7a::1"] {
            assert!(!is_tailscale(ip(no)), "{no}");
        }
    }
}
