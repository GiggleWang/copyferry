//! Talks to the service without ever blocking a window.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use copyferry_core::protocol::{Reply, Request};
use copyferry_core::{Error, Result, data_dir, ipc};
use gtk::gio;

/// Error replies become errors.
pub async fn ask(request: Request) -> Result<Reply> {
    let reply = gio::spawn_blocking(move || ipc::call(&data_dir()?, &request)).await;
    match reply.unwrap_or_else(|_| Err(Error::Remote("copyferry 内部出错".into())))? {
        Reply::Error(why) => Err(Error::Remote(why)),
        reply => Ok(reply),
    }
}

/// Delivers an item now, after every change, and when the service comes or goes.
/// Ends when the receiver is dropped.
pub fn changes() -> async_channel::Receiver<()> {
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let mut known = Some(0);
        loop {
            let request = Request::Wait {
                revision: known.unwrap_or(0),
            };
            let reply = data_dir().and_then(|dir| ipc::call(&dir, &request));
            let now = match reply {
                Ok(Reply::Revision(revision)) => Some(revision),
                _ => None,
            };
            if now != known {
                known = now;
                // A full channel already promises a look at the latest state.
                let _ = sender.try_send(());
            }
            if sender.is_closed() {
                return;
            }
            if now.is_none() {
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    });
    receiver
}

/// Starts the service without changing whether it starts at login.
pub async fn start() -> Result<()> {
    let at_login = starts_at_login().await?;
    command(&["autostart", "on"]).await?;
    if !at_login {
        command(&["autostart", "off", "--keep-running"]).await?;
    }
    Ok(())
}

pub async fn starts_at_login() -> Result<bool> {
    let state = command(&["autostart", "status"]).await?;
    Ok(state.contains("已启用"))
}

/// Runs the command line program that is installed next to this one.
pub async fn command(arguments: &'static [&'static str]) -> Result<String> {
    let run = move || {
        let out = Command::new(program()?).args(arguments).output()?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let why = String::from_utf8_lossy(&out.stderr);
        Err(Error::Remote(why.trim().to_owned()))
    };
    gio::spawn_blocking(run)
        .await
        .unwrap_or_else(|_| Err(Error::Remote("copyferry 内部出错".into())))
}

fn program() -> Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("copyferry"))
}
