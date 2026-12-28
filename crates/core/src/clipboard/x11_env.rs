//! Finds the display to connect to and its access cookie.

use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayEnv {
    pub display: String,
    pub xauthority: Option<PathBuf>,
}

impl DisplayEnv {
    pub fn of_process() -> Option<Self> {
        let get = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
        Some(Self {
            display: get("DISPLAY")?,
            xauthority: get("XAUTHORITY").map(PathBuf::from),
        })
    }

    /// The desktop session's display. A service started at boot does not have
    /// it, and it changes with every login.
    pub fn of_session() -> Option<Self> {
        let out = Command::new("systemctl")
            .args(["--user", "show-environment"])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        parse_environment(&String::from_utf8_lossy(&out.stdout))
    }
}

/// Reads the output of `systemctl --user show-environment`.
pub fn parse_environment(text: &str) -> Option<DisplayEnv> {
    let get = |name: &str| {
        let value = text
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))?;
        // Values with special characters look like $'...'.
        let value = match value.strip_prefix("$'").and_then(|v| v.strip_suffix('\'')) {
            Some(quoted) => quoted.replace("\\'", "'").replace("\\\\", "\\"),
            None => value.to_owned(),
        };
        (!value.is_empty()).then_some(value)
    };
    Some(DisplayEnv {
        display: get("DISPLAY")?,
        xauthority: get("XAUTHORITY").map(PathBuf::from),
    })
}

/// Finds the cookie for a display number in the contents of an Xauthority file.
/// Returns its protocol name and value.
pub fn find_cookie(mut file: &[u8], display: u16) -> Option<(Vec<u8>, Vec<u8>)> {
    let display = display.to_string();
    loop {
        let _family = file.split_off(..2)?;
        let mut field = || {
            let (len, rest) = file.split_first_chunk::<2>()?;
            file = rest;
            file.split_off(..usize::from(u16::from_be_bytes(*len)))
        };
        let (_address, number, name, data) = (field()?, field()?, field()?, field()?);
        // An entry without a number is for every display.
        if name == b"MIT-MAGIC-COOKIE-1" && (number.is_empty() || number == display.as_bytes()) {
            return Some((name.to_vec(), data.to_vec()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_is_parsed() {
        let text = "HOME=/home/u\nDISPLAY=:0\nWAYLAND_DISPLAY=wayland-0\n\
                    XAUTHORITY=/run/user/1000/.mutter-Xwaylandauth.ABC123\n";
        let want = DisplayEnv {
            display: ":0".into(),
            xauthority: Some("/run/user/1000/.mutter-Xwaylandauth.ABC123".into()),
        };
        assert_eq!(parse_environment(text), Some(want));
        assert_eq!(
            parse_environment("DISPLAY=:1\n"),
            Some(DisplayEnv {
                display: ":1".into(),
                xauthority: None
            })
        );
        let quoted = parse_environment("DISPLAY=:0\nXAUTHORITY=$'/tmp/a b\\'c'\n").unwrap();
        assert_eq!(quoted.xauthority, Some("/tmp/a b'c".into()));
        assert_eq!(parse_environment("DISPLAY=\n"), None);
        assert_eq!(parse_environment("MY_DISPLAY=:0\n"), None);
    }

    fn entry(display: &str, name: &str, data: &[u8]) -> Vec<u8> {
        let mut out = vec![1, 0];
        for field in [b"host", display.as_bytes(), name.as_bytes(), data] {
            out.extend((field.len() as u16).to_be_bytes());
            out.extend(field);
        }
        out
    }

    #[test]
    fn cookie_is_chosen_by_display() {
        let cookie = "MIT-MAGIC-COOKIE-1";
        let file = [
            entry("0", "OTHER", b"no"),
            entry("1", cookie, b"one"),
            entry("", cookie, b"any"),
        ]
        .concat();
        let found = |n| find_cookie(&file, n).map(|c| c.1);
        assert_eq!(found(1), Some(b"one".to_vec()));
        assert_eq!(found(0), Some(b"any".to_vec()));
        assert_eq!(find_cookie(&file[..file.len() - 1], 0), None);
        assert_eq!(find_cookie(b"", 0), None);
    }
}
