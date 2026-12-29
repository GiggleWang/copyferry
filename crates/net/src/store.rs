//! Files on the disk: reading one to send, and writing one that arrives.
//! Everything here blocks and runs on threads of its own.

use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bytes::Bytes;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use crate::board::Outgoing;
use crate::names;

pub const MAX_FILE: u64 = 64 << 30;
pub const MAX_FILES: usize = 200;
/// Small enough not to need memory from the system each time.
pub const CHUNK: usize = 128 << 10;
/// Of the SHA-256 that follows the content.
pub const DIGEST: usize = 32;
/// The system needs some space too.
const SPARE: u64 = 100_000_000;
const MAX_NUMBER: u32 = 10_000;

pub const TOO_LARGE: &str = "超过 64 GB，不能发送";

/// Looks at files that somebody wants to send. All or none.
pub fn check(paths: Vec<String>) -> Result<Vec<Outgoing>, String> {
    if paths.is_empty() {
        return Err("没有选择文件".into());
    }
    if paths.len() > MAX_FILES {
        return Err(format!("一次最多发送 {MAX_FILES} 个文件，可以先压缩"));
    }
    paths.into_iter().map(|p| check_one(p.into())).collect()
}

fn check_one(from: PathBuf) -> Result<Outgoing, String> {
    let name = from.file_name().and_then(OsStr::to_str).unwrap_or("/");
    let name = name.to_owned();
    if !from.is_absolute() {
        return Err(format!("{name}：需要完整路径"));
    }
    let about = |e: std::io::Error| match e.kind() {
        ErrorKind::NotFound => format!("找不到 {name}"),
        ErrorKind::PermissionDenied => format!("没有权限读取 {name}"),
        _ => format!("无法读取 {name}：{e}"),
    };
    // Before opening it, which could wait forever for a pipe.
    let found = fs::metadata(&from).map_err(about)?;
    if found.is_dir() {
        return Err(format!("{name}：暂不支持文件夹，请先压缩"));
    }
    if !found.is_file() {
        return Err(format!("{name}：不是普通文件"));
    }
    if found.len() > MAX_FILE {
        return Err(format!("{name}：{TOO_LARGE}"));
    }
    File::open(&from).map_err(about)?;
    Ok(Outgoing {
        from,
        name,
        size: found.len(),
    })
}

pub enum Piece {
    /// Comes first.
    Size(u64),
    Content(Bytes),
    /// Comes last.
    Digest([u8; DIGEST]),
    /// Instead of the rest.
    Trouble(String),
}

/// Reads a file from beginning to end, for as long as somebody listens.
pub fn read(from: &Path, to: &mpsc::Sender<Piece>) {
    if let Err(why) = try_read(from, to) {
        let _ = to.blocking_send(Piece::Trouble(why));
    }
}

fn try_read(from: &Path, to: &mpsc::Sender<Piece>) -> Result<(), String> {
    const CHANGED: &str = "文件在发送过程中有变化";
    let unreadable = |e: std::io::Error| match e.kind() {
        ErrorKind::NotFound => "文件已不存在".to_owned(),
        ErrorKind::PermissionDenied => "没有权限读取文件".into(),
        _ => format!("无法读取文件：{e}"),
    };
    if !fs::metadata(from).map_err(unreadable)?.is_file() {
        return Err("文件已不存在".into());
    }
    let mut file = File::open(from).map_err(unreadable)?;
    let before = file.metadata().map_err(unreadable)?;
    let size = before.len();
    if size > MAX_FILE {
        return Err(TOO_LARGE.into());
    }
    if to.blocking_send(Piece::Size(size)).is_err() {
        return Ok(());
    }
    let mut left = size;
    let mut hash = Sha256::new();
    while left > 0 {
        let mut chunk = vec![0; CHUNK.min(usize::try_from(left).unwrap_or(CHUNK))];
        let n = match file.read(&mut chunk) {
            Ok(0) => return Err(CHANGED.into()),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(unreadable(e)),
        };
        chunk.truncate(n);
        hash.update(&chunk);
        left -= n as u64;
        if to.blocking_send(Piece::Content(chunk.into())).is_err() {
            return Ok(());
        }
    }
    let after = file.metadata().map_err(unreadable)?;
    if after.len() != size || after.modified().ok() != before.modified().ok() {
        return Err(CHANGED.into());
    }
    let _ = to.blocking_send(Piece::Digest(hash.finalize().into()));
    Ok(())
}

/// Where received files go, and where unfinished ones are noted.
pub struct Store {
    /// `None` for the usual folder of the system, which may change.
    pub downloads: Option<PathBuf>,
    /// One note for each unfinished file, to remove it after a crash. The
    /// folder itself is not searched, which would need a permission on a Mac.
    pub notes: PathBuf,
}

