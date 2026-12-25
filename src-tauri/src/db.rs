//! SQLite persistence for non-secret app data: settings, bookmarks, and
//! (later) workspace layouts and transfer history. Secrets never go here.

use crate::error::{ErrorKind, NexusError, NexusResult};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const SCHEMA_VERSION: i32 = 5;
/// Transfer history keeps this many most recent jobs.
const HISTORY_KEEP: i64 = 500;
/// Per-file problems stored with each history entry (the rest are counted).
const HISTORY_ISSUES: usize = 20;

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

#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HistoryIssue {
    pub path: String,
    pub message: String,
    pub warning: bool,
}

/// A finished transfer as kept in history.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: i64,
    pub kind: String,
    pub provider_id: String,
    pub sources: Vec<String>,
    pub destination_provider_id: String,
    pub destination: String,
    pub status: String,
    pub total_bytes: i64,
    pub done_bytes: i64,
    pub total_files: i64,
    pub done_files: i64,
    pub verified_files: i64,
    pub skipped_files: i64,
    pub error_count: i64,
    /// The first few per-file errors and warnings.
    pub issues: Vec<HistoryIssue>,
    pub message: Option<String>,
    pub created_at: i64,
    pub finished_at: i64,
}

/// A search to run again from the sidebar.
#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SavedSearch {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    pub provider_id: String,
    pub path: String,
    /// Name words or pattern (may be empty when `content` is set).
    pub query: String,
    pub content: Option<String>,
    pub match_case: bool,
    /// "all", "files" or "folders".
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SavedLayout {
    pub name: String,
    pub updated_at: i64,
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
        if version < 3 {
            // Paths and provider ids only; never credentials.
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS transfer_history (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    run_key TEXT NOT NULL UNIQUE,
                    kind TEXT NOT NULL,
                    provider_id TEXT NOT NULL,
                    sources TEXT NOT NULL,
                    destination_provider_id TEXT NOT NULL,
                    destination TEXT NOT NULL,
                    status TEXT NOT NULL,
                    total_bytes INTEGER NOT NULL,
                    done_bytes INTEGER NOT NULL,
                    total_files INTEGER NOT NULL,
                    done_files INTEGER NOT NULL,
                    verified_files INTEGER NOT NULL,
                    skipped_files INTEGER NOT NULL,
                    error_count INTEGER NOT NULL,
                    issues TEXT NOT NULL,
                    message TEXT,
                    created_at INTEGER NOT NULL,
                    finished_at INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS transfer_history_finished ON transfer_history (finished_at);
                 CREATE TABLE IF NOT EXISTS layouts (
                    name TEXT PRIMARY KEY COLLATE NOCASE,
                    data TEXT NOT NULL,
                    updated_at INTEGER NOT NULL
                 );",
            )
            .map_err(db_err)?;
        }
        if version < 4 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS saved_searches (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL,
                    provider_id TEXT NOT NULL,
                    path TEXT NOT NULL,
                    query TEXT NOT NULL,
                    content TEXT,
                    match_case INTEGER NOT NULL DEFAULT 0,
                    kind TEXT NOT NULL DEFAULT 'all',
                    created_at INTEGER NOT NULL
                 );",
            )
            .map_err(db_err)?;
        }
        if version < 5 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS automation_rules (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    data TEXT NOT NULL,
                    last_run INTEGER,
                    last_result TEXT
                 );",
            )
            .map_err(db_err)?;
        }
        conn.pragma_update(None, "user_version", SCHEMA_VERSION).map_err(db_err)?;
        Ok(Self { conn: Mutex::new(conn), persistent })
    }

    /// Record a finished transfer. Called again for the same job (same run key), it updates the entry.
    pub fn record_transfer(&self, run_key: &str, j: &crate::transfer::JobSnapshot) -> NexusResult<()> {
        let issues: Vec<HistoryIssue> = j
            .errors
            .iter()
            .map(|i| HistoryIssue { path: i.path.clone(), message: i.message.clone(), warning: false })
            .chain(j.warnings.iter().map(|i| HistoryIssue { path: i.path.clone(), message: i.message.clone(), warning: true }))
            .take(HISTORY_ISSUES)
            .collect();
        let enum_str = |v: serde_json::Value| v.as_str().unwrap_or_default().to_string();
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO transfer_history (run_key, kind, provider_id, sources, destination_provider_id, destination, status, total_bytes, done_bytes,
                total_files, done_files, verified_files, skipped_files, error_count, issues, message, created_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
             ON CONFLICT(run_key) DO UPDATE SET status = excluded.status, done_bytes = excluded.done_bytes, done_files = excluded.done_files,
                verified_files = excluded.verified_files, skipped_files = excluded.skipped_files, error_count = excluded.error_count,
                issues = excluded.issues, message = excluded.message, finished_at = excluded.finished_at",
            params![
                run_key,
                enum_str(serde_json::to_value(j.kind).unwrap_or_default()),
                j.provider_id,
                serde_json::to_string(&j.sources).unwrap_or_default(),
                j.destination_provider_id,
                j.destination,
                enum_str(serde_json::to_value(j.status).unwrap_or_default()),
                j.total_bytes as i64,
                j.done_bytes as i64,
                j.total_files as i64,
                j.done_files as i64,
                j.verified_files as i64,
                j.skipped_files as i64,
                j.errors.len() as i64,
                serde_json::to_string(&issues).unwrap_or_default(),
                j.message,
                j.created_at,
                j.finished_at.unwrap_or_else(now_ms),
            ],
        )
        .map_err(db_err)?;
        c.execute(
            "DELETE FROM transfer_history WHERE id NOT IN (SELECT id FROM transfer_history ORDER BY finished_at DESC, id DESC LIMIT ?1)",
            params![HISTORY_KEEP],
        )
        .map_err(db_err)?;
        Ok(())
    }

    /// Finished transfers, newest first.
    pub fn transfer_history(&self, limit: u32) -> NexusResult<Vec<HistoryEntry>> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c
            .prepare(
                "SELECT id, kind, provider_id, sources, destination_provider_id, destination, status, total_bytes, done_bytes, total_files, done_files,
                    verified_files, skipped_files, error_count, issues, message, created_at, finished_at
                 FROM transfer_history ORDER BY finished_at DESC, id DESC LIMIT ?1",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![limit], |r| {
                Ok(HistoryEntry {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    provider_id: r.get(2)?,
                    sources: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                    destination_provider_id: r.get(4)?,
                    destination: r.get(5)?,
                    status: r.get(6)?,
                    total_bytes: r.get(7)?,
                    done_bytes: r.get(8)?,
                    total_files: r.get(9)?,
                    done_files: r.get(10)?,
                    verified_files: r.get(11)?,
                    skipped_files: r.get(12)?,
                    error_count: r.get(13)?,
                    issues: serde_json::from_str(&r.get::<_, String>(14)?).unwrap_or_default(),
                    message: r.get(15)?,
                    created_at: r.get(16)?,
                    finished_at: r.get(17)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    /// Remove history entries; `None` clears it all. Returns how many were removed.
    pub fn clear_transfer_history(&self, id: Option<i64>) -> NexusResult<usize> {
        let c = self.conn.lock().unwrap();
        match id {
            Some(id) => c.execute("DELETE FROM transfer_history WHERE id = ?1", params![id]),
            None => c.execute("DELETE FROM transfer_history", []),
        }
        .map_err(db_err)
    }

    pub fn list_rules(&self) -> NexusResult<Vec<crate::automation::Rule>> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare("SELECT id, data, last_run, last_result FROM automation_rules ORDER BY id").map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<i64>>(2)?, r.get::<_, Option<String>>(3)?)))
            .map_err(db_err)?;
        let mut out = vec![];
        for row in rows {
            let (id, data, last_run, last_result) = row.map_err(db_err)?;
            // A rule that no longer parses (from a newer version) is left alone, not lost.
            if let Ok(mut r) = serde_json::from_str::<crate::automation::Rule>(&data) {
                r.id = id;
                r.last_run = last_run;
                r.last_result = last_result;
                out.push(r);
            }
        }
        Ok(out)
    }

    /// Add a rule (id 0) or update one; its run history is kept.
    pub fn save_rule(&self, rule: &crate::automation::Rule) -> NexusResult<crate::automation::Rule> {
        rule.validate()?;
        let mut r = rule.clone();
        r.name = r.name.trim().to_string();
        let data = serde_json::to_string(&crate::automation::Rule { id: 0, last_run: None, last_result: None, ..r.clone() }).map_err(|e| NexusError::new(ErrorKind::Internal, "The rule could not be saved.").with_detail(e.to_string()))?;
        let c = self.conn.lock().unwrap();
        if r.id == 0 {
            c.execute("INSERT INTO automation_rules (data) VALUES (?1)", params![data]).map_err(db_err)?;
            r.id = c.last_insert_rowid();
        } else if c.execute("UPDATE automation_rules SET data = ?1 WHERE id = ?2", params![data, r.id]).map_err(db_err)? == 0 {
            return Err(NexusError::new(ErrorKind::NotFound, "That rule no longer exists.").op("automation"));
        }
        Ok(r)
    }

    pub fn delete_rule(&self, id: i64) -> NexusResult<()> {
        let c = self.conn.lock().unwrap();
        c.execute("DELETE FROM automation_rules WHERE id = ?1", params![id]).map_err(db_err)?;
        Ok(())
    }

    pub fn record_rule_run(&self, id: i64, at: i64, result: &str) -> NexusResult<()> {
        let c = self.conn.lock().unwrap();
        c.execute("UPDATE automation_rules SET last_run = ?1, last_result = ?2 WHERE id = ?3", params![at, result, id]).map_err(db_err)?;
        Ok(())
    }

    pub fn list_saved_searches(&self) -> NexusResult<Vec<SavedSearch>> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare("SELECT id, name, provider_id, path, query, content, match_case, kind FROM saved_searches ORDER BY name COLLATE NOCASE, id").map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(SavedSearch { id: r.get(0)?, name: r.get(1)?, provider_id: r.get(2)?, path: r.get(3)?, query: r.get(4)?, content: r.get(5)?, match_case: r.get::<_, i64>(6)? != 0, kind: r.get(7)? })
            })
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    pub fn save_search(&self, s: &SavedSearch) -> NexusResult<SavedSearch> {
        let name = s.name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(NexusError::new(ErrorKind::InvalidPath, "A saved search needs a name of up to 80 characters.").op("save_search"));
        }
        if s.query.trim().is_empty() && s.content.as_deref().map(str::trim).unwrap_or("").is_empty() {
            return Err(NexusError::new(ErrorKind::InvalidPath, "There's nothing to save: type a name or text to find first.").op("save_search"));
        }
        if !matches!(s.kind.as_str(), "all" | "files" | "folders") {
            return Err(NexusError::new(ErrorKind::InvalidPath, "Unknown kind of search.").op("save_search"));
        }
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO saved_searches (name, provider_id, path, query, content, match_case, kind, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![name, s.provider_id, s.path, s.query, s.content.as_deref().map(str::trim).filter(|c| !c.is_empty()), s.match_case as i64, s.kind, now_ms()],
        )
        .map_err(db_err)?;
        Ok(SavedSearch { id: c.last_insert_rowid(), name: name.into(), ..s.clone() })
    }

    pub fn delete_saved_search(&self, id: i64) -> NexusResult<()> {
        let c = self.conn.lock().unwrap();
        c.execute("DELETE FROM saved_searches WHERE id = ?1", params![id]).map_err(db_err)?;
        Ok(())
    }

    pub fn list_layouts(&self) -> NexusResult<Vec<SavedLayout>> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare("SELECT name, updated_at FROM layouts ORDER BY name COLLATE NOCASE").map_err(db_err)?;
        let rows = stmt.query_map([], |r| Ok(SavedLayout { name: r.get(0)?, updated_at: r.get(1)? })).map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    pub fn get_layout(&self, name: &str) -> NexusResult<String> {
        let c = self.conn.lock().unwrap();
        c.query_row("SELECT data FROM layouts WHERE name = ?1", params![name], |r| r.get(0))
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| NexusError::new(ErrorKind::NotFound, format!("There is no saved layout called \"{name}\".")).op("layout"))
    }

    /// Save (or replace) a named layout. `data` is the view's own JSON description.
    pub fn save_layout(&self, name: &str, data: &str) -> NexusResult<SavedLayout> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            return Err(NexusError::new(ErrorKind::InvalidPath, "A layout needs a name of up to 60 characters.").op("layout"));
        }
        if data.len() > 2_000_000 || serde_json::from_str::<serde_json::Value>(data).is_err() {
            return Err(NexusError::new(ErrorKind::InvalidPath, "This layout couldn't be saved.").op("layout"));
        }
        let at = now_ms();
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO layouts (name, data, updated_at) VALUES (?1, ?2, ?3) ON CONFLICT(name) DO UPDATE SET name = excluded.name, data = excluded.data, updated_at = excluded.updated_at",
            params![name, data, at],
        )
        .map_err(db_err)?;
        Ok(SavedLayout { name: name.into(), updated_at: at })
    }

    pub fn delete_layout(&self, name: &str) -> NexusResult<()> {
        let c = self.conn.lock().unwrap();
        c.execute("DELETE FROM layouts WHERE name = ?1", params![name]).map_err(db_err)?;
        Ok(())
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
    /// SFTP: keys held by the running SSH agent (Windows OpenSSH agent or Pageant); nothing stored.
    Agent,
}

