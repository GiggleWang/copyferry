//! What the service and the channel to the other computer need from each
//! other. The channel itself is in `copyferry-net`.

use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;
use std::sync::Weak;

use serde::{Deserialize, Serialize};

use crate::content::{Content, Kind};
use crate::protocol::Reply;
use crate::service::Shared;
use crate::{Error, Result, now_ms};

/// The channel, seen from the service.
pub trait Link: Send + Sync {
    /// Something new was copied here. Called while the history is locked, so
    /// that the order is right: return at once and do not call back.
    fn copied(&self, content: &Content);
    /// May take seconds. Nothing is locked.
    fn answer(&self, request: LinkRequest) -> Reply;
    /// Returns at once.
    fn status(&self) -> LinkStatus;
}

// No Debug: a pairing code lets anyone in who has it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "link", rename_all = "snake_case")]
pub enum LinkRequest {
    /// Answered with `Text`, for the other computer.
    PairCode,
    Pair {
        code: String,
    },
    Unpair,
    Configure(LinkSettings),
    /// Sends these files, given by their full paths. Answered with `Sending`
    /// as soon as all of them are found to be readable.
    Send {
        paths: Vec<String>,
    },
    /// Ends these transfers, in whichever direction.
    Cancel {
        ids: Vec<u64>,
    },
}

impl fmt::Debug for LinkRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LinkRequest")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkSettings {
    pub line: Line,
    /// More addresses of the other computer, apart from those it tells.
    pub addresses: Vec<String>,
    pub public_server: PublicServer,
    /// Whether anything is shared at all.
    pub on: bool,
    pub text: bool,
    pub images: bool,
    /// Whether Moonlight on the other computer may use the streaming host
    /// here.
    pub stream: bool,
}

impl LinkSettings {
    /// Whether this kind of content is shared.
    pub fn shares(&self, kind: Kind) -> bool {
        self.on
            && match kind {
                Kind::Text => self.text,
                Kind::Image => self.images,
            }
    }
}

impl Default for LinkSettings {
    fn default() -> Self {
        Self {
            line: Line::Auto,
            addresses: Vec::new(),
            public_server: PublicServer::Default,
            on: true,
            text: true,
            images: true,
            stream: false,
        }
    }
}

/// A way to the other computer.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Line {
    Auto,
    /// Through the network card, also by punching holes.
    Direct,
    Tailscale,
    /// An address of homescale or one that was entered.
    Address(String),
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Auto => "auto",
            Self::Direct => "direct",
            Self::Tailscale => "tailscale",
            Self::Address(a) => a,
        })
    }
}

impl From<Line> for String {
    fn from(line: Line) -> Self {
        line.to_string()
    }
}

impl TryFrom<String> for Line {
    type Error = Error;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

impl FromStr for Line {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Ok(match s.trim() {
            "auto" => Self::Auto,
            "direct" => Self::Direct,
            "tailscale" => Self::Tailscale,
            address => Self::Address(address_of(address)?),
        })
    }
}

/// An IP address, with a port if it is not the usual one.
pub fn address_of(s: &str) -> Result<String> {
    let s = s.trim();
    let valid = s.parse::<IpAddr>().is_ok() || s.parse::<std::net::SocketAddr>().is_ok();
    if valid {
        Ok(s.to_owned())
    } else {
        Err(Error::Config(format!("{s} 不是 IP 地址")))
    }
}

/// Tailscale gives every device an address from these ranges.
pub fn is_tailscale(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64,
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// Helps two computers find each other the first time, and relays when there
/// is no direct way. It sees addresses, never content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum PublicServer {
    Default,
    Off,
    Custom(String),
}

impl From<PublicServer> for String {
    fn from(server: PublicServer) -> Self {
        match server {
            PublicServer::Default => "default".into(),
            PublicServer::Off => "off".into(),
            PublicServer::Custom(url) => url,
        }
    }
}

impl TryFrom<String> for PublicServer {
    type Error = Error;

