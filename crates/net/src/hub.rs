//! Keeps the sessions with the other computer and picks the one to use.
//! Everything here runs on one thread, one event after the other.

use std::collections::HashMap;
use std::future::pending;
use std::net::{IpAddr, SocketAddr};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use copyferry_core::content::Kind;
use copyferry_core::link::{
    ActiveLine, Inlet, Line, LinkRequest, LinkSettings, LinkStatus, Peer, PublicServer,
    is_tailscale,
};
use copyferry_core::protocol::Reply;
use iroh::endpoint::{Connection, Endpoint};
use iroh::{EndpointAddr, EndpointId, RelayUrl, SecretKey, TransportAddr};
use n0_watcher::Watcher as _;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{sleep_until, timeout};

use crate::choose::{Candidate, Chooser};
use crate::clips::{self, Copy, Desk};
use crate::code::{Code, Secret};
use crate::files::{Files, Road, Roads};
use crate::ground::{self, Ground, Reach, Surroundings, label};
use crate::session::{self, Beat, Failure, Gate, Meeting, Offer, Pulse, Session, Waits, end};
use crate::stream::{self, Streams, Way, Ways};
use crate::wire::{self, About, Message, close};
use crate::{Options, lock, store};

/// Connections from outside that have not introduced themselves yet.
const MAX_NEWCOMERS: usize = 8;
const MAX_SESSIONS: usize = 16;
/// Answers that wait to be sent. A partner that lets them pile up is lost.
const MAX_REPLIES: usize = 64;
/// How long a copy waits for a connection, such as after waking up.
const WAIT_FOR_LINE: Duration = Duration::from_secs(10);
/// How long a copy may take altogether.
const WAIT_FOR_ANSWER: Duration = Duration::from_secs(120);
/// A connection may be replaced by a double at any time, which costs a try.
const MAX_TRIES: u32 = 5;
const JOIN: Duration = Duration::from_secs(15);
/// For the public server, before a pairing code is made without it.
const ONLINE: Duration = Duration::from_secs(4);
const GOODBYE: Duration = Duration::from_millis(800);

pub struct Pace {
    /// How often a quiet line is checked.
    pub ping: Duration,
    /// How long the other side may take to answer. Then another line is used.
    pub patience: Duration,
    /// How long a line that does not answer is kept in case it comes back.
    pub silence: Duration,
    /// Milliseconds between attempts to connect. The last one repeats.
    pub retries: &'static [u64],
    /// How long the wished line may be missing before that is mentioned.
    pub wish: Duration,
    /// How often to look for a change of the network that nobody reported.
    pub look: Duration,
    /// How often a line is checked at least while a picture depends on it.
    pub stream: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            ping: Duration::from_secs(5),
            patience: Duration::from_secs(3),
            silence: Duration::from_secs(30),
            retries: &[1000, 2000, 5000, 10_000, 30_000],
            wish: Duration::from_secs(5),
            look: Duration::from_secs(60),
            stream: Duration::from_secs(1),
        }
    }
}

pub enum Command {
    Request(LinkRequest, Sender<Reply>),
    #[cfg(test)]
    LookAround,
    #[cfg(test)]
    AgeOffer(Sender<()>),
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Outside,
    /// We dialled the paired computer.
    Dialled,
    /// We dialled for this attempt to join.
    Joining(u64),
}

enum Event {
    Arrived(Ground, EndpointId, Result<Box<Session>, Failure>, Origin),
    Said(u64, Message),
    Ended(u64, Option<u32>),
    /// The addresses of an endpoint, or those of this computer.
    Moved,
}

/// An open endpoint.
struct Post {
    ground: Ground,
    endpoint: Endpoint,
    reach: Reach,
    tasks: Vec<JoinHandle<()>>,
    dialling: bool,
    attempts: usize,
    next: Instant,
}

struct Live {
    id: u64,
    ground: Ground,
    line: Line,
    conn: Connection,
    /// The start of the program at the other end.
    run: u64,
    replies: mpsc::Sender<Message>,
    pulse: Pulse,
    /// The other side does not answer now. It is not used while there is
    /// another one, and goes on at once when the network comes back.
    quiet: bool,
    /// What files on the same ground had brought when we last looked.
    heard: u64,
}

impl Live {
    fn meeting(&self) -> Meeting {
        Meeting {
            id: self.id,
            run: self.run,
        }
    }
}

/// Entering a code of the other computer.
struct Joining {
    number: u64,
    code: Code,
    reply: Sender<Reply>,
    until: Instant,
    waiting_for: usize,
    refused: bool,
}

struct Outgoing {
    copy: Copy,
    since: Instant,
    tries: u32,
    /// The session it is on, and what stops it.
    on: Option<(u64, oneshot::Sender<()>)>,
}

pub struct Hub {
    key: SecretKey,
    inlet: Inlet,
    surroundings: Box<dyn Surroundings>,
    public: bool,
    pace: Pace,
    status: Arc<Mutex<LinkStatus>>,
    desk: Arc<Desk>,
    files: Arc<Files>,
    streams: Arc<Streams>,
    gate: Arc<Mutex<Gate>>,
    accepts: Arc<Mutex<(bool, bool)>>,
    newcomers: Arc<Semaphore>,
    events: mpsc::Sender<Event>,
    posts: Vec<Post>,
    /// Oldest first.
    live: Vec<Live>,
    next_id: u64,
    active: Option<u64>,
    chooser: Chooser,
    peer: Option<Peer>,
    /// Until when others may reach us without a partner, to become one.
    open_until: Option<Instant>,
    /// What it said about itself last.
    theirs: Option<About>,
    settings: LinkSettings,
    joining: Option<Joining>,
    outgoing: Option<Outgoing>,
    /// The status as of the last announcement.
    announced: LinkStatus,
    /// Why an endpoint could not be opened.
    blocked: Option<String>,
    /// What the other computer said when it turned us away.
    turned_away: Option<String>,
    /// Since when the wished line is missing.
    missing: Option<Instant>,
    looked: Instant,
}

pub fn nobody() -> About {
    About {
        name: String::new(),
        run: rand::random(),
        edition: 0,
        addresses: vec![],
        direct: vec![],
        relay: None,
        text: true,
        images: true,
        files: true,
        stream: false,
    }
}

