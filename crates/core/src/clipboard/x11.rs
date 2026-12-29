//! The X11 clipboard, which GNOME also bridges to Wayland programs.
//!
//! One thread owns the connection and does everything as a state machine, so a
//! slow or silent program on the other side never blocks anyone else.

use std::collections::VecDeque;
use std::io::{PipeReader, PipeWriter, Read, Write};
use std::os::fd::AsFd;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
    PropMode, Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent,
    Timestamp, Window, WindowClass,
};
use x11rb::reexports::x11rb_protocol::parse_display::parse_display;
use x11rb::rust_connection::{DefaultStream, RustConnection};
use x11rb::wrapper::ConnectionExt as _;

use super::x11_env::{DisplayEnv, find_cookie};
use super::{ClipEvent, Clipboard};
use crate::content::{self, Content, Format, Skip};
use crate::{Error, Result};

/// How long a program may be silent while we read a copy from it.
const READ_STALL: Duration = Duration::from_secs(5);
/// How long to wait before asking the same again. xclip, for one, forgets
/// questions that come while somebody else is reading, such as the desktop.
/// Producing the content may take a while, listing the types should not.
const ASK_AGAIN: [Duration; 2] = [Duration::from_millis(500), Duration::from_millis(1500)];
/// Limit for reading one copy, from the first question to the last byte.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a program may pause while fetching our content in pieces.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_secs(5);
const CHUNK: usize = 256 * 1024;

/// Offered types in the order we prefer to read them.
const TYPES: [(&str, Format); 10] = [
    ("UTF8_STRING", Format::Text),
    ("text/plain;charset=utf-8", Format::Text),
    ("text/plain", Format::Text),
    ("image/png", Format::Png),
    ("image/tiff", Format::OtherImage),
    ("image/bmp", Format::OtherImage),
    ("image/jpeg", Format::OtherImage),
    ("text/uri-list", Format::Files),
    ("x-special/gnome-copied-files", Format::Files),
    ("x-kde-passwordManagerHint", Format::Sensitive),
];

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        TARGETS,
        TIMESTAMP,
        INCR,
        STAMP: b"COPYFERRY_STAMP",
        // Rotated, so a late answer to an abandoned read is never mistaken
        // for the current one.
        IN_0: b"COPYFERRY_IN_0",
        IN_1: b"COPYFERRY_IN_1",
        IN_2: b"COPYFERRY_IN_2",
        IN_3: b"COPYFERRY_IN_3",
        IN_4: b"COPYFERRY_IN_4",
        IN_5: b"COPYFERRY_IN_5",
        IN_6: b"COPYFERRY_IN_6",
        IN_7: b"COPYFERRY_IN_7",
    }
}

type X<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Command {
    content: Content,
    done: Sender<Result<()>>,
}

struct X11Clipboard {
    // Dropped before `wake`, so the thread wakes up to a closed channel.
    commands: Sender<Command>,
    wake: PipeWriter,
}

impl Clipboard for X11Clipboard {
    fn write(&self, c: &Content) -> Result<()> {
        let (done, outcome) = channel();
        let content = c.clone();
        self.commands
            .send(Command { content, done })
            .map_err(|_| unavailable())?;
        (&self.wake).write_all(&[1])?;
        outcome
            .recv_timeout(WRITE_TIMEOUT)
            .unwrap_or_else(|_| Err(Error::Clipboard("桌面没有响应".into())))
    }
}

/// Follows the desktop's clipboard, across logins, until the result is dropped.
pub fn start(events: Sender<ClipEvent>) -> Box<dyn Clipboard> {
    spawn("CLIPBOARD", events, || {
        // Our own environment may be from an earlier login.
        DisplayEnv::of_process()
            .into_iter()
            .chain(DisplayEnv::of_session())
            .collect()
    })
}

#[cfg(test)]
fn start_on(display: DisplayEnv, selection: &str, events: Sender<ClipEvent>) -> Box<dyn Clipboard> {
    spawn(selection, events, move || vec![display.clone()])
}

fn spawn(
    selection: &str,
    events: Sender<ClipEvent>,
    displays: impl Fn() -> Vec<DisplayEnv> + Send + 'static,
) -> Box<dyn Clipboard> {
    let (commands, inbox) = channel();
    let (woken, wake) = std::io::pipe().expect("a pipe for the clipboard thread");
    let selection = selection.to_owned();
    std::thread::spawn(move || {
        let mut reported = false;
        loop {
            let session = displays()
                .iter()
                .find_map(|d| Session::connect(d, &selection, events.clone()).ok());
            if let Some(mut session) = session {
                reported = false;
                let _ = events.send(ClipEvent::Available);
                if session.run(&inbox, &woken).is_ok() {
                    return;
                }
            }
            if !reported {
                reported = true;
                let _ = events.send(ClipEvent::Unavailable(UNAVAILABLE.into()));
            }
            if !refuse_until(Instant::now() + RETRY, &inbox, &woken) {
                return;
            }
        }
    });
    Box::new(X11Clipboard { commands, wake })
}

