//! Wording and choices for the channel to the other computer.

use copyferry_core::link::{
    ActiveLine, Line, LinkSettings, LinkStatus, StreamState, address_of, is_tailscale,
};

pub fn wording(line: &Line) -> String {
    match line {
        Line::Auto => "自动".into(),
        Line::Direct => "直连".into(),
        Line::Tailscale => "Tailscale".into(),
        Line::Address(a) => a.clone(),
    }
}

/// How the other computer is reached, and how fast.
pub fn way(a: &ActiveLine) -> String {
    let name = if a.relayed {
        "公共服务器中继".into()
    } else {
        wording(&a.line)
    };
    match a.rtt_ms {
        Some(ms) => format!("{name} · {ms} 毫秒"),
        None => name,
    }
}

/// One line for the menu. `None` without a paired computer.
pub fn summary(l: &LinkStatus) -> Option<String> {
    let peer = l.peer.as_ref()?;
    let state = l.active.as_ref().map_or("未连接".into(), way);
    Some(format!("{} · {state}", peer.name))
}

pub fn is_syncing(s: &LinkSettings) -> bool {
    s.on && (s.text || s.images)
}

/// Switches all of it off or on again, with the kinds chosen before.
pub fn switched(mut s: LinkSettings) -> LinkSettings {
    s.on = !is_syncing(&s);
    if s.on && !(s.text || s.images) {
        (s.text, s.images) = (true, true);
    }
    s
}

/// Whether something should work that does not.
pub fn is_apart(l: &LinkStatus) -> bool {
    l.peer.is_some() && l.active.is_none() && is_syncing(&l.settings)
}

/// The lines to choose from, with the current choice in any case.
pub fn choices(l: &LinkStatus) -> Vec<Line> {
    let theirs = l.peer.iter().flat_map(|p| &p.addresses);
    let known: Vec<Line> = theirs
        .chain(&l.settings.addresses)
        .filter_map(|a| line_to(a))
        .chain([l.settings.line.clone()])
        .collect();
    let mut all = vec![Line::Auto, Line::Direct];
    for line in known {
        if !all.contains(&line) {
            all.push(line);
        }
    }
    all.sort();
    all
}

/// A line to choose from in the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    /// With how it is now.
    pub text: String,
    pub chosen: bool,
    /// What a click asks for.
    pub change: LinkSettings,
}

pub fn routes(l: &LinkStatus) -> Vec<Route> {
    let route = |line: Line| {
        let name = wording(&line);
        let now = l.lines.iter().find(|a| a.line == line);
        let text = match now {
            _ if line == Line::Auto => name,
            None => format!("{name} · 不通"),
            Some(a) if a.relayed => format!("{name} · 只能中继"),
            Some(a) => way(a),
        };
        Route {
            text,
            chosen: line == l.settings.line,
            change: LinkSettings {
                line,
                ..l.settings.clone()
            },
        }
    };
    choices(l).into_iter().map(route).collect()
}

/// About streams, if there is something to say.
pub fn stream_note(l: &LinkStatus) -> Option<String> {
    let peer = l.peer.as_ref()?;
    Some(match l.stream {
        StreamState::Off | StreamState::Ready => return None,
        StreamState::Running => "正在串流".into(),
        StreamState::Relayed => "现在只能中继，不能串流".into(),
        StreamState::Taken(port) => format!("端口 {port} 被其他程序占用，不能串流"),
        StreamState::NoHost => format!("{} 上的 Sunshine 没有运行", peer.name),
    })
}

/// What Moonlight on this computer can do now.
pub fn stream_state(l: &LinkStatus) -> String {
    match l.stream {
        _ if l.peer.is_none() => "未配对".into(),
        StreamState::Off => "先在另一台电脑的 copyferry 设置里打开「允许串流」".into(),
        StreamState::Ready => "可以使用，在 Moonlight 里添加主机 127.0.0.1".into(),
        _ => stream_note(l).unwrap_or_default(),
    }
}

/// The line that leads to an address.
fn line_to(address: &str) -> Option<Line> {
    let address = address_of(address).ok()?;
    // The usual port is not worth mentioning.
    let plain = address.strip_suffix(":47650").unwrap_or(&address);
    let plain = plain.trim_start_matches('[').trim_end_matches(']');
    let ip = plain.parse();
    Some(match ip {
        Ok(ip) if is_tailscale(ip) => Line::Tailscale,
        Ok(_) => Line::Address(plain.to_owned()),
        Err(_) => Line::Address(address),
    })
}