fn id_of(peer: &Peer) -> Option<EndpointId> {
    peer.id.parse().ok()
}

fn parsed(addresses: &[String]) -> Vec<SocketAddr> {
    addresses.iter().filter_map(|a| a.parse().ok()).collect()
}

fn is_card(ground: &Ground) -> bool {
    matches!(ground, Ground::Card { .. })
}

impl Hub {
    pub fn new(
        key: SecretKey,
        inlet: Inlet,
        options: Options,
        status: Arc<Mutex<LinkStatus>>,
        desk: Arc<Desk>,
        files: Arc<Files>,
    ) -> Self {
        let peer = inlet.peer().filter(|p| id_of(p).is_some());
        let settings = inlet.settings();
        let about = About {
            name: options.name,
            text: settings.shares(Kind::Text),
            images: settings.shares(Kind::Image),
            stream: settings.stream,
            ..nobody()
        };
        let accepts = (about.text, about.images);
        let gate = Gate {
            peer: peer.as_ref().and_then(id_of),
            offer: None,
            about,
        };
        Self {
            key,
            inlet,
            surroundings: options.surroundings,
            public: options.public,
            pace: options.pace,
            status,
            desk,
            files,
            streams: Arc::new(Streams::new(options.ports)),
            gate: Arc::new(Mutex::new(gate)),
            accepts: Arc::new(Mutex::new(accepts)),
            newcomers: Arc::new(Semaphore::new(MAX_NEWCOMERS)),
            // Replaced when it runs.
            events: mpsc::channel(1).0,
            posts: vec![],
            live: vec![],
            next_id: 0,
            active: None,
            chooser: Chooser::default(),
            peer,
            open_until: None,
            theirs: None,
            settings,
            joining: None,
            outgoing: None,
            announced: LinkStatus::default(),
            blocked: None,
            turned_away: None,
            missing: None,
            looked: Instant::now(),
        }
    }

