//! Reports when X11 announces a clipboard change. Prints the type names on
//! offer and never requests or writes any clipboard content.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Linux only");
}

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, CreateWindowAux, WindowClass};

    let seconds = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(60);
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let window = conn.generate_id()?;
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
        &CreateWindowAux::new(),
    )?;
    let atom = |name: &str| -> Result<u32, Box<dyn std::error::Error>> {
        Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
    };
    let (clipboard, targets, property) = (
        atom("CLIPBOARD")?,
        atom("TARGETS")?,
        atom("COPYFERRY_PROBE")?,
    );
    conn.xfixes_query_version(6, 0)?.reply()?;
    conn.xfixes_select_selection_input(
        window,
        clipboard,
        SelectionEventMask::SET_SELECTION_OWNER
            | SelectionEventMask::SELECTION_WINDOW_DESTROY
            | SelectionEventMask::SELECTION_CLIENT_CLOSE,
    )?;
    conn.flush()?;

    let start = Instant::now();
    let mut count = 0;
    println!("listening for {seconds} s");
    while start.elapsed() < Duration::from_secs(seconds) {
        let Some(event) = conn.poll_for_event()? else {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        let at = start.elapsed().as_secs_f32();
        match event {
            Event::XfixesSelectionNotify(e) => {
                count += 1;
                println!("{at:6.2}s #{count} {:?} owner {:#x}", e.subtype, e.owner);
                if e.owner != 0 {
                    conn.convert_selection(window, clipboard, targets, property, e.timestamp)?;
                    conn.flush()?;
                }
            }
            Event::SelectionNotify(e) if e.property != 0 => {
                let reply = conn
                    .get_property(true, window, property, AtomEnum::ATOM, 0, 1024)?
                    .reply()?;
                let mut names = Vec::new();
                for a in reply.value32().into_iter().flatten() {
                    names.push(String::from_utf8(conn.get_atom_name(a)?.reply()?.name)?);
                }
                println!("{at:6.2}s    types: {}", names.join(", "));
            }
            _ => {}
        }
    }
    println!("{count} notifications");
    Ok(())
}
