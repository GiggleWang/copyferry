//! What the two computers say to each other: one JSON object per line.

use std::net::SocketAddr;

use iroh::RelayUrl;
use iroh::endpoint::{RecvStream, SendStream};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub const ALPN: &[u8] = b"copyferry";
/// Changes only when the two sides could no longer understand each other.
pub const VERSION: u32 = 1;
const MAX_LINE: u64 = 16 * 1024;
const MAX_NAME: usize = 64;
const MAX_ADDRESSES: usize = 16;

/// Why a connection was ended.
pub mod close {
    pub const LEAVING: u32 = 0;
    /// Not paired. Says nothing else.
    pub const REFUSED: u32 = 1;
    /// The reason is the version of the side that closes.
    pub const VERSION: u32 = 2;
    pub const UNPAIRED: u32 = 3;
    /// There is a better connection.
    pub const REPLACED: u32 = 4;
    /// Does not answer.
    pub const SILENT: u32 = 5;
}

// No Debug: it may contain the secret of a pairing code.
#[derive(Serialize, Deserialize)]
pub struct Hello {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<[u8; 16]>,
}

/// Said only to the paired computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    pub name: String,
    /// Differs after every start.
    pub run: u64,
    /// Grows with every change. Different lines may deliver out of order.
    pub edition: u64,
    /// Inside tunnels such as Tailscale.
    pub addresses: Vec<SocketAddr>,
    /// Of the network card, also as seen from outside.
    pub direct: Vec<SocketAddr>,
    pub relay: Option<RelayUrl>,
    pub text: bool,
    pub images: bool,
    /// Whether it takes files. The first version did not.
    #[serde(default)]
    pub files: bool,
    /// Whether Moonlight may connect to it.
    #[serde(default)]
    pub stream: bool,
}

impl About {
    /// The other computer is trusted, but not to be free of mistakes.
    pub fn tidy(mut self) -> Self {
        let printable = |c: &char| !c.is_control() && !is_invisible(*c);
        self.name = self.name.chars().filter(printable).take(MAX_NAME).collect();
        if self.name.trim().is_empty() {
            self.name = "另一台电脑".into();
        }
        self.addresses.truncate(MAX_ADDRESSES);
        self.direct.truncate(MAX_ADDRESSES);
        self
    }
}

/// Characters that change the direction or the look of the text around them.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Message {
    Ping,
    Pong,
    /// The clip with this number has been dealt with, whatever became of it.
    Got {
        seq: u64,
    },
    /// Replaces what was said before.
    About(About),
    /// From a later version.
    #[serde(other)]
    Unknown,
}

pub type Lines = BufReader<RecvStream>;

pub async fn read<T: DeserializeOwned>(from: &mut Lines) -> Option<T> {
    hear(from).await.ok()?
}

/// The same, but says when the stream itself failed.
pub async fn hear<T: DeserializeOwned>(from: &mut Lines) -> std::io::Result<Option<T>> {
    let mut line = Vec::new();
    from.take(MAX_LINE).read_until(b'\n', &mut line).await?;
    if line.pop() != Some(b'\n') {
        return Ok(None);
    }
    Ok(serde_json::from_slice(&line).ok())
}

pub async fn write(to: &mut SendStream, what: &impl Serialize) -> Option<()> {
    let mut line = serde_json::to_vec(what).ok()?;
    line.push(b'\n');
    to.write_all(&line).await.ok()?;
    to.flush().await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_versions_may_say_more() {
        let m: Message = serde_json::from_str(r#"{"is":"stream","port":1}"#).unwrap();
        assert_eq!(m, Message::Unknown);
        let m: Message = serde_json::from_str(r#"{"is":"got","seq":3,"more":1}"#).unwrap();
        assert_eq!(m, Message::Got { seq: 3 });
    }

    #[test]
    fn a_strange_introduction_is_tidied() {
        let about = About {
            name: format!("a\u{202e}\n\u{7}{}", "b".repeat(1000)),
            run: 0,
            edition: 0,
            addresses: vec!["1.1.1.1:1".parse().unwrap(); 1000],
            direct: vec![],
            relay: None,
            text: true,
            images: true,
            files: true,
            stream: false,
        };
        let tidy = about.clone().tidy();
        assert_eq!(tidy.name, format!("a{}", "b".repeat(63)));
        assert_eq!(tidy.addresses.len(), 16);
        let first = serde_json::to_value(&about).unwrap();
        let mut first = first.as_object().unwrap().clone();
        first.retain(|key, _| key != "files" && key != "stream");
        let first: About = serde_json::from_value(first.into()).unwrap();
        assert!(!first.files && !first.stream, "the first version had none");
        let nameless = About {
            name: "\n".into(),
            ..about
        };
        assert_eq!(nameless.tidy().name, "另一台电脑");
    }
}
