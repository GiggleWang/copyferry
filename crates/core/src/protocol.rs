//! Messages between the service and its clients: one JSON object per line.

use serde::{Deserialize, Serialize};

use crate::history::{Entry, Stats};
use crate::link::{LinkRequest, LinkStatus};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    List {
        limit: usize,
    },
    Search {
        query: String,
        limit: usize,
    },
    Show {
        id: i64,
    },
    Copy {
        id: i64,
    },
    Pin {
        id: i64,
        on: bool,
    },
    Delete {
        id: i64,
    },
    Clear {
        all: bool,
    },
    /// Without `minutes`, until resumed.
    Pause {
        minutes: Option<u32>,
    },
    Resume,
    Status,
    /// A small image for lists.
    Thumbnail {
        id: i64,
    },
    Settings,
    Configure(Settings),
    /// Answered as soon as something visible differs from `revision`, or after
    /// a while in any case. Start with 0.
    Wait {
        revision: u64,
    },
    /// For the channel to the other computer.
    Link(LinkRequest),
}

// No Debug: replies carry clipboard content, which must not reach logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", content = "data", rename_all = "snake_case")]
pub enum Reply {
    Entries(Vec<Entry>),
    Text(String),
    Image {
        png_base64: String,
    },
    Done,
    Cleared(usize),
    Status(Status),
    Settings(Settings),
    Revision(u64),
    /// The numbers of the transfers, in the order of the paths.
    Sending(Vec<u64>),
    Error(String),
}

/// What people can change. Applies at once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub retention_days: u32,
    pub max_entries: usize,
    pub max_image_mb: u64,
    pub ignored_apps: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub device: String,
    /// Why the clipboard is unavailable. `None` when it works.
    pub clipboard: Option<String>,
    /// Unix milliseconds. `i64::MAX` means until resumed.
    pub paused_until: Option<i64>,
    pub stats: Stats,
    pub notice: Option<String>,
    #[serde(default)]
    pub host: Host,
    /// Without a channel, or from an older service, nothing.
    #[serde(default)]
    pub link: Option<Box<LinkStatus>>,
}

/// The program that runs the service.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Host {
    #[default]
    Daemon,
    App,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_format_is_stable() {
        let json = |r: &Request| serde_json::to_string(r).unwrap();
        assert_eq!(
            json(&Request::Pin { id: 3, on: true }),
            r#"{"op":"pin","id":3,"on":true}"#
        );
        assert_eq!(json(&Request::Status), r#"{"op":"status"}"#);
        assert_eq!(
            serde_json::to_string(&Reply::Text("a\nb".into())).unwrap(),
            r#"{"op":"text","data":"a\nb"}"#
        );
        assert_eq!(
            serde_json::to_string(&Reply::Done).unwrap(),
            r#"{"op":"done"}"#
        );
    }

    #[test]
    fn replies_round_trip() {
        for r in [
            Reply::Entries(vec![]),
            Reply::Image {
                png_base64: "AA==".into(),
            },
            Reply::Cleared(3),
            Reply::Error("x".into()),
        ] {
            let line = serde_json::to_string(&r).unwrap();
            assert!(serde_json::from_str::<Reply>(&line).unwrap() == r, "{line}");
        }
    }
}
