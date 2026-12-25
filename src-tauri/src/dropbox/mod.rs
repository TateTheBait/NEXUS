//! Dropbox through its HTTP API, version 2.
//!
//! Paths are `/folder/file` from the top; upper and lower case are the same. Deleted items can
//! be restored on Dropbox's website for a while. Replacing a file names the version that is
//! meant, so Dropbox itself refuses if someone changed it meanwhile.

mod hash;
#[cfg(test)]
mod test_server;
#[cfg(test)]
mod tests;

use crate::cloud::{bad, missing, not_a_folder, taken, time, usable, wait, written, Base, Drive, Hash, Item, Session, Steps, BUSY, MOST_ITEMS};
use crate::db::ConnectionProfile;
use crate::error::{ErrorKind, NexusError};
use crate::oauth::{self, App};
use crate::providers::capabilities::{Capability, CapabilitySet, Support};
use crate::providers::Space;
use crate::server::OpenError;
use crate::sftp::provider::{base_name, join};
use crate::sftp::session::TestStep;
use crate::transfer::vfs::VKind;
use crate::web::{Answer, Http};
use hash::ContentHash;
use serde_json::{json, Value};
use std::io::{self, ErrorKind as K, Read, Write};
use std::sync::Arc;
use tauri::Url;

const NAME: &str = "Dropbox";
/// Two of the hash's blocks. Files up to this size are sent in one request.
const PART: usize = 8 << 20;
const ANSWER_LIMIT: u64 = 32 << 20;

/// Where the services are; tests put their own here.
#[derive(Clone)]
pub struct Places {
    pub app: App,
    pub api: Url,
    /// Files' contents.
    pub content: Url,
}

pub fn places() -> Places {
    let url = |s: &str| Url::parse(s).expect("a fixed address");
    Places {
        app: App {
            service: NAME,
            client_id: crate::cloud::service("dropbox").map_or("", |s| s.client_id).into(),
            client_secret: String::new(),
            local: "localhost",
            authorize: url("https://www.dropbox.com/oauth2/authorize"),
            token: url("https://api.dropboxapi.com/oauth2/token"),
            scope: "account_info.read files.metadata.read files.content.read files.content.write",
            extra: &[("token_access_type", "offline")],
            // Registered with Dropbox as http://localhost:47811 and so on. It accepts no others.
            ports: &[47811, 47812, 47813],
        },
        api: url("https://api.dropboxapi.com"),
        content: url("https://content.dropboxapi.com"),
    }
}

pub struct Dropbox {
    base: Base,
    api: Arc<Http>,
    content: Arc<Http>,
}

// ---- Answers ----------------------------------------------------------------------------

fn item(v: &Value) -> io::Result<Item> {
    let get = |k: &str| v[k].as_str();
    let kind = match get(".tag") {
        Some("folder") => VKind::Dir,
        _ if !v["symlink_info"].is_null() => VKind::Link,
        // Dropbox Paper, for example: it exists only on the website and has no size.
        _ if v["is_downloadable"] == json!(false) => VKind::Other,
        // Answers about files only leave the tag out.
        Some("file") | None => VKind::File,
        _ => VKind::Other,
    };
    let size = v["size"].as_u64();
    if kind == VKind::File && size.is_none() {
        return Err(bad(NAME));
    }
    Ok(Item {
        id: get("id").ok_or_else(|| bad(NAME))?.into(),
        name: get("name").ok_or_else(|| bad(NAME))?.into(),
        kind,
        size: if kind == VKind::Dir { 0 } else { size.unwrap_or(0) },
        modified: time(&v["client_modified"]).or_else(|| time(&v["server_modified"])),
        children: None,
        hash: get("content_hash").map(Into::into),
        rev: get("rev").unwrap_or("").into(),
        saves_as: None,
    })
}

struct Refusal {
    status: u16,
    /// Dropbox's own words for it, such as `path/not_found/`.
    code: String,
    wait: Option<u64>,
    /// How much of an upload has arrived, if that was the problem.
    arrived: Option<u64>,
}

