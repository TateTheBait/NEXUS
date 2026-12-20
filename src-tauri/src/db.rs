//! SQLite persistence for non-secret app data: settings, bookmarks, and
//! (later) workspace layouts and transfer history. Secrets never go here.

use crate::error::{ErrorKind, NexusError, NexusResult};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const SCHEMA_VERSION: i32 = 1;

pub struct Store {
    conn: Mutex<Connection>,
    /// False when the database file could not be opened and an in-memory
    /// fallback is in use (changes will not survive a restart).
    pub persistent: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Bookmark {
    pub id: i64,
    pub provider_id: String,
    pub path: String,
    pub label: String,
    pub position: i64,
    /// Identifier of the built-in default this came from (e.g. "downloads"), if any.
    pub default_id: Option<String>,
}

fn db_err(e: rusqlite::Error) -> NexusError {
    NexusError::new(ErrorKind::Internal, "NEXUS could not read or save its settings database.").with_detail(e.to_string())
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Paths on the local provider are case-insensitive on Windows.
fn same_location(provider: &str, a: &str, b: &str) -> bool {
    if provider == "local" {
        a.trim_end_matches('\\').eq_ignore_ascii_case(b.trim_end_matches('\\'))
    } else {
        a == b
    }
}

impl Store {
    pub fn open(path: &Path) -> NexusResult<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| NexusError::from_io(&e, &dir.to_string_lossy()))?;
        }
        let conn = Connection::open(path).map_err(db_err)?;
        conn.pragma_update(None, "journal_mode", "WAL").map_err(db_err)?;
        Self::init(conn, true)
    }

    pub fn in_memory() -> Self {
        Self::init(Connection::open_in_memory().expect("in-memory sqlite"), false).expect("in-memory schema")
    }

    fn init(conn: Connection, persistent: bool) -> NexusResult<Self> {
        let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).map_err(db_err)?;
        if version < 1 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE IF NOT EXISTS bookmarks (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    provider_id TEXT NOT NULL,
                    path TEXT NOT NULL,
                    label TEXT NOT NULL,
                    position INTEGER NOT NULL,
                    default_id TEXT,
                    created_at INTEGER NOT NULL
                 );",
            )
            .map_err(db_err)?;
        }
        conn.pragma_update(None, "user_version", SCHEMA_VERSION).map_err(db_err)?;
        Ok(Self { conn: Mutex::new(conn), persistent })
    }

    pub fn get_setting(&self, key: &str) -> NexusResult<Option<String>> {
        let c = self.conn.lock().unwrap();
        c.query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0)).optional().map_err(db_err)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> NexusResult<()> {
        let c = self.conn.lock().unwrap();
        c.execute("INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value])
            .map_err(db_err)?;
        Ok(())
    }

    pub fn list_bookmarks(&self) -> NexusResult<Vec<Bookmark>> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare("SELECT id, provider_id, path, label, position, default_id FROM bookmarks ORDER BY position, id").map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Bookmark { id: r.get(0)?, provider_id: r.get(1)?, path: r.get(2)?, label: r.get(3)?, position: r.get(4)?, default_id: r.get(5)? })
            })
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    pub fn add_bookmark(&self, provider_id: &str, path: &str, label: &str, default_id: Option<&str>) -> NexusResult<Bookmark> {
        let label = label.trim();
        if label.is_empty() {
            return Err(NexusError::new(ErrorKind::InvalidPath, "A bookmark needs a name.").op("add_bookmark"));
        }
        if path.trim().is_empty() {
            return Err(NexusError::new(ErrorKind::InvalidPath, "A bookmark needs a location.").op("add_bookmark"));
        }
        if let Some(existing) = self.list_bookmarks()?.into_iter().find(|b| b.provider_id == provider_id && same_location(provider_id, &b.path, path)) {
            return Err(NexusError::new(ErrorKind::AlreadyExists, format!("This location is already bookmarked as \"{}\".", existing.label)).op("add_bookmark"));
        }
        let c = self.conn.lock().unwrap();
        let next: i64 = c.query_row("SELECT COALESCE(MAX(position), -1) + 1 FROM bookmarks", [], |r| r.get(0)).map_err(db_err)?;
        c.execute(
            "INSERT INTO bookmarks (provider_id, path, label, position, default_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![provider_id, path, label, next, default_id, now_ms()],
        )
        .map_err(db_err)?;
        Ok(Bookmark { id: c.last_insert_rowid(), provider_id: provider_id.into(), path: path.into(), label: label.into(), position: next, default_id: default_id.map(Into::into) })
    }

    pub fn remove_bookmark(&self, id: i64) -> NexusResult<()> {
        let c = self.conn.lock().unwrap();
        let n = c.execute("DELETE FROM bookmarks WHERE id = ?1", params![id]).map_err(db_err)?;
        if n == 0 {
            return Err(NexusError::new(ErrorKind::NotFound, "That bookmark no longer exists.").op("remove_bookmark"));
        }
        Ok(())
    }

    pub fn rename_bookmark(&self, id: i64, label: &str) -> NexusResult<()> {
        let label = label.trim();
        if label.is_empty() {
            return Err(NexusError::new(ErrorKind::InvalidPath, "A bookmark needs a name.").op("rename_bookmark"));
        }
        let c = self.conn.lock().unwrap();
        let n = c.execute("UPDATE bookmarks SET label = ?1 WHERE id = ?2", params![label, id]).map_err(db_err)?;
        if n == 0 {
            return Err(NexusError::new(ErrorKind::NotFound, "That bookmark no longer exists.").op("rename_bookmark"));
        }
        Ok(())
    }

    /// Move a bookmark to `index` in the ordered list.
    pub fn move_bookmark(&self, id: i64, index: usize) -> NexusResult<()> {
        let mut list = self.list_bookmarks()?;
        let from = list.iter().position(|b| b.id == id).ok_or_else(|| NexusError::new(ErrorKind::NotFound, "That bookmark no longer exists."))?;
        let b = list.remove(from);
        list.insert(index.min(list.len()), b);
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction().map_err(db_err)?;
        for (i, b) in list.iter().enumerate() {
            tx.execute("UPDATE bookmarks SET position = ?1 WHERE id = ?2", params![i as i64, b.id]).map_err(db_err)?;
        }
        tx.commit().map_err(db_err)
    }

    /// Add the built-in defaults on first run only, so removed defaults stay removed.
    pub fn seed_default_bookmarks(&self, defaults: &[(String, String, String)]) -> NexusResult<()> {
        if self.get_setting("bookmarks.seeded")?.is_some() {
            return Ok(());
        }
        for (id, label, path) in defaults {
            match self.add_bookmark("local", path, label, Some(id)) {
                Ok(_) => {}
                Err(e) if e.kind == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        self.set_setting("bookmarks.seeded", "1")
    }

    /// Re-add any built-in defaults the user removed. Returns how many were added.
    pub fn restore_default_bookmarks(&self, defaults: &[(String, String, String)]) -> NexusResult<usize> {
        let mut added = 0;
        for (id, label, path) in defaults {
            match self.add_bookmark("local", path, label, Some(id)) {
                Ok(_) => added += 1,
                Err(e) if e.kind == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Ok(added)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Vec<(String, String, String)> {
        vec![("home".into(), "Home".into(), r"C:\Users\me".into()), ("downloads".into(), "Downloads".into(), r"C:\Users\me\Downloads".into())]
    }

    #[test]
    fn seeds_once_and_removed_defaults_stay_removed() {
        let s = Store::in_memory();
        s.seed_default_bookmarks(&defaults()).unwrap();
        let list = s.list_bookmarks().unwrap();
        assert_eq!(list.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), ["Home", "Downloads"]);
        s.remove_bookmark(list[1].id).unwrap();
        s.seed_default_bookmarks(&defaults()).unwrap();
        assert_eq!(s.list_bookmarks().unwrap().len(), 1, "seeding again must not resurrect removed defaults");
        assert_eq!(s.restore_default_bookmarks(&defaults()).unwrap(), 1);
        assert_eq!(s.list_bookmarks().unwrap().len(), 2);
    }

    #[test]
    fn add_rename_move_and_duplicates() {
        let s = Store::in_memory();
        let a = s.add_bookmark("local", r"E:\Projects", "Projects", None).unwrap();
        let b = s.add_bookmark("local", r"D:\", "USB", None).unwrap();
        let err = s.add_bookmark("local", r"e:\projects\", "Again", None).unwrap_err();
        assert_eq!(err.kind, ErrorKind::AlreadyExists, "local paths compare case-insensitively");
        // Same path on another provider is a different location.
        s.add_bookmark("sftp:server", "/home/me", "Server home", None).unwrap();
        assert!(s.add_bookmark("local", r"X:\", "  ", None).is_err());
        s.rename_bookmark(a.id, "Code").unwrap();
        s.move_bookmark(b.id, 0).unwrap();
        let list = s.list_bookmarks().unwrap();
        assert_eq!(list.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), ["USB", "Code", "Server home"]);
        assert_eq!(s.remove_bookmark(9999).unwrap_err().kind, ErrorKind::NotFound);
    }

    #[test]
    fn persists_to_disk() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("nexus.db");
        {
            let s = Store::open(&path).unwrap();
            s.add_bookmark("local", r"C:\x", "X", None).unwrap();
            s.set_setting("theme", "dark").unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.list_bookmarks().unwrap()[0].label, "X");
        assert_eq!(s.get_setting("theme").unwrap().as_deref(), Some("dark"));
        assert!(s.persistent);
    }
}