    pub async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        let (events, mut inbox) = mpsc::channel(64);
        self.events = events;
        tokio::spawn(self.files.clone().send());
        tokio::spawn(self.files.clone().tell(self.inlet.clone()));
        self.streams.allow(self.settings.stream);
        tokio::spawn(self.streams.clone().run());
        let monitor = netwatch::netmon::Monitor::new().await.ok();
        let mut network = monitor.as_ref().map(|m| m.interface_state());
        self.look_around().await;
        let desk = self.desk.clone();
        let streams = self.streams.clone();
        loop {
            self.review();
            let wake = self.act();
            tokio::select! {
                command = commands.recv() => match command {
                    None | Some(Command::Stop) => break,
                    Some(Command::Request(request, reply)) => self.answer(request, reply).await,
                    #[cfg(test)]
                    Some(Command::LookAround) => self.look_around().await,
                    #[cfg(test)]
                    Some(Command::AgeOffer(done)) => {
                        if let Some(offer) = &mut lock(&self.gate).offer {
                            offer.age();
                        }
                        self.open_until = Some(Instant::now());
                        let _ = done.send(());
                    }
                },
                event = inbox.recv() => match event {
                    Some(Event::Moved) => self.introduce_again(),
                    Some(event) => self.hear(event),
                    None => break,
                },
                () = desk.fresh.notified() => self.pick_up(),
                // Shown by the next review.
                () = streams.news.notified() => {}
                () = async {
                    let changed = match &mut network {
                        Some(network) => network.updated().await.is_ok(),
                        None => pending().await,
                    };
                    if !changed {
                        pending::<()>().await;
                    }
                } => self.look_around().await,
                () = sleep_until(wake.into()) => {}
            }
            let unused = self.peer.is_none() && self.grounds().is_empty();
            if unused && !self.posts.is_empty() {
                self.look_around().await;
            }
            if self.looked.elapsed() >= self.pace.look {
                self.looked = Instant::now();
                let grounds = self.grounds();
                let same = grounds.len() == self.posts.len()
                    && self.posts.iter().all(|p| grounds.contains(&p.ground));
                if !same {
                    self.look_around().await;
                }
            }
        }
        self.leave().await;
    }

    /// Where to have endpoints now. Nowhere without a partner, so that this
    /// computer can't be reached and the public server hears nothing.
    fn grounds(&self) -> Vec<Ground> {
        let pairing = self.open_until.is_some_and(|t| Instant::now() < t);
        if self.peer.is_some() || pairing {
            self.surroundings.grounds()
        } else {
            vec![]
        }
    }

    /// Opens the endpoints for pairing if they are not.
    async fn open_for(&mut self, time: Duration) {
        let until = Instant::now() + time;
        self.open_until = Some(self.open_until.map_or(until, |t| t.max(until)));
        if self.posts.is_empty() {
            self.look_around().await;
        }
    }

    async fn leave(mut self) {
        for l in &self.live {
            end(&l.conn, close::LEAVING, b"");
        }
        let mut farewells = tokio::task::JoinSet::new();
        for post in std::mem::take(&mut self.posts) {
            post.tasks.iter().for_each(JoinHandle::abort);
            farewells.spawn(async move { post.endpoint.close().await });
        }
        let _ = timeout(GOODBYE, farewells.join_all()).await;
    }

    // Endpoints

    fn reach(&self, ground: &Ground) -> Reach {
        if self.public && is_card(ground) {
            Reach::Public(self.settings.public_server.clone())
        } else {
            Reach::Given
        }
    }

    /// Opens and closes endpoints until they match what this computer is
    /// connected to now, and tries everything again.
    async fn look_around(&mut self) {
        self.looked = Instant::now();
        let grounds = self.grounds();
        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.posts)
            .into_iter()
            .partition(|p| grounds.contains(&p.ground) && p.reach == self.reach(&p.ground));
        self.posts = keep;
        for post in gone {
            self.live.retain(|l| {
                let stays = l.ground != post.ground;
                if !stays {
                    end(&l.conn, close::LEAVING, b"");
                }
                stays
            });
            post.tasks.iter().for_each(JoinHandle::abort);
            // The next one may need the same port.
            let _ = timeout(GOODBYE, post.endpoint.close()).await;
        }
        self.blocked = None;
        for ground in grounds {
            if self.posts.iter().any(|p| p.ground == ground) {
                continue;
            }
            let reach = self.reach(&ground);
            match ground::open(&ground, &self.key, &reach).await {
                Ok(endpoint) => {
                    let post = self.man(ground, endpoint, reach);
                    self.posts.push(post);
                }
                Err(e) => self.blocked = Some(format!("有一条线路无法使用：{e}")),
            }
        }
        let now = Instant::now();
        for post in &mut self.posts {
            post.attempts = 0;
            post.next = now;
        }
        for l in &mut self.live {
            l.pulse.ask(now);
            let _ = l.replies.try_send(Message::Ping);
        }
        self.introduce_again();
    }

    fn man(&self, ground: Ground, endpoint: Endpoint, reach: Reach) -> Post {
        let (events, gate) = (self.events.clone(), self.gate.clone());
        let (files, streams) = (self.files.clone(), self.streams.clone());
        let (newcomers, at, door) = (self.newcomers.clone(), ground.clone(), endpoint.clone());
        let accept = tokio::spawn(async move {
            while let Some(incoming) = door.accept().await {
                let Ok(place) = newcomers.clone().try_acquire_owned() else {
                    incoming.refuse();
                    continue;
                };
                let (events, gate, at) = (events.clone(), gate.clone(), at.clone());
                let (files, streams) = (files.clone(), streams.clone());
                let door = door.clone();
                tokio::spawn(async move {
                    let Some(conn) = session::accept(&door, incoming).await else {
                        return;
                    };
                    if conn.alpn() != wire::ALPN {
                        drop(place);
                        let peer = lock(&gate).peer;
                        if peer != Some(conn.remote_id()) {
                            end(&conn, close::REFUSED, b"");
                        } else if conn.alpn() == stream::ALPN {
                            streams.serve(at, conn).await;
                        } else {
                            files.receive(at, conn).await;
                        }
                        return;
                    }
                    let result = session::receive(conn, gate).await;
                    drop(place);
                    if let Some((id, result)) = result {
                        let result = result.map(Box::new);
                        let _ = events
                            .send(Event::Arrived(at, id, result, Origin::Outside))
                            .await;
                    }
                });
            }
        });
        let events = self.events.clone();
        let mut addresses = endpoint.watch_addr();
        let watch = tokio::spawn(async move {
            while addresses.updated().await.is_ok() {
                if events.send(Event::Moved).await.is_err() {
                    return;
                }
            }
        });
        Post {
            ground,
            endpoint,
            reach,
            tasks: vec![accept, watch],
            dialling: false,
            attempts: 0,
            next: Instant::now(),
        }
    }

    /// Tells the other computer when something about this one has changed.
    fn introduce_again(&mut self) {
        let (mut addresses, mut direct, mut relay) = (vec![], vec![], None);
        for post in &self.posts {
            let (at, server) = ground::reachable_at(&post.endpoint);
            if is_card(&post.ground) {
                direct = at;
                relay = server;
            } else {
                addresses.extend(at);
            }
        }
        let text = self.settings.shares(Kind::Text);
        let images = self.settings.shares(Kind::Image);
        *lock(&self.accepts) = (text, images);
        let about = {
            let mut gate = lock(&self.gate);
            let about = About {
                addresses,
                direct,
                relay,
                text,
                images,
                stream: self.settings.stream,
                ..gate.about.clone()
            };
            if about == gate.about {
                return;
            }
            gate.about = About {
                edition: about.edition + 1,
                ..about
            };
            gate.about.clone()
        };
        for l in &self.live {
            let _ = l.replies.try_send(Message::About(about.clone()));
        }
    }

    // Connecting

    fn targets(&self, post: &Post, code: Option<&Code>) -> Option<EndpointAddr> {
        let (id, inside, direct, relay) = match (code, &self.peer) {
            (Some(c), _) => (c.id, c.addresses.clone(), c.direct.clone(), c.relay.clone()),
            (None, Some(p)) => (
                id_of(p)?,
                parsed(&p.addresses),
                parsed(&p.direct),
                p.relay.as_ref().and_then(|r| r.parse::<RelayUrl>().ok()),
            ),
            (None, None) => return None,
        };
        let mut given = inside;
        if code.is_none() {
            let entered = self.settings.addresses.iter();
            given.extend(entered.flat_map(|a| ground::entered(a)));
        }
        given.retain(|a| self.surroundings.towards(*a).as_ref() == Some(&post.ground));
        let mut all: Vec<_> = given.into_iter().map(TransportAddr::Ip).collect();
        let public = post.reach.is_public();
        if is_card(&post.ground) {
            all.extend(direct.into_iter().map(TransportAddr::Ip));
            all.extend(relay.filter(|_| public).map(TransportAddr::Relay));
        }
        // A public directory knows more than we do.
        let findable = post.reach == Reach::Public(PublicServer::Default);
        (!all.is_empty() || findable).then(|| EndpointAddr::from_parts(id, all))
    }

    fn dial(&self, post: &Post, to: EndpointAddr, joining: Option<(u64, Secret)>) {
        let (events, ground) = (self.events.clone(), post.ground.clone());
        let about = lock(&self.gate).about.clone();
        let endpoint = post.endpoint.clone();
        tokio::spawn(async move {
            let id = to.id;
            let secret = joining.map(|(_, secret)| secret);
            let origin = joining.map_or(Origin::Dialled, |(n, _)| Origin::Joining(n));
            let result = session::dial(endpoint, to, secret, about).await;
            let result = result.map(Box::new);
            let _ = events
                .send(Event::Arrived(ground, id, result, origin))
                .await;
        });
    }

    /// Does what is due and returns when to look again.
    fn act(&mut self) -> Instant {
        let now = Instant::now();
        let mut wake = self.looked + self.pace.look;

        let (mut lost, mut fell_silent) = (vec![], vec![]);
        // The picture may have stopped only because the line is quiet.
        let again = self.pace.ping.min(self.pace.stream);
        let waits = Waits {
            ping: if self.streams.is_running() {
                again
            } else {
                self.pace.ping
            },
            patience: self.pace.patience,
            again,
            silence: self.pace.silence,
        };
        for l in &mut self.live {
            let heard = self.files.heard(&l.ground) + self.streams.heard(&l.ground);
            if heard > std::mem::replace(&mut l.heard, heard) {
                l.pulse.line_works(now);
            }
            let mut beat = l.pulse.check(now, waits);
            if beat == Beat::Ask {
                if l.replies.try_send(Message::Ping).is_err() {
                    lost.push(l.id);
                }
                beat = l.pulse.check(now, waits);
            }
            match beat {
                Beat::Dead => lost.push(l.id),
                Beat::Later(at) => wake = wake.min(at),
                Beat::Ask => wake = now,
            }
            let quiet = l.pulse.is_quiet(now, waits.patience);
            if quiet != std::mem::replace(&mut l.quiet, quiet) {
                // What is shown and used changes.
                wake = now;
                if quiet {
                    fell_silent.push(l.ground.clone());
                }
            }
        }
        for ground in fell_silent {
            self.dial_soon(&ground);
        }
        for id in lost {
            self.drop_session(id, close::SILENT);
            wake = now;
        }

        for i in 0..self.posts.len() {
            let post = &self.posts[i];
            let connected = self
                .live
                .iter()
                .any(|l| l.ground == post.ground && !l.quiet);
            if post.dialling || connected || self.joining.is_some() || self.peer.is_none() {
                continue;
            }
            if now < post.next {
                wake = wake.min(post.next);
                continue;
            }
            let to = self.targets(post, None);
            if let Some(to) = &to {
                self.dial(post, to.clone(), None);
            }
            let steps = self.pace.retries;
            let post = &mut self.posts[i];
            post.dialling = to.is_some();
            let pause = steps[post.attempts.min(steps.len() - 1)];
            post.attempts += 1;
            post.next = now + Duration::from_millis(pause);
            wake = wake.min(post.next);
        }

        if let Some(j) = &self.joining {
            if now >= j.until || j.waiting_for == 0 {
                self.give_up_joining();
            } else {
                wake = wake.min(j.until);
            }
        }
        if let Some(at) = self.open_until.filter(|_| self.peer.is_none())
            && !self.posts.is_empty()
        {
            wake = wake.min(at);
        }
        if let Some(at) = self.missing {
            let mention = at + self.pace.wish;
            if now < mention {
                wake = wake.min(mention);
            }
        }
        self.forward(now).map_or(wake, |at| wake.min(at))
    }

    fn give_up_joining(&mut self) {
        if let Some(j) = self.joining.take() {
            let why = if j.refused {
                "配对码已失效，请在另一台电脑上重新生成"
            } else {
                "连不上另一台电脑。请确认它已联网、copyferry 正在运行，并且配对码是 10 分钟内生成的"
            };
            let _ = j.reply.send(Reply::Error(why.into()));
        }
    }

    fn hear(&mut self, event: Event) {
        match event {
            Event::Arrived(ground, id, result, origin) => {
                self.end_of_dial(&ground, origin, result.as_ref().err().copied());
                match result {
                    Ok(session) => {
                        self.welcome(ground, id, *session, origin != Origin::Outside);
                    }
                    Err(failure) => self.explain(id, failure),
                }
            }
            Event::Said(id, message) => self.listen(id, message),
            Event::Ended(id, code) => {
                let known = self.live.iter().any(|l| l.id == id);
                self.forget_session(id);
                if known && code == Some(close::UNPAIRED) {
                    let _ = self.set_peer(None);
                    self.turned_away = Some("对方取消了配对".into());
                }
            }
            Event::Moved => {}
        }
    }

    fn end_of_dial(&mut self, ground: &Ground, origin: Origin, failure: Option<Failure>) {
        match origin {
            Origin::Outside => {}
            Origin::Dialled => {
                if let Some(post) = self.posts.iter_mut().find(|p| p.ground == *ground) {
                    post.dialling = false;
                }
            }
            Origin::Joining(n) => {
                if let Some(j) = self.joining.as_mut().filter(|j| j.number == n) {
                    j.waiting_for = j.waiting_for.saturating_sub(1);
                    j.refused |= failure == Some(Failure::Refused);
                }
            }
        }
    }

    fn explain(&mut self, id: EndpointId, failure: Failure) {
        let ours = self.peer.as_ref().and_then(id_of) == Some(id);
        match failure {
            Failure::Lost => {}
            Failure::Refused if ours && self.live.iter().all(|l| l.quiet) => {
                self.turned_away = Some("对方没有与这台电脑配对，请重新配对".into());
            }
            Failure::Refused => {}
            Failure::Version(theirs) => {
                let which = if theirs > wire::VERSION {
                    "这台"
                } else {
                    "另一台"
                };
                let why = format!("两边版本不同，{which}电脑上的 copyferry 需要更新");
                if let Some(j) = self.joining.take_if(|j| j.code.id == id) {
                    let _ = j.reply.send(Reply::Error(why.clone()));
                }
                self.turned_away = Some(why);
            }
        }
    }

    fn welcome(&mut self, ground: Ground, id: EndpointId, s: Session, dialled: bool) {
        let joined = dialled && self.joining.as_ref().is_some_and(|j| j.code.id == id);
        let known = self.peer.as_ref().and_then(id_of) == Some(id);
        // Things may have changed while it introduced itself.
        let in_place = self.posts.iter().any(|p| p.ground == ground);
        let invited = known || joined || s.joins;
        if !invited || !in_place {
            let why = if invited {
                close::LEAVING
            } else {
                close::REFUSED
            };
            end(&s.conn, why, b"");
            return;
        }
        if joined || s.joins {
            let saved = self.set_peer(Some(peer_of(id, &s.about)));
            if joined && let Some(j) = self.joining.take() {
                let _ = j.reply.send(match &saved {
                    Ok(()) => Reply::Done,
                    Err(e) => Reply::Error(format!("未能保存配对：{e}")),
                });
            }
            if saved.is_err() {
                end(&s.conn, close::LEAVING, b"");
                return;
            }
        }
        self.turned_away = None;
        // Sessions with the program before its restart are dead.
        let before: Vec<_> = (self.live.iter())
            .filter(|l| l.run != s.about.run)
            .map(|l| l.id)
            .collect();
        for old in before {
            self.drop_session(old, close::REPLACED);
        }
        if self.live.len() >= MAX_SESSIONS {
            self.drop_session(self.live[0].id, close::REPLACED);
        }
        self.desk.meet(s.about.run);
        let theirs = s.about.clone();
        let live = self.attend(ground, s);
        // Something may have changed since the introduction began.
        let about = lock(&self.gate).about.clone();
        let _ = live.replies.try_send(Message::About(about));
        self.live.push(live);
        self.learn(theirs);
    }

    /// Starts everything that a session needs.
    fn attend(&mut self, ground: Ground, s: Session) -> Live {
        self.next_id += 1;
        let id = self.next_id;
        let (replies, mut to_send) = mpsc::channel::<Message>(MAX_REPLIES);
        let mut tx = s.tx;
        tokio::spawn(async move {
            while let Some(message) = to_send.recv().await {
                if wire::write(&mut tx, &message).await.is_none() {
                    return;
                }
            }
        });
        let (events, conn, mut rx) = (self.events.clone(), s.conn.clone(), s.rx);
        tokio::spawn(async move {
            while let Some(message) = wire::read(&mut rx).await {
                if events.send(Event::Said(id, message)).await.is_err() {
                    return;
                }
            }
            let reason = conn.close_reason();
            if reason.is_none() {
                // Nothing that follows would make sense.
                end(&conn, close::LEAVING, b"");
            }
            let code = reason.as_ref().and_then(session::code_of);
            let _ = events.send(Event::Ended(id, code)).await;
        });
        tokio::spawn(clips::receive(
            s.conn.clone(),
            s.about.name.clone(),
            self.desk.clone(),
            self.inlet.clone(),
            self.accepts.clone(),
            replies.clone(),
        ));
        Live {
            id,
            line: line_of(&ground, &s.conn),
            ground,
            conn: s.conn,
            run: s.about.run,
            replies,
            pulse: Pulse::new(Instant::now()),
            quiet: false,
            heard: 0,
        }
    }

    fn listen(&mut self, id: u64, message: Message) {
        let Some(l) = self.live.iter_mut().find(|l| l.id == id) else {
            return;
        };
        l.pulse.heard(Instant::now());
        l.quiet = false;
        self.replace_older(id);
        let Some(l) = self.live.iter_mut().find(|l| l.id == id) else {
            return;
        };
        match message {
            Message::Ping => {
                // It asks without listening.
                if l.replies.try_send(Message::Pong).is_err() {
                    self.drop_session(id, close::SILENT);
                }
            }
            Message::Pong | Message::Unknown => {}
            Message::Got { seq } => {
                self.outgoing.take_if(|o| o.copy.seq == seq);
            }
            Message::About(about) => {
                let run = l.run;
                self.learn(About { run, ..about }.tidy());
            }
        }
    }

    /// Both sides dial, so there may be two sessions on a line. One side
    /// decides, or each could end the one that the other keeps. It waits until
    /// it hears the newer one: before that, the other side may have only the
    /// older one, and would think that the line is gone.
    fn replace_older(&mut self, id: u64) {
        let Some(l) = self.live.iter().find(|l| l.id == id) else {
            return;
        };
        if *self.key.public().as_bytes() >= *l.conn.remote_id().as_bytes() {
            return;
        }
        let older = |o: &&Live| o.ground == l.ground && o.id < id;
        let older: Vec<_> = self.live.iter().filter(older).map(|o| o.id).collect();
        for old in older {
            self.drop_session(old, close::REPLACED);
        }
    }

    fn drop_session(&mut self, id: u64, code: u32) {
        if let Some(l) = self.live.iter().find(|l| l.id == id) {
            end(&l.conn, code, b"");
        }
        self.forget_session(id);
    }

    fn forget_session(&mut self, id: u64) {
        let Some(at) = self.live.iter().position(|l| l.id == id) else {
            return;
        };
        let gone = self.live.remove(at);
        self.dial_soon(&gone.ground);
    }

    fn dial_soon(&mut self, ground: &Ground) {
        if let Some(post) = self.posts.iter_mut().find(|p| p.ground == *ground) {
            post.attempts = 0;
            post.next = Instant::now();
        }
    }

    // The other computer

    /// Notes what the other computer says about itself, unless it has said
    /// something newer, and keeps where it is for the next start.
    fn learn(&mut self, about: About) {
        let newer = |a: &About| a.run == about.run && a.edition > about.edition;
        if self.theirs.as_ref().is_some_and(newer) {
            return;
        }
        self.theirs = Some(about.clone());
        self.streams.offered(about.stream);
        let Some(id) = self.peer.as_ref().and_then(id_of) else {
            return;
        };
        let peer = peer_of(id, &about);
        if self.peer.as_ref() == Some(&peer) {
            return;
        }
        // Not worth ending the connection if it cannot be saved.
        let _ = self.inlet.set_peer(Some(peer.clone()));
        self.peer = Some(peer);
        // There may be new ways.
        let now = Instant::now();
        for post in &mut self.posts {
            post.attempts = 0;
            post.next = now;
        }
    }

    fn set_peer(&mut self, peer: Option<Peer>) -> copyferry_core::Result<()> {
        let same = |a: &Option<Peer>, b: &Option<Peer>| {
            a.as_ref().map(|p| &p.id) == b.as_ref().map(|p| &p.id)
        };
        self.inlet.set_peer(peer.clone())?;
        if !same(&self.peer, &peer) {
            for id in self.live.iter().map(|l| l.id).collect::<Vec<_>>() {
                self.drop_session(id, close::UNPAIRED);
            }
            self.give_up_copy();
            self.files.part();
            self.streams.part();
            self.theirs = None;
        }
        lock(&self.gate).peer = peer.as_ref().and_then(id_of);
        self.peer = peer;
        self.open_until = None;
        for post in &mut self.posts {
            post.attempts = 0;
            post.next = Instant::now();
        }
        Ok(())
    }

    async fn answer(&mut self, request: LinkRequest, reply: Sender<Reply>) {
        let now = match request {
            LinkRequest::PairCode => self.offer().await,
            LinkRequest::Pair { code } => match self.join(&code, &reply).await {
                Ok(()) => return,
                Err(e) => Reply::Error(e),
            },
            LinkRequest::Unpair => {
                lock(&self.gate).offer = None;
                self.turned_away = None;
                match self.set_peer(None) {
                    Ok(()) => Reply::Done,
                    Err(e) => Reply::Error(format!("未能取消配对：{e}")),
                }
            }
            LinkRequest::Send { paths } => return self.send_files(paths, reply),
            LinkRequest::Cancel { ids } => {
                self.files.board.cancel(&ids);
                Reply::Done
            }
            LinkRequest::Configure(settings) => {
                self.settings = settings;
                self.streams.allow(self.settings.stream);
                self.missing = None;
                self.look_around().await;
                Reply::Done
            }
        };
        // Whoever asked may look at the state next.
        self.review();
        let _ = reply.send(now);
    }

    async fn offer(&mut self) -> Reply {
        self.open_for(session::OFFER).await;
        if self.posts.is_empty() {
            return Reply::Error("没有可用的网络，请先连接网络".into());
        }
        if let Some(post) = self.posts.iter().find(|p| p.reach.is_public()) {
            let _ = timeout(ONLINE, post.endpoint.online()).await;
        }
        self.introduce_again();
        let secret: Secret = rand::random();
        let mut gate = lock(&self.gate);
        gate.offer = Some(Offer::new(secret, Instant::now()));
        let code = Code {
            id: self.key.public(),
            secret,
            addresses: gate.about.addresses.clone(),
            direct: gate.about.direct.clone(),
            relay: gate.about.relay.clone(),
        };
        Reply::Text(code.to_text())
    }

    async fn join(&mut self, code: &str, reply: &Sender<Reply>) -> Result<(), String> {
        let code = Code::parse(code).map_err(|e| e.to_string())?;
        if code.id == self.key.public() {
            return Err("这是这台电脑自己的配对码，请在另一台电脑上使用".into());
        }
        if self.joining.is_some() {
            return Err("正在配对，请稍候".into());
        }
        self.open_for(JOIN).await;
        let ways = self.posts.iter();
        let ways: Vec<_> = ways
            .filter_map(|p| Some((p, self.targets(p, Some(&code))?)))
            .collect();
        if ways.is_empty() {
            return Err("没有可用的网络能连到另一台电脑".into());
        }
        let waiting_for = ways.len();
        self.next_id += 1;
        let number = self.next_id;
        for (post, to) in ways {
            self.dial(post, to, Some((number, code.secret)));
        }
        self.joining = Some(Joining {
            number,
            code,
            reply: reply.clone(),
            until: Instant::now() + JOIN,
            waiting_for,
            refused: false,
        });
        Ok(())
    }

    // Files

    fn send_files(&self, paths: Vec<String>, reply: Sender<Reply>) {
        let why = match &self.peer {
            None => Some("还没有与另一台电脑配对".into()),
            Some(p) if self.active.is_none() => Some(format!("未连接到 {}，请稍后再试", p.name)),
            Some(p) if self.theirs.as_ref().is_some_and(|t| !t.files) => {
                Some(format!("{} 上的 copyferry 需要更新才能接收文件", p.name))
            }
            Some(_) => None,
        };
        if let Some(why) = why {
            let _ = reply.send(Reply::Error(why));
            return;
        }
        let files = self.files.clone();
        // Disks can be slow, and a person may have to allow access.
        tokio::spawn(async move {
            let found = tokio::task::spawn_blocking(move || store::check(paths)).await;
            let found = found.unwrap_or_else(|_| Err("copyferry 内部出错".into()));
            match found.and_then(|found| files.board.queue(found)) {
                Ok(ids) => {
                    // Nobody waits any more, so it counts as failed there.
                    if reply.send(Reply::Sending(ids.clone())).is_err() {
                        files.board.cancel(&ids);
                    }
                }
                Err(why) => {
                    let _ = reply.send(Reply::Error(why));
                }
            }
        });
    }

    /// How to open another connection next to this one.
    fn beside(&self, l: &Live) -> Option<(Endpoint, EndpointAddr)> {
        let post = self.posts.iter().find(|p| p.ground == l.ground)?;
        let known = self.targets(post, None).map(|to| to.addrs);
        // Maybe only the other side could find us. The way back is that of
        // the connection we have.
        let paths = l.conn.paths();
        let used = paths.iter().map(|p| p.remote_addr().clone());
        let to = known.into_iter().flatten().chain(used);
        let to = EndpointAddr::from_parts(l.conn.remote_id(), to);
        Some((post.endpoint.clone(), to))
    }

    /// The session of each ground that counts: the newest that answers, or
    /// just the newest.
    fn heads(&self) -> impl Iterator<Item = &Live> {
        let before = |l: &Live, o: &Live| (l.quiet, o.id) < (o.quiet, l.id);
        self.live.iter().filter(move |l| {
            let mut others = self.live.iter().filter(|o| o.ground == l.ground);
            others.all(|o| o.id == l.id || before(l, o))
        })
    }

    /// Lets streams take the lines that do not need a public server. Also the
    /// quiet ones, so that nothing has to begin anew when they come back.
    fn show_ways(&self) {
        let direct = || self.heads().filter(|l| !is_relayed(&l.conn));
        let way = |l: &Live| {
            let (endpoint, mut to) = self.beside(l)?;
            to.addrs.retain(|a| matches!(a, TransportAddr::Ip(_)));
            Some(Way {
                ground: l.ground.clone(),
                endpoint,
                to,
                meeting: l.meeting(),
            })
        };
        // While all are quiet, the one from before.
        let best = match self.active {
            Some(id) => direct().find(|l| l.id == id).map(|l| l.ground.clone()),
            None => self.streams.ways.borrow().best.clone(),
        };
        let ways = Ways {
            all: direct().filter_map(way).collect(),
            open: self
                .heads()
                .map(|l| (l.ground.clone(), l.meeting()))
                .collect(),
            best,
            relayed: !self.live.is_empty() && direct().next().is_none(),
        };
        self.streams.ways.send_if_modified(|shown| {
            let differs = ways.differs(shown);
            if differs {
                *shown = ways;
            }
            differs
        });
    }

    /// Lets files take the line in use. They leave a quiet one if there is
    /// another.
    fn show_roads(&self) {
        let active = self.live.iter().find(|l| Some(l.id) == self.active);
        let best = active.and_then(|l| {
            let (endpoint, to) = self.beside(l)?;
            Some(Road {
                ground: l.ground.clone(),
                endpoint,
                to,
            })
        });
        let all_quiet = self.live.iter().all(|l| l.quiet);
        let open = self.heads().filter(|l| all_quiet || !l.quiet);
        let open = open.map(|l| (l.ground.clone(), l.meeting())).collect();
        let roads = Roads { best, open };
        self.files.roads.send_if_modified(|shown| {
            let differs = roads.differs(shown);
            if differs {
                *shown = roads;
            }
            differs
        });
    }

    // Copies

    fn pick_up(&mut self) {
        let Some(copy) = self.desk.take() else {
            return;
        };
        self.outgoing = Some(Outgoing {
            copy,
            since: Instant::now(),
            tries: 0,
            on: None,
        });
        if self.peer.is_none() {
            self.give_up_copy();
        }
    }

    fn give_up_copy(&mut self) {
        if let Some(o) = self.outgoing.take() {
            self.desk.forget(o.copy.seq);
        }
    }

    /// Sends the latest copy, again if its line broke. Returns when to look
    /// again.
    fn forward(&mut self, now: Instant) -> Option<Instant> {
        let o = self.outgoing.as_mut()?;
        let on_its_way = o.on.as_ref().map(|(on, _)| *on);
        let gone = |id| self.live.iter().all(|l| l.id != id || l.quiet);
        if on_its_way.is_some_and(gone) {
            o.on = None;
        }
        let deadline = match o.on {
            Some(_) => o.since + WAIT_FOR_ANSWER,
            None => o.since + WAIT_FOR_LINE,
        };
        if now >= deadline || (o.on.is_none() && o.tries >= MAX_TRIES) {
            self.give_up_copy();
            return None;
        }
        if o.on.is_some() {
            return Some(deadline);
        }
        let in_use = |l: &&mut Live| Some(l.id) == self.active && !l.quiet;
        let Some(l) = self.live.iter_mut().find(in_use) else {
            return Some(deadline);
        };
        let kind = o.copy.content.kind();
        let taken = self.theirs.as_ref().is_none_or(|t| match kind {
            Kind::Text => t.text,
            Kind::Image => t.images,
        });
        if !taken || !self.settings.shares(kind) {
            self.give_up_copy();
            return None;
        }
        let (stop, stopped) = oneshot::channel();
        tokio::spawn(clips::send(l.conn.clone(), o.copy.clone(), stopped));
        o.on = Some((l.id, stop));
        o.tries += 1;
        // Find out soon if nobody is there.
        l.pulse.ask(now);
        let _ = l.replies.try_send(Message::Ping);
        Some(now + self.pace.patience)
    }

    // Choosing and showing

    /// Picks the line to use and publishes the status.
    fn review(&mut self) {
        let now = Instant::now();
        // The newest session of each line.
        let mut lines: HashMap<Line, (u64, Candidate)> = HashMap::new();
        for l in self.live.iter().filter(|l| !l.quiet) {
            let (relayed, rtt) = quality(&l.conn);
            let line = l.line.clone();
            let candidate = Candidate { line, relayed, rtt };
            lines.insert(l.line.clone(), (l.id, candidate));
        }
        let (ids, candidates): (Vec<_>, Vec<_>) = lines.into_values().unzip();
        let wish = self.wish(&candidates);
        let chosen = self.chooser.choose(&wish, &candidates, now);
        self.active = chosen.map(|i| ids[i]);
        let active = chosen.map(|i| shown(&candidates[i]));

        let as_wished =
            wish == Line::Auto || active.as_ref().is_none_or(|a| a.line == wish && !a.relayed);
        self.missing = (!as_wished).then(|| self.missing.unwrap_or(now));
        self.show_roads();
        self.show_ways();
        let long = |since: Instant| now >= since + self.pace.wish;
        let trouble = if active.is_some() {
            let missing = self.missing.is_some_and(long);
            missing.then(|| "选定的线路不通，暂时使用其他线路".into())
        } else {
            self.turned_away.clone().or_else(|| self.blocked.clone())
        };

        let mut lines: Vec<_> = candidates.iter().map(shown).collect();
        lines.sort_by(|a, b| a.line.cmp(&b.line));
        let status = LinkStatus {
            peer: self.peer.clone(),
            active,
            lines,
            settings: self.settings.clone(),
            trouble,
            transfers: vec![],
            stream: self.streams.state(),
        };
        let differs = take_news(&mut self.announced, &status);
        *lock(&self.status) = status;
        if differs {
            self.inlet.changed();
        }
    }

    /// The wish as the name of a line that exists, if there is one.
    fn wish(&self, candidates: &[Candidate]) -> Line {
        let Line::Address(wished) = &self.settings.line else {
            return self.settings.line.clone();
        };
        let meant = ground::entered(wished);
        let any_port = wished.parse::<IpAddr>().is_ok();
        for c in candidates {
            if let Line::Address(at) = &c.line
                && (ground::entered(at).iter())
                    .any(|a| meant.iter().any(|m| m == a || any_port && m.ip() == a.ip()))
            {
                return c.line.clone();
            }
        }
        let towards = |a: &SocketAddr| self.surroundings.towards(*a);
        match meant.first() {
            Some(a) if is_tailscale(a.ip()) => Line::Tailscale,
            Some(a) if towards(a).as_ref().is_some_and(is_card) => Line::Direct,
            _ => self.settings.line.clone(),
        }
    }
}

