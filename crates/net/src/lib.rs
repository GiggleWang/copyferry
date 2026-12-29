//! The channel to the other computer: pairing, lines, and what travels on them.
//!
//! Every place of this computer that a line can start from, its network card
//! or a tunnel, has an endpoint of its own (`ground`). A connection between two
//! of them is a session (`session`). The hub (`hub`) opens and ends sessions
//! and picks the one to use. Clipboard content travels in `clips`, files in
//! `files`, with the list of them in `board` and the disk in `store`. What
//! Moonlight and Sunshine say to each other travels in `stream`.

mod board;
mod choose;
mod clips;
mod code;
mod files;
mod ground;
mod hub;
mod identity;
mod interfaces;
mod names;
mod session;
mod steady;
mod store;
mod stream;
mod wire;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use copyferry_core::Result;
use copyferry_core::content::Content;
use copyferry_core::link::{Inlet, Link, LinkRequest, LinkStatus};
use copyferry_core::protocol::Reply;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use clips::Desk;
use files::Files;
use ground::Surroundings;
use hub::{Command, Hub};
use stream::Ports;

/// How long a request may take. Programs that ask give up after 30 seconds.
const ANSWER: Duration = Duration::from_secs(25);

pub struct Options {
    /// What the other computer shows for this one.
    pub name: String,
    surroundings: Box<dyn Surroundings>,
    /// False only in tests, which must stay on this computer.
    public: bool,
    pace: hub::Pace,
    /// Where files go. Usually where the system says.
    downloads: Option<PathBuf>,
    /// Of Sunshine, or in its place.
    ports: Ports,
}

impl Options {
    pub fn new(name: String) -> Self {
        Self {
            name,
            surroundings: Box::new(ground::System::default()),
            public: true,
            pace: hub::Pace::default(),
            downloads: None,
            ports: Ports::default(),
        }
    }

    /// Uses only these ports of this computer, and not the real downloads.
    #[cfg(feature = "test-util")]
    pub fn loopback(name: String, ports: Vec<u16>, downloads: PathBuf) -> Self {
        Self {
            downloads: Some(downloads),
            surroundings: Box::new(ground::Loopback(ports)),
            public: false,
            ..Self::new(name)
        }
    }

    /// Uses the real networks, but not the real downloads.
    #[cfg(feature = "test-util")]
    pub fn trial(name: String, downloads: PathBuf) -> Self {
        Self {
            downloads: Some(downloads),
            ..Self::new(name)
        }
    }

    /// Uses ports from this one on in place of the real ones for streams.
    #[cfg(feature = "test-util")]
    pub fn stream_from(&mut self, first: u16) {
        self.ports = Ports::from(first);
    }
}

pub struct Net {
    commands: UnboundedSender<Command>,
    status: Arc<Mutex<LinkStatus>>,
    desk: Arc<Desk>,
    files: Arc<Files>,
    ended: Mutex<Receiver<()>>,
}

impl Net {
    /// Returns at once. Trouble shows up in the status, because the history
    /// works without a channel.
    pub fn start(dir: &Path, inlet: Inlet, mut options: Options) -> Arc<Self> {
        let (commands, inbox) = unbounded_channel();
        let (end, ended) = channel();
        let status = Arc::new(Mutex::new(LinkStatus {
            peer: inlet.peer(),
            settings: inlet.settings(),
            ..LinkStatus::default()
        }));
        let desk = Arc::new(Desk::default());
        let files = Files::new(options.downloads.take(), dir.join("parts"));
        let files = Arc::new(files);
        let net = Arc::new(Self {
            commands,
            status: status.clone(),
            desk: desk.clone(),
            files: files.clone(),
            ended: Mutex::new(ended),
        });
        let dir = dir.to_owned();
        let work = move || {
            let farewell = Farewell {
                status: status.clone(),
                inlet: inlet.clone(),
                _end: end,
            };
            let result = run(&dir, inbox, inlet, options, status, desk, files);
            farewell.say(result);
        };
        let thread = std::thread::Builder::new().name("copyferry-net".into());
        if let Err(e) = thread.spawn(work) {
            lock(&net.status).trouble = Some(format!("同步无法启动：{e}"));
        }
        net
    }

    /// Says goodbye to the other computer. Takes at most about a second.
    pub fn stop(&self) {
        let _ = self.commands.send(Command::Stop);
        let _ = lock(&self.ended).recv_timeout(Duration::from_millis(1500));
    }
}

#[cfg(test)]
impl Net {
    pub fn look_around(&self) {
        let _ = self.commands.send(Command::LookAround);
    }

    pub fn age_offer(&self) {
        let (tx, rx) = channel();
        let _ = self.commands.send(Command::AgeOffer(tx));
        let _ = rx.recv_timeout(ANSWER);
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        // Without waiting: this may be the thread to wait for.
        let _ = self.commands.send(Command::Stop);
    }
}

impl Link for Net {
    fn copied(&self, content: &Content) {
        self.desk.put(content);
    }

    fn answer(&self, request: LinkRequest) -> Reply {
        let (tx, rx) = channel();
        let _ = self.commands.send(Command::Request(request, tx));
        rx.recv_timeout(ANSWER).unwrap_or_else(|_| {
            let trouble = self.status().trouble;
            Reply::Error(trouble.unwrap_or_else(|| "同步没有响应，请稍后再试".into()))
        })
    }

    fn status(&self) -> LinkStatus {
        let mut status = lock(&self.status).clone();
        status.transfers = self.files.board.list();
        status
    }
}

fn run(
    dir: &Path,
    inbox: tokio::sync::mpsc::UnboundedReceiver<Command>,
    inlet: Inlet,
    options: Options,
    status: Arc<Mutex<LinkStatus>>,
    desk: Arc<Desk>,
    files: Arc<Files>,
) -> Result<()> {
    files.sweep();
    let key = identity::identity(dir)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(8)
        .build()?;
    runtime.block_on(Hub::new(key, inlet, options, status, desk, files).run(inbox));
    runtime.shutdown_timeout(Duration::from_millis(200));
    Ok(())
}

/// Leaves a true status behind, even after a panic.
struct Farewell {
    status: Arc<Mutex<LinkStatus>>,
    inlet: Inlet,
    _end: std::sync::mpsc::Sender<()>,
}

impl Farewell {
    fn say(self, result: Result<()>) {
        if let Err(e) = result {
            self.leave(Some(format!("同步无法启动：{e}")));
        } else {
            self.leave(None);
        }
    }

    fn leave(&self, trouble: Option<String>) {
        let mut status = lock(&self.status);
        status.active = None;
        status.lines.clear();
        status.trouble = trouble;
        drop(status);
        self.inlet.changed();
    }
}

impl Drop for Farewell {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.leave(Some("同步意外停止，请重新启动 copyferry".into()));
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
