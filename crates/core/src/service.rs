//! Clipboard, history and socket put together: what the command line service
//! and the Mac app both run, at most once per data directory.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::clipboard::{ClipEvent, Clipboard};
use crate::engine::{Engine, NO_LINK};
use crate::ipc::{self, Server};
use crate::link::{Inlet, Link, LinkRequest};
pub use crate::protocol::Host;
use crate::protocol::{Reply, Request};
use crate::{Error, Result, now_ms};

/// How often expired entries are looked for. The engine decides when to act.
const TICK: Duration = Duration::from_secs(10 * 60);

/// How long a client waits at most. Less than the timeout of a connection.
const WAIT: Duration = Duration::from_secs(20);

pub type StartClipboard = Box<dyn FnOnce(Sender<ClipEvent>) -> Box<dyn Clipboard>>;

pub struct Service {
    dir: PathBuf,
    /// The only lasting reference. Threads hold weak ones, so dropping this
    /// closes the history and the clipboard, which in turn ends the threads.
    shared: Arc<Shared>,
    server: Option<JoinHandle<Result<()>>>,
    stop: Arc<AtomicBool>,
    news: Arc<News>,
}

pub(crate) struct Shared {
    engine: Mutex<Engine>,
    on_change: Box<dyn Fn() + Send + Sync>,
    news: Arc<News>,
    /// The recording thread ended although nobody asked it to.
    lost: AtomicBool,
}

impl Shared {
    /// Announces changes after unlocking, so listeners may ask back.
    pub(crate) fn with<T>(&self, act: impl FnOnce(&mut Engine) -> T) -> T {
        let (result, changed) = {
            let mut engine = self.engine.lock().unwrap_or_else(PoisonError::into_inner);
            let before = engine.revision();
            let result = act(&mut engine);
            let after = engine.revision();
            if after != before {
                self.news.set(after);
            }
            (result, after != before)
        };
        if changed {
            (self.on_change)();
        }
        result
    }

    fn answer(&self, request: Request) -> Reply {
        let link = || self.with(|e| e.link.clone());
        match request {
            Request::Link(mut request) => {
                if let LinkRequest::Configure(settings) = &mut request {
                    let change = Request::Link(LinkRequest::Configure(settings.clone()));
                    // The link hears what was saved, which was checked.
                    let (saved, now) = self.with(|e| {
                        let reply = e.handle(change, now_ms());
                        (reply, e.link_settings())
                    });
                    if saved != Reply::Done {
                        return saved;
                    }
                    *settings = now;
                }
                match link() {
                    Some(link) => link.answer(request),
                    None => Reply::Error(NO_LINK.into()),
                }
            }
            Request::Status => {
                let mut reply = self.with(|e| e.handle(Request::Status, now_ms()));
                if let Reply::Status(status) = &mut reply {
                    status.link = link().map(|l| Box::new(l.status()));
                }
                reply
            }
            request => self.with(|e| e.handle(request, now_ms())),
        }
    }
}

/// The latest revision, for clients that wait for the next one.
struct News {
    /// `None` after the end of the service.
    revision: Mutex<Option<u64>>,
    changed: Condvar,
    /// The time of the start, so that a restart does not repeat a number.
    base: u64,
}

impl News {
    fn new(base: u64) -> Self {
        Self {
            revision: Mutex::new(Some(base)),
            changed: Condvar::new(),
            base,
        }
    }

    fn set(&self, revision: u64) {
        self.replace(Some(self.base + revision));
    }

    fn end(&self) {
        self.replace(None);
    }

    fn replace(&self, revision: Option<u64>) {
        *self.revision.lock().unwrap_or_else(PoisonError::into_inner) = revision;
        self.changed.notify_all();
    }

    fn wait(&self, known: u64) -> Reply {
        let revision = self.revision.lock().unwrap_or_else(PoisonError::into_inner);
        let (revision, _) = self
            .changed
            .wait_timeout_while(revision, WAIT, |r| *r == Some(known))
            .unwrap_or_else(PoisonError::into_inner);
        match *revision {
            Some(revision) => Reply::Revision(revision),
            None => Reply::Error(Error::NotRunning.to_string()),
        }
    }
}

