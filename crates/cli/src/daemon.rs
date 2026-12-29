//! The background service in its own process.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use copyferry_core::service::{Host, Service, StartClipboard};
use copyferry_core::{Result, data_dir};
use copyferry_net::{Net, Options};
use signal_hook::consts::{SIGINT, SIGTERM};

/// Runs until the system or the user asks the process to stop, on Linux with
/// a status icon if wanted. Fails when the service died, so that the service
/// manager starts it again.
pub fn run(clipboard: StartClipboard, channel: Option<Options>, icon: bool) -> Result<()> {
    return_memory_early();
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGTERM, SIGINT] {
        signal_hook::flag::register(signal, stop.clone())?;
    }
    let dir = data_dir()?;
    #[cfg(target_os = "linux")]
    let service = {
        let (notifier, tray) = crate::tray::Tray::new(dir.clone());
        let service = Service::start(&dir, Host::Daemon, clipboard, move || notifier.changed())?;
        if icon {
            tray.run(stop.clone());
        }
        service
    };
    #[cfg(not(target_os = "linux"))]
    let service = {
        let _ = icon;
        Service::start(&dir, Host::Daemon, clipboard, || {})?
    };
    let net = channel.map(|options| {
        let net = Net::start(&dir, service.inlet(), options);
        service.attach(net.clone());
        net
    });
    while !stop.load(Ordering::Relaxed) && service.is_running() {
        wait(Duration::from_millis(500));
    }
    if let Some(net) = net {
        net.stop();
    }
    service.stop()
}

/// By default the C library keeps what large pictures needed, once for every
/// thread, which adds up to more than 100 MB. With a fixed threshold, large
/// blocks come from the system and go back at once.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn return_memory_early() {
    // SAFETY: only sets numbers inside the allocator, before other threads run.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 256 << 10);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 1 << 20);
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn return_memory_early() {}

/// macOS reports which program is in front only through the main run loop.
#[cfg(target_os = "macos")]
fn wait(time: Duration) {
    copyferry_core::clipboard::mac::run_main_loop(time);
}

#[cfg(not(target_os = "macos"))]
fn wait(time: Duration) {
    std::thread::sleep(time);
}
