//! Runs the real program against a private data directory and a fake clipboard.

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use copyferry_core::content::{self, Content};
use copyferry_core::history::{Entry, History};
use copyferry_core::link::{LinkRequest, StreamState};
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
        Self::with(items, &[])
    }

    /// The same, connected to networks that exist only on this computer.
    fn with(items: &[Content], ports: &[u16]) -> Self {
        let dir = private_dir();
        let mut h = History::open(dir.path()).unwrap();
        let start = now_ms() - items.len() as i64;
        for (i, c) in items.iter().enumerate() {
            h.record(c, "mac", start + i as i64).unwrap();
        }
        drop(h);
        let child = spawn(dir.path(), ports);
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

/// The first port of a range for streams.
fn stream_ports() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let base = 10_000 + (std::process::id() % 3) as u16 * 3300;
    base + NEXT.fetch_add(1, Ordering::Relaxed) % 110 * 30
}

fn spawn(dir: &Path, ports: &[u16]) -> Child {
    let mut command = command(dir, &["daemon", "--fake-clipboard"]);
    if !ports.is_empty() {
        let ports: Vec<_> = ports.iter().map(ToString::to_string).collect();
        command.args(["--loopback", &ports.join(",")]);
        // Never the real ones, which may be in use.
        command.args(["--stream-from", &stream_ports().to_string()]);
    }
    let mut child = command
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
    d.child = spawn(d.dir.path(), &[]);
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

// Two services on this computer, as if they were on two.

/// The last digit of a port says which network it belongs to.
fn networks() -> [[u16; 2]; 2] {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let free = |port: &u16| std::net::UdpSocket::bind(("127.0.0.1", *port)).is_ok();
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed) + (std::process::id() % 500) as u16;
        let base = 10_000 + n % 500 * 20;
        let ports = [[base + 1, base + 2], [base + 11, base + 12]];
        if ports.iter().flatten().all(free) {
            return ports;
        }
    }
}

