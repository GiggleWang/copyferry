//! The windows on Linux. Started by the status icon or the list of apps when
//! needed, and gone with the last window.
//!   copyferry-ui [history | settings | send]

#[cfg(target_os = "linux")]
mod app;
#[cfg(target_os = "linux")]
mod devices;
#[cfg(target_os = "linux")]
mod history;
#[cfg(target_os = "linux")]
mod preview;
#[cfg(target_os = "linux")]
mod send;
#[cfg(target_os = "linux")]
mod service;
#[cfg(target_os = "linux")]
mod settings;
#[cfg(target_os = "linux")]
mod welcome;

#[cfg(target_os = "linux")]
fn main() -> gtk::glib::ExitCode {
    app::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("copyferry-ui 只用于 Linux，Mac 请使用 copyferry.app");
    std::process::exit(1);
}