impl Refusal {
    fn read(a: Answer) -> Self {
        let status = a.status;
        let wait = a.named("Retry-After").and_then(|v| v.trim().parse().ok());
        let v: Value = a.text(1 << 20).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let e = &v["error"];
        let arrived = e["correct_offset"].as_u64().or(e["lookup_failed"]["correct_offset"].as_u64());
        // After the code there are only random characters, following "/..".
        let code = v["error_summary"].as_str().unwrap_or("").split("/.").next().unwrap_or("");
        Self { status, code: code.chars().filter(|c| c.is_ascii_alphanumeric() || "_/".contains(*c)).take(80).collect(), wait, arrived }
    }

    fn has(&self, any: &[&str]) -> bool {
        any.iter().any(|x| self.code.contains(x))
    }

    /// Nothing was done, and it may work in a moment.
    fn later(&self) -> bool {
        self.status == 429 || self.has(&["too_many_write_operations"])
    }

    fn error(&self) -> io::Error {
        let more = if self.code.is_empty() { format!("status {}", self.status) } else { self.code.clone() };
        let (kind, text): (_, String) = match self.status {
            401 if self.has(&["missing_scope"]) => (K::PermissionDenied, "Dropbox didn't give NEXUS permission for this. Disconnect, then connect and sign in again".into()),
            401 => return oauth::signed_out(),
            _ if self.has(&["insufficient_space", "insufficient_quota"]) => (K::StorageFull, "There is not enough space in Dropbox".into()),
            _ if self.has(&["upload_traffic_limit"]) => (K::StorageFull, "This Dropbox account has used up its uploads for this month".into()),
            _ if self.has(&["not_found"]) && !self.code.starts_with("lookup_failed") => return missing(NAME),
            _ if self.has(&["conflict"]) => return taken(),
            _ if self.has(&["not_folder"]) => return not_a_folder(),
            _ if self.has(&["disallowed_name", "malformed_path"]) => (K::InvalidInput, "Dropbox doesn't accept this name".into()),
            _ if self.has(&["restricted_content"]) => (K::PermissionDenied, "Dropbox has blocked this file, for example for legal reasons".into()),
            _ if self.has(&["locked"]) => (K::ResourceBusy, "The file is locked in Dropbox".into()),
            _ if self.has(&["unsupported_file", "unsupported_content_type"]) => (K::Unsupported, "This exists only on the Dropbox website and can't be downloaded".into()),
            _ if self.has(&["cant_move_folder_into_itself", "duplicated_or_nested"]) => (K::InvalidInput, "A folder can't be moved into itself".into()),
            _ if self.has(&["too_many_files"]) => (K::InvalidInput, "Dropbox can't do this with more than 10,000 items at once".into()),
            _ if self.has(&["shared_folder", "transfer_ownership"]) => (K::PermissionDenied, "Dropbox doesn't allow this with a shared folder".into()),
            _ if self.has(&["no_write_permission", "access_restricted", "operation_suppressed", "team_folder"]) || self.status == 403 => (K::PermissionDenied, format!("Dropbox doesn't allow this ({more})")),
            s if BUSY.contains(&s) || self.later() => (K::Other, format!("Dropbox is busy or not available right now ({more})")),
            _ => (K::Other, format!("Dropbox reported a problem ({more})")),
        };
        io::Error::new(kind, text)
    }
}

/// JSON for a header, where only plain ASCII is allowed.
fn ascii(v: &Value) -> String {
    let mut out = String::new();
    for c in v.to_string().encode_utf16() {
        match u8::try_from(c) {
            Ok(b @ 0x20..=0x7e) => out.push(b as char),
            _ => out.push_str(&format!("\\u{c:04x}")),
        }
    }
    out
}

/// Asking these again changes nothing.
const READS: [&str; 5] = ["files/list_folder", "files/list_folder/continue", "files/get_metadata", "users/get_current_account", "users/get_space_usage"];

