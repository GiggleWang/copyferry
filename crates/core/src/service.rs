//! Clipboard, history and socket put together: what the command line service
//! and the Mac app both run, at most once per data directory.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::clipboard::{ClipEvent, Clipboard};
use crate::engine::Engine;
use crate::ipc::{self, Server};
pub use crate::protocol::Host;
use crate::protocol::{Reply, Request};
use crate::{Error, Result, now_ms};

/// How often expired entries are looked for. The engine decides when to act.
const TICK: Duration = Duration::from_secs(10 * 60);

pub type StartClipboard = Box<dyn FnOnce(Sender<ClipEvent>) -> Box<dyn Clipboard>>;

pub struct Service {
    dir: PathBuf,
    /// The only lasting reference. Threads hold weak ones, so dropping this
    /// closes the history and the clipboard, which in turn ends the threads.
    shared: Arc<Shared>,
    server: Option<JoinHandle<Result<()>>>,
    stop: Arc<AtomicBool>,
}

struct Shared {
    engine: Mutex<Engine>,
    on_change: Box<dyn Fn() + Send + Sync>,
    /// The recording thread ended although nobody asked it to.
    lost: AtomicBool,
}

impl Shared {
    /// Announces changes after unlocking, so listeners may ask back.
    fn with<T>(&self, act: impl FnOnce(&mut Engine) -> T) -> T {
        let (result, changed) = {
            let mut engine = self.engine.lock().unwrap_or_else(PoisonError::into_inner);
            let before = engine.revision();
            let result = act(&mut engine);
            (result, engine.revision() != before)
        };
        if changed {
            (self.on_change)();
        }
        result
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
        let shared = Arc::new(Shared {
            engine: Mutex::new(engine),
            on_change: Box::new(on_change),
            lost: AtomicBool::new(false),
        });
        let stop = Arc::new(AtomicBool::new(false));

        let alarm = Alarm(Arc::downgrade(&shared));
        std::thread::spawn(move || record(&alarm.0, &inbox));

        let weak = Arc::downgrade(&shared);
        let answer = Arc::new(move |request| match weak.upgrade() {
            Some(shared) => shared.with(|e| e.handle(request, now_ms())),
            None => Reply::Error(Error::NotRunning.to_string()),
        });
        let stopping = stop.clone();
        let server = std::thread::spawn(move || server.run(answer, stopping));
        Ok(Self {
            dir: dir.to_owned(),
            shared,
            server: Some(server),
            stop,
        })
    }

    pub fn handle(&self, r: Request) -> Reply {
        self.shared.with(|e| e.handle(r, now_ms()))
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

fn device_name() -> String {
    let name = rustix::system::uname();
    let name = name.nodename().to_string_lossy();
    name.strip_suffix(".local").unwrap_or(&name).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::FakeClipboard;
    use crate::content;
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