impl Service {
    /// `on_change` is called on any thread after something visible changed.
    pub fn start(
        dir: &Path,
        host: Host,
        clipboard: StartClipboard,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        // The lock comes first, so only one process ever opens the history.
        let server = Server::bind(dir)?;
        let (events, inbox) = channel();
        let mut engine = Engine::new(dir, device_name(), clipboard(events), now_ms())?;
        engine.host = host;
        let news = Arc::new(News::new(now_ms().max(0) as u64));
        let shared = Arc::new(Shared {
            news: news.clone(),
            engine: Mutex::new(engine),
            on_change: Box::new(on_change),
            lost: AtomicBool::new(false),
        });
        let stop = Arc::new(AtomicBool::new(false));

        let alarm = Alarm(Arc::downgrade(&shared));
        std::thread::spawn(move || record(&alarm.0, &inbox));

        let weak = Arc::downgrade(&shared);
        // Waiting must not keep the history open.
        let to_come = news.clone();
        let answer = Arc::new(move |request| match (request, weak.upgrade()) {
            (Request::Wait { revision }, _) => to_come.wait(revision),
            (request, Some(shared)) => shared.answer(request),
            (_, None) => Reply::Error(Error::NotRunning.to_string()),
        });
        let stopping = stop.clone();
        let server = std::thread::spawn(move || server.run(answer, stopping));
        Ok(Self {
            dir: dir.to_owned(),
            shared,
            server: Some(server),
            stop,
            news,
        })
    }

    pub fn handle(&self, r: Request) -> Reply {
        self.shared.answer(r)
    }

    /// Connects the channel to the other computer.
    pub fn attach(&self, link: Arc<dyn Link>) {
        self.shared.with(|e| {
            e.link = Some(link);
            e.link_changed();
        });
    }

    pub fn inlet(&self) -> Inlet {
        Inlet(Arc::downgrade(&self.shared))
    }

    /// False when a part of the service died. It records nothing from then on.
    pub fn is_running(&self) -> bool {
        !self.shared.lost.load(Ordering::Acquire)
            && self.server.as_ref().is_some_and(|s| !s.is_finished())
    }

    /// Fails when a part of the service had died before.
    pub fn stop(mut self) -> Result<()> {
        self.shut_down()
    }

    fn shut_down(&mut self) -> Result<()> {
        let Some(server) = self.server.take() else {
            return Ok(());
        };
        self.stop.store(true, Ordering::Release);
        self.news.end();
        ipc::wake(&self.dir);
        server
            .join()
            .unwrap_or_else(|_| Err(Error::Clipboard("通信线程意外退出".into())))?;
        if self.shared.lost.load(Ordering::Acquire) {
            return Err(Error::Clipboard("记录线程意外退出".into()));
        }
        Ok(())
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.shut_down();
    }
}

/// Reports when the recording thread ends while the service still exists, even
/// by a panic. A service that records nothing would go unnoticed for days.
struct Alarm(Weak<Shared>);

impl Drop for Alarm {
    fn drop(&mut self) {
        if let Some(shared) = self.0.upgrade() {
            shared.lost.store(true, Ordering::Release);
            (shared.on_change)();
        }
    }
}

/// Returns only when the clipboard thread or the service is gone.
fn record(shared: &Weak<Shared>, inbox: &Receiver<ClipEvent>) {
    loop {
        let event = match inbox.recv_timeout(TICK) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let Some(shared) = shared.upgrade() else {
            return;
        };
        shared.with(|engine| {
            engine.tick(now_ms());
            if let Some(event) = event {
                engine.on_event(event, now_ms());
            }
        });
    }
}

