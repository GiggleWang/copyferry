//! Text output for people. Everything here is safe to print to a terminal.

use copyferry_core::content::Kind;
use copyferry_core::history::Entry;
use copyferry_core::protocol::Status;
use jiff::{Timestamp, tz::TimeZone};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// One line per entry, cut to `width` columns when given.
pub fn table(entries: &[Entry], width: Option<usize>, tz: &TimeZone) -> String {
    let sources: Vec<String> = entries.iter().map(|e| printable(&e.source)).collect();
    let id_width = entries.iter().map(|e| e.id.to_string().len()).max();
    let source_width = sources.iter().map(|s| s.width()).max();
    let mut out = String::new();
    for (e, source) in entries.iter().zip(&sources) {
        let pad = " ".repeat(source_width.unwrap_or(0) - source.width());
        let line = format!(
            "{:>id_width$}  {}  {}  {source}{pad}  {}",
            e.id,
            if e.pinned { '★' } else { ' ' },
            time(e.copied_at, tz),
            description(e),
            id_width = id_width.unwrap_or(0),
        );
        match width {
            Some(w) => out.push_str(&cut(&line, w)),
            None => out.push_str(&line),
        }
        out.push('\n');
    }
    out
}

pub fn status(s: &Status, tz: &TimeZone) -> String {
    let clipboard = s.clipboard.as_deref().unwrap_or("正常");
    let recording = match s.paused_until {
        None => "进行中".to_owned(),
        Some(i64::MAX) => "已暂停，执行 copyferry resume 恢复".to_owned(),
        Some(until) => format!("已暂停到 {}", time(until, tz)),
    };
    let mut lines = vec![
        format!(
            "copyferry {} · {}",
            printable(&s.version),
            printable(&s.device)
        ),
        format!("剪贴板：{}", printable(clipboard)),
        format!("记录：{recording}"),
        format!(
            "历史：{} 条，其中置顶 {} 条；文字 {}，图片 {}",
            s.stats.entries,
            s.stats.pinned,
            size(s.stats.text_bytes),
            size(s.stats.image_bytes),
        ),
    ];
    lines.extend(s.notice.iter().map(|n| format!("提示：{}", printable(n))));
    lines.join("\n") + "\n"
}

fn description(e: &Entry) -> String {
    match e.kind {
        Kind::Text => printable(&e.preview),
        Kind::Image => format!(
            "图片 {}×{} · {}",
            e.width.unwrap_or(0),
            e.height.unwrap_or(0),
            size(e.bytes)
        ),
    }
}

fn time(ms: i64, tz: &TimeZone) -> String {
    match Timestamp::from_millisecond(ms) {
        Ok(t) => tz.to_datetime(t).strftime("%m-%d %H:%M").to_string(),
        Err(_) => "--".to_owned(),
    }
}

fn size(bytes: u64) -> String {
    let b = bytes as f64;
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{:.0} KB", b / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", b / 1e6),
        _ => format!("{:.1} GB", b / 1e9),
    }
}

/// Full text for a terminal: only line breaks and tabs keep their effect.
pub fn screen(text: &str) -> String {
    text.replace("\r\n", "\n")
        .split_inclusive(['\n', '\t'])
        .map(|part| match part.strip_suffix(['\n', '\t']) {
            Some(line) => printable(line) + &part[line.len()..],
            None => printable(part),
        })
        .collect()
}

/// Replaces control characters and drops marks that reorder text on screen.
fn printable(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn cut(line: &str, width: usize) -> String {
    if line.width() <= width {
        return line.to_owned();
    }
    let mut out = String::new();
    let mut used = 1; // the ellipsis
    for g in line.graphemes(true) {
        used += g.width();
        if used > width {
            break;
        }
        out.push_str(g);
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use copyferry_core::history::Stats;

    fn entry(preview: &str) -> Entry {
        Entry {
            id: 7,
            kind: Kind::Text,
            preview: preview.into(),
            bytes: 1,
            width: None,
            height: None,
            copied_at: 0,
            source: "mac".into(),
            uses: 1,
            pinned: false,
        }
    }

    #[test]
    fn lines_fit_the_terminal() {
        let l = [entry(&"你好 world ".repeat(20)), entry("short")];
        for width in [40, 41, 80] {
            for line in table(&l, Some(width), &TimeZone::UTC).lines() {
                assert!(line.width() <= width, "{width}: {line}");
            }
        }
        let cut = table(&l, Some(40), &TimeZone::UTC);
        assert!(cut.lines().next().unwrap().ends_with('…'));
        assert!(cut.lines().nth(1).unwrap().ends_with("short"));
        assert!(!table(&l, None, &TimeZone::UTC).contains('…'));
    }

    #[test]
    fn columns_line_up() {
        let mut a = entry("text");
        a.source = "办公室".into();
        a.id = 12345;
        a.pinned = true;
        let out = table(&[a, entry("text")], None, &TimeZone::UTC);
        let columns: Vec<_> = out
            .lines()
            .map(|l| l[..l.find("text").unwrap()].width())
            .collect();
        assert_eq!(columns[0], columns[1], "{out}");
        assert!(out.contains("01-01 00:00"));
        assert!(out.lines().next().unwrap().contains('★'));
    }

    #[test]
    fn images_are_described() {
        let mut e = entry("");
        e.kind = Kind::Image;
        (e.width, e.height, e.bytes) = (Some(600), Some(300), 1_234_567);
        let out = table(&[e], None, &TimeZone::UTC);
        assert!(out.contains("图片 600×300 · 1.2 MB"), "{out}");
    }

    #[test]
    fn sizes_are_readable() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(12_300), "12 KB");
        assert_eq!(size(1_260_000), "1.3 MB");
        assert_eq!(size(2_000_000_000), "2.0 GB");
    }

    #[test]
    fn names_from_elsewhere_cannot_control_the_terminal() {
        let mut e = entry("a\u{1b}[2J\u{202e}b");
        e.source = "x\u{7}\ny".into();
        let out = table(&[e], None, &TimeZone::UTC);
        assert_eq!(out.lines().count(), 1);
        assert!(!out.contains(['\u{1b}', '\u{7}', '\u{202e}']));
    }

    #[test]
    fn status_explains_problems() {
        let mut s = Status {
            version: "1".into(),
            device: "mac".into(),
            clipboard: None,
            paused_until: None,
            stats: Stats::default(),
            notice: None,
            host: Default::default(),
        };
        let out = status(&s, &TimeZone::UTC);
        assert!(out.contains("剪贴板：正常") && !out.contains("提示"));
        s.clipboard = Some("未登录桌面".into());
        s.paused_until = Some(0);
        s.notice = Some("内容过大，未记录".into());
        let out = status(&s, &TimeZone::UTC);
        for part in ["未登录桌面", "已暂停到 01-01 00:00", "内容过大，未记录"] {
            assert!(out.contains(part), "{out}");
        }
        s.paused_until = Some(i64::MAX);
        assert!(status(&s, &TimeZone::UTC).contains("copyferry resume"));
    }

    #[test]
    fn a_cut_keeps_emoji_whole() {
        let family = "👨\u{200d}👩\u{200d}👧";
        let out = cut(&family.repeat(10), 8);
        assert_eq!(out, family.repeat(3) + "…");
    }
}