fn until(what: &str, seconds: u64, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while !condition() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn pair_with(d: &Daemon, code: &str) -> Output {
    use std::io::Write;
    let mut child = command(d.dir.path(), &["pair", "-"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(code.as_bytes()).unwrap();
    drop(stdin);
    child.wait_with_output().unwrap()
}

fn two() -> (Daemon, Daemon) {
    let [a, b] = networks();
    let text = |s: &str| content::text(s.into()).unwrap();
    let a = Daemon::with(&[text("one"), text("two")], &a);
    let b = Daemon::with(&[], &b);
    let code = a.ok(&["pair"]);
    let out = pair_with(&b, &code);
    assert!(out.status.success(), "{}", stderr(&out));
    until("connected", 10, || {
        [&a, &b].iter().all(|d| d.ok(&["status"]).contains("毫秒"))
    });
    (a, b)
}

#[test]
fn two_computers_share_what_is_copied() {
    let (a, b) = two();
    let status = b.ok(&["status"]);
    let name = b.status().link.unwrap().peer.unwrap().name;
    assert!(status.contains(&format!("同步：{name} · ")), "{status}");

    let one = a.entries().iter().find(|e| e.preview == "one").unwrap().id;
    a.ok(&["copy", &one.to_string()]);
    until("arrives", 10, || {
        b.entries().iter().any(|e| e.preview == "one")
    });

    // Only with consent, the partner is replaced.
    let out = pair_with(&b, "copyferry-x");
    assert!(stderr(&out).contains("--yes"), "{}", stderr(&out));

    let line = a.status().link.unwrap().lines[1].line.to_string();
    assert!(a.ok(&["line", &line]).contains(&line));
    until("in use", 10, || {
        a.ok(&["line"]).contains(&format!("正在使用：{line}"))
    });
    assert!(!a.run(&["line", "nonsense"]).status.success());
    assert!(a.ok(&["line", "auto"]).contains("自动"));

    a.ok(&["unpair"]);
    until("both", 10, || b.ok(&["status"]).contains("未配对"));
    assert!(b.ok(&["status"]).contains("对方取消了配对"));
}

/// The service runs for weeks. What a picture needed must not stay with it.
#[cfg(target_os = "linux")]
#[test]
fn pictures_do_not_leave_their_memory_behind() {
    let [at_a, at_b] = networks();
    // It hardly compresses, like a photo.
    let picture = |n: u32| {
        let mut x = n + 1;
        let image = image::RgbImage::from_fn(2000, 1400, |_, _| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            image::Rgb([(x >> 24) as u8, (x >> 16) as u8, 0])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        content::image(png.get_ref()).unwrap()
    };
    let a = Daemon::with(&[0, 1, 2, 3, 4, 5].map(picture), &at_a);
    let b = Daemon::with(&[], &at_b);
    assert!(pair_with(&b, &a.ok(&["pair"])).status.success());
    until("connected", 10, || a.ok(&["status"]).contains("毫秒"));
    let ids: Vec<_> = a.entries().iter().map(|e| e.id.to_string()).collect();
    for (n, id) in ids.iter().enumerate() {
        a.ok(&["copy", id]);
        until("arrives", 20, || b.entries().len() > n);
    }
    for (name, d) in [("sender", &a), ("receiver", &b)] {
        let status = std::fs::read_to_string(format!("/proc/{}/status", d.child.id())).unwrap();
        let line = status.lines().find(|l| l.starts_with("RssAnon")).unwrap();
        let kb: u32 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        println!("{name}: {kb} kB");
        // The latest one is still on the clipboard.
        let latest = d.entries()[0].bytes as u32 / 1024;
        assert!(kb < latest + 15_000, "{name}: {kb} kB, picture {latest} kB");
    }
}

#[test]
fn files_are_sent_from_the_command_line() {
    let (a, b) = two();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("报告.txt"), "text").unwrap();
    std::fs::write(dir.path().join("b_1.bin"), vec![7; 3_000_000]).unwrap();
    // From the folder that it is called in.
    let mut send = command(a.dir.path(), &["send", "报告.txt", "b_1.bin"]);
    let out = send.current_dir(dir.path()).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let said = String::from_utf8(out.stdout).unwrap();
    assert_eq!(said, "已发送 报告.txt\n已发送 b_1.bin\n");
    assert_eq!(out.stderr, b"", "no progress without a terminal");
    let arrived = |name: &str| std::fs::read(b.dir.path().join("downloads").join(name));
    assert_eq!(arrived("报告.txt").unwrap(), b"text");
    assert_eq!(arrived("b_1.bin").unwrap(), vec![7; 3_000_000]);

    let send = |args: &[&str]| {
        let mut c = command(a.dir.path(), &[&["send"], args].concat());
        c.current_dir(dir.path()).output().unwrap()
    };
    for (path, why) in [("nothing", "找不到 nothing"), (".", "文件夹")] {
        let out = send(&["b_1.bin", path]);
        assert!(!out.status.success());
        assert!(stderr(&out).contains(why), "{}", stderr(&out));
    }
}

#[test]
fn a_file_can_be_given_up_on_both_ends() {
    use rustix::process::{Pid, Signal, kill_process};
    let (a, b) = two();
    let dir = tempfile::tempdir().unwrap();
    let long = dir.path().join("long");
    let free = rustix::fs::statvfs(b.dir.path())
        .map(|s| s.f_bavail.saturating_mul(s.f_frsize))
        .unwrap_or(2 << 30);
    let size = (free / 2).clamp(256 << 20, 4 << 30);
    File::create(&long).unwrap().set_len(size).unwrap();
    let start = |stderr: Stdio| {
        let long = long.to_str().unwrap();
        let mut c = command(a.dir.path(), &["send", long]);
        c.stderr(stderr).spawn().unwrap()
    };
    let moving = |d: &Daemon| {
        let transfers = d.status().link.unwrap().transfers;
        let moving = transfers.iter().find(|t| t.state.is_active() && t.done > 0);
        moving.map(|t| t.id)
    };
    // By the person who sends, on a terminal.
    let (mut screen, terminal) = terminal();
    let mut child = start(terminal.into());
    until("moves", 10, || moving(&b).is_some());
    assert!(a.ok(&["status"]).contains("正在发送 long · "));
    let mut shown = String::new();
    while !shown.contains("MB/s") {
        let mut some = [0; 4096];
        let n = screen.read(&mut some).unwrap();
        shown += &String::from_utf8_lossy(&some[..n]);
    }
    assert!(shown.contains("正在发送 long · "), "{shown:?}");
    kill_process(Pid::from_child(&child), Signal::INT).unwrap();
    assert!(!child.wait().unwrap().success());
    until("both stop", 5, || {
        moving(&a).is_none() && moving(&b).is_none()
    });

    // By the person who receives.
    let child = start(Stdio::piped());
    until("moves", 10, || moving(&b).is_some());
    let cancel = LinkRequest::Cancel {
        ids: vec![moving(&b).unwrap()],
    };
    ipc::call(b.dir.path(), &Request::Link(cancel)).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    let why = stderr(&out);
    assert!(why.contains("long 未能发送：对方已取消"), "{why}");
    let left = std::fs::read_dir(b.dir.path().join("downloads")).unwrap();
    assert_eq!(left.count(), 0);
}

#[test]
fn streams_need_consent() {
    let (a, b) = two();
    let stream = |d: &Daemon| d.status().link.unwrap().stream;
    assert_eq!(stream(&a), StreamState::Off);
    #[cfg(target_os = "linux")]
    {
        assert!(b.ok(&["stream"]).contains("允许另一台电脑串流：否"));
        assert!(b.ok(&["stream", "on"]).contains("允许另一台电脑串流：是"));
    }
    #[cfg(not(target_os = "linux"))]
    {
        assert!(a.ok(&["stream"]).contains("允许串流"));
        let mut settings = b.status().link.unwrap().settings;
        settings.stream = true;
        ipc::call(
            b.dir.path(),
            &Request::Link(LinkRequest::Configure(settings)),
        )
        .unwrap();
    }
    until("offered", 10, || stream(&a) == StreamState::Ready);
    #[cfg(not(target_os = "linux"))]
    assert!(a.ok(&["stream"]).contains("127.0.0.1"));
    let config = std::fs::read_to_string(b.dir.path().join("config.toml")).unwrap();
    assert!(config.contains("stream = true"), "for the next start");
}

/// A computer that sleeps or loses its network says nothing at all.
#[test]
fn a_frozen_partner_is_noticed_and_found_again() {
    let (a, b) = two();
    let signal = |s| {
        let pid = rustix::process::Pid::from_child(&b.child);
        rustix::process::kill_process(pid, s).unwrap();
    };
    signal(rustix::process::Signal::STOP);
    until("noticed", 12, || a.ok(&["status"]).contains("未连接"));
    signal(rustix::process::Signal::CONT);
    until("back", 20, || a.ok(&["status"]).contains("毫秒"));
    let id = a.entries()[0].id.to_string();
    a.ok(&["copy", &id]);
    until("arrives", 10, || !b.entries().is_empty());
}

#[test]
fn stopping_with_a_partner_is_quick() {
    let (a, mut b) = two();
    let start = Instant::now();
    let pid = rustix::process::Pid::from_child(&b.child);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert!(b.child.wait().unwrap().success());
    assert!(start.elapsed() < Duration::from_secs(3));
    // It said goodbye, so there is no need to wait for an answer.
    until("noticed", 2, || a.ok(&["status"]).contains("未连接"));
}

#[test]
fn without_a_channel_pairing_says_so() {
    let d = Daemon::new(&[]);
    let out = d.run(&["pair"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("不支持同步"));
    assert!(!d.ok(&["status"]).contains("同步"));
}
