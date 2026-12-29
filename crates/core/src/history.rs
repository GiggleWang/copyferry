//! Clipboard history on disk: a SQLite index plus one file per image.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use image::ImageFormat;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

use crate::content::{self, Content, Image, Kind};
use crate::fsutil::{private_dir, private_file, write_private};
use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: i64,
    pub kind: Kind,
    /// One line of text for display. Empty for images.
    pub preview: String,
    pub bytes: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Unix milliseconds of the latest copy or reuse.
    pub copied_at: i64,
    pub source: String,
    pub uses: u32,
    pub pinned: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    pub entries: u64,
    pub pinned: u64,
    pub text_bytes: u64,
    pub image_bytes: u64,
}

/// How much unpinned history to keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_age_ms: i64,
    pub max_entries: usize,
    pub max_image_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_age_ms: 7 * 24 * 60 * 60 * 1000,
            max_entries: 500,
            max_image_bytes: 500_000_000,
        }
    }
}

pub struct History {
    db: Connection,
    images: PathBuf,
}

const SCHEMA_VERSION: i64 = 1;
const SCHEMA: &str = "
    CREATE TABLE entries (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        digest BLOB NOT NULL UNIQUE,
        kind TEXT NOT NULL,
        text TEXT,
        folded TEXT,
        bytes INTEGER NOT NULL,
        width INTEGER,
        height INTEGER,
        copied_at INTEGER NOT NULL,
        source TEXT NOT NULL,
        uses INTEGER NOT NULL DEFAULT 1,
        pinned INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX entries_order ON entries (pinned, copied_at);
    PRAGMA user_version = 1;";

const PREVIEW_CHARS: usize = 200;

impl History {
    pub fn open(dir: &Path) -> Result<Self> {
        let path = dir.join("history.db");
        private_file(&path, false)?;
        let images = dir.join("images");
        private_dir(&images)?;
        let db = match open_db(&path) {
            Err(Error::Db(e)) if is_damage(&e) => {
                set_aside(dir)?;
                private_file(&path, false)?;
                private_dir(&images)?;
                open_db(&path)?
            }
            other => other?,
        };
        let history = Self { db, images };
        history.remove_orphans()?;
        Ok(history)
    }

    /// Adds new content, or moves equal content back to the front.
    pub fn record(&mut self, c: &Content, source: &str, now: i64) -> Result<i64> {
        let digest = c.digest();
        let (text, bytes, size) = match c {
            Content::Text(t) => (Some(t.as_str()), t.len(), None),
            Content::Image(i) => {
                // Files first: a row must never point at a missing image.
                self.store_image(&digest, i)?;
                (None, i.png.len(), Some((i.width, i.height)))
            }
        };
        // Not an upsert: that would use up a number for every repeated copy.
        let known = self
            .db
            .query_row(
                "UPDATE entries SET copied_at = ?2, source = ?3, uses = uses + 1
                 WHERE digest = ?1 RETURNING id",
                params![digest, now, source],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = known {
            return Ok(id);
        }
        self.db.execute(
            "INSERT INTO entries
                (digest, kind, text, folded, bytes, width, height, copied_at, source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                digest,
                kind_name(c.kind()),
                text,
                text.map(str::to_lowercase),
                bytes as i64,
                size.map(|s| s.0),
                size.map(|s| s.1),
                now,
                source,
            ],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// Counts a reuse and moves the entry to the front.
    pub fn touch(&mut self, id: i64, now: i64) -> Result<bool> {
        let n = self.db.execute(
            "UPDATE entries SET copied_at = ?2, uses = uses + 1 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(n > 0)
    }

    /// Pinned entries first, then the newest.
    pub fn list(&self, limit: usize) -> Result<Vec<Entry>> {
        self.select("?1 IS NULL", None, limit)
    }

    /// Finds text literally, ignoring case.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Entry>> {
        self.select("instr(folded, ?1) > 0", Some(query.to_lowercase()), limit)
    }

    fn select(&self, filter: &str, arg: Option<String>, limit: usize) -> Result<Vec<Entry>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut q = self.db.prepare_cached(&format!(
            "SELECT id, kind, substr(ltrim(text, char(9, 10, 11, 12, 13, 32, 160, 12288)), 1, 2000), bytes, width, height,
                    copied_at, source, uses, pinned
             FROM entries WHERE {filter}
             ORDER BY pinned DESC, copied_at DESC, id DESC LIMIT ?2"
        ))?;
        let rows = q.query_map(params![arg, limit], |r| {
            Ok(Entry {
                id: r.get(0)?,
                kind: match r.get_ref(1)?.as_str()? {
                    "image" => Kind::Image,
                    _ => Kind::Text,
                },
                preview: r
                    .get_ref(2)?
                    .as_str_or_null()?
                    .map(preview)
                    .unwrap_or_default(),
                bytes: r.get::<_, i64>(3)? as u64,
                width: r.get(4)?,
                height: r.get(5)?,
                copied_at: r.get(6)?,
                source: r.get(7)?,
                uses: r.get(8)?,
                pinned: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn content(&self, id: i64) -> Result<Option<Content>> {
        type Row = (Option<String>, [u8; 32], Option<u32>, Option<u32>);
        let row: Option<Row> = self
            .db
            .query_row(
                "SELECT text, digest, width, height FROM entries WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        Ok(match row {
            None => None,
            Some((Some(text), ..)) => Some(Content::Text(text)),
            Some((None, digest, width, height)) => Some(Content::Image(Image {
                thumb: Vec::new(),
                png: std::fs::read(self.image_paths(&digest).0)?,
                width: width.unwrap_or_default(),
                height: height.unwrap_or_default(),
            })),
        })
    }

    /// A small PNG. `None` for text and for missing entries.
    pub fn thumbnail(&self, id: i64) -> Result<Option<Vec<u8>>> {
        let digest = self
            .db
            .query_row(
                "SELECT digest FROM entries WHERE id = ?1 AND kind = 'image'",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        match digest {
            Some(digest) => Ok(Some(std::fs::read(self.image_paths(&digest).1)?)),
            None => Ok(None),
        }
    }

    pub fn set_pinned(&mut self, id: i64, on: bool) -> Result<bool> {
        let n = self.db.execute(
            "UPDATE entries SET pinned = ?2 WHERE id = ?1",
            params![id, on],
        )?;
        Ok(n > 0)
    }

    pub fn delete(&mut self, id: i64) -> Result<bool> {
        Ok(self.remove("id = ?1", [id])? > 0)
    }

    /// Removes everything that is not pinned, or really everything: also what
    /// was kept from a damaged history.
    pub fn clear(&mut self, include_pinned: bool) -> Result<usize> {
        let removed = self.remove("?1 OR pinned = 0", [include_pinned])?;
        if include_pinned {
            for path in self.damaged_files()? {
                if path.symlink_metadata()?.is_dir() {
                    std::fs::remove_dir_all(path)?;
                } else {
                    std::fs::remove_file(path)?;
                }
            }
        }
        Ok(removed)
    }

    /// Deletes rows first and files second, so a crash leaves only orphans.
    fn remove(&mut self, filter: &str, args: impl rusqlite::Params) -> Result<usize> {
        let removed: Vec<(bool, [u8; 32])> = self
            .db
            .prepare(&format!(
                "DELETE FROM entries WHERE {filter} RETURNING kind = 'image', digest"
            ))?
            .query_map(args, |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut outcome = Ok(removed.len());
        for (_, digest) in removed.iter().filter(|r| r.0) {
            let (png, thumb) = self.image_paths(digest);
            for path in [png, thumb] {
                match std::fs::remove_file(path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => outcome = Err(e.into()),
                    _ => {}
                }
            }
        }
        outcome
    }

    /// Removes unpinned entries beyond the limits, oldest first.
    pub fn prune(&mut self, l: &Limits, now: i64) -> Result<usize> {
        let sql_int = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
        let expired = self.remove(
            "pinned = 0 AND copied_at < ?1",
            [now.saturating_sub(l.max_age_ms)],
        )?;
        let surplus = self.remove(
            "id IN (SELECT id FROM entries WHERE pinned = 0
                    ORDER BY copied_at DESC, id DESC LIMIT -1 OFFSET ?1)",
            [sql_int(l.max_entries as u64)],
        )?;
        let images = self.remove(
            "id IN (SELECT id FROM (
                SELECT id, sum(bytes) OVER (ORDER BY copied_at DESC, id DESC) AS total
                FROM entries WHERE pinned = 0 AND kind = 'image') WHERE total > ?1)",
            [sql_int(l.max_image_bytes)],
        )?;
        Ok(expired + surplus + images)
    }

    /// The latest damaged database that was replaced and is still kept.
    pub fn recovered(&self) -> Option<PathBuf> {
        let kept = self.damaged_files().ok()?;
        kept.into_iter()
            .filter(|p| p.extension().is_some_and(|e| e == "db"))
            .max()
    }

    fn damaged_files(&self) -> Result<Vec<PathBuf>> {
        let mut found = Vec::new();
        for file in std::fs::read_dir(self.images.parent().unwrap_or(&self.images))? {
            let file = file?;
            let name = file.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("history.damaged-") || name.starts_with("images.damaged-") {
                found.push(file.path());
            }
        }
        Ok(found)
    }

    pub fn stats(&self) -> Result<Stats> {
        Ok(self.db.query_row(
            "SELECT count(*), coalesce(sum(pinned), 0),
                    coalesce(sum(bytes) FILTER (WHERE kind = 'text'), 0),
                    coalesce(sum(bytes) FILTER (WHERE kind = 'image'), 0)
             FROM entries",
            [],
            |r| {
                Ok(Stats {
                    entries: r.get::<_, i64>(0)? as u64,
                    pinned: r.get::<_, i64>(1)? as u64,
                    text_bytes: r.get::<_, i64>(2)? as u64,
                    image_bytes: r.get::<_, i64>(3)? as u64,
                })
            },
        )?)
    }

    /// The image and its thumbnail.
    fn image_paths(&self, digest: &[u8; 32]) -> (PathBuf, PathBuf) {
        let name = hex(digest);
        (
            self.images.join(format!("{name}.png")),
            self.images.join(format!("{name}.thumb.png")),
        )
    }

    fn store_image(&self, digest: &[u8; 32], i: &Image) -> Result<()> {
        let (full, thumb) = self.image_paths(digest);
        if full.exists() && thumb.exists() {
            return Ok(());
        }
        if i.thumb.is_empty() {
            let thumb_png = image::load_from_memory_with_format(&i.png, ImageFormat::Png)
                .ok()
                .and_then(content::thumbnail)
                .ok_or(std::io::Error::from(std::io::ErrorKind::InvalidData))?;
            write_private(&thumb, &thumb_png)?;
        } else {
            write_private(&thumb, &i.thumb)?;
        }
        write_private(&full, &i.png)
    }

    /// Removes image files that lost their row, for example in a crash.
    fn remove_orphans(&self) -> Result<()> {
        let known: HashSet<String> = self
            .db
            .prepare("SELECT digest FROM entries WHERE kind = 'image'")?
            .query_map([], |r| Ok(hex(&r.get::<_, [u8; 32]>(0)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for file in std::fs::read_dir(&self.images)? {
            let file = file?;
            let name = file.file_name();
            let Some((stem, _)) = name.to_str().and_then(|n| n.split_once('.')) else {
                continue;
            };
            let ours = stem.len() == 64 && stem.bytes().all(|b| b.is_ascii_hexdigit());
            let temporary = name.to_string_lossy().ends_with(".tmp");
            if ours && (temporary || !known.contains(stem)) {
                std::fs::remove_file(file.path())?;
            }
        }
        Ok(())
    }
}

fn open_db(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(1))?;
    // Overwrite deleted rows, so cleared text does not linger in the file.
    db.pragma_update(None, "secure_delete", true)?;
    match db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
        0 => {
            let tables: i64 =
                db.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
            if tables > 0 {
                return Err(damage("the version is missing"));
            }
            db.execute_batch(&format!("BEGIN; {SCHEMA} COMMIT;"))?;
        }
        SCHEMA_VERSION => {
            // Damage in later pages would otherwise fail every write from now on.
            let state: String = db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
            if state != "ok" {
                return Err(damage(&state));
            }
        }
        _ => {
            return Err(Error::Config(
                "历史记录由更新版本的 copyferry 创建，请先升级".into(),
            ));
        }
    }
    Ok(db)
}

fn damage(why: &str) -> Error {
    let code = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT);
    rusqlite::Error::SqliteFailure(code, Some(why.to_owned())).into()
}

fn is_damage(e: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    matches!(e.sqlite_error_code(), Some(DatabaseCorrupt | NotADatabase))
}

/// Renames a damaged database and its images.
fn set_aside(dir: &Path) -> Result<()> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    for suffix in ["-journal", "-wal", "-shm"] {
        let from = dir.join(format!("history.db{suffix}"));
        if from.exists() {
            std::fs::rename(from, dir.join(format!("history.damaged-{ms}.db{suffix}")))?;
        }
    }
    std::fs::rename(dir.join("images"), dir.join(format!("images.damaged-{ms}")))?;
    std::fs::rename(
        dir.join("history.db"),
        dir.join(format!("history.damaged-{ms}.db")),
    )?;
    Ok(())
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "text",
        Kind::Image => "image",
    }
}

fn hex(digest: &[u8; 32]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// One printable line: runs of whitespace and control characters become a space.
fn preview(text: &str) -> String {
    let words = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty());
    let mut out = String::new();
    for word in words {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    let mut chars = 0;
    out.graphemes(true)
        .take_while(|g| {
            chars += g.chars().count();
            chars <= PREVIEW_CHARS
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::tests::encode;
    use std::os::unix::fs::PermissionsExt;

    fn open() -> (tempfile::TempDir, History) {
        let d = tempfile::tempdir().unwrap();
        let h = History::open(d.path()).unwrap();
        (d, h)
    }

    fn t(s: &str) -> Content {
        content::text(s.into()).unwrap()
    }

    fn image_content(w: u32, h: u32) -> Content {
        content::image(&encode(w, h, image::ImageFormat::Png)).unwrap()
    }

    fn ids(l: &[Entry]) -> Vec<i64> {
        l.iter().map(|e| e.id).collect()
    }

    fn files(dir: impl AsRef<Path>) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect()
    }

    fn walk(dir: &Path) -> Vec<(PathBuf, u32)> {
        let mut out = Vec::new();
        for p in files(dir) {
            let m = std::fs::metadata(&p).unwrap();
            if m.is_dir() {
                out.extend(walk(&p));
            }
            out.push((p, m.permissions().mode()));
        }
        out
    }

    #[test]
    fn same_content_moves_to_front() {
        let (_d, mut h) = open();
        let a = h.record(&t("a"), "mac", 1).unwrap();
        let b = h.record(&t("b"), "mac", 2).unwrap();
        assert_eq!(h.record(&t("a"), "linux", 3).unwrap(), a);
        let l = h.list(10).unwrap();
        assert_eq!(ids(&l), [a, b]);
        assert_eq!(
            (l[0].uses, l[0].copied_at, l[0].source.as_str()),
            (2, 3, "linux")
        );
    }

    #[test]
    fn touch_counts_a_reuse() {
        let (_d, mut h) = open();
        let a = h.record(&t("a"), "mac", 1).unwrap();
        let b = h.record(&t("b"), "mac", 2).unwrap();
        assert!(h.touch(a, 3).unwrap());
        assert!(!h.touch(99, 3).unwrap());
        let l = h.list(10).unwrap();
        assert_eq!((ids(&l), l[0].uses), (vec![a, b], 2));
    }

    #[test]
    fn ids_are_never_reused() {
        let (_d, mut h) = open();
        let a = h.record(&t("a"), "mac", 1).unwrap();
        assert!(h.delete(a).unwrap());
        assert!(!h.delete(a).unwrap());
        assert!(h.record(&t("b"), "mac", 2).unwrap() > a);
    }

    #[test]
    fn pinned_come_first_and_survive_clear() {
        let (_d, mut h) = open();
        let a = h.record(&t("a"), "mac", 1).unwrap();
        let b = h.record(&t("b"), "mac", 2).unwrap();
        assert!(h.set_pinned(a, true).unwrap());
        assert!(!h.set_pinned(99, true).unwrap());
        assert_eq!(ids(&h.list(10).unwrap()), [a, b]);
        assert_eq!(h.clear(false).unwrap(), 1);
        assert_eq!(h.clear(true).unwrap(), 1);
    }

    #[test]
    fn search_is_literal_and_ignores_case() {
        let (_d, mut h) = open();
        let a = h.record(&t("100% Éclair 你好"), "mac", 1).unwrap();
        h.record(&t("1000"), "mac", 2).unwrap();
        for q in ["100%", "éCLAIR", "你好"] {
            assert_eq!(ids(&h.search(q, 10).unwrap()), [a], "{q}");
        }
    }

    #[test]
    fn preview_is_one_line_of_200_chars() {
        let (_d, mut h) = open();
        h.record(&t(&"你👨‍👩‍👧\n".repeat(500)), "mac", 1).unwrap();
        let p = &h.list(1).unwrap()[0].preview;
        assert!(p.chars().count() <= 200 && !p.contains('\n'));
        assert!(p.starts_with("你👨‍👩‍👧 你"));
    }

    #[test]
    fn preview_cannot_control_a_terminal() {
        let (_d, mut h) = open();
        h.record(&t("a\x1b[2Jb\u{9b}c"), "mac", 1).unwrap();
        let p = &h.list(1).unwrap()[0].preview;
        assert!(!p.is_empty() && !p.chars().any(char::is_control));
    }

    #[test]
    fn image_round_trips_and_files_are_removed() {
        let (d, mut h) = open();
        let c = image_content(600, 300);
        let id = h.record(&c, "mac", 1).unwrap();
        assert_eq!(h.content(id).unwrap(), Some(c));
        let f = files(d.path().join("images"));
        assert_eq!(f.len(), 2);
        let sizes: Vec<_> = f
            .iter()
            .map(|p| image::image_dimensions(p).unwrap())
            .collect();
        assert!(sizes.contains(&(256, 128)), "{sizes:?}");
        h.delete(id).unwrap();
        assert_eq!(files(d.path().join("images")).len(), 0);
    }

    #[test]
    fn reopening_keeps_entries_and_removes_orphans() {
        let (d, mut h) = open();
        let id = h.record(&image_content(2, 2), "mac", 1).unwrap();
        drop(h);
        let images = d.path().join("images");
        std::fs::write(images.join(format!("{}.png", "ab".repeat(32))), b"x").unwrap();
        std::fs::write(images.join("notes.txt"), b"not ours").unwrap();
        let h = History::open(d.path()).unwrap();
        assert!(h.content(id).unwrap().is_some());
        assert_eq!(files(&images).len(), 3);
        assert!(images.join("notes.txt").exists());
    }

    #[test]
    fn stats_count_by_kind() {
        let (_d, mut h) = open();
        let a = h.record(&t("abc"), "mac", 1).unwrap();
        h.set_pinned(a, true).unwrap();
        let c = image_content(2, 2);
        h.record(&c, "mac", 2).unwrap();
        let Content::Image(i) = &c else { panic!() };
        let s = h.stats().unwrap();
        assert_eq!((s.entries, s.pinned, s.text_bytes), (2, 1, 3));
        assert_eq!(s.image_bytes, i.png.len() as u64);
    }

    #[test]
    fn everything_on_disk_is_private() {
        let (d, mut h) = open();
        h.record(&image_content(1, 1), "mac", 1).unwrap();
        for (path, mode) in walk(d.path()) {
            assert_eq!(mode & 0o077, 0, "{path:?}");
        }
    }

    #[test]
    fn prune_applies_each_limit_oldest_first() {
        let (_d, mut h) = open();
        let old = h.record(&t("old"), "mac", 0).unwrap();
        let kept: Vec<_> = (0..3)
            .map(|i| h.record(&t(&i.to_string()), "mac", 100 + i).unwrap())
            .collect();
        let l = Limits {
            max_age_ms: 50,
            max_entries: 2,
            ..Limits::default()
        };
        assert_eq!(h.prune(&l, 102).unwrap(), 2);
        assert!(h.content(old).unwrap().is_none());
        assert_eq!(ids(&h.list(9).unwrap()), [kept[2], kept[1]]);
    }

    #[test]
    fn image_limit_only_removes_images() {
        let (_d, mut h) = open();
        let text = h.record(&t("a"), "mac", 1).unwrap();
        h.record(&image_content(2, 2), "mac", 2).unwrap();
        let newer = image_content(3, 3);
        let image = h.record(&newer, "mac", 3).unwrap();
        let Content::Image(i) = &newer else { panic!() };
        let l = Limits {
            max_image_bytes: i.png.len() as u64,
            ..Limits::default()
        };
        assert_eq!(h.prune(&l, 3).unwrap(), 1);
        assert_eq!(ids(&h.list(9).unwrap()), [image, text]);
    }

    #[test]
    fn pinned_entries_are_exempt() {
        let (_d, mut h) = open();
        let pinned = h.record(&t("pinned"), "mac", 0).unwrap();
        h.set_pinned(pinned, true).unwrap();
        let fresh = h.record(&t("fresh"), "mac", 100).unwrap();
        let l = Limits {
            max_age_ms: 50,
            max_entries: 1,
            ..Limits::default()
        };
        assert_eq!(h.prune(&l, 100).unwrap(), 0);
        assert_eq!(ids(&h.list(9).unwrap()), [pinned, fresh]);
    }

    #[test]
    fn clock_moving_back_keeps_new_entries() {
        let (_d, mut h) = open();
        h.record(&t("a"), "mac", 1_000_000).unwrap();
        assert_eq!(h.prune(&Limits::default(), 5).unwrap(), 0);
    }

    #[test]
    fn damaged_database_is_kept_and_replaced() {
        let junk = b"this is not a database, but keep it";
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("history.db"), junk).unwrap();
        let mut h = History::open(d.path()).unwrap();
        assert_eq!(std::fs::read(h.recovered().unwrap()).unwrap(), junk);
        h.record(&t("works"), "mac", 1).unwrap();
        drop(h);
        let mut h = History::open(d.path()).unwrap();
        assert_eq!(h.list(9).unwrap().len(), 1);
        // Still there, so still mentioned, until everything is cleared.
        assert!(h.recovered().is_some());
        h.clear(false).unwrap();
        assert!(h.recovered().is_some());
        h.clear(true).unwrap();
        assert!(h.recovered().is_none());
        let left = files(d.path());
        assert!(
            !left.iter().any(|p| p.to_string_lossy().contains("damaged")),
            "{left:?}"
        );
    }

    #[test]
    fn damage_past_the_header_is_found_and_images_are_kept() {
        let (d, mut h) = open();
        h.record(&image_content(2, 2), "mac", 1).unwrap();
        for i in 0..200 {
            h.record(&t(&format!("{i} {}", "x".repeat(200))), "mac", i)
                .unwrap();
        }
        drop(h);
        let db = d.path().join("history.db");
        let mut bytes = std::fs::read(&db).unwrap();
        let end = bytes.len();
        bytes[end / 2..].fill(0xa5);
        std::fs::write(&db, &bytes).unwrap();
        let h = History::open(d.path()).unwrap();
        assert_eq!(std::fs::read(h.recovered().unwrap()).unwrap(), bytes);
        let pngs = walk(d.path())
            .into_iter()
            .filter(|(p, _)| p.extension().is_some_and(|e| e == "png"));
        assert_eq!(pngs.count(), 2);
    }

    #[test]
    fn a_newer_database_is_refused_and_left_alone() {
        let (d, h) = open();
        h.db.pragma_update(None, "user_version", 2).unwrap();
        drop(h);
        assert!(matches!(History::open(d.path()), Err(Error::Config(_))));
        assert_eq!(files(d.path()).len(), 2);
    }

    #[test]
    fn a_busy_database_is_not_replaced() {
        let (d, h) = open();
        h.db.execute_batch("BEGIN EXCLUSIVE").unwrap();
        assert!(matches!(History::open(d.path()), Err(Error::Db(_))));
        h.db.execute_batch("COMMIT").unwrap();
        assert!(d.path().join("history.db").exists());
        assert!(
            files(d.path())
                .iter()
                .all(|p| !p.to_string_lossy().contains("damaged"))
        );
    }

    #[test]
    fn a_database_that_lost_its_version_is_replaced() {
        let (d, mut h) = open();
        h.record(&t("a"), "mac", 1).unwrap();
        h.db.pragma_update(None, "user_version", 0).unwrap();
        drop(h);
        let h = History::open(d.path()).unwrap();
        assert!(h.recovered().is_some());
    }

    #[test]
    fn repeated_copies_do_not_use_up_numbers() {
        let (_d, mut h) = open();
        let a = h.record(&t("a"), "mac", 1).unwrap();
        for now in 2..9 {
            assert_eq!(h.record(&t("a"), "mac", now).unwrap(), a);
        }
        assert_eq!(h.record(&t("b"), "mac", 9).unwrap(), a + 1);
    }

    #[test]
    fn preview_skips_leading_blanks_and_keeps_emoji_whole() {
        let (_d, mut h) = open();
        h.record(&t(&("\u{3000} \t\r\n".repeat(1000) + "hi")), "mac", 1)
            .unwrap();
        assert_eq!(h.list(1).unwrap()[0].preview, "hi");
        // Five characters each, so a cut at 200 falls inside one of them.
        let family = "👨\u{200d}👩\u{200d}👧";
        h.record(&t(&("ab".to_owned() + &family.repeat(100))), "mac", 2)
            .unwrap();
        let p = h.list(1).unwrap()[0].preview.clone();
        assert_eq!(p, "ab".to_owned() + &family.repeat(39));
    }

    #[test]
    fn the_given_thumbnail_is_stored() {
        let (d, mut h) = open();
        let Content::Image(mut i) = image_content(3, 3) else {
            panic!()
        };
        i.thumb = b"already made".to_vec();
        h.record(&Content::Image(i), "mac", 1).unwrap();
        let stored = files(d.path().join("images"))
            .into_iter()
            .find(|p| p.to_string_lossy().ends_with(".thumb.png"))
            .unwrap();
        assert_eq!(std::fs::read(stored).unwrap(), b"already made");
    }
}
