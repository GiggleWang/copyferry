//! Names for files that arrive, and the folder they go to.

use std::path::{Path, PathBuf};

/// What most file systems allow, in bytes.
const MAX_NAME: usize = 255;

/// A name that is safe to use here, or `None` if there is none in it.
pub fn tidy(name: &str) -> Option<String> {
    if matches!(name, "" | "." | "..") || name.contains(['/', '\0']) {
        return None;
    }
    let name: String = (name.chars())
        .map(|c| if is_strange(c) { '_' } else { c })
        .collect();
    Some(numbered(&name, 0))
}

/// Control characters, and those that change the order of the text around
/// them, such as to make a program look like a picture.
fn is_strange(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// "a (1).txt" for "a.txt". Shortened if needed, but not the ending.
pub fn numbered(name: &str, n: u32) -> String {
    let (stem, ending) = split(name);
    let number = match n {
        0 => String::new(),
        n => format!(" ({n})"),
    };
    let ending = cut(ending, MAX_NAME / 2);
    let stem = cut(stem, MAX_NAME - number.len() - ending.len());
    format!("{stem}{number}{ending}")
}

fn split(name: &str) -> (&str, &str) {
    let at = match name.rfind('.') {
        None | Some(0) => name.len(),
        // Such as ".tar.gz".
        Some(dot) => match name[..dot].strip_suffix(".tar") {
            Some(stem) if !stem.is_empty() => stem.len(),
            _ => dot,
        },
    };
    name.split_at(at)
}

fn cut(s: &str, max: usize) -> &str {
    &s[..s.floor_char_boundary(max)]
}

/// The folder where people look for what they received.
pub fn downloads() -> PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let config = config.filter(|c| c.is_absolute());
    let dirs = config
        .unwrap_or_else(|| home.join(".config"))
        .join("user-dirs.dirs");
    let chosen = if cfg!(target_os = "linux") {
        std::fs::read_to_string(dirs).ok()
    } else {
        None
    };
    chosen
        .and_then(|text| chosen_in(&text, &home))
        .unwrap_or_else(|| home.join("Downloads"))
}

/// Reads what `xdg-user-dirs` keeps, such as `XDG_DOWNLOAD_DIR="$HOME/下载"`.
fn chosen_in(text: &str, home: &Path) -> Option<PathBuf> {
    let value = |line: &str| {
        let value = line.trim().strip_prefix("XDG_DOWNLOAD_DIR=")?;
        Some(value.strip_prefix('"')?.strip_suffix('"')?.to_owned())
    };
    let value = text.lines().rev().find_map(value)?;
    let path = match value.strip_prefix("$HOME/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(value),
    };
    // The home folder itself means that there is none.
    (path.is_absolute() && path != home).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_to_the_folder() {
        for bad in ["", ".", "..", "a/b", "/a", "../a", "a\0"] {
            assert_eq!(tidy(bad), None, "{bad:?}");
        }
        for good in [
            "a.txt",
            ".hidden",
            "...",
            "报告 (最终).docx",
            "a\\b",
            "👨‍👩‍👧.png",
        ] {
            assert_eq!(tidy(good).as_deref(), Some(good));
        }
        assert_eq!(tidy("a\u{202e}gpj.exe\n").unwrap(), "a_gpj.exe_");
    }

    #[test]
    fn numbers_go_before_the_ending() {
        assert_eq!(numbered("a.txt", 0), "a.txt");
        assert_eq!(numbered("a.txt", 2), "a (2).txt");
        assert_eq!(numbered("a.b.tar.gz", 1), "a.b (1).tar.gz");
        assert_eq!(numbered(".tar.gz", 1), ".tar (1).gz");
        assert_eq!(numbered(".bashrc", 1), ".bashrc (1)");
        assert_eq!(numbered("a", 1), "a (1)");
        let long = numbered(&("长".repeat(200) + ".txt"), 12);
        assert!(long.len() <= 255 && long.ends_with("长 (12).txt"), "{long}");
        let odd = numbered(&("a.".to_owned() + &"长".repeat(200)), 3);
        assert!(odd.len() <= 255 && odd.starts_with("a (3).长"), "{odd}");
    }

    #[test]
    fn the_desktop_says_where_downloads_go() {
        let home = Path::new("/home/me");
        let read = |s: &str| chosen_in(s, home);
        let usual = "# comment\nXDG_DESKTOP_DIR=\"$HOME/桌面\"\nXDG_DOWNLOAD_DIR=\"$HOME/下载\"\n";
        assert_eq!(read(usual), Some("/home/me/下载".into()));
        assert_eq!(
            read("XDG_DOWNLOAD_DIR=\"/data/in\""),
            Some("/data/in".into())
        );
        assert_eq!(read("XDG_DOWNLOAD_DIR=\"$HOME/\""), None);
        assert_eq!(read("XDG_DOWNLOAD_DIR=\"relative\""), None);
        assert_eq!(read("nonsense"), None);
    }
}