    fn try_from(s: String) -> Result<Self> {
        match s.trim() {
            "default" => Ok(Self::Default),
            "off" => Ok(Self::Off),
            url if url.starts_with("https://") && url.len() > 8 => Ok(Self::Custom(url.into())),
            other => Err(Error::Config(format!("{other} 不是 https:// 开头的地址"))),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    /// Its public key.
    pub id: String,
    pub name: String,
    /// Where it was last known to be, inside tunnels such as Tailscale.
    #[serde(default)]
    pub addresses: Vec<String>,
    /// The same for its network card.
    #[serde(default)]
    pub direct: Vec<String>,
    /// The public server where it can be found.
    #[serde(default)]
    pub relay: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkStatus {
    pub peer: Option<Peer>,
    /// In use now.
    pub active: Option<ActiveLine>,
    /// All that work now.
    pub lines: Vec<ActiveLine>,
    pub settings: LinkSettings,
    /// Why there is no connection, when more is known than "not there".
    pub trouble: Option<String>,
    /// Files on their way, and those that ended a short while ago.
    #[serde(default)]
    pub transfers: Vec<Transfer>,
    #[serde(default)]
    pub stream: StreamState,
}

/// What Moonlight here can expect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamState {
    /// The other computer allows nothing. Also where Sunshine runs.
    #[default]
    Off,
    /// Moonlight can connect to 127.0.0.1.
    Ready,
    /// A picture is on its way, in either direction.
    Running,
    /// There is only a line through the public server, which is not for
    /// streams.
    Relayed,
    /// Another program has this port.
    Taken(u16),
    /// Nothing listens on the other computer.
    NoHost,
}

/// A file on its way to or from the other computer.
// No Debug: file names must not reach logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    /// Counts from the start of the service.
    pub id: u64,
    pub name: String,
    pub incoming: bool,
    /// In bytes, like `done`.
    pub size: u64,
    pub done: u64,
    pub state: TransferState,
    /// Why it failed, or that the other side cancelled it.
    pub why: Option<String>,
    /// Where a file that was received is now.
    pub path: Option<String>,
}

impl fmt::Debug for Transfer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Transfer({}, {:?})", self.id, self.state)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    /// For its turn, or for a new connection.
    Waiting,
    Running,
    Done,
    Cancelled,
    Failed,
}

impl TransferState {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Waiting | Self::Running)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveLine {
    pub line: Line,
    /// Through the public server.
    pub relayed: bool,
    pub rtt_ms: Option<u32>,
}

/// Where the channel delivers. Does not keep the service alive.
#[derive(Clone)]
pub struct Inlet(pub(crate) Weak<Shared>);

/// Taken when content starts to arrive, to notice a newer local copy.
#[derive(Clone, Copy, Debug)]
pub struct Ticket(pub(crate) u64);

impl Inlet {
    /// `None` while recording is paused or after the end of the service.
    pub fn begin(&self) -> Option<Ticket> {
        self.0.upgrade()?.with(|e| e.begin(now_ms()))
    }

    /// Puts content on the clipboard and into the history. Returns false when
    /// something newer was copied here in the meantime.
    pub fn deliver(&self, ticket: Ticket, content: &Content, source: &str) -> bool {
        self.0
            .upgrade()
            .is_some_and(|s| s.with(|e| e.deliver(ticket, content, source, now_ms())))
    }

    /// Tells everyone who shows the status.
    pub fn changed(&self) {
        if let Some(shared) = self.0.upgrade() {
            shared.with(|e| e.link_changed());
        }
    }

    pub fn settings(&self) -> LinkSettings {
        let settings = self.0.upgrade().map(|s| s.with(|e| e.link_settings()));
        settings.unwrap_or_default()
    }

    pub fn peer(&self) -> Option<Peer> {
        self.0.upgrade()?.with(|e| e.peer())
    }

