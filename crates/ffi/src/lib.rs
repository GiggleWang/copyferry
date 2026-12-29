//! The C interface of the core, for the Mac app. Described in `copyferry.h`.

use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use copyferry_core::protocol::{Reply, Request};
use copyferry_core::service::{Host, Service, StartClipboard, device_name};
use copyferry_core::{Error, Result, data_dir};
use copyferry_net::Net;
use serde::Deserialize;

type Text = unsafe extern "C" fn(context: *mut c_void, json: *const c_char);

#[derive(Clone, Copy)]
struct Listener {
    callback: Text,
    context: *mut c_void,
}

// SAFETY: the header requires a callback that works on any thread.
unsafe impl Send for Listener {}

static CORE: Mutex<Option<Running>> = Mutex::new(None);

#[derive(Clone)]
struct Running {
    service: Arc<Service>,
    /// Tests with a fake clipboard have none.
    net: Option<Arc<Net>>,
}
static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    dir: Option<PathBuf>,
    #[cfg(feature = "test-util")]
    fake: Option<Vec<fake::Item>>,
}

impl Options {
    #[cfg(feature = "test-util")]
    fn is_real(&self) -> bool {
        self.fake.is_none()
    }

    #[cfg(not(feature = "test-util"))]
    fn is_real(&self) -> bool {
        true
    }
}

/// # Safety
/// `callback` must accept `context` on any thread until it is replaced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cf_on_event(callback: Option<Text>, context: *mut c_void) {
    *lock(&LISTENER) = callback.map(|callback| Listener { callback, context });
}

/// # Safety
/// `options` must be null or a C string, and `reply` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cf_start(
    options: *const c_char,
    reply: Option<Text>,
    context: *mut c_void,
) {
    // SAFETY: promised by the caller.
    let options = unsafe { read(options) };
    answer(reply, context, || {
        let options: Options = parse(options)?;
        let mut core = lock(&CORE);
        if core.is_some() {
            return Err(Error::AlreadyRunning);
        }
        let dir = match options.dir.clone() {
            Some(dir) => dir,
            None => data_dir()?,
        };
        let is_real = options.is_real();
        let clipboard = clipboard(options, &dir)?;
        let service = Service::start(&dir, Host::App, clipboard, announce)?;
        let net = is_real.then(|| {
            let options = copyferry_net::Options::new(device_name());
            let net = Net::start(&dir, service.inlet(), options);
            service.attach(net.clone());
            net
        });
        *core = Some(Running {
            service: Arc::new(service),
            net,
        });
        Ok(Reply::Done)
    });
}

