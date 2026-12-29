//! Clipboard history shared by the copyferry service and its clients.

pub mod clipboard;
pub mod config;
pub mod content;
pub mod engine;
pub mod fsutil;
pub mod history;
pub mod ipc;
pub mod link;
pub mod protocol;
pub mod service;

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("读写失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("历史记录数据库出错：{0}")]
    Db(#[from] rusqlite::Error),
    #[error("配置有误：{0}")]
    Config(String),
    #[error("剪贴板不可用：{0}")]
    Clipboard(String),
    #[error("copyferry 没有运行，请先执行 copyferry daemon")]
    NotRunning,
    #[error("copyferry 已在运行")]
    AlreadyRunning,
    #[error("{0}")]
    Remote(String),
}

pub type Result<T> = std::result::Result<T, Error>;

fn data_dir_from(custom: Option<OsString>) -> Result<PathBuf> {
    let dir = match custom.filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => {
            let home = std::env::home_dir()
                .filter(|h| h.is_absolute())
                .ok_or_else(|| Error::Config("找不到用户主目录".into()))?;
            home.join(if cfg!(target_os = "macos") {
                "Library/Application Support/copyferry"
            } else {
                ".local/share/copyferry"
            })
        }
    };
    fsutil::private_dir(&dir)?;
    // Never chmod a directory we did not create: it may be shared on purpose.
    if std::fs::metadata(&dir)?.permissions().mode() & 0o077 != 0 {
        return Err(Error::Config(format!(
            "{} 可被其他用户访问，请先执行 chmod 700",
            dir.display()
        )));
    }
    Ok(dir)
}

/// The private directory that holds history, settings and the local socket.
pub fn data_dir() -> Result<PathBuf> {
    data_dir_from(std::env::var_os("COPYFERRY_DIR"))
}

/// Unix milliseconds, the time unit used throughout.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_is_private() {
        let t = tempfile::tempdir().unwrap();
        let want = t.path().join("a/b");
        let got = data_dir_from(Some(want.clone().into())).unwrap();
        assert_eq!(got, want);
        let mode = std::fs::metadata(&got).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn shared_directory_is_refused_and_untouched() {
        let t = tempfile::tempdir().unwrap();
        let shared = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(t.path(), shared).unwrap();
        assert!(data_dir_from(Some(t.path().into())).is_err());
        let mode = std::fs::metadata(t.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }
}