impl AuthMethod {
    fn as_str(self) -> &'static str {
        match self {
            AuthMethod::Password => "password",
            AuthMethod::PrivateKey => "private_key",
            AuthMethod::Windows => "windows",
            AuthMethod::Agent => "agent",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "private_key" => AuthMethod::PrivateKey,
            "windows" => AuthMethod::Windows,
            "agent" => AuthMethod::Agent,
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
        for prefix in ["sftp", "smb", "webdav", "ftp", "s3", "onedrive", "dropbox", "google_drive"] {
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

    #[test]
    fn transfer_history_and_layouts() {
        use crate::transfer::{ConflictPolicy, ItemIssue, JobSnapshot, JobStatus, TransferKind};
        let st = Store::in_memory();
        let mut j = JobSnapshot {
            id: 1,
            kind: TransferKind::Move,
            undo: false,
            provider_id: "local".into(),
            sources: vec!["C:\\a.txt".into()],
            destination_provider_id: "sftp:2".into(),
            destination: "/home/me".into(),
            policy: ConflictPolicy::Ask,
            status: JobStatus::Running,
            total_bytes: 10,
            done_bytes: 4,
            total_files: 1,
            done_files: 0,
            verified_files: 0,
            read_back_files: 0,
            checking: false,
            skipped_files: 0,
            resumed_files: 0,
            current: None,
            bytes_per_sec: 0.0,
            errors: (0..30).map(|i| ItemIssue { path: format!("f{i}"), message: "Access denied".into() }).collect(),
            warnings: vec![],
            conflict: None,
            message: None,
            queue_place: None,
            retry_items: 0,
            created_at: 1000,
            finished_at: Some(2000),
        };
        st.record_transfer("run-1", &j).unwrap();
        j.status = JobStatus::CompletedWithErrors;
        st.record_transfer("run-1", &j).unwrap();
        let h = st.transfer_history(50).unwrap();
        assert_eq!(h.len(), 1, "same job updates its entry");
        assert_eq!(h[0].status, "completed_with_errors");
        assert_eq!(h[0].kind, "move");
        assert_eq!(h[0].error_count, 30);
        assert_eq!(h[0].issues.len(), HISTORY_ISSUES);
        assert_eq!(h[0].sources, vec!["C:\\a.txt".to_string()]);
        for k in 0..(HISTORY_KEEP + 5) {
            j.finished_at = Some(3000 + k);
            st.record_transfer(&format!("run-x{k}"), &j).unwrap();
        }
        assert_eq!(st.transfer_history(10_000).unwrap().len() as i64, HISTORY_KEEP, "old entries are pruned");
        let newest = st.transfer_history(1).unwrap()[0].id;
        assert_eq!(st.clear_transfer_history(Some(newest)).unwrap(), 1);
        assert_eq!(st.clear_transfer_history(None).unwrap() as i64, HISTORY_KEEP - 1);

        assert!(st.save_layout("  ", "{}").is_err());
        assert!(st.save_layout("Work", "not json").is_err());
        st.save_layout("Work", r#"{"a":1}"#).unwrap();
        st.save_layout("work", r#"{"a":2}"#).unwrap();
        assert_eq!(st.list_layouts().unwrap().len(), 1, "names are case-insensitive");
        assert_eq!(st.get_layout("WORK").unwrap(), r#"{"a":2}"#);
        st.delete_layout("Work").unwrap();
        assert!(st.get_layout("Work").is_err());
    }

    #[test]
    fn saved_searches() {
        let st = Store::in_memory();
        let base = SavedSearch { id: 0, name: " TODOs ".into(), provider_id: "sftp:1".into(), path: "/srv/app".into(), query: "*.py".into(), content: Some(" TODO ".into()), match_case: true, kind: "files".into() };
        let saved = st.save_search(&base).unwrap();
        assert!(saved.id > 0);
        assert_eq!(saved.name, "TODOs");
        let list = st.list_saved_searches().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].content.as_deref(), Some("TODO"));
        assert!(list[0].match_case);
        assert!(st.save_search(&SavedSearch { query: " ".into(), content: None, ..base.clone() }).is_err());
        assert!(st.save_search(&SavedSearch { kind: "drop table".into(), ..base.clone() }).is_err());
        st.delete_saved_search(saved.id).unwrap();
        assert!(st.list_saved_searches().unwrap().is_empty());
    }

    #[test]
    fn automation_rules_round_trip() {
        use crate::automation::{Rule, RuleAction, RuleConflict};
        let st = Store::in_memory();
        let r = Rule {
            id: 0,
            name: " Tidy downloads ".into(),
            enabled: true,
            source_provider: "local".into(),
            source_path: "C:\\Users\\x\\Downloads".into(),
            pattern: "*.zip".into(),
            match_case: false,
            min_age_minutes: 10,
            action: RuleAction::Move,
            dest_provider: "sftp:3".into(),
            dest_path: "/backups".into(),
            conflict: RuleConflict::KeepBoth,
            interval_minutes: 60,
            last_run: None,
            last_result: None,
        };
        let saved = st.save_rule(&r).unwrap();
        assert!(saved.id > 0);
        assert_eq!(saved.name, "Tidy downloads");
        st.record_rule_run(saved.id, 123, "Moving 2 files").unwrap();
        // Editing keeps the run history.
        st.save_rule(&Rule { enabled: false, ..saved.clone() }).unwrap();
        let list = st.list_rules().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].enabled, list[0].last_run, list[0].last_result.as_deref()), (false, Some(123), Some("Moving 2 files")));
        assert!(st.save_rule(&Rule { pattern: "".into(), ..r.clone() }).is_err());
        assert!(st.save_rule(&Rule { id: 999, ..r }).is_err());
        st.delete_rule(saved.id).unwrap();
        assert!(st.list_rules().unwrap().is_empty());
    }
}