fn peer_of(id: EndpointId, about: &About) -> Peer {
    let text = |all: &[SocketAddr]| all.iter().map(ToString::to_string).collect();
    Peer {
        id: id.to_string(),
        name: about.name.clone(),
        addresses: text(&about.addresses),
        direct: text(&about.direct),
        relay: about.relay.as_ref().map(ToString::to_string),
    }
}

/// Whether it goes through the public server, and how long an answer takes.
fn quality(conn: &Connection) -> (bool, Duration) {
    let paths = conn.paths();
    let all = paths.iter().map(|p| {
        let stats = p.stats();
        PathState {
            relayed: p.is_relay(),
            carries: stats.carries_data,
            rtt: stats.rtt,
        }
    });
    judge(&all.collect::<Vec<_>>())
}

struct PathState {
    relayed: bool,
    /// Whether packets may take it now. Not the same as being selected: a new
    /// path is selected before it works.
    carries: bool,
    rtt: Duration,
}

fn judge(paths: &[PathState]) -> (bool, Duration) {
    let find = |carries, relayed| {
        let mut all = paths.iter();
        all.find(|p| p.carries == carries && p.relayed == relayed)
    };
    find(true, true)
        .or_else(|| find(true, false))
        // Nothing is sent for now.
        .or_else(|| find(false, false))
        .or_else(|| find(false, true))
        .map_or((false, Duration::from_secs(1)), |p| (p.relayed, p.rtt))
}