const UNAVAILABLE: &str = "未登录桌面，剪贴板暂不可用";

fn unavailable() -> Error {
    Error::Clipboard(UNAVAILABLE.into())
}

/// Answers writes with an error while there is no desktop. False when closed.
fn refuse_until(deadline: Instant, inbox: &Receiver<Command>, woken: &PipeReader) -> bool {
    loop {
        loop {
            match inbox.try_recv() {
                Ok(c) => drop(c.done.send(Err(unavailable()))),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
        if Instant::now() >= deadline {
            return true;
        }
        if wait(None, woken, Some(deadline)).is_err() {
            std::thread::sleep(RETRY);
            return true;
        }
    }
}

/// Sleeps until the server or a command needs attention, or the deadline.
fn wait(
    server: Option<&DefaultStream>,
    woken: &PipeReader,
    deadline: Option<Instant>,
) -> std::io::Result<()> {
    let timeout = deadline.map(|d| {
        let left = d.saturating_duration_since(Instant::now());
        Timespec {
            tv_sec: left.as_secs() as i64,
            tv_nsec: left.subsec_nanos().into(),
        }
    });
    let mut fds = vec![PollFd::new(woken, PollFlags::IN)];
    fds.extend(server.map(|s| PollFd::from_borrowed_fd(s.as_fd(), PollFlags::IN)));
    match poll(&mut fds, timeout.as_ref()) {
        Ok(_) | Err(rustix::io::Errno::INTR) => {}
        Err(e) => return Err(e.into()),
    }
    if fds[0].revents().contains(PollFlags::IN) {
        let mut woken = woken;
        let _ = woken.read(&mut [0; 64])?;
    }
    Ok(())
}

/// What we offer while we own the selection.
struct Own {
    content: Rc<Content>,
    since: Timestamp,
}

/// One copy being read from another program.
struct Reading {
    property: Atom,
    /// Where answers to the same question, asked before, may still arrive.
    earlier: Vec<Atom>,
    target: Atom,
    time: Timestamp,
    /// For the whole copy.
    deadline: Instant,
    /// For the next sign of life.
    stalled: Instant,
    /// When to repeat the question, if it may have got lost.
    again: Option<Instant>,
    step: Step,
}

impl Reading {
    fn due(&self) -> Instant {
        self.deadline.min(self.stalled)
    }

    /// When something has to be done.
    fn next(&self) -> Instant {
        self.again.map_or(self.due(), |t| t.min(self.due()))
    }
}

enum Step {
    Targets,
    Data(Format),
    Chunks(Format, Vec<u8>),
}

/// Content being sent to another program in pieces.
struct Sending {
    requestor: Window,
    property: Atom,
    target: Atom,
    content: Rc<Content>,
    sent: usize,
    deadline: Instant,
}

struct Session {
    conn: RustConnection,
    window: Window,
    atoms: Atoms,
    types: Vec<(Atom, Format)>,
    selection: Atom,
    chunk: usize,
    events: Sender<ClipEvent>,
    own: Option<Own>,
    /// Writes waiting for a server timestamp.
    pending: VecDeque<Command>,
    reading: Option<Reading>,
    reads: usize,
    sending: Vec<Sending>,
}

impl Session {
    fn connect(d: &DisplayEnv, selection: &str, events: Sender<ClipEvent>) -> X<Self> {
        let parsed = parse_display(Some(&d.display))?;
        let stream = parsed
            .connect_instruction()
            .find_map(|a| DefaultStream::connect(&a).ok())
            .ok_or("no X server")?
            .0;
        let file = d
            .xauthority
            .clone()
            .or_else(|| Some(std::env::home_dir()?.join(".Xauthority")));
        let (name, cookie) = file
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|f| find_cookie(&f, parsed.display))
            .unwrap_or_default();
        let screen = usize::from(parsed.screen);
        let conn = RustConnection::connect_to_stream_with_auth_info(stream, screen, name, cookie)?;

        let window = conn.generate_id()?;
        let root = conn.setup().roots[screen].root;
        let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        conn.create_window(
            0,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &aux,
        )?;
        let atoms = Atoms::new(&conn)?.reply()?;
        let atom =
            |name: &str| -> X<Atom> { Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom) };
        let types = TYPES
            .iter()
            .map(|(name, format)| Ok((atom(name)?, *format)))
            .collect::<X<_>>()?;
        let selection = atom(selection)?;
        conn.xfixes_query_version(5, 0)?.reply()?;
        conn.xfixes_select_selection_input(
            window,
            selection,
            SelectionEventMask::SET_SELECTION_OWNER,
        )?
        .check()?;
        Ok(Self {
            chunk: CHUNK.min(conn.maximum_request_bytes() - 64),
            conn,
            window,
            atoms,
            types,
            selection,
            events,
            own: None,
            pending: VecDeque::new(),
            reading: None,
            reads: 0,
            sending: Vec::new(),
        })
    }

    /// Returns `Ok` when the owner of this clipboard dropped it.
    fn run(&mut self, inbox: &Receiver<Command>, woken: &PipeReader) -> X<()> {
        loop {
            loop {
                match inbox.try_recv() {
                    Ok(command) => {
                        self.pending.push_back(command);
                        // An empty append changes nothing but reports the time.
                        self.conn.change_property8(
                            PropMode::APPEND,
                            self.window,
                            self.atoms.STAMP,
                            AtomEnum::STRING,
                            &[],
                        )?;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
            // Flushing may read events into the buffer, where poll() cannot see
            // them. So the buffer must be empty after the flush.
            loop {
                while let Some(event) = self.conn.poll_for_event()? {
                    self.handle(event)?;
                }
                self.conn.flush()?;
                match self.conn.poll_for_event()? {
                    Some(event) => self.handle(event)?,
                    None => break,
                }
            }
            self.expire()?;
            self.conn.flush()?;
            let deadline = self
                .sending
                .iter()
                .map(|s| s.deadline)
                .chain(self.reading.as_ref().map(Reading::next))
                .min();
            wait(Some(self.conn.stream()), woken, deadline)?;
        }
    }

    fn handle(&mut self, event: Event) -> X<()> {
        match event {
            Event::XfixesSelectionNotify(e) if e.selection == self.selection => {
                if e.owner != self.window && e.owner != x11rb::NONE {
                    let deadline = Instant::now() + READ_TIMEOUT;
                    let targets = self.atoms.TARGETS;
                    self.ask(targets, e.timestamp, deadline, Step::Targets)?;
                }
            }
            Event::SelectionNotify(e) => {
                let current = self.reading.take_if(|r| {
                    e.selection == self.selection
                        && (e.target, e.time) == (r.target, r.time)
                        // After that, only an answer to asking twice.
                        && !matches!(r.step, Step::Chunks(..))
                });
                match current {
                    Some(mut r) if e.property == r.property || r.earlier.contains(&e.property) => {
                        // Whichever answer comes first is good.
                        r.property = e.property;
                        r.earlier.clear();
                        r.again = None;
                        self.answered(r)?;
                    }
                    Some(r) if e.property == x11rb::NONE => self.skip(Skip::Invalid, &r)?,
                    other => self.reading = other.or(self.reading.take()),
                }
            }
            Event::PropertyNotify(e) if e.window == self.window => {
                if e.state != Property::NEW_VALUE {
                    return Ok(());
                }
                if e.atom == self.atoms.STAMP {
                    return self.take_ownership(e.time);
                }
                let current = self
                    .reading
                    .take_if(|r| r.property == e.atom && matches!(r.step, Step::Chunks(..)));
                if let Some(r) = current {
                    self.chunk_arrived(r)?;
                }
            }
            Event::PropertyNotify(e) if e.state == Property::DELETE => {
                self.send_chunk(e.window, e.atom)?;
            }
            Event::SelectionRequest(e) => self.serve(&e)?,
            Event::SelectionClear(e) if e.selection == self.selection => {
                self.own.take_if(|own| not_before(e.time, own.since));
            }
            // Errors come from windows of programs that are gone.
            _ => {}
        }
        Ok(())
    }

    // Reading

    fn ask(&mut self, target: Atom, time: Timestamp, deadline: Instant, step: Step) -> X<()> {
        let a = &self.atoms;
        let slots = [
            a.IN_0, a.IN_1, a.IN_2, a.IN_3, a.IN_4, a.IN_5, a.IN_6, a.IN_7,
        ];
        let property = slots[self.reads % slots.len()];
        self.reads += 1;
        self.conn.delete_property(self.window, property)?;
        self.conn
            .convert_selection(self.window, self.selection, target, property, time)?;
        let now = Instant::now();
        let patience = ASK_AGAIN[usize::from(!matches!(step, Step::Targets))];
        self.reading = Some(Reading {
            property,
            earlier: Vec::new(),
            target,
            time,
            deadline,
            stalled: now + READ_STALL,
            again: Some(now + patience),
            step,
        });
        Ok(())
    }

    fn answered(&mut self, mut r: Reading) -> X<()> {
        let format = match r.step {
            Step::Targets => {
                let (_, bytes) = self.take_property(r.property)?;
                let offered: Vec<Atom> = bytes
                    .as_chunks()
                    .0
                    .iter()
                    .map(|b| Atom::from_ne_bytes(*b))
                    .collect();
                let known = self.types.iter().filter(|(a, _)| offered.contains(a));
                let formats: Vec<Format> = known.clone().map(|t| t.1).collect();
                return match content::choose(&formats) {
                    Ok(format) => {
                        let target = known.clone().find(|t| t.1 == format).expect("chosen").0;
                        self.ask(target, r.time, r.deadline, Step::Data(format))
                    }
                    Err(why) => self.skip(why, &r),
                };
            }
            Step::Data(format) => format,
            // Nothing more is asked then.
            Step::Chunks(..) => return Ok(()),
        };
        // Look at the size before fetching anything.
        let head = self
            .conn
            .get_property(false, self.window, r.property, AtomEnum::ANY, 0, 0)?
            .reply()?;
        if head.type_ == self.atoms.INCR {
            // Deleting the property tells the owner to start.
            self.take_property(r.property)?;
            r.step = Step::Chunks(format, Vec::new());
            r.stalled = Instant::now() + READ_STALL;
            self.reading = Some(r);
            return Ok(());
        }
        if head.bytes_after as usize > content::limit(format) {
            return self.skip(Skip::TooLarge, &r);
        }
        let (_, bytes) = self.take_property(r.property)?;
        self.finish(format, bytes);
        Ok(())
    }

    fn chunk_arrived(&mut self, mut r: Reading) -> X<()> {
        let (_, bytes) = self.take_property(r.property)?;
        let Step::Chunks(format, data) = &mut r.step else {
            return Ok(());
        };
        if bytes.is_empty() {
            let (format, data) = (*format, std::mem::take(data));
            self.finish(format, data);
            return Ok(());
        }
        if data.len() + bytes.len() > content::limit(*format) {
            return self.skip(Skip::TooLarge, &r);
        }
        data.extend(bytes);
        r.stalled = Instant::now() + READ_STALL;
        self.reading = Some(r);
        Ok(())
    }

    fn take_property(&self, property: Atom) -> X<(Atom, Vec<u8>)> {
        let all = u32::MAX / 4;
        let reply = self
            .conn
            .get_property(true, self.window, property, AtomEnum::ANY, 0, all)?
            .reply()?;
        Ok((reply.type_, reply.value))
    }

    fn finish(&self, format: Format, bytes: Vec<u8>) {
        let content = match format {
            Format::Text => content::text(bytes),
            _ => content::image(&bytes),
        };
        let _ = self.events.send(match content {
            Ok(content) => ClipEvent::Copied { content, app: None },
            Err(why) => ClipEvent::Skipped(why),
        });
    }

    fn skip(&self, why: Skip, r: &Reading) -> X<()> {
        self.conn.delete_property(self.window, r.property)?;
        let _ = self.events.send(ClipEvent::Skipped(why));
        Ok(())
    }

    fn expire(&mut self) -> X<()> {
        let now = Instant::now();
        self.sending.retain(|s| s.deadline > now);
        if let Some(r) = self.reading.take_if(|r| r.due() <= now) {
            self.skip(Skip::TimedOut, &r)?;
        }
        let lost = |r: &mut Reading| r.again.is_some_and(|t| t <= now);
        if let Some(mut r) = self.reading.take_if(lost) {
            self.ask(r.target, r.time, r.deadline, r.step)?;
            if let Some(new) = &mut self.reading {
                // Asking again does not give it more time.
                new.stalled = r.stalled;
                r.earlier.push(r.property);
                new.earlier = r.earlier;
            }
        }
        Ok(())
    }

    // Writing

    fn take_ownership(&mut self, time: Timestamp) -> X<()> {
        let Some(command) = self.pending.pop_front() else {
            return Ok(());
        };
        self.conn
            .set_selection_owner(self.window, self.selection, time)?;
        let owner = self.conn.get_selection_owner(self.selection)?.reply()?;
        let outcome = if owner.owner == self.window {
            self.reading = None;
            self.own = Some(Own {
                content: Rc::new(command.content),
                since: time,
            });
            Ok(())
        } else {
            Err(Error::Clipboard("同时有其他程序在复制，请重试".into()))
        };
        let _ = command.done.send(outcome);
        Ok(())
    }

    fn serve(&mut self, e: &SelectionRequestEvent) -> X<()> {
        // Old programs leave the property empty and expect the target's name.
        let property = if e.property == x11rb::NONE {
            e.target
        } else {
            e.property
        };
        let granted = self.provide(e, property)?;
        let reply = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: e.time,
            requestor: e.requestor,
            selection: e.selection,
            target: e.target,
            property: if granted { property } else { x11rb::NONE },
        };
        self.conn
            .send_event(false, e.requestor, EventMask::NO_EVENT, reply)?;
        Ok(())
    }

    fn provide(&mut self, e: &SelectionRequestEvent, property: Atom) -> X<bool> {
        let Some(own) = &self.own else {
            return Ok(false);
        };
        let current = e.time == x11rb::CURRENT_TIME || not_before(e.time, own.since);
        if e.selection != self.selection || !current {
            return Ok(false);
        }
        let format = match *own.content {
            Content::Text(_) => Format::Text,
            Content::Image(_) => Format::Png,
        };
        let offered = self.types.iter().filter(|t| t.1 == format).map(|t| t.0);
        let (c, to) = (&self.conn, e.requestor);
        if e.target == self.atoms.TARGETS {
            let mut list = vec![self.atoms.TARGETS, self.atoms.TIMESTAMP];
            list.extend(offered);
            c.change_property32(PropMode::REPLACE, to, property, AtomEnum::ATOM, &list)?;
        } else if e.target == self.atoms.TIMESTAMP {
            let since = [own.since];
            c.change_property32(PropMode::REPLACE, to, property, AtomEnum::INTEGER, &since)?;
        } else if offered.into_iter().any(|t| t == e.target) {
            let bytes = own.content.bytes();
            if bytes.len() <= self.chunk {
                c.change_property8(PropMode::REPLACE, to, property, e.target, bytes)?;
                return Ok(true);
            }
            let watch = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
            c.change_window_attributes(to, &watch)?;
            let size = [bytes.len() as u32];
            c.change_property32(PropMode::REPLACE, to, property, self.atoms.INCR, &size)?;
            self.sending
                .retain(|s| (s.requestor, s.property) != (to, property));
            self.sending.push(Sending {
                requestor: to,
                property,
                target: e.target,
                content: own.content.clone(),
                sent: 0,
                deadline: Instant::now() + SEND_TIMEOUT,
            });
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// The other program took the last piece and is ready for the next one.
    fn send_chunk(&mut self, requestor: Window, property: Atom) -> X<()> {
        let Some(i) = self
            .sending
            .iter()
            .position(|s| (s.requestor, s.property) == (requestor, property))
        else {
            return Ok(());
        };
        let s = &mut self.sending[i];
        let rest = &s.content.bytes()[s.sent..];
        let piece = &rest[..rest.len().min(self.chunk)];
        self.conn
            .change_property8(PropMode::REPLACE, requestor, property, s.target, piece)?;
        s.sent += piece.len();
        s.deadline = Instant::now() + SEND_TIMEOUT;
        // The empty piece marks the end.
        if piece.is_empty() {
            self.sending.remove(i);
            if !self.sending.iter().any(|s| s.requestor == requestor) {
                let ignore = ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT);
                self.conn.change_window_attributes(requestor, &ignore)?;
            }
        }
        Ok(())
    }
}

/// Server time wraps around about every 49 days.
fn not_before(a: Timestamp, b: Timestamp) -> bool {
    a.wrapping_sub(b) as i32 >= 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{self, tests::noise};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc::{Receiver, channel};

    /// A selection nobody else uses. Tests must never touch CLIPBOARD.
    fn selection() -> String {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        format!("COPYFERRY_TEST_{}_{n}", std::process::id())
    }

    fn display() -> Option<DisplayEnv> {
        let env = DisplayEnv::of_process();
        if env.is_none() {
            eprintln!("skipped: no DISPLAY");
        }
        env
    }

    struct Side {
        clip: Box<dyn Clipboard>,
        events: Receiver<ClipEvent>,
    }

    impl Side {
        fn new(env: &DisplayEnv, selection: &str) -> Self {
            let (tx, events) = channel();
            let clip = start_on(env.clone(), selection, tx);
            let side = Self { clip, events };
            assert_eq!(side.next(5000), Some(ClipEvent::Available));
            side
        }

        fn next(&self, ms: u64) -> Option<ClipEvent> {
            self.events.recv_timeout(Duration::from_millis(ms)).ok()
        }
    }

    fn copied(content: &Content) -> Option<ClipEvent> {
        Some(ClipEvent::Copied {
            content: content.clone(),
            app: None,
        })
    }

    fn text(s: &str) -> Content {
        content::text(s.into()).unwrap()
    }

    /// How another program behaves when we ask for its content.
    #[derive(Clone, Copy)]
    enum Behaviour {
        Silent,
        /// Misses the first question of each kind, like xclip while somebody
        /// else is reading from it.
        Busy,
        /// Takes this long to answer with a short text.
        Slow(Duration),
        Offers(&'static [&'static str]),
        /// Sends text in pieces of 1000 bytes with a pause before each. Leaves
        /// after `sent` pieces without marking the end when `leaves` is set.
        Pieces {
            sent: usize,
            pause: Duration,
            leaves: bool,
        },
    }

    struct RawOwner {
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl RawOwner {
        fn new(selection: &str, behaviour: Behaviour) -> Self {
            let selection = selection.to_owned();
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let thread = std::thread::spawn(move || own(&selection, behaviour, &stopped));
            Self {
                stop,
                thread: Some(thread),
            }
        }
    }

    fn own(selection: &str, behaviour: Behaviour, stopped: &AtomicBool) {
        let (conn, screen) = x11rb::connect(None).unwrap();
        let atom = |name: &str| {
            let cookie = conn.intern_atom(false, name.as_bytes()).unwrap();
            cookie.reply().unwrap().atom
        };
        let window = conn.generate_id().unwrap();
        let root = conn.setup().roots[screen].root;
        let aux = CreateWindowAux::new();
        let class = WindowClass::INPUT_ONLY;
        conn.create_window(0, window, root, 0, 0, 1, 1, 0, class, 0, &aux)
            .unwrap();
        conn.set_selection_owner(window, atom(selection), x11rb::CURRENT_TIME)
            .unwrap();
        conn.flush().unwrap();
        let mut done = 0;
        let mut missed = Vec::new();
        while !stopped.load(Ordering::Relaxed) {
            let Some(event) = conn.poll_for_event().unwrap() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            if let (Event::SelectionRequest(e), Behaviour::Busy) = (&event, behaviour)
                && !missed.contains(&e.target)
            {
                missed.push(e.target);
                continue;
            }
            let behaviour = match behaviour {
                Behaviour::Busy => Behaviour::Pieces {
                    sent: 1,
                    pause: Duration::ZERO,
                    leaves: false,
                },
                other => other,
            };
            match (event, behaviour) {
                (
                    Event::SelectionRequest(e),
                    Behaviour::Offers(_) | Behaviour::Pieces { .. } | Behaviour::Slow(_),
                ) => {
                    let names = match behaviour {
                        Behaviour::Offers(names) => names,
                        _ => &["UTF8_STRING"][..],
                    };
                    let (to, property) = (e.requestor, e.property);
                    if e.target == atom("TARGETS") {
                        let list: Vec<u32> = names.iter().map(|n| atom(n)).collect();
                        conn.change_property32(
                            PropMode::REPLACE,
                            to,
                            property,
                            AtomEnum::ATOM,
                            &list,
                        )
                        .unwrap();
                    } else if let Behaviour::Slow(pause) = behaviour {
                        std::thread::sleep(pause);
                        conn.change_property8(PropMode::REPLACE, to, property, e.target, b"slow")
                            .unwrap();
                    } else {
                        let watch =
                            ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
                        conn.change_window_attributes(to, &watch).unwrap();
                        let incr = atom("INCR");
                        conn.change_property32(PropMode::REPLACE, to, property, incr, &[1])
                            .unwrap();
                    }
                    let reply = SelectionNotifyEvent {
                        response_type: SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: e.time,
                        requestor: to,
                        selection: e.selection,
                        target: e.target,
                        property,
                    };
                    conn.send_event(false, to, EventMask::NO_EVENT, reply)
                        .unwrap();
                }
                (
                    Event::PropertyNotify(e),
                    Behaviour::Pieces {
                        sent,
                        pause,
                        leaves,
                    },
                ) if e.state == Property::DELETE => {
                    if done == sent && leaves {
                        return;
                    }
                    std::thread::sleep(pause);
                    let piece = vec![b'x'; if done < sent { 1000 } else { 0 }];
                    done += 1;
                    conn.change_property8(
                        PropMode::REPLACE,
                        e.window,
                        e.atom,
                        atom("UTF8_STRING"),
                        &piece,
                    )
                    .unwrap();
                }
                _ => {}
            }
            conn.flush().unwrap();
        }
    }

    impl Drop for RawOwner {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let _ = self.thread.take().unwrap().join();
        }
    }

    #[test]
    fn text_round_trip() {
        let Some(env) = display() else { return };
        let s = selection();
        let (writer, reader) = (Side::new(&env, &s), Side::new(&env, &s));
        let c = text("你好 👋\n");
        writer.clip.write(&c).unwrap();
        assert_eq!(reader.next(3000), copied(&c));
        assert_eq!(reader.next(300), None, "reported once");
    }

    #[test]
    fn large_image_uses_incr() {
        let Some(env) = display() else { return };
        let s = selection();
        let writer = Side::new(&env, &s);
        let readers = [Side::new(&env, &s), Side::new(&env, &s)];
        let c = noise(1300, 1000);
        let Content::Image(i) = &c else { panic!() };
        assert!(i.png.len() > 5_000_000);
        writer.clip.write(&c).unwrap();
        for r in &readers {
            assert_eq!(r.next(5000), copied(&c));
        }
    }

    #[test]
    fn own_writes_are_not_reported() {
        let Some(env) = display() else { return };
        let writer = Side::new(&env, &selection());
        writer.clip.write(&text("a")).unwrap();
        writer.clip.write(&text("b")).unwrap();
        assert_eq!(writer.next(500), None);
    }

    #[test]
    fn sensitive_and_files_are_skipped() {
        let Some(env) = display() else { return };
        let s = selection();
        let reader = Side::new(&env, &s);
        for (offer, why) in [
            (
                &["UTF8_STRING", "x-kde-passwordManagerHint"][..],
                Skip::Sensitive,
            ),
            (&["text/plain", "text/uri-list"], Skip::Files),
            (
                &["UTF8_STRING", "x-special/gnome-copied-files"],
                Skip::Files,
            ),
            (&["application/x-unknown"], Skip::Empty),
        ] {
            let _owner = RawOwner::new(&s, Behaviour::Offers(offer));
            assert_eq!(reader.next(3000), Some(ClipEvent::Skipped(why)));
        }
    }

    #[test]
    fn silent_owner_times_out() {
        let Some(env) = display() else { return };
        let s = selection();
        let (writer, reader) = (Side::new(&env, &s), Side::new(&env, &s));
        let _owner = RawOwner::new(&s, Behaviour::Silent);
        std::thread::sleep(Duration::from_millis(300));
        let c = text("later");
        writer.clip.write(&c).unwrap();
        assert_eq!(reader.next(3000), copied(&c));
        let _owner = RawOwner::new(&s, Behaviour::Silent);
        assert_eq!(reader.next(4000), None);
        assert_eq!(reader.next(2000), Some(ClipEvent::Skipped(Skip::TimedOut)));
    }

    #[test]
    fn a_question_that_got_lost_is_asked_again() {
        let Some(env) = display() else { return };
        let s = selection();
        let reader = Side::new(&env, &s);
        let _owner = RawOwner::new(&s, Behaviour::Busy);
        assert_eq!(reader.next(4000), copied(&text(&"x".repeat(1000))));
        assert_eq!(reader.next(300), None, "reported once");
    }

    #[test]
    fn asking_again_does_not_disturb_a_slow_program() {
        let Some(env) = display() else { return };
        let s = selection();
        let reader = Side::new(&env, &s);
        let _owner = RawOwner::new(&s, Behaviour::Slow(Duration::from_secs(2)));
        assert_eq!(reader.next(2600), copied(&text("slow")), "the first answer");
        assert_eq!(reader.next(4000), None, "reported once");
    }

    #[test]
    fn owner_exit_is_not_a_copy() {
        let Some(env) = display() else { return };
        let s = selection();
        let (writer, reader) = (Side::new(&env, &s), Side::new(&env, &s));
        let c = text("a");
        writer.clip.write(&c).unwrap();
        assert_eq!(reader.next(3000), copied(&c));
        drop(writer);
        assert_eq!(reader.next(500), None);
    }

    #[test]
    fn without_a_desktop_writes_fail_at_once() {
        let (tx, events) = channel();
        let nowhere = DisplayEnv {
            display: ":987".into(),
            xauthority: None,
        };
        let clip = start_on(nowhere, "COPYFERRY_TEST_NONE", tx);
        let why = "未登录桌面，剪贴板暂不可用";
        assert_eq!(
            events.recv_timeout(Duration::from_secs(3)).ok(),
            Some(ClipEvent::Unavailable(why.into()))
        );
        let start = Instant::now();
        assert!(matches!(clip.write(&text("a")), Err(Error::Clipboard(w)) if w == why));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_slow_program_may_take_its_time() {
        let Some(env) = display() else { return };
        let s = selection();
        let reader = Side::new(&env, &s);
        let _owner = RawOwner::new(
            &s,
            Behaviour::Pieces {
                sent: 6,
                pause: Duration::from_secs(1),
                leaves: false,
            },
        );
        assert_eq!(reader.next(12_000), copied(&text(&"x".repeat(6000))));
    }

    #[test]
    fn a_program_leaving_halfway_costs_only_that_copy() {
        let Some(env) = display() else { return };
        let s = selection();
        let (writer, reader) = (Side::new(&env, &s), Side::new(&env, &s));
        let _owner = RawOwner::new(
            &s,
            Behaviour::Pieces {
                sent: 2,
                pause: Duration::ZERO,
                leaves: true,
            },
        );
        assert_eq!(reader.next(8000), Some(ClipEvent::Skipped(Skip::TimedOut)));
        let c = text("later");
        writer.clip.write(&c).unwrap();
        assert_eq!(reader.next(3000), copied(&c));
    }

    /// A real GTK program using our private selection as its clipboard.
    const GTK: &str = r#"
import sys, hashlib
try:
    import gi
    gi.require_version("Gdk", "3.0")
    gi.require_version("Gtk", "3.0")
    from gi.repository import Gdk, GdkPixbuf, GLib, Gtk
except (ImportError, ValueError):
    sys.exit(77)
if not Gtk.init_check(None)[0]:
    sys.exit(77)
action, selection, file = sys.argv[1:]
board = Gtk.Clipboard.get(Gdk.Atom.intern(selection, False))
if action == "read-text":
    sys.stdout.buffer.write(board.wait_for_text().encode())
elif action == "read-image":
    sys.stdout.buffer.write(board.wait_for_image().get_pixels())
else:
    if action == "own-text":
        board.set_text(open(file, encoding="utf-8", newline="").read(), -1)
    else:
        board.set_image(GdkPixbuf.Pixbuf.new_from_file(file))
    GLib.timeout_add_seconds(20, Gtk.main_quit)
    Gtk.main()
"#;

    fn gtk(action: &str, selection: &str, file: &std::path::Path) -> std::process::Command {
        let mut c = std::process::Command::new("python3");
        c.args(["-I", "-c", GTK, action, selection])
            .arg(file)
            .env("GDK_BACKEND", "x11");
        c
    }

    fn pixels(c: &Content) -> Vec<u8> {
        image::load_from_memory(c.bytes())
            .unwrap()
            .into_rgba8()
            .into_raw()
    }

    #[test]
    fn gtk_reads_what_we_write() {
        let Some(env) = display() else { return };
        let s = selection();
        let writer = Side::new(&env, &s);
        let none = std::path::Path::new("");
        let t = text("你好 👋\n\ttext");
        writer.clip.write(&t).unwrap();
        let out = gtk("read-text", &s, none).output().unwrap();
        if out.status.code() == Some(77) {
            eprintln!("skipped: no GTK 3 for Python");
            return;
        }
        assert!(out.stdout == t.bytes(), "{out:?}");
        let i = noise(1300, 1000);
        writer.clip.write(&i).unwrap();
        let out = gtk("read-image", &s, none).output().unwrap();
        assert!(out.status.success());
        assert!(out.stdout == pixels(&i), "{} bytes", out.stdout.len());
    }

    #[test]
    fn we_read_what_gtk_writes() {
        let Some(env) = display() else { return };
        let d = tempfile::tempdir().unwrap();
        for (action, c) in [
            ("own-text", text("你好 👋\n\ttext")),
            ("own-image", noise(1300, 1000)),
        ] {
            let s = selection();
            let reader = Side::new(&env, &s);
            let file = d.path().join(action);
            std::fs::write(&file, c.bytes()).unwrap();
            let mut program = gtk(action, &s, &file).spawn().unwrap();
            let event = reader.next(15_000);
            if program
                .try_wait()
                .unwrap()
                .is_some_and(|x| x.code() == Some(77))
            {
                eprintln!("skipped: no GTK 3 for Python");
                return;
            }
            let _ = program.kill();
            let _ = program.wait();
            let Some(ClipEvent::Copied { content, .. }) = event else {
                panic!("{action}: {event:?}")
            };
            match &c {
                Content::Text(_) => assert_eq!(content, c),
                Content::Image(_) => assert!(pixels(&content) == pixels(&c)),
            }
        }
    }
}
