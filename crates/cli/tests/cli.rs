//! Runs the real program against a private data directory and a fake clipboard.

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use copyferry_core::content::{self, Content};
use copyferry_core::history::{Entry, History};
use copyferry_core::protocol::{Reply, Request, Status};
use copyferry_core::{ipc, now_ms};

const BIN: &str = env!("CARGO_BIN_EXE_copyferry");

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(BIN);
    c.args(args)
        .env("COPYFERRY_DIR", dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

/// The program refuses a data directory that others can read.
fn private_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(dir.path(), mode).unwrap();
    dir
}

/// The app embeds the service and has its own login item.
#[test]
fn the_app_manages_its_own_autostart() {
    use copyferry_core::clipboard::FakeClipboard;
    use copyferry_core::service::{Host, Service};
    let dir = private_dir();
    // The service counts as broken when nobody can send events any more.
    let (keep, _kept) = std::sync::mpsc::channel();
    let clipboard = Box::new(move |events| {
        keep.send(events).unwrap();
        Box::new(FakeClipboard::default()) as _
    });
    let service = Service::start(dir.path(), Host::App, clipboard, || {}).unwrap();
    // A private home as well: this must never reach the real login service.
    let autostart = |action| {
        let mut c = command(dir.path(), &["autostart", action]);
        c.env("HOME", dir.path()).output().unwrap()
    };
    for action in ["on", "off"] {
        let out = autostart(action);
        assert!(!out.status.success());
        let why = String::from_utf8(out.stderr).unwrap();
        assert!(why.contains("copyferry.app 的设置"), "{why}");
    }
    let out = String::from_utf8(autostart("status").stdout).unwrap();
    assert!(out.contains("copyferry.app"), "{out}");
    service.stop().unwrap();
    let out = String::from_utf8(autostart("status").stdout).unwrap();
    assert!(out.contains("未启用"), "{out}");
}

struct Daemon {
    dir: tempfile::TempDir,
    child: Child,
}

impl Daemon {
    /// Starts the service on a history that already holds `items`, oldest first.
    fn new(items: &[Content]) -> Self {
        let dir = private_dir();
        let mut h = History::open(dir.path()).unwrap();
        let start = now_ms() - items.len() as i64;
        for (i, c) in items.iter().enumerate() {
            h.record(c, "mac", start + i as i64).unwrap();
        }
        drop(h);
        let child = spawn(dir.path());
        Self { dir, child }
    }

    fn run(&self, args: &[&str]) -> Output {
        command(self.dir.path(), args).output().unwrap()
    }

    /// Runs a command that must succeed and returns what it printed.
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    fn entries(&self) -> Vec<Entry> {
        serde_json::from_str(&self.ok(&["list", "--json"])).unwrap()
    }

