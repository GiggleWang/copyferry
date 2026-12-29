//! Wording shared by the menu and the windows.

use copyferry_core::content::Kind;
use copyferry_core::history::Entry;
use jiff::{Timestamp, ToSpan, civil::DateTime, tz::TimeZone};
use unicode_segmentation::UnicodeSegmentation;

/// One line of at most `limit` characters that describes an entry.
pub fn title(e: &Entry, limit: usize) -> String {
    if e.kind == Kind::Image {
        return format!("图片 {}", dimensions(e));
    }
    if e.preview.is_empty() {
        return "（空白文字）".into();
    }
    let mut ends = e.preview.grapheme_indices(true).skip(limit.max(1) - 1);
    match (ends.next(), ends.next()) {
        (Some((end, _)), Some(_)) => e.preview[..end].to_owned() + "…",
        _ => e.preview.clone(),
    }
}

pub fn size(bytes: u64) -> String {
    let b = bytes as f64;
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{:.0} KB", b / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", b / 1e6),
        _ => format!("{:.1} GB", b / 1e9),
    }
}

pub fn dimensions(e: &Entry) -> String {
    format!("{}×{}", e.width.unwrap_or(0), e.height.unwrap_or(0))
}

/// The time of day, as in "15:30".
pub fn clock(at: i64, tz: &TimeZone) -> String {
    match local(at, tz) {
        Some(t) => t.strftime("%H:%M").to_string(),
        None => "--".into(),
    }
}

/// A time in the past, seen from `now`. Both in Unix milliseconds.
pub fn time(at: i64, now: i64, tz: &TimeZone) -> String {
    let (Some(then), Some(today)) = (local(at, tz), local(now, tz)) else {
        return "--".into();
    };
    match now - at {
        0..60_000 => return "刚刚".into(),
        age @ 60_000..3_600_000 => return format!("{} 分钟前", age / 60_000),
        _ => {}
    }
    let format = if then.date() == today.date() {
        "今天 %H:%M"
    } else if today.date().checked_sub(1.day()).ok() == Some(then.date()) {
        "昨天 %H:%M"
    } else if then.year() == today.year() {
        "%m-%d %H:%M"
    } else {
        "%Y-%m-%d"
    };
    then.strftime(format).to_string()
}

fn local(at: i64, tz: &TimeZone) -> Option<DateTime> {
    let t = Timestamp::from_millisecond(at).ok()?;
    Some(tz.to_datetime(t))
}

/// Breaks lines longer than `limit` characters. Laying out a line of a
/// megabyte, such as minified JSON, would block a window for seconds.
pub fn broken(text: &str, limit: usize) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / limit);
    let mut length = 0;
    for c in text.chars() {
        if c == '\n' {
            length = 0;
        } else if length == limit {
            out.push('\n');
            length = 1;
        } else {
            length += 1;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn entry(id: i64, preview: &str) -> Entry {
        Entry {
            id,
            kind: Kind::Text,
            preview: preview.into(),
            bytes: 1,
            width: None,
            height: None,
            copied_at: id,
            source: "linux".into(),
            uses: 1,
            pinned: false,
        }
    }

    #[test]
    fn long_lines_are_broken_for_display_only_where_needed() {
        assert_eq!(broken("短\n\n行\n", 4), "短\n\n行\n");
        assert_eq!(broken("一二三四", 4), "一二三四");
        assert_eq!(broken("一二三四五\nab", 4), "一二三四\n五\nab");
        assert_eq!(broken(&"x".repeat(9), 4), "xxxx\nxxxx\nx");
        assert_eq!(broken("", 4), "");
    }

    #[test]
    fn titles_are_short() {
        assert_eq!(title(&entry(1, "short"), 40), "short");
        let family = "👨‍👩‍👧";
        assert_eq!(
            title(&entry(1, &family.repeat(50)), 40),
            family.repeat(39) + "…"
        );
        assert_eq!(title(&entry(1, &"x".repeat(40)), 40), "x".repeat(40));
        assert_eq!(title(&entry(1, ""), 40), "（空白文字）");
        let image = Entry {
            kind: Kind::Image,
            width: Some(600),
            height: Some(300),
            ..entry(1, "")
        };
        assert_eq!(title(&image, 40), "图片 600×300");
        assert_eq!(dimensions(&image), "600×300");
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
    fn times_are_relative_to_today() {
        let tz = TimeZone::get("Asia/Shanghai").unwrap();
        let now = 1_798_515_121_000; // 2026-12-29 11:32
        let ago = |seconds: i64| time(now - seconds * 1000, now, &tz);
        assert_eq!(ago(20), "刚刚");
        assert_eq!(ago(5 * 60), "5 分钟前");
        assert_eq!(ago(3 * 3600), "今天 08:32");
        assert_eq!(ago(20 * 3600), "昨天 15:32");
        assert_eq!(ago(5 * 86400), "12-24 11:32");
        assert_eq!(ago(400 * 86400), "2025-11-24");
        assert_eq!(ago(-600), "今天 11:42");
        assert_eq!(time(i64::MAX, now, &tz), "--");
        assert_eq!(clock(now, &tz), "11:32");
    }
}