/// Chooses a line. An address that is new will also be tried from now on.
pub fn with_line(mut s: LinkSettings, line: Line) -> LinkSettings {
    if let Line::Address(a) = &line
        && !s.addresses.contains(a)
    {
        s.addresses.push(a.clone());
    }
    s.line = line;
    s
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use copyferry_core::link::Peer;

    pub fn connected(line: Line) -> LinkStatus {
        let line = ActiveLine {
            line,
            relayed: false,
            rtt_ms: Some(5),
        };
        LinkStatus {
            peer: Some(Peer {
                id: "x".into(),
                name: "desk".into(),
                addresses: vec!["100.64.0.1:47650".into(), "10.88.0.1:47650".into()],
                ..Peer::default()
            }),
            active: Some(line.clone()),
            lines: vec![line],
            ..LinkStatus::default()
        }
    }

    #[test]
    fn one_line_says_it_all() {
        let mut l = connected(Line::Direct);
        assert_eq!(summary(&l).unwrap(), "desk · 直连 · 5 毫秒");
        assert!(!is_apart(&l));
        l.active.as_mut().unwrap().relayed = true;
        assert_eq!(summary(&l).unwrap(), "desk · 公共服务器中继 · 5 毫秒");
        l.active = None;
        assert_eq!(summary(&l).unwrap(), "desk · 未连接");
        assert!(is_apart(&l));
        l.settings.text = false;
        l.settings.images = false;
        assert!(!is_apart(&l), "nothing is expected");
        assert_eq!(summary(&LinkStatus::default()), None);
        assert!(!is_apart(&LinkStatus::default()));
    }

    #[test]
    fn the_switch_remembers_what_was_shared() {
        let only_text = LinkSettings {
            images: false,
            ..LinkSettings::default()
        };
        let off = switched(only_text.clone());
        assert!(!is_syncing(&off));
        assert_eq!(switched(off), only_text);
        // On means that something is shared.
        let nothing = LinkSettings {
            text: false,
            ..only_text
        };
        assert_eq!(switched(nothing), LinkSettings::default());
    }

    #[test]
    fn the_choices_are_what_could_work() {
        let address = |a: &str| Line::Address(a.into());
        let mut l = LinkStatus::default();
        assert_eq!(choices(&l), [Line::Auto, Line::Direct]);
        l = connected(Line::Direct);
        l.settings.addresses = vec!["10.88.0.1".into(), "192.168.9.9:5".into()];
        l.settings.line = address("10.0.0.7");
        let expected = [
            Line::Auto,
            Line::Direct,
            Line::Tailscale,
            address("10.0.0.7"),
            address("10.88.0.1"),
            address("192.168.9.9:5"),
        ];
        assert_eq!(choices(&l), expected);
    }

    #[test]
    fn the_menu_says_how_every_line_is() {
        let mut l = connected(Line::Tailscale);
        let direct = ActiveLine {
            line: Line::Direct,
            relayed: true,
            rtt_ms: Some(30),
        };
        l.lines.push(direct);
        l.settings.line = Line::Tailscale;
        let all = routes(&l);
        let texts: Vec<_> = all.iter().map(|r| r.text.as_str()).collect();
        let expected = [
            "自动",
            "直连 · 只能中继",
            "Tailscale · 5 毫秒",
            "10.88.0.1 · 不通",
        ];
        assert_eq!(texts, expected);
        let chosen: Vec<_> = all.iter().map(|r| r.chosen).collect();
        assert_eq!(chosen, [false, false, true, false]);
        assert_eq!(all[3].change.line, Line::Address("10.88.0.1".into()));
        let rest = LinkSettings {
            line: Line::Tailscale,
            ..all[3].change.clone()
        };
        assert_eq!(rest, l.settings, "nothing else changes");
    }

    #[test]
    fn streams_are_mentioned_when_there_is_something_to_say() {
        let mut l = connected(Line::Direct);
        let mut say = |stream| {
            l.stream = stream;
            (stream_note(&l), stream_state(&l))
        };
        let (note, state) = say(StreamState::Off);
        assert!(note.is_none() && state.contains("允许串流"));
        let (note, state) = say(StreamState::Ready);
        assert!(note.is_none() && state.contains("127.0.0.1"));
        let (note, state) = say(StreamState::Taken(47989));
        assert_eq!(note.unwrap(), state);
        assert_eq!(state, "端口 47989 被其他程序占用，不能串流");
        let (note, _) = say(StreamState::NoHost);
        assert_eq!(note.unwrap(), "desk 上的 Sunshine 没有运行");
        assert_eq!(say(StreamState::Running).0.unwrap(), "正在串流");
        assert_eq!(stream_state(&LinkStatus::default()), "未配对");
    }

    #[test]
    fn a_new_address_is_also_tried() {
        let s = with_line(LinkSettings::default(), Line::Address("10.0.0.7".into()));
        assert_eq!(s.addresses, ["10.0.0.7"]);
        let s = with_line(s, Line::Address("10.0.0.7".into()));
        assert_eq!(s.addresses.len(), 1);
        let s = with_line(s, Line::Auto);
        assert_eq!((s.line, s.addresses.len()), (Line::Auto, 1));
    }
}
