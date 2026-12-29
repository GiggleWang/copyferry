//! What one computer shows and the other one enters, once.

use std::net::{IpAddr, SocketAddr};

use copyferry_core::{Error, Result};
use data_encoding::BASE32_NOPAD;
use iroh::{EndpointId, RelayUrl};
use sha2::{Digest, Sha256};

const PREFIX: &str = "copyferry-";
const VERSION: u8 = 1;
const CHECK: usize = 4;
/// More than this is no code of ours.
const MAX_TEXT: usize = 2000;

pub type Secret = [u8; 16];

// No Debug: whoever has the secret can pair.
#[derive(Clone, PartialEq, Eq)]
pub struct Code {
    pub id: EndpointId,
    pub secret: Secret,
    /// Inside tunnels such as Tailscale.
    pub addresses: Vec<SocketAddr>,
    /// Of the network card.
    pub direct: Vec<SocketAddr>,
    pub relay: Option<RelayUrl>,
}

impl Code {
    pub fn to_text(&self) -> String {
        let mut b = vec![VERSION];
        b.extend(self.id.as_bytes());
        b.extend(self.secret);
        for list in [&self.addresses, &self.direct] {
            let list = &list[..list.len().min(8)];
            b.push(list.len() as u8);
            for a in list {
                match a.ip() {
                    IpAddr::V4(ip) => {
                        b.push(4);
                        b.extend(ip.octets());
                    }
                    IpAddr::V6(ip) => {
                        b.push(6);
                        b.extend(ip.octets());
                    }
                }
                b.extend(a.port().to_be_bytes());
            }
        }
        if let Some(relay) = &self.relay {
            b.extend(relay.as_str().as_bytes());
        }
        b.extend(check(&b));
        format!("{PREFIX}{}", BASE32_NOPAD.encode(&b).to_lowercase())
    }

    /// Forgives line breaks and spaces, which chat programs add.
    pub fn parse(text: &str) -> Result<Self> {
        let wrong = || Error::Remote("配对码不完整或有误，请重新复制".into());
        let text: String = text.split_whitespace().collect::<String>().to_lowercase();
        let body = text.strip_prefix(PREFIX).ok_or_else(wrong)?;
        if body.len() > MAX_TEXT {
            return Err(wrong());
        }
        let bytes = BASE32_NOPAD
            .decode(body.to_uppercase().as_bytes())
            .map_err(|_| wrong())?;
        let (content, sum) = bytes.split_last_chunk::<CHECK>().ok_or_else(wrong)?;
        if check(content) != *sum {
            return Err(wrong());
        }
        // Only now is the version sure to be a version.
        if content.first() != Some(&VERSION) {
            return Err(Error::Remote(
                "配对码来自其他版本的 copyferry，请更新两台电脑上的软件".into(),
            ));
        }
        let mut rest = Reader(&content[1..]);
        let id = EndpointId::from_bytes(rest.take().ok_or_else(wrong)?).map_err(|_| wrong())?;
        let secret = *rest.take().ok_or_else(wrong)?;
        let addresses = rest.addresses().ok_or_else(wrong)?;
        let direct = rest.addresses().ok_or_else(wrong)?;
        let relay = match rest.0 {
            [] => None,
            url => {
                let url = std::str::from_utf8(url).map_err(|_| wrong())?;
                Some(url.parse().map_err(|_| wrong())?)
            }
        };
        Ok(Self {
            id,
            secret,
            addresses,
            direct,
            relay,
        })
    }
}

fn check(b: &[u8]) -> [u8; CHECK] {
    let sum = Sha256::digest(b);
    [sum[0], sum[1], sum[2], sum[3]]
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take<const N: usize>(&mut self) -> Option<&'a [u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(head)
    }

    fn addresses(&mut self) -> Option<Vec<SocketAddr>> {
        let [n] = *self.take()?;
        (0..n)
            .map(|_| {
                let ip: IpAddr = match *self.take()? {
                    [4] => (*self.take::<4>()?).into(),
                    [6] => (*self.take::<16>()?).into(),
                    _ => return None,
                };
                Some(SocketAddr::new(ip, u16::from_be_bytes(*self.take()?)))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    fn sample() -> Code {
        Code {
            id: SecretKey::from_bytes(&[7; 32]).public(),
            secret: [9; 16],
            addresses: vec!["100.64.0.2:47650".parse().unwrap()],
            direct: vec![
                "192.168.0.2:47651".parse().unwrap(),
                "[2001:db8::1]:47651".parse().unwrap(),
            ],
            relay: Some("https://relay.example.com./".parse().unwrap()),
        }
    }

    #[test]
    fn survives_the_trip_through_a_chat() {
        let code = sample();
        let text = code.to_text();
        assert!(Code::parse(&text).unwrap() == code);
        let (a, b) = text.split_at(60);
        assert!(Code::parse(&format!("  {a}\n {b}\n")).unwrap() == code);
        assert!(Code::parse(&text.to_uppercase()).unwrap() == code);
        let bare = Code {
            addresses: vec![],
            direct: vec![],
            relay: None,
            ..code
        };
        assert!(Code::parse(&bare.to_text()).unwrap() == bare);
    }

    #[test]
    fn every_changed_or_missing_character_is_noticed() {
        let text = sample().to_text();
        for i in PREFIX.len()..text.len() {
            let mut wrong = text.clone().into_bytes();
            wrong[i] = if wrong[i] == b'a' { b'b' } else { b'a' };
            assert!(
                Code::parse(std::str::from_utf8(&wrong).unwrap()).is_err(),
                "{i}"
            );
            assert!(Code::parse(&text[..i]).is_err(), "{i}");
        }
        for bad in ["", "copyferry-", "hello", &"a".repeat(100_000)] {
            assert!(Code::parse(bad).is_err());
        }
    }

    #[test]
    fn a_later_version_asks_for_an_update() {
        let text = sample().to_text();
        let body = text[PREFIX.len()..].to_uppercase();
        let mut b = BASE32_NOPAD.decode(body.as_bytes()).unwrap();
        b.truncate(b.len() - CHECK);
        b[0] = VERSION + 1;
        b.extend(check(&b));
        let e = Code::parse(&format!("{PREFIX}{}", BASE32_NOPAD.encode(&b))).err();
        assert!(e.unwrap().to_string().contains("更新"));
    }
}