    pub fn set_peer(&self, peer: Option<Peer>) -> Result<()> {
        let shared = self.0.upgrade().ok_or(Error::NotRunning)?;
        shared.with(|e| e.set_peer(peer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaks_like_the_mac_app() {
        // The same texts are in mac/Tests/CopyferryKitTests/LinkTests.swift.
        let status = r#"{"peer":{"id":"x","name":"desk","addresses":["100.64.0.1:47650","10.88.0.1:47650","[fd00::1]:47650","127.0.0.1:9"],"direct":[],"relay":null},"active":{"line":"10.88.0.1","relayed":true,"rtt_ms":5},"lines":[{"line":"10.88.0.1","relayed":true,"rtt_ms":5}],"settings":{"line":"10.0.0.7","addresses":["10.88.0.1"],"public_server":"https://relay.example.com","on":false,"text":true,"images":false,"stream":true},"trouble":null,"transfers":[],"stream":{"taken":47989}}"#;
        let parsed: LinkStatus = serde_json::from_str(status).unwrap();
        assert_eq!(serde_json::to_string(&parsed).unwrap(), status);
        for (state, text) in [
            (StreamState::Off, "off"),
            (StreamState::Ready, "ready"),
            (StreamState::Running, "running"),
            (StreamState::Relayed, "relayed"),
            (StreamState::NoHost, "no_host"),
        ] {
            assert_eq!(serde_json::to_value(state).unwrap(), text);
        }
        let configure = r#"{"addresses":["10.88.0.1"],"images":false,"line":"10.0.0.7","link":"configure","on":false,"op":"link","public_server":"https:\/\/relay.example.com","stream":true,"text":true}"#;
        let request: crate::protocol::Request = serde_json::from_str(configure).unwrap();
        let expected = LinkRequest::Configure(parsed.settings);
        assert!(request == crate::protocol::Request::Link(expected));
        for (json, expected) in [
            (r#"{"link":"pair_code","op":"link"}"#, LinkRequest::PairCode),
            (
                r#"{"code":"c","link":"pair","op":"link"}"#,
                LinkRequest::Pair { code: "c".into() },
            ),
            (r#"{"link":"unpair","op":"link"}"#, LinkRequest::Unpair),
        ] {
            let request: crate::protocol::Request = serde_json::from_str(json).unwrap();
            assert!(
                request == crate::protocol::Request::Link(expected),
                "{json}"
            );
        }
    }

    #[test]
    fn transfers_speak_like_the_mac_app() {
        // The same texts are in mac/Tests/CopyferryKitTests/TransferTests.swift.
        let one = r#"{"id":7,"name":"a.zip","incoming":true,"size":10,"done":4,"state":"running","why":null,"path":null}"#;
        let parsed: Transfer = serde_json::from_str(one).unwrap();
        assert_eq!(parsed.state, TransferState::Running);
        assert_eq!(serde_json::to_string(&parsed).unwrap(), one);
        for (state, active) in [
            (TransferState::Waiting, true),
            (TransferState::Running, true),
            (TransferState::Done, false),
            (TransferState::Cancelled, false),
            (TransferState::Failed, false),
        ] {
            assert_eq!(state.is_active(), active);
        }
        for (json, expected) in [
            (
                r#"{"link":"send","op":"link","paths":["/a b"]}"#,
                LinkRequest::Send {
                    paths: vec!["/a b".into()],
                },
            ),
            (
                r#"{"ids":[7,8],"link":"cancel","op":"link"}"#,
                LinkRequest::Cancel { ids: vec![7, 8] },
            ),
        ] {
            let request: crate::protocol::Request = serde_json::from_str(json).unwrap();
            assert!(request == crate::protocol::Request::Link(expected));
        }
        let reply = serde_json::to_string(&Reply::Sending(vec![7])).unwrap();
        assert_eq!(reply, r#"{"op":"sending","data":[7]}"#);
        // An older service says nothing about files.
        let mut old = serde_json::to_value(LinkStatus::default()).unwrap();
        old.as_object_mut().unwrap().remove("transfers");
        let old: LinkStatus = serde_json::from_value(old).unwrap();
        assert!(old.transfers.is_empty());
    }

    #[test]
    fn tailscale_addresses() {
        for yes in ["100.64.0.1", "100.127.255.254", "fd7a:115c:a1e0::1"] {
            assert!(is_tailscale(yes.parse().unwrap()), "{yes}");
        }
        for no in ["100.63.0.1", "100.128.0.1", "10.88.0.1", "fd7a::1"] {
            assert!(!is_tailscale(no.parse().unwrap()), "{no}");
        }
    }
}