fn unwritable(e: &std::io::Error) -> String {
    match e.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "磁盘空间不足".into(),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
            "没有写入「下载」文件夹的权限".into()
        }
        ErrorKind::FileTooLarge => "「下载」所在的磁盘不支持这么大的文件".into(),
        _ => format!("无法写入「下载」文件夹：{e}"),
    }
}

impl Store {
    /// Removes what was unfinished when the program ended.
    pub fn sweep(&self) {
        for note in fs::read_dir(&self.notes).into_iter().flatten().flatten() {
            let path = fs::read(note.path()).unwrap_or_default();
            let path = Path::new(OsStr::from_bytes(&path));
            let name = path.file_name().and_then(OsStr::to_str).unwrap_or("");
            if name.starts_with(".copyferry-") && name.ends_with(".part") {
                let _ = fs::remove_file(path);
            }
            let _ = fs::remove_file(note.path());
        }
    }

    /// Makes room for a file of this size.
    pub fn begin(self: &Arc<Self>, size: u64) -> Result<Part, String> {
        let dir = self.downloads.clone().unwrap_or_else(names::downloads);
        let failed = |e: std::io::Error| unwritable(&e);
        fs::create_dir_all(&dir).map_err(failed)?;
        // Not every file system knows.
        let space = rustix::fs::statvfs(&dir).ok();
        let free = space.map(|s| s.f_bavail.saturating_mul(s.f_frsize));
        if free.is_some_and(|free| free < size.saturating_add(SPARE)) {
            return Err("磁盘空间不足".into());
        }
        let number = format!("{:016x}", rand::random::<u64>());
        let path = dir.join(format!(".copyferry-{number}.part"));
        let note = self.notes.join(number);
        let mut notes = DirBuilder::new();
        notes.recursive(true).mode(0o700);
        notes.create(&self.notes).map_err(failed)?;
        let mut new = OpenOptions::new();
        new.write(true).create_new(true);
        let mut noted = new.clone().mode(0o600).open(&note).map_err(failed)?;
        let written = noted.write_all(path.as_os_str().as_bytes());
        let file = written.and_then(|()| new.open(&path));
        let file = file.map_err(|e| {
            let _ = fs::remove_file(&note);
            unwritable(&e)
        })?;
        Ok(Part {
            dir,
            path,
            note,
            file,
            hash: Sha256::new(),
        })
    }
}

/// A file that is not complete yet. Gone when dropped.
pub struct Part {
    dir: PathBuf,
    path: PathBuf,
    note: PathBuf,
    file: File,
    hash: Sha256,
}

impl Part {
    /// Writes everything from the channel. The digest at the end makes it a
    /// file with a name that is still free. Returns both name and path.
    pub fn fill(
        mut self,
        name: &str,
        from: &mut mpsc::Receiver<Piece>,
    ) -> Result<(String, String), String> {
        while let Some(piece) = from.blocking_recv() {
            match piece {
                Piece::Content(chunk) => {
                    self.hash.update(&chunk);
                    self.file.write_all(&chunk).map_err(|e| unwritable(&e))?;
                }
                Piece::Digest(expected) => {
                    if self.hash.finalize_reset()[..] != expected {
                        return Err("内容校验不一致，请重新发送".into());
                    }
                    return self.name(name);
                }
                Piece::Size(_) | Piece::Trouble(_) => {}
            }
        }
        Err("内容不完整".into())
    }

    fn name(&self, name: &str) -> Result<(String, String), String> {
        for n in 0..MAX_NUMBER {
            let name = names::numbered(name, n);
            let path = self.dir.join(&name);
            // Takes the name, so that nothing is replaced but our own file.
            let taken = OpenOptions::new().write(true).create_new(true).open(&path);
            match taken {
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(unwritable(&e)),
            }
            return match fs::rename(&self.path, &path) {
                Ok(()) => Ok((name, path.to_string_lossy().into_owned())),
                Err(e) => {
                    let _ = fs::remove_file(&path);
                    Err(unwritable(&e))
                }
            };
        }
        Err("「下载」文件夹中同名的文件太多".into())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_file(&self.note);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_with_that_name_is_no_obstacle() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store {
            downloads: Some(dir.path().join("in")),
            notes: dir.path().join("notes"),
        });
        fs::create_dir_all(dir.path().join("in/a.txt")).unwrap();
        let part = store.begin(1).unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        tx.try_send(Piece::Content(Bytes::from_static(b"x"))).ok();
        tx.try_send(Piece::Digest(Sha256::digest(b"x").into())).ok();
        let (name, path) = part.fill("a.txt", &mut rx).ok().unwrap();
        assert_eq!(name, "a (1).txt");
        assert_eq!(fs::read(path).unwrap(), b"x");
        assert_eq!(fs::read_dir(dir.path().join("notes")).unwrap().count(), 0);
        assert!(store.begin(u64::MAX).is_err_and(|e| e == "磁盘空间不足"));
    }
}
