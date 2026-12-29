//! The local socket between the service and its clients.

use std::fs::{File, TryLockError};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::fsutil::private_file;
use crate::protocol::{Reply, Request};
use crate::{Error, Result};

const SOCKET: &str = "copyferry.sock";
const LOCK: &str = "copyferry.lock";
const MAX_REQUEST: u64 = 64 * 1024;

/// A client that stays silent this long is disconnected.
const IDLE: Duration = Duration::from_secs(30);
/// How long the server may take to notice that it should stop.
const STOP_CHECK: Timespec = Timespec {
    tv_sec: 1,
    tv_nsec: 0,
};

/// What the server does with a request. Called from many threads.
pub type Answer = dyn Fn(Request) -> Reply + Send + Sync;

/// The only server for a data directory, for as long as it exists.
pub struct Server {
    listener: UnixListener,
    socket: PathBuf,
    /// Held to keep a second server out. The system releases it in a crash.
    _lock: File,
}

impl Server {
    pub fn bind(dir: &Path) -> Result<Self> {
        let lock = private_file(&dir.join(LOCK), false)?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => Error::AlreadyRunning,
            TryLockError::Error(e) => e.into(),
        })?;
        // With the lock held, a socket that exists is left over from a crash.
        let socket = dir.join(SOCKET);
        match std::fs::remove_file(&socket) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let listener = UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            socket,
            _lock: lock,
        })
    }

    /// Serves clients, each on its own thread, until `stop` is set.
    pub fn run(self, answer: Arc<Answer>, stop: Arc<AtomicBool>) -> Result<()> {
        while !stop.load(Ordering::Relaxed) {
            let mut ready = [PollFd::new(&self.listener, PollFlags::IN)];
            match poll(&mut ready, Some(&STOP_CHECK)) {
                Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                Ok(_) => {}
                Err(e) => return Err(std::io::Error::from(e).into()),
            }
            let Ok((stream, _)) = self.listener.accept() else {
                // The client left already, or we are out of file descriptors.
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            if is_same_user(&stream) {
                let answer = answer.clone();
                let _ = std::thread::Builder::new().spawn(move || serve(&stream, &*answer));
            }
        }
        Ok(())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

#[cfg(target_os = "linux")]
fn is_same_user(stream: &UnixStream) -> bool {
    rustix::net::sockopt::socket_peercred(stream)
        .is_ok_and(|peer| peer.uid == rustix::process::geteuid())
}

#[cfg(target_os = "macos")]
fn is_same_user(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: the descriptor is open and both pointers are valid for writes.
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    result == 0 && uid == rustix::process::geteuid().as_raw()
}

/// Answers one client until it leaves, goes silent or sends too much.
fn serve(stream: &UnixStream, answer: &Answer) {
    let timeouts = stream
        .set_nonblocking(false)
        .and_then(|()| stream.set_read_timeout(Some(IDLE)))
        .and_then(|()| stream.set_write_timeout(Some(IDLE)));
    if timeouts.is_err() {
        return;
    }
    let mut input = BufReader::new(stream);
    loop {
        let mut line = Vec::new();
        let read = (&mut input)
            .take(MAX_REQUEST + 1)
            .read_until(b'\n', &mut line);
        if !read.is_ok_and(|n| n > 0) {
            return;
        }
        let too_long = line.len() as u64 > MAX_REQUEST;
        let reply = if too_long {
            Reply::Error("请求过长".into())
        } else {
            match serde_json::from_slice::<Request>(&line) {
                Ok(request) => answer(request),
                Err(_) => Reply::Error("无法识别的请求".into()),
            }
        };
        if send(stream, &reply).is_err() || too_long {
            return;
        }
    }
}

/// Makes a server look at its `stop` flag now.
pub(crate) fn wake(dir: &Path) {
    let _ = UnixStream::connect(dir.join(SOCKET));
}

fn send(mut stream: &UnixStream, message: &impl serde::Serialize) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    stream.write_all(&line)
}

/// Asks the running service. Each call uses its own connection.
pub fn call(dir: &Path, r: &Request) -> Result<Reply> {
    let stream = UnixStream::connect(dir.join(SOCKET)).map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => Error::NotRunning,
        _ => e.into(),
    })?;
    stream.set_read_timeout(Some(IDLE))?;
    stream.set_write_timeout(Some(IDLE))?;
    let mut line = Vec::new();
    send(&stream, r)
        .and_then(|()| BufReader::new(&stream).read_until(b'\n', &mut line))
        .map_err(|e| match e.kind() {
            ErrorKind::WouldBlock | ErrorKind::TimedOut => {
                Error::Remote("copyferry 没有响应".into())
            }
            _ => e.into(),
        })?;
    serde_json::from_slice(&line).map_err(|_| Error::Remote("copyferry 的回复不完整".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::{ClipEvent, FakeClipboard};
    use crate::content::{Content, tests::noise};
    use crate::engine::Engine;
    use crate::now_ms;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;

    struct Running {
        dir: tempfile::TempDir,
        engine: Arc<Mutex<Engine>>,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<Result<()>>>,
    }

    impl Running {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let clip = Box::new(FakeClipboard::default());
            let engine = Engine::new(dir.path(), "mac".into(), clip, 0).unwrap();
            let engine = Arc::new(Mutex::new(engine));
            let stop = Arc::new(AtomicBool::new(false));
            let server = Server::bind(dir.path()).unwrap();
            let (e, s) = (engine.clone(), stop.clone());
            let answer = Arc::new(move |r| e.lock().unwrap().handle(r, now_ms()));
            let thread = Some(std::thread::spawn(move || server.run(answer, s)));
            Self {
                dir,
                engine,
                stop,
                thread,
            }
        }

        fn call(&self, r: &Request) -> Reply {
            call(self.dir.path(), r).unwrap()
        }

        fn connect(&self) -> UnixStream {
            let s = UnixStream::connect(self.dir.path().join(SOCKET)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            s
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let _ = self.thread.take().unwrap().join();
        }
    }

    #[test]
    fn request_and_reply() {
        let r = Running::new();
        let direct = r.engine.lock().unwrap().handle(Request::Status, 1);
        assert!(r.call(&Request::Status) == direct);
        let meta = std::fs::metadata(r.dir.path().join(SOCKET)).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn second_server_is_refused() {
        let r = Running::new();
        assert!(matches!(
            Server::bind(r.dir.path()),
            Err(Error::AlreadyRunning)
        ));
        assert!(matches!(r.call(&Request::Status), Reply::Status(_)));
    }

    #[test]
    fn stale_socket_is_replaced() {
        let d = tempfile::tempdir().unwrap();
        drop(UnixListener::bind(d.path().join(SOCKET)).unwrap());
        assert!(d.path().join(SOCKET).exists());
        assert!(matches!(
            call(d.path(), &Request::Status),
            Err(Error::NotRunning)
        ));
        drop(Server::bind(d.path()).unwrap());
        Server::bind(d.path()).unwrap();
    }

    #[test]
    fn no_server_is_reported() {
        let d = tempfile::tempdir().unwrap();
        assert!(matches!(
            call(d.path(), &Request::Status),
            Err(Error::NotRunning)
        ));
    }

    #[test]
    fn bad_request_keeps_serving() {
        let r = Running::new();
        let mut s = r.connect();
        let mut lines = BufReader::new(s.try_clone().unwrap());
        let mut ask = |line: &str| -> Reply {
            s.write_all(line.as_bytes()).unwrap();
            let mut answer = String::new();
            lines.read_line(&mut answer).unwrap();
            serde_json::from_str(&answer).unwrap()
        };
        assert!(matches!(ask("garbage\n"), Reply::Error(_)));
        assert!(matches!(ask("\u{0}\n"), Reply::Error(_)));
        assert!(matches!(ask("{\"op\":\"status\"}\n"), Reply::Status(_)));
    }

    #[test]
    fn endless_request_is_cut_off() {
        let r = Running::new();
        let mut s = r.connect();
        // The server may close before everything is sent.
        let _ = s.write_all(&vec![b'a'; MAX_REQUEST as usize + 1]);
        let mut answer = String::new();
        BufReader::new(&s).read_line(&mut answer).unwrap();
        assert!(matches!(serde_json::from_str(&answer), Ok(Reply::Error(_))));
        assert!(matches!(r.call(&Request::Status), Reply::Status(_)));
    }

    #[test]
    fn large_image_reply() {
        let r = Running::new();
        let content = noise(2200, 2350);
        let Content::Image(i) = &content else {
            panic!()
        };
        assert!(i.png.len() > 20_000_000);
        let png = i.png.clone();
        r.engine
            .lock()
            .unwrap()
            .on_event(ClipEvent::Copied { content, app: None }, now_ms());
        let Reply::Entries(l) = r.call(&Request::List { limit: 1 }) else {
            panic!()
        };
        let Reply::Image { png_base64 } = r.call(&Request::Show { id: l[0].id }) else {
            panic!()
        };
        use base64::{Engine as _, prelude::BASE64_STANDARD};
        assert!(BASE64_STANDARD.decode(png_base64).unwrap() == png);
    }

    #[test]
    fn idle_client_blocks_nobody() {
        let r = Running::new();
        let _silent = r.connect();
        let start = std::time::Instant::now();
        r.call(&Request::Status);
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