/// What this computer calls itself.
pub fn device_name() -> String {
    let name = rustix::system::uname();
    let name = name.nodename().to_string_lossy();
    name.strip_suffix(".local").unwrap_or(&name).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::FakeClipboard;
    use crate::content;
    use crate::link::{LinkSettings, LinkStatus};
    use crate::protocol::Status;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    /// Starts on a fake clipboard. Returns its events and the change counter.
    fn start(dir: &Path) -> Result<(Service, Sender<ClipEvent>, Arc<AtomicUsize>)> {
        let (tx, rx) = channel();
        let changes = Arc::new(AtomicUsize::new(0));
        let count = changes.clone();
        let service = Service::start(
            dir,
            Host::Daemon,
            Box::new(move |events| {
                tx.send(events).unwrap();
                Box::new(FakeClipboard::default())
            }),
            move || {
                count.fetch_add(1, Ordering::SeqCst);
            },
        )?;
        Ok((service, rx.recv().unwrap(), changes))
    }

    fn until(what: &str, condition: impl Fn() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(start.elapsed() < Duration::from_secs(5), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn copied(s: &str) -> ClipEvent {
        ClipEvent::Copied {
            content: content::text(s.into()).unwrap(),
            app: None,
        }
    }

    fn wait(dir: &Path, revision: u64) -> u64 {
        match crate::ipc::call(dir, &Request::Wait { revision }) {
            Ok(Reply::Revision(r)) => r,
            Ok(Reply::Error(e)) => panic!("{e}"),
            Err(e) => panic!("{e}"),
            _ => panic!("unexpected reply"),
        }
    }

    struct SlowLink(std::sync::Mutex<Receiver<()>>);

    impl Link for SlowLink {
        fn copied(&self, _: &content::Content) {}
        fn answer(&self, _: LinkRequest) -> Reply {
            let _ = self.0.lock().unwrap().recv();
            Reply::Done
        }
        fn status(&self) -> LinkStatus {
            LinkStatus {
                trouble: Some("x".into()),
                ..LinkStatus::default()
            }
        }
    }

    #[test]
    fn a_slow_link_blocks_nothing_else() {
        let d = tempfile::tempdir().unwrap();
        let (service, _events, _) = start(d.path()).unwrap();
        let unpair = Request::Link(LinkRequest::Unpair);
        assert!(matches!(service.handle(unpair.clone()), Reply::Error(_)));
        let (go, wait) = channel();
        service.attach(Arc::new(SlowLink(std::sync::Mutex::new(wait))));
        std::thread::scope(|s| {
            let slow = s.spawn(|| crate::ipc::call(d.path(), &unpair));
            std::thread::sleep(Duration::from_millis(100));
            let Ok(Reply::Status(status)) = crate::ipc::call(d.path(), &Request::Status) else {
                panic!("no status")
            };
            assert_eq!(status.link.unwrap().trouble.unwrap(), "x");
            assert!(!slow.is_finished());
            go.send(()).unwrap();
            assert!(slow.join().unwrap().is_ok_and(|r| r == Reply::Done));
        });
    }

    #[test]
    fn link_settings_are_saved_before_the_link_hears_of_them() {
        let d = tempfile::tempdir().unwrap();
        let (service, _events, changes) = start(d.path()).unwrap();
        let (go, wait) = channel();
        service.attach(Arc::new(SlowLink(std::sync::Mutex::new(wait))));
        go.send(()).unwrap();
        let settings = LinkSettings {
            text: false,
            ..LinkSettings::default()
        };
        let before = changes.load(Ordering::SeqCst);
        let request = Request::Link(LinkRequest::Configure(settings.clone()));
        assert!(service.handle(request) == Reply::Done);
        assert_eq!(service.inlet().settings(), settings);
        assert!(changes.load(Ordering::SeqCst) > before);
    }

    #[derive(Default)]
    struct Told(std::sync::Mutex<Vec<LinkRequest>>);

    impl Link for Told {
        fn copied(&self, _: &content::Content) {}
        fn answer(&self, request: LinkRequest) -> Reply {
            self.0.lock().unwrap().push(request);
            Reply::Done
        }
        fn status(&self) -> LinkStatus {
            LinkStatus::default()
        }
    }

    #[test]
    fn the_link_hears_what_was_saved() {
        let d = tempfile::tempdir().unwrap();
        let (service, _events, _) = start(d.path()).unwrap();
        let link = Arc::new(Told::default());
        service.attach(link.clone());
        let ask = |address: &str| {
            let settings = LinkSettings {
                addresses: vec![address.into()],
                ..LinkSettings::default()
            };
            service.handle(Request::Link(LinkRequest::Configure(settings)))
        };
        assert!(ask(" 10.0.0.2 ") == Reply::Done);
        assert!(matches!(ask("example.com"), Reply::Error(e) if e.contains("example.com")));
        let saved = service.inlet().settings();
        assert_eq!(saved.addresses, ["10.0.0.2"]);
        assert!(*link.0.lock().unwrap() == [LinkRequest::Configure(saved)]);
    }

    #[test]
    fn the_inlet_does_not_keep_the_service() {
        let d = tempfile::tempdir().unwrap();
        let (service, _events, _) = start(d.path()).unwrap();
        let inlet = service.inlet();
        assert!(inlet.begin().is_some());
        service.stop().unwrap();
        assert!(inlet.begin().is_none() && inlet.set_peer(None).is_err());
        assert!(start(d.path()).is_ok());
    }

    #[test]
    fn waiting_ends_with_a_change() {
        let d = tempfile::tempdir().unwrap();
        let (service, events, _) = start(d.path()).unwrap();
        let first = wait(d.path(), 0);
        let started = Instant::now();
        let second = std::thread::scope(|s| {
            let waiting = s.spawn(|| wait(d.path(), first));
            std::thread::sleep(Duration::from_millis(200));
            assert!(!waiting.is_finished(), "nothing has changed yet");
            // Others are served meanwhile.
            service.handle(Request::Status);
            events.send(copied("a")).unwrap();
            waiting.join().unwrap()
        });
        assert_ne!(first, second);
        assert!(started.elapsed() < Duration::from_secs(3));
        // A client that missed a change hears of it at once.
        assert_eq!(wait(d.path(), first), second);
        // Numbers are not reused after a restart.
        service.stop().unwrap();
        std::thread::sleep(Duration::from_millis(2));
        let (_service, _events, _) = start(d.path()).unwrap();
        assert!(![first, second].contains(&wait(d.path(), 0)));
    }

    #[test]
    fn waiting_does_not_delay_the_end() {
        let d = tempfile::tempdir().unwrap();
        let (service, _events, _) = start(d.path()).unwrap();
        let first = wait(d.path(), 0);
        std::thread::scope(|s| {
            let waiting =
                s.spawn(|| crate::ipc::call(d.path(), &Request::Wait { revision: first }));
            std::thread::sleep(Duration::from_millis(200));
            let started = Instant::now();
            service.stop().unwrap();
            let reply = waiting.join().unwrap();
            assert!(!matches!(reply, Ok(Reply::Revision(_))), "it ended");
            assert!(started.elapsed() < Duration::from_secs(2));
        });
        assert!(start(d.path()).is_ok(), "everything was released");
    }

    #[test]
    fn changes_from_everywhere_are_announced() {
        let d = tempfile::tempdir().unwrap();
        let (service, events, changes) = start(d.path()).unwrap();
        events.send(copied("a")).unwrap();
        until("a copy", || changes.load(Ordering::SeqCst) == 1);
        service.handle(Request::Pause { minutes: None });
        assert_eq!(changes.load(Ordering::SeqCst), 2);
        // Through the socket, as the command line does.
        crate::ipc::call(d.path(), &Request::Resume).unwrap();
        until("a client", || changes.load(Ordering::SeqCst) == 3);
        service.handle(Request::Status);
        assert_eq!(changes.load(Ordering::SeqCst), 3);
        service.stop().unwrap();
    }

    #[test]
    fn a_listener_may_ask_back() {
        let d = tempfile::tempdir().unwrap();
        let (tx, rx) = channel();
        let dir = d.path().to_owned();
        let service = Service::start(
            d.path(),
            Host::Daemon,
            Box::new(|events| {
                std::mem::forget(events);
                Box::new(FakeClipboard::default())
            }),
            move || {
                let reply = crate::ipc::call(&dir, &Request::Status).unwrap();
                tx.send(matches!(reply, Reply::Status(Status { .. })))
                    .unwrap();
            },
        )
        .unwrap();
        service.handle(Request::Pause { minutes: None });
        assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    }

    #[test]
    fn it_stops_quickly_and_can_start_again() {
        let d = tempfile::tempdir().unwrap();
        for _ in 0..3 {
            let (service, events, _) = start(d.path()).unwrap();
            assert!(service.is_running());
            assert!(matches!(start(d.path()), Err(Error::AlreadyRunning)));
            // An idle client must not hold the service.
            let _client = std::os::unix::net::UnixStream::connect(d.path().join("copyferry.sock"));
            let begin = Instant::now();
            service.stop().unwrap();
            assert!(begin.elapsed() < Duration::from_millis(500));
            assert!(matches!(
                crate::ipc::call(d.path(), &Request::Status),
                Err(Error::NotRunning)
            ));
            drop(events);
        }
    }

    #[test]
    fn a_lost_clipboard_thread_ends_the_service_with_an_error() {
        let d = tempfile::tempdir().unwrap();
        let (service, events, changes) = start(d.path()).unwrap();
        // Dropping the sender is what a panic in the clipboard thread does.
        drop(events);
        until("noticed", || !service.is_running());
        until("announced", || changes.load(Ordering::SeqCst) == 1);
        assert!(service.stop().is_err());
    }
}
