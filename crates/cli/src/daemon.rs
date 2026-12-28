//! The background service: clipboard, history and the local socket.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use copyferry_core::clipboard::{ClipEvent, Clipboard};
use copyferry_core::engine::Engine;
use copyferry_core::ipc::Server;
use copyferry_core::{Error, Result, data_dir, now_ms};
use signal_hook::consts::{SIGINT, SIGTERM};

/// How often expired entries are looked for. The engine decides when to act.
const TICK: Duration = Duration::from_secs(10 * 60);

type StartClipboard = fn(Sender<ClipEvent>) -> Box<dyn Clipboard>;

/// Runs until the system or the user asks the process to stop.
pub fn run(clipboard: StartClipboard) -> Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGTERM, SIGINT] {
        signal_hook::flag::register(signal, stop.clone())?;
    }
    run_in(&data_dir()?, clipboard, stop)
}

fn run_in(dir: &Path, clipboard: StartClipboard, stop: Arc<AtomicBool>) -> Result<()> {
    // The lock comes first, so only one process ever opens the history.
    let server = Server::bind(dir)?;
    let (events, inbox) = channel();
    let engine = Engine::new(dir, device_name(), clipboard(events), now_ms())?;
    let engine = Arc::new(Mutex::new(engine));
    let lost = Arc::new(AtomicBool::new(false));
    let alarm = Alarm(lost.clone(), stop.clone());
    let recorder = engine.clone();
    std::thread::spawn(move || {
        let _alarm = alarm;
        record(&recorder, &inbox);
    });
    serve(server, engine, stop)?;
    if lost.load(Ordering::Relaxed) {
        // An error exit makes the service manager start us again.
        return Err(Error::Clipboard("记录线程意外退出".into()));
    }
    Ok(())
}

/// Stops the service when the recording thread ends, even by a panic. A
/// service that runs but records nothing would go unnoticed for days.
struct Alarm(Arc<AtomicBool>, Arc<AtomicBool>);

impl Drop for Alarm {
    fn drop(&mut self) {
        let Self(lost, stop) = self;
        lost.store(true, Ordering::Relaxed);
        stop.store(true, Ordering::Release);
    }
}

/// Returns only when the clipboard thread is gone.
fn record(engine: &Mutex<Engine>, inbox: &Receiver<ClipEvent>) {
    loop {
        let event = inbox.recv_timeout(TICK);
        let mut engine = engine.lock().unwrap_or_else(PoisonError::into_inner);
        engine.tick(now_ms());
        match event {
            Ok(event) => engine.on_event(event, now_ms()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn serve(server: Server, engine: Arc<Mutex<Engine>>, stop: Arc<AtomicBool>) -> Result<()> {
    server.run(engine, stop)
}

/// macOS reports which program is in front only through the main run loop.
#[cfg(target_os = "macos")]
fn serve(server: Server, engine: Arc<Mutex<Engine>>, stop: Arc<AtomicBool>) -> Result<()> {
    let serving = std::thread::spawn(move || server.run(engine, stop));
    while !serving.is_finished() {
        copyferry_core::clipboard::mac::run_main_loop(Duration::from_millis(500));
    }
    serving
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn device_name() -> String {
    let name = rustix::system::uname();
    let name = name.nodename().to_string_lossy();
    name.strip_suffix(".local").unwrap_or(&name).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    struct Lost;
    impl Clipboard for Lost {
        fn write(&self, _: &copyferry_core::content::Content) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_lost_clipboard_thread_ends_the_service_with_an_error() {
        let d = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        // Ends the test if the service keeps running.
        let limit = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            limit.store(true, Ordering::Relaxed);
        });
        let start = Instant::now();
        // Dropping the sender is what a panic in the clipboard thread does.
        let result = run_in(d.path(), |_events| Box::new(Lost), stop);
        assert!(result.is_err());
        assert!(start.elapsed() < Duration::from_secs(4));
    }
}
