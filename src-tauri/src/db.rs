//! SQLite persistence for non-secret app data: settings, bookmarks, and
//! (later) workspace layouts and transfer history. Secrets never go here.

use crate::error::{ErrorKind, NexusError, NexusResult};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const SCHEMA_VERSION: i32 = 2;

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
        if version < 2 {
            // Saved connections hold no secrets: passwords and key passphrases
            // are in Windows Credential Manager (see vault.rs).
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS connections (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    protocol TEXT NOT NULL,
                    name TEXT NOT NULL,
                    host TEXT NOT NULL,
                    port INTEGER NOT NULL,
                    username TEXT NOT NULL,
                    auth TEXT NOT NULL,
                    key_path TEXT,
                    start_path TEXT,
                    remember_secret INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    last_connected_at INTEGER
                 );
                 CREATE TABLE IF NOT EXISTS known_hosts (
                    host TEXT NOT NULL,
                    port INTEGER NOT NULL,
                    algorithm TEXT NOT NULL,
                    public_key TEXT NOT NULL,
                    fingerprint TEXT NOT NULL,
                    added_at INTEGER NOT NULL,
                    PRIMARY KEY (host, port, algorithm)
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

#[derive(Debug, Clone, Copy, Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    Password,
    PrivateKey,
    /// SMB: the current Windows sign-in (no stored secret).
    Windows,
}

impl AuthMethod {
    fn as_str(self) -> &'static str {
        match self {
            AuthMethod::Password => "password",
            AuthMethod::PrivateKey => "private_key",
            AuthMethod::Windows => "windows",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "private_key" => AuthMethod::PrivateKey,
            "windows" => AuthMethod::Windows,
            _ => AuthMethod::Password,
        }
    }
}

/// A saved connection. Never contains a password or passphrase.
#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProfile {
    #[serde(default)]
    pub id: i64,
    pub protocol: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: AuthMethod,
    pub key_path: Option<String>,
    pub start_path: Option<String>,
    /// Whether the password / passphrase is kept in Windows Credential Manager.
    pub remember_secret: bool,
    #[serde(default)]
    pub last_connected_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KnownHost {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    /// OpenSSH-format public key (not secret).
    pub public_key: String,
    pub fingerprint: String,
    pub added_at: i64,
}

fn row_to_profile(r: &rusqlite::Row) -> rusqlite::Result<ConnectionProfile> {
    Ok(ConnectionProfile {
        id: r.get(0)?,
        protocol: r.get(1)?,
        name: r.get(2)?,
        host: r.get(3)?,
        port: r.get::<_, i64>(4)? as u16,
        username: r.get(5)?,
        auth: AuthMethod::parse(&r.get::<_, String>(6)?),
        key_path: r.get(7)?,
        start_path: r.get(8)?,
        remember_secret: r.get::<_, i64>(9)? != 0,
        last_connected_at: r.get(10)?,
    })
}

const PROFILE_COLS: &str = "id, protocol, name, host, port, username, auth, key_path, start_path, remember_secret, last_connected_at";

