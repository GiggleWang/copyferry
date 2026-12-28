//! The background service: clipboard, history and the local socket.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use copyferry_core::clipboard::{ClipEvent, Clipboard};
use copyferry_core::engine::Engine;
use copyferry_core::ipc::Server;
use copyferry_core::{Result, data_dir, now_ms};
use signal_hook::consts::{SIGINT, SIGTERM};

/// How often expired entries are looked for. The engine decides when to act.
const TICK: Duration = Duration::from_secs(10 * 60);

/// Runs until the system or the user asks the process to stop.
pub fn run(clipboard: fn(Sender<ClipEvent>) -> Box<dyn Clipboard>) -> Result<()> {
    let dir = data_dir()?;
    // The lock comes first, so only one process ever opens the history.
    let server = Server::bind(&dir)?;
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGTERM, SIGINT] {
        signal_hook::flag::register(signal, stop.clone())?;
    }
    let (events, inbox) = channel();
    let engine = Engine::new(&dir, device_name(), clipboard(events), now_ms())?;
    let engine = Arc::new(Mutex::new(engine));
    let recorder = engine.clone();
    std::thread::spawn(move || record(&recorder, &inbox));
    serve(server, engine, stop)
}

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
