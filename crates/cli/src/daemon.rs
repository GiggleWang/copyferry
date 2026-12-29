//! The background service in its own process.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use copyferry_core::service::{Host, Service, StartClipboard};
use copyferry_core::{Result, data_dir};
use signal_hook::consts::{SIGINT, SIGTERM};

/// Runs until the system or the user asks the process to stop. Fails when the
/// service died, so that the service manager starts it again.
pub fn run(clipboard: StartClipboard) -> Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGTERM, SIGINT] {
        signal_hook::flag::register(signal, stop.clone())?;
    }
    let service = Service::start(&data_dir()?, Host::Daemon, clipboard, || {})?;
    while !stop.load(Ordering::Relaxed) && service.is_running() {
        wait(Duration::from_millis(500));
    }
    service.stop()
}

/// macOS reports which program is in front only through the main run loop.
#[cfg(target_os = "macos")]
fn wait(time: Duration) {
    copyferry_core::clipboard::mac::run_main_loop(time);
}

#[cfg(not(target_os = "macos"))]
fn wait(time: Duration) {
    std::thread::sleep(time);
}
