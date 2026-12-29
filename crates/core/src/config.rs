//! User settings and the pause state, stored as `config.toml`.

use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::fsutil::write_private;
use crate::history::Limits;
use crate::link::{LinkSettings, Peer};
use crate::protocol::Settings;
use crate::{Error, Result};

const FILE: &str = "config.toml";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub retention_days: u32,
    pub max_entries: usize,
    pub max_image_mb: u64,
    /// Bundle identifiers or window classes whose copies are not recorded.
    pub ignored_apps: Vec<String>,
    /// Unix milliseconds. `i64::MAX` means until resumed.
    pub paused_until: Option<i64>,
    // Tables come last in TOML.
    pub sync: LinkSettings,
    /// The other computer.
    pub peer: Option<Peer>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            retention_days: 7,
            max_entries: 500,
            max_image_mb: 500,
            ignored_apps: [
                "com.apple.Passwords",
                "com.1password.1password",
                "com.agilebits.onepassword7",
                "com.bitwarden.desktop",
                "org.keepassxc.keepassxc",
            ]
            .map(String::from)
            .to_vec(),
            paused_until: None,
            sync: LinkSettings::default(),
            peer: None,
        }
    }
}

impl Config {
    /// Reads the settings, or the defaults when there is no file yet.
    pub fn load(dir: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(dir.join(FILE)) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        let config: Self =
            toml::from_str(&text).map_err(|e| Error::Config(format!("{FILE}：{e}")))?;
        config.check()?;
        Ok(config)
    }

    /// Zero would erase the whole history at once.
    fn check(&self) -> Result<()> {
        for (name, zero) in [
            ("retention_days", self.retention_days == 0),
            ("max_entries", self.max_entries == 0),
        ] {
            if zero {
                return Err(Error::Config(format!("{FILE}：{name} 不能为 0")));
            }
        }
        Ok(())
    }

    /// The part that people change in the settings window.
    pub fn settings(&self) -> Settings {
        Settings {
            retention_days: self.retention_days,
            max_entries: self.max_entries,
            max_image_mb: self.max_image_mb,
            ignored_apps: self.ignored_apps.clone(),
        }
    }

    pub fn apply(&mut self, s: Settings) {
        self.retention_days = s.retention_days;
        self.max_entries = s.max_entries;
        self.max_image_mb = s.max_image_mb;
        self.ignored_apps = s.ignored_apps;
    }

    /// Refuses settings that `load` would refuse.
    pub fn save(&self, dir: &Path) -> Result<()> {
        self.check()?;
        let text = toml::to_string(self).map_err(|e| Error::Config(format!("{FILE}：{e}")))?;
        write_private(&dir.join(FILE), text.as_bytes())
    }

    pub fn limits(&self) -> Limits {
        Limits {
            max_age_ms: i64::from(self.retention_days) * 24 * 60 * 60 * 1000,
            max_entries: self.max_entries,
            max_image_bytes: self.max_image_mb.saturating_mul(1_000_000),
        }
    }

    pub fn paused(&self, now: i64) -> bool {
        self.paused_until.is_some_and(|until| now < until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Line;

    #[test]
    fn config_defaults_and_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let mut c = Config::load(d.path()).unwrap();
        assert_eq!(
            (c.retention_days, c.max_entries, c.max_image_mb),
            (7, 500, 500)
        );
        assert_eq!(c.limits(), Limits::default());
        c.max_entries = 9;
        c.paused_until = Some(i64::MAX);
        c.save(d.path()).unwrap();
        assert_eq!(Config::load(d.path()).unwrap(), c);
    }

    #[test]
    fn broken_config_is_reported_and_left_alone() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("config.toml");
        for bad in [
            "max_entries = [",
            "max_entries = -1",
            "max_entries = 0",
            "retention_days = 0",
        ] {
            std::fs::write(&path, bad).unwrap();
            assert!(
                matches!(Config::load(d.path()), Err(Error::Config(_))),
                "{bad}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
        }
    }

    #[test]
    fn missing_settings_use_defaults() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("config.toml"), "retention_days = 30\n").unwrap();
        let c = Config::load(d.path()).unwrap();
        assert_eq!((c.retention_days, c.max_entries), (30, 500));
        assert_eq!(c.ignored_apps.len(), 5);
    }

    #[test]
    fn wrong_link_settings_are_reported() {
        let d = tempfile::tempdir().unwrap();
        let write = |s: &str| std::fs::write(d.path().join("config.toml"), s).unwrap();
        for bad in ["line = 'fast'", "public_server = 'http://a'"] {
            write(&format!("[sync]\n{bad}\n"));
            assert!(
                matches!(Config::load(d.path()), Err(Error::Config(_))),
                "{bad}"
            );
        }
        write("[sync]\nline = '10.88.0.1'\n");
        let c = Config::load(d.path()).unwrap();
        assert_eq!(c.sync.line, Line::Address("10.88.0.1".into()));
        assert!(c.sync.text && c.peer.is_none());
    }

    #[test]
    fn huge_limits_do_not_overflow() {
        let c = Config {
            retention_days: u32::MAX,
            max_image_mb: u64::MAX,
            ..Config::default()
        };
        let l = c.limits();
        assert!(l.max_age_ms > 0 && l.max_image_bytes == u64::MAX);
    }

    #[test]
    fn readme_sample_shows_the_defaults() {
        let readme = include_str!("../../../README.md");
        let sample = readme.split("```toml").nth(1).unwrap();
        let sample = sample.split("```").next().unwrap();
        assert_eq!(toml::from_str::<Config>(sample).unwrap(), Config::default());
    }
}