/// # Safety
/// `request` must be null or a C string, and `reply` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cf_request(
    request: *const c_char,
    reply: Option<Text>,
    context: *mut c_void,
) {
    // SAFETY: promised by the caller.
    let request = unsafe { read(request) };
    answer(reply, context, || {
        // Not locked while answering: listeners may send requests themselves.
        let core = lock(&CORE).clone().ok_or(Error::NotRunning)?.service;
        #[cfg(feature = "test-util")]
        if request.is_some_and(fake::copy) {
            return Ok(Reply::Done);
        }
        if !core.is_running() {
            return Err(Error::Remote(
                "剪贴板记录意外停止，请退出并重新打开 copyferry".into(),
            ));
        }
        Ok(core.handle(parse::<Request>(request)?))
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn cf_stop() {
    let _ = catch_unwind(|| {
        let Some(running) = lock(&CORE).take() else {
            return;
        };
        if let Some(net) = running.net {
            net.stop();
        }
        let mut core = running.service;
        // Let requests on other threads finish, so that everything is closed
        // on return. The service stops with its last user in any case.
        for _ in 0..200 {
            match Arc::try_unwrap(core) {
                Ok(service) => {
                    let _ = service.stop();
                    return;
                }
                Err(shared) => core = shared,
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    });
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// # Safety
/// `text` must be null or a C string that outlives the result.
unsafe fn read<'a>(text: *const c_char) -> Option<&'a str> {
    if text.is_null() {
        return None;
    }
    // SAFETY: promised by the caller.
    unsafe { CStr::from_ptr(text) }.to_str().ok()
}

fn parse<'a, T: Deserialize<'a>>(json: Option<&'a str>) -> Result<T> {
    json.and_then(|j| serde_json::from_str(j).ok())
        .ok_or_else(|| Error::Remote("无法识别的请求".into()))
}

/// Replies exactly once. A panic must not cross into C.
fn answer(reply: Option<Text>, context: *mut c_void, act: impl FnOnce() -> Result<Reply>) {
    let result = catch_unwind(AssertUnwindSafe(act))
        .unwrap_or_else(|_| Err(Error::Remote("copyferry 内部出错".into())))
        .unwrap_or_else(|e| Reply::Error(e.to_string()));
    let json = serde_json::to_string(&result).unwrap_or_default();
    // JSON escapes zero bytes, so this cannot fail.
    if let (Some(reply), Ok(json)) = (reply, CString::new(json)) {
        // SAFETY: promised by the caller of the exported function.
        unsafe { reply(context, json.as_ptr()) };
    }
}

fn announce() {
    let listener = *lock(&LISTENER);
    if let Some(l) = listener {
        // SAFETY: promised by the caller of `cf_on_event`.
        unsafe { (l.callback)(l.context, c"{\"op\":\"changed\"}".as_ptr()) };
    }
}

#[cfg(target_os = "linux")]
use copyferry_core::clipboard::x11 as system_clipboard;

#[cfg(target_os = "macos")]
use copyferry_core::clipboard::mac as system_clipboard;

#[cfg(not(feature = "test-util"))]
fn clipboard(_: Options, _: &std::path::Path) -> Result<StartClipboard> {
    Ok(Box::new(system_clipboard::start))
}

/// Test builds have only the fake one.
#[cfg(feature = "test-util")]
fn clipboard(options: Options, dir: &std::path::Path) -> Result<StartClipboard> {
    let _ = system_clipboard::start;
    fake::start(options.fake.unwrap_or_default(), dir)
}

#[cfg(feature = "test-util")]
mod fake {
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::mpsc::Sender;

    use base64::{Engine as _, prelude::BASE64_STANDARD};
    use copyferry_core::clipboard::{ClipEvent, FakeClipboard};
    use copyferry_core::content::{self, Content};
    use copyferry_core::history::History;
    use copyferry_core::service::StartClipboard;
    use copyferry_core::{Error, Result, now_ms};
    use serde::Deserialize;

    static EVENTS: Mutex<Option<Sender<ClipEvent>>> = Mutex::new(None);

    #[derive(Deserialize)]
    #[serde(untagged)]
    pub enum Item {
        Text(String),
        Image { png_base64: String },
    }

    impl Item {
        fn content(self) -> Result<Content> {
            match self {
                Self::Text(t) => content::text(t.into_bytes()),
                Self::Image { png_base64 } => {
                    content::image(&BASE64_STANDARD.decode(png_base64).unwrap_or_default())
                }
            }
            .map_err(|why| Error::Remote(format!("{why:?}")))
        }
    }

    /// Prepares entries one minute apart, oldest first.
    pub fn start(items: Vec<Item>, dir: &Path) -> Result<StartClipboard> {
        let mut history = History::open(dir)?;
        let mut time = now_ms() - 60_000 * items.len() as i64;
        for item in items {
            history.record(&item.content()?, "test", time)?;
            time += 60_000;
        }
        Ok(Box::new(|events| {
            let _ = events.send(ClipEvent::Available);
            *super::lock(&EVENTS) = Some(events);
            Box::new(FakeClipboard::default())
        }))
    }

    #[derive(Deserialize)]
    struct Copy {
        op: String,
        text: String,
    }

    /// Pretends that a program copied something, if the request says so.
    pub fn copy(request: &str) -> bool {
        let Ok(copy) = serde_json::from_str::<Copy>(request) else {
            return false;
        };
        if copy.op != "fake_copy" {
            return false;
        }
        if let (Some(events), Ok(content)) = (
            &*super::lock(&EVENTS),
            content::text(copy.text.into_bytes()),
        ) {
            let _ = events.send(ClipEvent::Copied { content, app: None });
        }
        true
    }
}

#[cfg(all(test, not(feature = "test-util")))]
mod release_tests {
    use super::*;

    /// Nobody who asks for a fake clipboard may get the real one.
    #[test]
    fn fake_entries_are_refused() {
        assert!(parse::<Options>(Some(r#"{"dir":null}"#)).is_ok());
        assert!(parse::<Options>(Some(r#"{"dir":null,"fake":[]}"#)).is_err());
    }
}

#[cfg(all(test, feature = "test-util"))]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::MutexGuard;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The core exists once per process, so these tests take turns.
    fn alone() -> MutexGuard<'static, ()> {
        static TURN: Mutex<()> = Mutex::new(());
        let guard = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        cf_stop();
        unsafe { cf_on_event(None, null_mut()) };
        guard
    }

    extern "C" fn keep(context: *mut c_void, json: *const c_char) {
        let out = unsafe { &mut *context.cast::<Vec<String>>() };
        out.push(unsafe { CStr::from_ptr(json) }.to_str().unwrap().to_owned());
    }

    type Function = unsafe extern "C" fn(*const c_char, Option<Text>, *mut c_void);

    fn raw(f: Function, input: *const c_char) -> serde_json::Value {
        let mut out: Vec<String> = Vec::new();
        unsafe { f(input, Some(keep), (&raw mut out).cast()) };
        assert_eq!(out.len(), 1, "exactly one reply");
        serde_json::from_str(&out[0]).unwrap()
    }

    fn call(f: Function, input: &str) -> serde_json::Value {
        raw(f, CString::new(input).unwrap().as_ptr())
    }

    fn start(dir: &tempfile::TempDir) -> serde_json::Value {
        let options = serde_json::json!({ "dir": dir.path(), "fake": ["a", "b"] });
        call(cf_start, &options.to_string())
    }

    fn previews() -> Vec<String> {
        let reply = call(cf_request, r#"{"op":"list","limit":9}"#);
        let list = reply["data"].as_array().unwrap();
        let text = |e: &serde_json::Value| e["preview"].as_str().unwrap().to_owned();
        list.iter().map(text).collect()
    }

    #[test]
    fn start_request_stop() {
        let _turn = alone();
        let d = tempfile::tempdir().unwrap();
        for _ in 0..2 {
            assert_eq!(start(&d)["op"], "done");
            assert_eq!(previews(), ["b", "a"]);
            assert_eq!(start(&d)["op"], "error", "already running");
            assert_eq!(previews(), ["b", "a"]);
            cf_stop();
            cf_stop();
            assert_eq!(call(cf_request, r#"{"op":"status"}"#)["op"], "error");
        }
    }

    #[test]
    fn bad_input_is_an_error() {
        let _turn = alone();
        assert_eq!(raw(cf_start, null())["op"], "error");
        assert_eq!(call(cf_start, "{")["op"], "error");
        let d = tempfile::tempdir().unwrap();
        start(&d);
        assert_eq!(raw(cf_request, null())["op"], "error");
        assert_eq!(raw(cf_request, c"\xff\xfe".as_ptr())["op"], "error");
        assert_eq!(call(cf_request, "nonsense")["op"], "error");
        // Nobody listening is fine.
        unsafe { cf_request(c"{}".as_ptr(), None, null_mut()) };
        assert_eq!(previews().len(), 2);
        cf_stop();
    }

    #[test]
    fn a_panic_becomes_an_error() {
        let _turn = alone();
        let mut out: Vec<String> = Vec::new();
        answer(Some(keep), (&raw mut out).cast(), || panic!("bug"));
        assert!(out[0].contains("error"), "{out:?}");
    }

    #[test]
    fn events_arrive_and_may_ask_back() {
        static CHANGES: AtomicUsize = AtomicUsize::new(0);
        extern "C" fn on_event(_: *mut c_void, json: *const c_char) {
            assert_eq!(unsafe { CStr::from_ptr(json) }, c"{\"op\":\"changed\"}");
            assert!(!previews().is_empty());
            CHANGES.fetch_add(1, Ordering::SeqCst);
        }
        let _turn = alone();
        let d = tempfile::tempdir().unwrap();
        let wait_for = |count| {
            for _ in 0..500 {
                if CHANGES.load(Ordering::SeqCst) >= count {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(CHANGES.load(Ordering::SeqCst), count);
        };
        unsafe { cf_on_event(Some(on_event), null_mut()) };
        start(&d);
        wait_for(1); // the clipboard became available
        call(cf_request, r#"{"op":"pause","minutes":null}"#);
        wait_for(2);
        call(cf_request, r#"{"op":"resume"}"#);
        wait_for(3);
        call(cf_request, r#"{"op":"fake_copy","text":"c"}"#);
        wait_for(4);
        assert_eq!(previews()[0], "c");
        unsafe { cf_on_event(None, null_mut()) };
        let before = CHANGES.load(Ordering::SeqCst);
        call(cf_request, r#"{"op":"pause","minutes":1}"#);
        assert_eq!(CHANGES.load(Ordering::SeqCst), before);
        cf_stop();
    }
}