fn at_top(path: &str) -> &str {
    if path == "/" { "" } else { path }
}

impl Dropbox {
    /// One request, again only if the access token had run out.
    fn once(&self, send: impl Fn(&str) -> io::Result<Answer>) -> io::Result<Result<Answer, Refusal>> {
        let mut refused = None;
        loop {
            let token = self.base.account.token(refused.as_ref().map(|t: &zeroize::Zeroizing<String>| t.as_str()))?;
            let auth = zeroize::Zeroizing::new(format!("Bearer {}", token.as_str()));
            let a = send(&auth)?;
            if (200..300).contains(&a.status) {
                return Ok(Ok(a));
            }
            let first = refused.is_none() && a.status == 401;
            let r = Refusal::read(a);
            if !first || r.has(&["missing_scope"]) {
                return Ok(Err(r));
            }
            refused = Some(token);
        }
    }

    fn call(&self, route: &str, arg: &Value) -> io::Result<Result<Value, Refusal>> {
        let (target, text) = (format!("/2/{route}"), arg.to_string());
        let reads = READS.contains(&route);
        let mut tries = 0;
        loop {
            tries += 1;
            let r = self.once(|auth| self.api.call("POST", &target, &[("Authorization", auth), ("Content-Type", "application/json")], text.as_bytes()));
            match r {
                Ok(Ok(a)) => return serde_json::from_str(&a.text(ANSWER_LIMIT)?).map(Ok).map_err(|_| bad(NAME)),
                Ok(Err(r)) if tries < 5 && (r.later() || (reads && BUSY.contains(&r.status))) => std::thread::sleep(wait(r.wait, tries)),
                Ok(Err(r)) => return Ok(Err(r)),
                // A connection kept open may have gone stale.
                Err(e) if reads && tries < 2 && e.get_ref().is_some_and(|x| x.is::<crate::web::Failure>()) && !crate::web::is_certificate(&e) => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn ask(&self, route: &str, arg: Value) -> io::Result<Value> {
        self.call(route, &arg)?.map_err(|r| r.error())
    }
}

// ---- Uploads ------------------------------------------------------------------------------

struct Sending {
    drive: Arc<Dropbox>,
    /// `None` if all of the file fits into one request.
    session: Option<String>,
    commit: Value,
}

impl Sending {
    /// Send the bytes that start at `at`, and with `finish` make the file. Broken connections
    /// are continued where they broke. Gives the new file, if one was made.
    fn deliver(&self, at: u64, data: &[u8], finish: bool) -> io::Result<Option<Value>> {
        let end = at + data.len() as u64;
        let mut from = at;
        let mut tries = 0;
        loop {
            tries += 1;
            let left = &data[(from - at) as usize..];
            let cursor = json!({ "session_id": self.session, "offset": from });
            let (route, mut arg) = match (&self.session, finish) {
                (None, _) => ("upload", self.commit.clone()),
                (_, true) => ("upload_session/finish", json!({ "cursor": cursor, "commit": self.commit })),
                (_, false) => ("upload_session/append_v2", json!({ "cursor": cursor })),
            };
            // Of what this request carries, so that Dropbox can refuse damaged data.
            arg["content_hash"] = json!(ContentHash::of(left));
            let (problem, pause) = match self.drive.push(route, &arg, left) {
                Ok(Ok(a)) if finish => return serde_json::from_str(&a.text(1 << 20)?).map(Some).map_err(|_| bad(NAME)),
                Ok(Ok(_)) => return Ok(None),
                Ok(Err(r)) => match r.arrived {
                    Some(n) if n == end && !finish => return Ok(None),
                    Some(n) if (at..=end).contains(&n) && n != from => {
                        from = n;
                        (r.error(), None)
                    }
                    _ if r.later() || BUSY.contains(&r.status) || r.has(&["content_hash_mismatch"]) => (r.error(), Some(r.wait)),
                    _ if r.code.starts_with("lookup_failed") || (self.session.is_some() && !finish && r.has(&["not_found"])) => return Err(io::Error::other("Dropbox has given up this upload")),
                    _ => return Err(r.error()),
                },
                Err(e) if e.kind() == K::PermissionDenied => return Err(e),
                Err(e) => (e, Some(None)),
            };
            if tries >= 6 {
                return Err(problem);
            }
            if let Some(asked) = pause {
                std::thread::sleep(wait(asked, tries));
            }
        }
    }
}

impl Session for Sending {
    fn part(&mut self, at: u64, data: &[u8]) -> io::Result<()> {
        self.deliver(at, data, false).map(drop)
    }
    fn last(&mut self, at: u64, data: &[u8]) -> io::Result<Item> {
        item(&self.deliver(at, data, true)?.ok_or_else(|| bad(NAME))?)
    }
    // Dropbox forgets unfinished uploads by itself after 7 days, and they take up no space.
}

impl Dropbox {
    fn push(&self, route: &str, arg: &Value, data: &[u8]) -> io::Result<Result<Answer, Refusal>> {
        let (target, arg) = (format!("/2/files/{route}"), ascii(arg));
        self.once(|auth| {
            let headers = [("Authorization", auth), ("Dropbox-API-Arg", arg.as_str()), ("Content-Type", "application/octet-stream")];
            let mut up = self.content.upload_by("POST", &target, data.len() as u64, &headers)?;
            for piece in data.chunks(64 << 10) {
                if let Err(e) = up.write_all(piece) {
                    return up.refused().filter(|a| a.status >= 300).ok_or(e);
                }
            }
            up.answer()
        })
    }
}

impl Drive for Dropbox {
    const PART: usize = PART;
    const CASE_ONLY: bool = false;

    fn service(&self) -> &'static str {
        NAME
    }
    fn base(&self) -> &Base {
        &self.base
    }
    fn capabilities() -> CapabilitySet {
        capabilities()
    }
    fn hasher() -> Box<dyn Hash> {
        Box::new(ContentHash::new())
    }

    fn item(&self, path: &str) -> io::Result<Option<Item>> {
        if path == "/" {
            // Dropbox has no answer about the top.
            return Ok(Some(Item { id: "/".into(), name: "/".into(), kind: VKind::Dir, size: 0, modified: None, children: None, hash: None, rev: String::new(), saves_as: None }));
        }
        match self.call("files/get_metadata", &json!({ "path": path }))? {
            Ok(v) => item(&v).map(Some),
            Err(r) if r.has(&["path/not_found"]) => Ok(None),
            Err(r) => Err(r.error()),
        }
    }

    fn items(&self, path: &str) -> io::Result<(Vec<Item>, u32)> {
        let (mut all, mut skipped) = (vec![], 0);
        let mut v = self.ask("files/list_folder", json!({ "path": at_top(path), "limit": 2000 }))?;
        loop {
            for x in v["entries"].as_array().ok_or_else(|| bad(NAME))? {
                let i = item(x)?;
                if usable(&i.name) {
                    all.push(i);
                } else {
                    skipped += 1;
                }
            }
            if all.len() > MOST_ITEMS {
                return Err(io::Error::new(K::FileTooLarge, "The folder has too many items to list"));
            }
            if v["has_more"] != json!(true) {
                return Ok((all, skipped));
            }
            let cursor = v["cursor"].as_str().ok_or_else(|| bad(NAME))?;
            v = self.ask("files/list_folder/continue", json!({ "cursor": cursor }))?;
        }
    }

    fn make_dir(&self, path: &str) -> io::Result<()> {
        base_name(path).ok_or_else(taken)?;
        self.ask("files/create_folder_v2", json!({ "path": path, "autorename": false })).map(drop)
    }

    fn put_at(&self, item: &Item, _folder: &Item, folder_path: &str, name: &str) -> io::Result<()> {
        self.ask("files/move_v2", json!({ "from_path": item.id, "to_path": join(folder_path, name), "autorename": false })).map(drop)
    }

    fn erase(&self, item: &Item) -> io::Result<()> {
        let mut arg = json!({ "path": item.id });
        if item.kind == VKind::File && !item.rev.is_empty() {
            // Not if someone has just changed it.
            arg["parent_rev"] = json!(item.rev);
        }
        self.ask("files/delete_v2", arg).map(drop)
    }

    fn keep(&self, item: &Item) -> io::Result<()> {
        if item.kind == VKind::Dir && self.ask("files/get_metadata", json!({ "path": item.id }))?["sharing_info"]["shared_folder_id"].is_string() {
            return Err(io::Error::new(K::Unsupported, "This is a shared folder. Leave it or stop sharing it on the Dropbox website"));
        }
        Ok(())
    }

    fn read(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let (arg, range) = (ascii(&json!({ "path": path })), format!("bytes={offset}-"));
        let mut tries = 0;
        let a = loop {
            tries += 1;
            let r = self.once(|auth| {
                let mut h = vec![("Authorization", auth), ("Dropbox-API-Arg", arg.as_str())];
                if offset > 0 {
                    h.push(("Range", &range));
                }
                self.content.call("POST", "/2/files/download", &h, &[])
            })?;
            match r {
                Ok(a) => break a,
                Err(r) if r.status == 416 && offset > 0 => return crate::webdav::skip_to(self.read(path, 0)?, offset),
                Err(r) if tries < 5 && BUSY.contains(&r.status) => std::thread::sleep(wait(r.wait, tries)),
                Err(r) => return Err(r.error()),
            }
        };
        match a.status {
            206 if a.content_range().is_some_and(|r| r.trim().starts_with(&format!("bytes {offset}-"))) => Ok(Box::new(a)),
            200 if offset == 0 => Ok(Box::new(a)),
            200 => crate::webdav::skip_to(Box::new(a), offset),
            _ => Err(io::Error::new(K::InvalidData, "Dropbox sent a different part of the file than was asked for")),
        }
    }

    fn space(&self) -> io::Result<Option<Space>> {
        let v = self.ask("users/get_space_usage", Value::Null)?;
        let a = &v["allocation"];
        let n = |x: &Value| x.as_u64().unwrap_or(0);
        // In a team everyone shares the space, unless this member has a limit of their own.
        let (total, used) = match (n(&a["user_within_team_space_allocated"]), a[".tag"].as_str()) {
            (0, Some("team")) => (n(&a["allocated"]), n(&a["used"])),
            (0, _) => (n(&a["allocated"]), n(&v["used"])),
            (own, _) => (own, n(&v["used"])),
        };
        Ok((total > 0).then(|| Space { total_bytes: total, free_bytes: total.saturating_sub(used) }))
    }

    fn begin(self: &Arc<Self>, dst: &str, size: u64, modified: Option<i64>, old: Option<&Item>) -> io::Result<Box<dyn Session>> {
        let mode = match old {
            Some(o) => json!({ ".tag": "update", "update": o.rev }),
            None => json!("add"),
        };
        let mut commit = json!({ "path": dst, "mode": mode, "autorename": false, "strict_conflict": true });
        if let Some(m) = modified {
            commit["client_modified"] = json!(written(m));
        }
        let mut s = Sending { drive: self.clone(), session: None, commit };
        if size > PART as u64 {
            let mut tries = 0;
            let a = loop {
                tries += 1;
                match self.push("upload_session/start", &json!({ "close": false }), &[]) {
                    Ok(Ok(a)) => break a,
                    Ok(Err(r)) if tries < 5 && BUSY.contains(&r.status) => std::thread::sleep(wait(r.wait, tries)),
                    Ok(Err(r)) => return Err(r.error()),
                    // Starting twice does no harm.
                    Err(e) if tries >= 2 || e.kind() == K::PermissionDenied => return Err(e),
                    Err(_) => {}
                }
            };
            let v: Value = serde_json::from_str(&a.text(1 << 20)?).map_err(|_| bad(NAME))?;
            s.session = Some(v["session_id"].as_str().ok_or_else(|| bad(NAME))?.into());
        }
        Ok(Box::new(s))
    }
}

// ---- Connecting -----------------------------------------------------------------------------

/// Continue a sign-in with its refresh token. Blocking.
pub fn open(p: &ConnectionProfile, secret: Option<&str>, steps: Option<&mut Vec<TestStep>>) -> Result<Dropbox, OpenError> {
    open_at(&places(), p, secret, steps)
}

fn open_at(at: &Places, p: &ConnectionProfile, secret: Option<&str>, steps: Option<&mut Vec<TestStep>>) -> Result<Dropbox, OpenError> {
    let mut steps = Steps::new(steps);
    let tokens = crate::cloud::resume(&at.app, "dropbox", secret, &mut steps)?;
    let failed = |e: io::Error| OpenError::Failed(NexusError::new(ErrorKind::ConnectionFailed, format!("Could not open Dropbox: {e}.")).op("connect").provider("dropbox"));
    let mut d = Dropbox { base: Base::new("dropbox", p, &at.app, tokens), api: Arc::new(oauth::http(&at.api).map_err(failed)?), content: Arc::new(oauth::http(&at.content).map_err(failed)?) };
    let v = d.ask("users/get_current_account", Value::Null).inspect_err(|e| steps.add("Open Dropbox", false, &e.to_string())).map_err(failed)?;
    d.base.belongs_to(&v["account_id"], [&v["email"], &v["name"]["display_name"]]);
    steps.add("Open Dropbox", true, "Opened your files");
    Ok(d)
}

fn capabilities() -> CapabilitySet {
    CapabilitySet::from_fn(|c| match c {
        Capability::ListDirectory | Capability::MetadataRetrieval | Capability::CreateDirectory | Capability::Rename | Capability::QuotaInformation => Support::Native,
        // "Native" means recoverable: Dropbox keeps deleted files for a while.
        Capability::Delete => Support::Native,
        Capability::Copy => Support::managed("Through the NEXUS transfer queue. A file appears only once all of it has arrived, and Dropbox's checksum of it is compared."),
        Capability::Move => Support::managed("Instant within Dropbox. To other storage NEXUS copies, verifies, then deletes the original, which can be restored on the Dropbox website."),
        Capability::Upload | Capability::Download => Support::managed("Copy or move between Dropbox and other storage through the transfer queue."),
        Capability::AtomicOperations => Support::managed("A file is replaced in one step. Dropbox itself refuses if someone changed the file meanwhile."),
        Capability::ServerSideCopy => Support::managed("Moves happen inside Dropbox. Copies pass through this PC."),
        Capability::FileWatching => Support::managed("NEXUS re-reads an open folder every 30 seconds."),
        Capability::VersionHistory => Support::planned("Dropbox keeps earlier versions; for now they are only on its website."),
        Capability::ReadFile | Capability::FilePreview => Support::managed("Previews read up to 256 KB of text, or an image of up to 20 MB, from Dropbox."),
        Capability::WriteFile => Support::managed("Edit with an editor of your choice: NEXUS downloads the file, watches it, and uploads every save, with a warning if the file in Dropbox changed meanwhile."),
        Capability::Permissions => Support::unsupported("Sharing is managed on the Dropbox website."),
        Capability::SymbolicLinks => Support::managed("Links stored in Dropbox are shown, never followed."),
        Capability::Checksums => Support::managed("SHA-256, SHA-512, SHA-1 and MD5 in Properties, computed by reading the file from Dropbox."),
        Capability::Search => Support::managed("Search by name or by text inside files, in a folder and every folder inside it; every file searched for text is read over the connection."),
        Capability::RecursiveScan => Support::managed("Analyze storage lists every folder over the connection (large trees take a while); finding duplicates reads the candidate files."),
        Capability::MetadataModification => Support::managed("Files you copy to Dropbox keep their date."),
        Capability::ResumableTransfers => Support::managed("Downloads continue where they stopped. Uploads go in parts and survive short interruptions, but an upload that fails starts that file again."),
    })
}