pub fn is_relayed(conn: &Connection) -> bool {
    quality(conn).0
}

fn line_of(ground: &Ground, conn: &Connection) -> Line {
    if is_card(ground) {
        return Line::Direct;
    }
    let paths = conn.paths();
    let mut remote = paths.iter().filter_map(|p| match p.remote_addr() {
        TransportAddr::Ip(a) => Some(*a),
        _ => None,
    });
    match remote.next() {
        Some(a) if is_tailscale(a.ip()) => Line::Tailscale,
        Some(a) => Line::Address(label(a)),
        None => Line::Auto,
    }
}

fn shown(c: &Candidate) -> ActiveLine {
    let ms = c.rtt.as_secs_f64() * 1000.0;
    ActiveLine {
        line: c.line.clone(),
        relayed: c.relayed,
        rtt_ms: Some((ms.round() as u32).max(1)),
    }
}

/// Compares with what was announced last, so that small steps add up.
fn take_news(announced: &mut LinkStatus, new: &LinkStatus) -> bool {
    let differs = is_news(announced, new);
    if differs {
        *announced = new.clone();
    }
    differs
}

/// Small changes of the delay are not worth waking up everyone who watches.
fn is_news(old: &LinkStatus, new: &LinkStatus) -> bool {
    let delay = |s: &LinkStatus| s.active.as_ref().and_then(|a| a.rtt_ms).unwrap_or(0);
    let (a, b) = (delay(old), delay(new));
    if a.abs_diff(b) >= 10 && a.abs_diff(b) * 2 > a {
        return true;
    }
    let plain = |s: &LinkStatus| {
        let mut s = s.clone();
        s.lines.iter_mut().for_each(|l| l.rtt_ms = None);
        s.active.iter_mut().for_each(|l| l.rtt_ms = None);
        s
    };
    plain(old) != plain(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_is_relayed_if_packets_may_take_the_public_server() {
        let path = |relayed, carries, ms| PathState {
            relayed,
            carries,
            rtt: Duration::from_millis(ms),
        };
        let server = |carries| path(true, carries, 90);
        let direct = |carries| path(false, carries, 9);
        let judge = |paths: &[PathState]| {
            let (relayed, rtt) = judge(paths);
            (relayed, rtt.as_millis())
        };
        assert_eq!(judge(&[server(false), direct(true)]), (false, 9));
        assert_eq!(judge(&[server(true), direct(false)]), (true, 90));
        // Either may be taken.
        assert_eq!(judge(&[server(true), direct(true)]), (true, 90));
        assert_eq!(judge(&[direct(true), server(true)]), (true, 90));
        // Nothing is sent for now.
        assert_eq!(judge(&[server(false), direct(false)]), (false, 9));
        assert_eq!(judge(&[server(false)]), (true, 90));
        assert_eq!(judge(&[]), (false, 1000));
    }

    #[test]
    fn only_real_changes_are_announced() {
        let status = |rtt_ms, relayed| {
            let line = ActiveLine {
                line: Line::Direct,
                relayed,
                rtt_ms: Some(rtt_ms),
            };
            LinkStatus {
                active: Some(line.clone()),
                lines: vec![line],
                ..LinkStatus::default()
            }
        };
        assert!(!is_news(&status(4, false), &status(9, false)));
        assert!(!is_news(&status(100, false), &status(120, false)));
        assert!(is_news(&status(4, false), &status(40, false)));
        assert!(is_news(&status(4, false), &status(4, true)));
        assert!(is_news(&LinkStatus::default(), &status(4, false)));

        // Many small steps are a real change too.
        let mut announced = LinkStatus::default();
        let steps = (20..400).step_by(5);
        let told = steps.filter(|ms| take_news(&mut announced, &status(*ms, false)));
        let told: Vec<u32> = told.collect();
        assert!((4..12).contains(&told.len()), "{told:?}");
    }

    #[tokio::test]
    async fn a_dial_from_before_is_not_one_for_the_code() {
        let dir = tempfile::tempdir().unwrap();
        let service = copyferry_core::service::Service::start(
            dir.path(),
            copyferry_core::protocol::Host::Daemon,
            Box::new(|_| Box::new(copyferry_core::clipboard::FakeClipboard::default())),
            || {},
        )
        .unwrap();
        let options = Options {
            public: false,
            surroundings: Box::new(Nowhere),
            ..Options::new("x".into())
        };
        let mut hub = Hub::new(
            SecretKey::from_bytes(&[1; 32]),
            service.inlet(),
            options,
            Arc::default(),
            Arc::default(),
            Arc::new(Files::new(None, "/nowhere".into())),
        );
        let at: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let ground = Ground::Tunnel(at);
        let endpoint = ground::open(&ground, &hub.key, &Reach::Given)
            .await
            .unwrap();
        let mut post = hub.man(ground.clone(), endpoint, Reach::Given);
        post.dialling = true;
        hub.posts.push(post);
        let other = SecretKey::from_bytes(&[2; 32]).public();
        let (reply, answer) = std::sync::mpsc::channel();
        hub.joining = Some(Joining {
            number: 1,
            code: Code {
                id: other,
                secret: [0; 16],
                addresses: vec![],
                direct: vec![],
                relay: None,
            },
            reply,
            until: Instant::now() + JOIN,
            waiting_for: 1,
            refused: false,
        });
        // It was refused, because the other computer has forgotten us.
        hub.hear(Event::Arrived(
            ground,
            other,
            Err(Failure::Refused),
            Origin::Dialled,
        ));
        hub.act();
        assert!(answer.try_recv().is_err(), "still trying");
        assert!(!hub.posts[0].dialling, "it may dial again");
    }

    struct Nowhere;

    impl Surroundings for Nowhere {
        fn grounds(&self) -> Vec<Ground> {
            vec![]
        }

        fn towards(&self, _: SocketAddr) -> Option<Ground> {
            None
        }
    }
}