impl Store {
    pub fn list_connections(&self) -> NexusResult<Vec<ConnectionProfile>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare(&format!("SELECT {PROFILE_COLS} FROM connections ORDER BY name COLLATE NOCASE, id")).map_err(db_err)?;
        let rows = st.query_map([], row_to_profile).map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    pub fn get_connection(&self, id: i64) -> NexusResult<ConnectionProfile> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(&format!("SELECT {PROFILE_COLS} FROM connections WHERE id = ?1"), [id], row_to_profile)
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| NexusError::new(ErrorKind::NotFound, "This saved connection no longer exists.").op("connection"))
    }

    /// Insert (id == 0) or update a profile. Returns the stored profile.
    pub fn save_connection(&self, p: &ConnectionProfile) -> NexusResult<ConnectionProfile> {
        let id = {
            let conn = self.conn.lock().unwrap();
            if p.id == 0 {
                conn.execute(
                    "INSERT INTO connections (protocol, name, host, port, username, auth, key_path, start_path, remember_secret, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![p.protocol, p.name, p.host, p.port as i64, p.username, p.auth.as_str(), p.key_path, p.start_path, p.remember_secret as i64, now_ms()],
                )
                .map_err(db_err)?;
                conn.last_insert_rowid()
            } else {
                let n = conn
                    .execute(
                        "UPDATE connections SET protocol=?2, name=?3, host=?4, port=?5, username=?6, auth=?7, key_path=?8, start_path=?9, remember_secret=?10 WHERE id=?1",
                        params![p.id, p.protocol, p.name, p.host, p.port as i64, p.username, p.auth.as_str(), p.key_path, p.start_path, p.remember_secret as i64],
                    )
                    .map_err(db_err)?;
                if n == 0 {
                    return Err(NexusError::new(ErrorKind::NotFound, "This saved connection no longer exists.").op("connection"));
                }
                p.id
            }
        };
        self.get_connection(id)
    }

    pub fn delete_connection(&self, id: i64) -> NexusResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM connections WHERE id = ?1", [id]).map_err(db_err)?;
        for prefix in ["sftp", "smb"] {
            conn.execute("DELETE FROM bookmarks WHERE provider_id = ?1", [format!("{prefix}:{id}")]).map_err(db_err)?;
        }
        Ok(())
    }

    pub fn touch_connection(&self, id: i64) -> NexusResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE connections SET last_connected_at = ?2 WHERE id = ?1", params![id, now_ms()]).map_err(db_err)?;
        Ok(())
    }

    pub fn known_hosts_for(&self, host: &str, port: u16) -> NexusResult<Vec<KnownHost>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn
            .prepare("SELECT host, port, algorithm, public_key, fingerprint, added_at FROM known_hosts WHERE host = ?1 COLLATE NOCASE AND port = ?2")
            .map_err(db_err)?;
        let rows = st
            .query_map(params![host, port as i64], |r| {
                Ok(KnownHost { host: r.get(0)?, port: r.get::<_, i64>(1)? as u16, algorithm: r.get(2)?, public_key: r.get(3)?, fingerprint: r.get(4)?, added_at: r.get(5)? })
            })
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    pub fn trust_host_key(&self, host: &str, port: u16, algorithm: &str, public_key: &str, fingerprint: &str) -> NexusResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO known_hosts (host, port, algorithm, public_key, fingerprint, added_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![host.to_ascii_lowercase(), port as i64, algorithm, public_key, fingerprint, now_ms()],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn forget_host_keys(&self, host: &str, port: u16) -> NexusResult<usize> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM known_hosts WHERE host = ?1 COLLATE NOCASE AND port = ?2", params![host, port as i64]).map_err(db_err)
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

    #[test]
    fn connections_and_known_hosts() {
        let st = Store::in_memory();
        let mut p = ConnectionProfile {
            id: 0,
            protocol: "sftp".into(),
            name: "Pi".into(),
            host: "pi.local".into(),
            port: 22,
            username: "me".into(),
            auth: AuthMethod::Password,
            key_path: None,
            start_path: None,
            remember_secret: true,
            last_connected_at: None,
        };
        let saved = st.save_connection(&p).unwrap();
        assert!(saved.id > 0);
        p.id = saved.id;
        p.name = "Raspberry Pi".into();
        p.auth = AuthMethod::PrivateKey;
        p.key_path = Some("C:\\keys\\id_ed25519".into());
        assert_eq!(st.save_connection(&p).unwrap().name, "Raspberry Pi");
        assert_eq!(st.list_connections().unwrap().len(), 1);
        assert_eq!(st.get_connection(p.id).unwrap().auth, AuthMethod::PrivateKey);

        st.trust_host_key("Pi.Local", 22, "ssh-ed25519", "ssh-ed25519 AAAA", "SHA256:abc").unwrap();
        assert_eq!(st.known_hosts_for("pi.local", 22).unwrap().len(), 1);
        assert_eq!(st.known_hosts_for("pi.local", 2222).unwrap().len(), 0);
        assert_eq!(st.forget_host_keys("PI.LOCAL", 22).unwrap(), 1);

        st.delete_connection(p.id).unwrap();
        assert!(st.get_connection(p.id).is_err());
    }
}