    fn status(&self) -> Status {
        match ipc::call(self.dir.path(), &Request::Status).unwrap() {
            Reply::Status(s) => s,
            _ => panic!("expected status"),
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn(dir: &Path) -> Child {
    let mut child = command(dir, &["daemon", "--fake-clipboard"])
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while ipc::call(dir, &Request::Status).is_err() {
        assert!(child.try_wait().unwrap().is_none(), "the service exited");
        assert!(Instant::now() < deadline, "the service did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    child
}

/// A terminal: what is written to the second file is shown on the first.
fn terminal() -> (File, File) {
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    let screen: OwnedFd = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&screen).unwrap();
    unlockpt(&screen).unwrap();
    let name = ptsname(&screen, Vec::new()).unwrap();
    let terminal = File::options()
        .read(true)
        .write(true)
        .open(name.to_str().unwrap())
        .unwrap();
    (screen.into(), terminal)
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn text(s: &str) -> Content {
    content::text(s.into()).unwrap()
}

fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(3, 2)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

#[test]
fn list_neutralises_control_characters() {
    let d = Daemon::new(&[text("\u{1b}]0;owned\u{7}hi\r\nyou")]);
    let out = d.ok(&["list"]);
    assert!(!out.chars().any(|c| c.is_control() && c != '\n'));
    assert!(out.contains("hi") && out.contains("you"));
    assert_eq!(out.lines().count(), 1);
}

#[test]
fn json_is_valid_and_complete() {
    let d = Daemon::new(&[text("a"), content::image(&png()).unwrap(), text("b")]);
    let entries = d.entries();
    let plain = d.ok(&["list"]);
    let ids: Vec<i64> = plain
        .lines()
        .map(|l| l.split_whitespace().next().unwrap().parse().unwrap())
        .collect();
    assert_eq!(ids, entries.iter().map(|e| e.id).collect::<Vec<_>>());
    assert_eq!(ids.len(), 3);
    assert!(plain.contains("图片 3×2"));
}

#[test]
fn search_and_limit_choose_entries() {
    let d = Daemon::new(&[text("apple"), text("banana"), text("Apple pie")]);
    let found = d.ok(&["search", "APPLE"]);
    assert_eq!(found.lines().count(), 2);
    assert!(d.ok(&["search", "APPLE", "-n", "1"]).contains("Apple pie"));
    assert_eq!(d.ok(&["list", "-n", "2"]).lines().count(), 2);
}

#[test]
fn show_prints_exact_bytes() {
    let d = Daemon::new(&[text("  你好\n\tb")]);
    let id = d.entries()[0].id.to_string();
    assert_eq!(d.ok(&["show", &id]), "  你好\n\tb");
}

#[test]
fn show_image_needs_redirection() {
    let d = Daemon::new(&[content::image(&png()).unwrap()]);
    let id = d.entries()[0].id.to_string();
    let out = d.run(&["show", &id]);
    assert!(out.status.success() && out.stdout == png());

    let (_screen, terminal) = terminal();
    let out = command(d.dir.path(), &["show", &id])
        .stdout(terminal)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("图片请重定向到文件"));
}

#[test]
fn show_cannot_control_the_terminal() {
    let d = Daemon::new(&[text("\u{1b}]0;owned\u{7}\u{1b}[31mhi\r\n\tyou\u{9b}2J END")]);
    let id = d.entries()[0].id.to_string();
    let (mut screen, terminal) = terminal();
    // macOS drops unread output once nobody has the terminal open.
    let _open = terminal.try_clone().unwrap();
    let status = command(d.dir.path(), &["show", &id])
        .stdout(terminal)
        .status()
        .unwrap();
    assert!(status.success());
    let mut shown = Vec::new();
    let mut byte = [0];
    while !shown.ends_with(b"END") && screen.read(&mut byte).unwrap() == 1 {
        shown.push(byte[0]);
    }
    let shown = String::from_utf8(shown).unwrap();
    let bad = |c: char| c.is_control() && !matches!(c, '\n' | '\r' | '\t');
    assert!(!shown.chars().any(bad), "{shown:?}");
    assert!(shown.contains("hi\r\n"), "{shown:?}");
}

#[test]
fn pin_copy_and_delete_change_entries() {
    let d = Daemon::new(&[text("a"), text("b")]);
    let a = d.entries()[1].id.to_string();
    d.ok(&["copy", &a]);
    let first = &d.entries()[0];
    assert_eq!((first.preview.as_str(), first.uses), ("a", 2));
    let b = d.entries()[1].id.to_string();
    d.ok(&["pin", &b]);
    assert!(d.entries()[0].pinned);
    d.ok(&["unpin", &b]);
    assert!(!d.entries()[0].pinned);
    d.ok(&["delete", &b]);
    assert_eq!(d.entries().len(), 1);
}

#[test]
fn clear_needs_confirmation() {
    let d = Daemon::new(&[text("a"), text("b")]);
    let a = d.entries()[1].id.to_string();
    d.ok(&["pin", &a]);
    let out = d.run(&["clear"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("--yes"));
    assert_eq!(d.entries().len(), 2);
    d.ok(&["clear", "--yes"]);
    assert_eq!(d.entries().len(), 1);
    d.ok(&["clear", "--all", "--yes"]);
    assert_eq!(d.entries().len(), 0);
}

#[test]
fn not_running_explains_how_to_start() {
    let dir = private_dir();
    let out = command(dir.path(), &["list"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("copyferry daemon"));
}

#[test]
fn unknown_id_fails() {
    let d = Daemon::new(&[]);
    let out = d.run(&["copy", "99"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("没有编号为 99 的记录"));
}

#[test]
fn pause_accepts_only_known_durations() {
    let d = Daemon::new(&[]);
    for (arg, minutes) in [("15m", 15), ("1h", 60)] {
        d.ok(&["pause", arg]);
        let left = d.status().paused_until.unwrap() - now_ms();
        assert!((left - minutes * 60_000).abs() < 10_000, "{arg}: {left}");
    }
    assert_eq!(d.run(&["pause", "2x"]).status.code(), Some(2));
    d.ok(&["pause"]);
    assert_eq!(d.status().paused_until, Some(i64::MAX));
    assert!(d.ok(&["status"]).contains("已暂停"));
    d.ok(&["resume"]);
    assert_eq!(d.status().paused_until, None);
    assert!(d.ok(&["status"]).contains("剪贴板：正常"));
}

#[test]
fn second_daemon_is_refused() {
    let d = Daemon::new(&[]);
    let out = d.run(&["daemon", "--fake-clipboard"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("已在运行"));
}

#[test]
fn daemon_restarts_after_kill() {
    let mut d = Daemon::new(&[text("a")]);
    d.child.kill().unwrap();
    d.child.wait().unwrap();
    d.child = spawn(d.dir.path());
    assert_eq!(d.entries()[0].preview, "a");
}

#[test]
fn daemon_stops_on_sigterm() {
    let mut d = Daemon::new(&[]);
    let pid = rustix::process::Pid::from_child(&d.child);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(s) = d.child.try_wait().unwrap() {
            break s;
        }
        assert!(start.elapsed() < Duration::from_secs(2), "still running");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(0));
    assert!(!d.dir.path().join("copyferry.sock").exists());
}

#[test]
fn closed_output_is_not_an_error() {
    let long: Vec<_> = (0..400)
        .map(|i| text(&format!("{i} {}", "x".repeat(190))))
        .collect();
    let d = Daemon::new(&long);
    let mut child = command(d.dir.path(), &["list", "-n", "400"])
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    stdout.read_exact(&mut [0; 10]).unwrap();
    drop(stdout);
    let out = child.wait_with_output().unwrap();
    assert_eq!((out.status.code(), stderr(&out).as_str()), (Some(0), ""));
}

#[test]
fn autostart_refuses_a_build_directory() {
    let dir = private_dir();
    let home = private_dir();
    let run = |arg| {
        let mut c = command(dir.path(), &["autostart", arg]);
        c.env("HOME", home.path()).output().unwrap()
    };
    let out = run("on");
    assert_eq!(out.status.code(), Some(1));
    assert!(!stderr(&out).is_empty());
    let out = run("status");
    assert!(String::from_utf8_lossy(&out.stdout).contains("未启用"));
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
}
