//! OneDrive (personal accounts) through Microsoft Graph.
//!
//! Paths are `/folder/file` from the top of the drive; like on Windows, upper and lower case
//! are the same. Deleting puts items into OneDrive's own recycle bin.
//!
//! An upload stays open, its last part unsent, until the transfer engine renames the
//! temporary file into place. The file then appears complete under its real name, keeps its
//! sharing links, and OneDrive's checksum of it is compared.

mod hash;
#[cfg(test)]
mod test_server;
#[cfg(test)]
mod tests;

use crate::db::ConnectionProfile;
use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::oauth::{self, Account, App, Refused};
use crate::ops::{DeleteFailure, DeleteReport};
use crate::providers::capabilities::{Capability, CapabilitySet, Support};
use crate::providers::{Entry, EntryKind, Listing, ProviderInfo, ProviderKind, Space, StorageProvider};
use crate::server::{OpenError, Server};
use crate::sftp::provider::{base_name, join, normalize, parent, validate_name};
use crate::sftp::session::TestStep;
use crate::transfer::vfs::{VKind, VStat, VWrite, Vfs};
use crate::web::{Answer, Failure, Http};
use async_trait::async_trait;
use hash::QuickXor;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, ErrorKind as K, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::Url;

/// NEXUS' registration with Microsoft, made by the project's owner. It is not a secret.
/// Empty until then; OneDrive is not offered without it.
pub const CLIENT_ID: &str = match option_env!("NEXUS_ONEDRIVE_CLIENT_ID") {
    Some(id) => id,
    None => "",
};

/// Parts must be a multiple of 320 KiB.
const PART: usize = 32 * 320 * 1024;
const ANSWER_LIMIT: u64 = 32 << 20;
const MOST_ITEMS: usize = 500_000;
const FIELDS: &str = "$select=id,name,size,file,folder,package,remoteItem,fileSystemInfo,lastModifiedDateTime";

/// Where the services are; tests put their own here.
#[derive(Clone)]
pub struct Places {
    pub app: App,
    /// The address of the drive.
    pub drive: Url,
}

pub fn places() -> Places {
    let url = |s: &str| Url::parse(s).expect("a fixed address");
    Places {
        app: App {
            service: "Microsoft",
            client_id: CLIENT_ID.into(),
            authorize: url("https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize"),
            token: url("https://login.microsoftonline.com/consumers/oauth2/v2.0/token"),
            scope: "Files.ReadWrite offline_access",
        },
        drive: url("https://graph.microsoft.com/v1.0/me/drive"),
    }
}

pub fn provider_id(id: i64) -> String {
    format!("onedrive:{id}")
}

pub struct OneDrive {
    pub pid: String,
    pub name: String,
    http: Arc<Http>,
    drive: Url,
    account: Account,
    /// The account's name, and the drive's id.
    who: String,
    id: String,
    /// The folder to show first.
    start: String,
    held: Mutex<HashMap<String, Held>>,
}

// ---- Items ----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Item {
    id: String,
    name: String,
    kind: VKind,
    size: u64,
    modified: Option<i64>,
    children: Option<u64>,
    hash: Option<String>,
}

fn bad() -> io::Error {
    io::Error::new(K::InvalidData, "OneDrive's answer could not be read")
}

/// `2024-02-29T10:20:30.5Z`
fn time(v: &Value) -> Option<i64> {
    let digits: String = v.as_str()?.split('.').next()?.chars().filter(char::is_ascii_digit).collect();
    crate::ftp::listing::from_stamp(&digits)
}

fn written(ms: i64) -> String {
    let s = crate::ftp::listing::stamp(ms);
    format!("{}-{}-{}T{}:{}:{}Z", &s[..4], &s[4..6], &s[6..8], &s[8..10], &s[10..12], &s[12..14])
}

fn item(v: &Value) -> io::Result<Item> {
    let has = |k: &str| !v[k].is_null();
    let kind = match () {
        // Someone else's folder or file, shown here through a shortcut. Its contents are in
        // another drive, which paths don't reach.
        _ if has("remoteItem") => VKind::Link,
        _ if has("folder") => VKind::Dir,
        _ if has("file") => VKind::File,
        _ => VKind::Other,
    };
    let size = v["size"].as_u64();
    if kind == VKind::File && size.is_none() {
        return Err(bad());
    }
    Ok(Item {
        id: v["id"].as_str().ok_or_else(bad)?.into(),
        name: v["name"].as_str().ok_or_else(bad)?.into(),
        kind,
        size: if kind == VKind::Dir { 0 } else { size.unwrap_or(0) },
        modified: time(&v["fileSystemInfo"]["lastModifiedDateTime"]).or_else(|| time(&v["lastModifiedDateTime"])),
        children: v["folder"]["childCount"].as_u64(),
        hash: v["file"]["hashes"]["quickXorHash"].as_str().map(Into::into),
    })
}

fn is_failure(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|x| x.is::<Failure>())
}
fn missing() -> io::Error {
    io::Error::new(K::NotFound, "It no longer exists in OneDrive")
}
fn taken() -> io::Error {
    io::Error::new(K::AlreadyExists, "An item with this name already exists")
}
fn no_link() -> io::Error {
    io::Error::new(K::Unsupported, "This is a shortcut to something another person shared. Open it on the OneDrive website")
}

struct Refusal {
    status: u16,
    code: String,
}

impl Refusal {
    fn read(a: Answer) -> Self {
        let status = a.status;
        let v: Value = a.text(1 << 20).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { status, code: v["error"]["code"].as_str().unwrap_or("").chars().filter(char::is_ascii_alphanumeric).take(60).collect() }
    }

    fn error(&self) -> io::Error {
        let more = if self.code.is_empty() { format!("status {}", self.status) } else { self.code.clone() };
        let (kind, text) = match (self.code.as_str(), self.status) {
            (_, 401) => return oauth::signed_out(),
            ("quotaLimitReached", _) | (_, 507) => (K::StorageFull, "There is not enough space in OneDrive".into()),
            ("malwareDetected", _) => (K::PermissionDenied, "OneDrive found malware in this file and won't hand it out".into()),
            ("nameAlreadyExists", _) => return taken(),
            ("resourceLocked", _) | (_, 423) => (K::ResourceBusy, "The file is open or locked in OneDrive".into()),
            (_, 404 | 410) => return missing(),
            (_, 403) => (K::PermissionDenied, format!("OneDrive doesn't allow this ({more})")),
            (_, 409 | 412) => return taken(),
            (_, 400) => (K::InvalidInput, format!("OneDrive doesn't accept this, perhaps because of the name ({more})")),
            (_, 429 | 500 | 502 | 503 | 504 | 509) => (K::Other, format!("OneDrive is busy or not available right now ({more})")),
            _ => (K::Other, format!("OneDrive reported a problem ({more})")),
        };
        io::Error::new(kind, text)
    }
}

/// How long to wait before the next try. OneDrive says how long when it is too busy.
fn pause(a: &Answer, tries: u64) -> Duration {
    let asked = a.named("Retry-After").and_then(|v| v.trim().parse().ok()).unwrap_or(tries * tries);
    if cfg!(test) {
        Duration::from_millis(asked.min(20))
    } else {
        Duration::from_secs(asked.clamp(1, 60))
    }
}
const BUSY: [u16; 6] = [429, 500, 502, 503, 504, 509];

impl OneDrive {
    /// `path` with what follows it, as a request's address.
    fn at(&self, path: &str, then: &str) -> String {
        let names: Vec<_> = path.split('/').filter(|n| !n.is_empty()).map(crate::webdav::encode).collect();
        let base = self.drive.path();
        match (names.is_empty(), then.is_empty()) {
            (true, _) => format!("{base}/root{then}"),
            (_, true) => format!("{base}/root:/{}", names.join("/")),
            _ => format!("{base}/root:/{}:{then}", names.join("/")),
        }
    }

    fn send(&self, method: &str, target: &str, body: Option<&Value>) -> io::Result<Result<Answer, Refusal>> {
        let text = body.map(Value::to_string).unwrap_or_default();
        let mut refused = None;
        let mut tries = 0;
        loop {
            tries += 1;
            let token = self.account.token(refused.as_ref().map(|t: &zeroize::Zeroizing<String>| t.as_str()))?;
            let auth = zeroize::Zeroizing::new(format!("Bearer {}", token.as_str()));
            let mut h = vec![("Authorization", auth.as_str()), ("Accept", "application/json")];
            if body.is_some() {
                h.push(("Content-Type", "application/json"));
            }
            let a = self.http.call(method, target, &h, text.as_bytes())?;
            match a.status {
                200..=399 => return Ok(Ok(a)),
                401 if refused.is_none() => refused = Some(token),
                s if BUSY.contains(&s) && tries < 4 => std::thread::sleep(pause(&a, tries)),
                _ => return Ok(Err(Refusal::read(a))),
            }
        }
    }

    fn ask(&self, method: &str, target: &str, body: Option<&Value>) -> io::Result<Value> {
        let a = self.send(method, target, body)?.map_err(|r| r.error())?;
        serde_json::from_str(&a.text(ANSWER_LIMIT)?).map_err(|_| bad())
    }

    fn item(&self, path: &str) -> io::Result<Option<Item>> {
        match self.send("GET", &format!("{}?{FIELDS}", self.at(path, "")), None)? {
            Ok(a) => item(&serde_json::from_str(&a.text(ANSWER_LIMIT)?).map_err(|_| bad())?).map(Some),
            Err(r) if r.status == 404 => Ok(None),
            Err(r) => Err(r.error()),
        }
    }

    /// The items of a folder that have names safe to use in a path, and how many haven't.
    fn items(&self, path: &str) -> io::Result<(Vec<Item>, u32)> {
        let (mut all, mut skipped) = (vec![], 0);
        let mut next = Some(format!("{}?{FIELDS}&$top=200", self.at(path, "/children")));
        while let Some(target) = next {
            let v = self.ask("GET", &target, None).map_err(|e| {
                // OneDrive answers "not found" for the children of a file, too.
                match (e.kind(), self.item(path)) {
                    (K::NotFound, Ok(Some(i))) if i.kind == VKind::Link => no_link(),
                    (K::NotFound, Ok(Some(i))) if i.kind != VKind::Dir => io::Error::new(K::NotADirectory, "It is not a folder"),
                    _ => e,
                }
            })?;
            for x in v["value"].as_array().ok_or_else(bad)? {
                let i = item(x)?;
                if validate_name(&i.name).is_ok() && !i.name.contains(char::is_control) {
                    all.push(i);
                } else {
                    skipped += 1;
                }
            }
            if all.len() > MOST_ITEMS {
                return Err(io::Error::new(K::FileTooLarge, "The folder has too many items to list"));
            }
            next = match v["@odata.nextLink"].as_str() {
                None => None,
                Some(link) => {
                    // The token must not go to another server.
                    let u = Url::parse(link).map_err(|_| bad())?;
                    if u.origin() != self.drive.origin() {
                        return Err(bad());
                    }
                    Some(format!("{}?{}", u.path(), u.query().unwrap_or("")))
                }
            };
        }
        // A file is an "empty folder" to some answers; make sure before showing nothing.
        if all.is_empty() && skipped == 0 && path != "/" {
            match self.item(path)?.ok_or_else(missing)?.kind {
                VKind::Dir => {}
                VKind::Link => return Err(no_link()),
                _ => return Err(io::Error::new(K::NotADirectory, "It is not a folder")),
            }
        }
        Ok((all, skipped))
    }

    // ---- Changes ----

    fn make_dir(&self, path: &str) -> io::Result<()> {
        let (dir, name) = (parent(path).ok_or_else(taken)?, base_name(path).ok_or_else(taken)?);
        let body = json!({ "name": name, "folder": {}, "@microsoft.graph.conflictBehavior": "fail" });
        self.ask("POST", &self.at(&dir, "/children"), Some(&body)).map(drop)
    }

    fn put_at(&self, id: &str, folder: &str, name: &str) -> io::Result<()> {
        let target = format!("{}/items/{}", self.drive.path(), crate::webdav::encode(id));
        let body = json!({ "name": name, "parentReference": { "id": folder }, "@microsoft.graph.conflictBehavior": "fail" });
        self.ask("PATCH", &target, Some(&body)).map(drop)
    }

    fn relocate(&self, from: &str, to: &str, replace: bool) -> io::Result<()> {
        let fixed = || io::Error::new(K::InvalidInput, "The top of OneDrive can't be moved");
        let (dir, name) = (parent(to).ok_or_else(fixed)?, base_name(to).ok_or_else(fixed)?);
        parent(from).ok_or_else(fixed)?;
        let it = self.item(from)?.ok_or_else(missing)?;
        let there = self.item(to)?.filter(|t| t.id != it.id);
        if there.as_ref().is_some_and(|t| !replace || t.kind != VKind::File || it.kind != VKind::File) {
            return Err(taken());
        }
        let folder = self.item(&dir)?.filter(|d| d.kind == VKind::Dir).ok_or_else(missing)?;
        let Some(old) = there else { return self.put_at(&it.id, &folder.id, &name) };
        // Set the old file aside first, so that a failure leaves one of the two in place.
        self.put_at(&old.id, &folder.id, &format!("{name}.nexus-old"))?;
        if let Err(e) = self.put_at(&it.id, &folder.id, &name) {
            let _ = self.put_at(&old.id, &folder.id, &name);
            return Err(e);
        }
        // Into the recycle bin.
        self.erase(&old.id)
    }

    fn erase(&self, id: &str) -> io::Result<()> {
        self.send("DELETE", &format!("{}/items/{}", self.drive.path(), crate::webdav::encode(id)), None)?.map(drop).map_err(|r| r.error())
    }

    /// Delete the item at `path` if it is what the caller thinks.
    fn remove(&self, path: &str, ok: impl Fn(&Item) -> io::Result<()>) -> io::Result<()> {
        if path == "/" {
            return Err(io::Error::new(K::InvalidInput, "The top of OneDrive can't be deleted"));
        }
        let i = self.item(path)?.ok_or_else(missing)?;
        ok(&i)?;
        self.erase(&i.id)
    }

    fn read(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let a = self.send("GET", &self.at(path, "/content"), None)?.map_err(|r| r.error())?;
        let url = a.location().and_then(|l| Url::parse(&l).ok()).ok_or_else(bad)?;
        // The address itself is the permission, so it must be encrypted, and it needs no token.
        let there = self.beside(&url)?;
        let range = format!("bytes={offset}-");
        let headers = [("Range", range.as_str())];
        let a = there.call("GET", &rest(&url), if offset > 0 { &headers } else { &[] }, &[])?;
        match a.status {
            200 if offset == 0 => Ok(Box::new(a)),
            206 if a.content_range().is_some_and(|r| r.trim().starts_with(&format!("bytes {offset}-"))) => Ok(Box::new(a)),
            206 => Err(io::Error::new(K::InvalidData, "OneDrive sent a different part of the file than was asked for")),
            200 => crate::webdav::skip_to(Box::new(a), offset),
            416 => crate::webdav::skip_to(self.read(path, 0)?, offset),
            _ => Err(Refusal::read(a).error()),
        }
    }

    /// The server a download or upload address points to.
    fn beside(&self, url: &Url) -> io::Result<Arc<Http>> {
        if url.scheme() != self.drive.scheme() {
            return Err(io::Error::new(K::InvalidData, "OneDrive gave an address without encryption, which was not used"));
        }
        oauth::http(url).map(Arc::new)
    }
}

fn rest(u: &Url) -> String {
    match u.query() {
        Some(q) => format!("{}?{q}", u.path()),
        None => u.path().into(),
    }
}

// ---- Uploads ----------------------------------------------------------------------------

/// All of a file but its last part, which waits here.
struct Held {
    dst: String,
    size: u64,
    mtime: Option<i64>,
    last: Vec<u8>,
    hash: String,
    /// `None` for an empty file, which can't be sent in parts.
    session: Option<Session>,
    /// Whether something was at `dst` when the upload began.
    existed: bool,
}

struct Session {
    http: Arc<Http>,
    target: String,
    size: u64,
}

enum Sent {
    More,
    Done(Value),
}

impl Session {
    /// Send the part that starts at `at`. Broken connections are continued where they broke.
    fn part(&self, at: u64, data: &[u8]) -> io::Result<Sent> {
        let end = at + data.len() as u64;
        let mut from = at;
        let mut tries = 0;
        loop {
            tries += 1;
            let r = self.once(from, &data[(from - at) as usize..]);
            let (problem, wait) = match r {
                Ok(a) if a.status == 202 => return Ok(Sent::More),
                Ok(a) if matches!(a.status, 200 | 201) => return Ok(Sent::Done(serde_json::from_str(&a.text(1 << 20)?).map_err(|_| bad())?)),
                Ok(a) if BUSY.contains(&a.status) || a.status == 416 => {
                    let wait = pause(&a, tries);
                    (Refusal::read(a).error(), wait)
                }
                Ok(a) if a.status == 404 => return Err(io::Error::other("OneDrive has given up this upload")),
                Ok(a) => return Err(Refusal::read(a).error()),
                Err(e) => (e, Duration::from_millis(if cfg!(test) { 5 } else { 1000 * tries * tries })),
            };
            if tries >= 5 {
                return Err(problem);
            }
            std::thread::sleep(wait);
            // How much has arrived?
            if let Some(next) = self.expected() {
                if next == end && end < self.size {
                    return Ok(Sent::More);
                }
                if !(at..end).contains(&next) {
                    return Err(problem);
                }
                from = next;
            }
        }
    }

    fn once(&self, at: u64, data: &[u8]) -> io::Result<Answer> {
        let range = format!("bytes {at}-{}/{}", at + data.len() as u64 - 1, self.size);
        let mut up = self.http.upload(&self.target, data.len() as u64, &[("Content-Range", &range)])?;
        for piece in data.chunks(64 << 10) {
            if let Err(e) = up.write_all(piece) {
                return up.refused().filter(|a| a.status >= 300).ok_or(e);
            }
        }
        up.answer()
    }

    fn expected(&self) -> Option<u64> {
        let a = self.http.call("GET", &self.target, &[], &[]).ok().filter(|a| a.status == 200)?;
        let v: Value = serde_json::from_str(&a.text(1 << 20).ok()?).ok()?;
        v["nextExpectedRanges"][0].as_str()?.split('-').next()?.parse().ok()
    }

    fn give_up(&self) {
        let _ = self.http.call("DELETE", &self.target, &[], &[]);
    }
}

struct Sending {
    drive: Arc<OneDrive>,
    tmp: Option<String>,
    held: Option<Held>,
    sent: u64,
    hash: QuickXor,
}

impl Write for Sending {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let h = self.held.as_mut().ok_or_else(|| io::Error::other("the upload has ended"))?;
        if self.sent + (h.last.len() + data.len()) as u64 > h.size {
            return Err(io::Error::new(K::InvalidData, "The file became longer while it was being sent"));
        }
        if h.last.len() == PART && !data.is_empty() {
            match h.session.as_ref().map(|s| s.part(self.sent, &h.last)) {
                Some(Ok(Sent::More)) => {}
                Some(Err(e)) => return Err(e),
                _ => return Err(io::Error::other("OneDrive ended the upload too early")),
            }
            self.sent += h.last.len() as u64;
            h.last.clear();
        }
        let n = data.len().min(PART - h.last.len());
        h.last.extend_from_slice(&data[..n]);
        self.hash.update(&data[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl VWrite for Sending {
    fn finish(mut self: Box<Self>, _modified: Option<i64>) -> io::Result<()> {
        if self.held.as_ref().is_none_or(|h| self.sent + h.last.len() as u64 != h.size) {
            return Err(io::Error::new(K::UnexpectedEof, "The file became shorter while it was being sent"));
        }
        let mut h = self.held.take().ok_or_else(bad)?;
        h.hash = self.hash.text();
        match self.tmp.take() {
            Some(t) => {
                let old = self.drive.held.lock().unwrap().insert(t, h);
                old.and_then(|h| h.session).iter().for_each(Session::give_up);
                Ok(())
            }
            None => self.drive.settle(h, true),
        }
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        self.held.take().and_then(|h| h.session).iter().for_each(Session::give_up);
    }
}

impl OneDrive {
    fn begin(self: &Arc<Self>, tmp: Option<&str>, dst: &str, size: u64, mtime: Option<i64>) -> io::Result<Box<dyn VWrite>> {
        let mtime = mtime.filter(|m| *m > 0);
        let existed = match self.item(dst)? {
            Some(i) if i.kind == VKind::File => true,
            Some(_) => return Err(taken()),
            None => false,
        };
        let session = if size == 0 {
            None
        } else {
            let mut about = json!({ "@microsoft.graph.conflictBehavior": if existed { "replace" } else { "fail" } });
            if let Some(m) = mtime {
                about["fileSystemInfo"] = json!({ "lastModifiedDateTime": written(m) });
            }
            let v = self.ask("POST", &self.at(dst, "/createUploadSession"), Some(&json!({ "item": about })))?;
            let url = v["uploadUrl"].as_str().and_then(|u| Url::parse(u).ok()).ok_or_else(bad)?;
            Some(Session { http: self.beside(&url)?, target: rest(&url), size })
        };
        let held = Held { dst: dst.into(), size, mtime, last: vec![], hash: String::new(), session, existed };
        Ok(Box::new(Sending { drive: self.clone(), tmp: tmp.map(Into::into), held: Some(held), sent: 0, hash: QuickXor::new() }))
    }

    /// Finish a held upload under its real name, and compare what arrived.
    fn settle(&self, h: Held, replace: bool) -> io::Result<()> {
        let r = self.finish(&h, replace);
        if let (Err(_), Some(s)) = (&r, &h.session) {
            s.give_up();
        }
        r
    }

    fn finish(&self, h: &Held, replace: bool) -> io::Result<()> {
        if !replace && self.item(&h.dst)?.is_some() {
            return Err(taken());
        }
        let made = match &h.session {
            None => {
                let how = if h.existed { "replace" } else { "fail" };
                let v = self.ask("PUT", &format!("{}?@microsoft.graph.conflictBehavior={how}", self.at(&h.dst, "/content")), None)?;
                let i = item(&v)?;
                if let Some(m) = h.mtime {
                    let body = json!({ "fileSystemInfo": { "lastModifiedDateTime": written(m) } });
                    self.ask("PATCH", &format!("{}/items/{}", self.drive.path(), crate::webdav::encode(&i.id)), Some(&body))?;
                }
                i
            }
            Some(s) => match s.part(h.size - h.last.len() as u64, &h.last) {
                Ok(Sent::Done(v)) => item(&v)?,
                Ok(Sent::More) => return Err(io::Error::other("OneDrive says part of the file is missing")),
                // The answer may have been lost after the file was stored.
                Err(e) => match self.item(&h.dst) {
                    Ok(Some(i)) if i.size == h.size && i.hash.as_deref() == Some(&h.hash) => i,
                    _ => return Err(e),
                },
            },
        };
        // Not every answer has the checksum yet.
        let made = if made.hash.is_none() && h.size > 0 { self.item(&h.dst)?.ok_or_else(missing)? } else { made };
        if made.size == h.size && made.hash.as_deref().is_none_or(|x| x == h.hash) {
            return Ok(());
        }
        if h.existed {
            Err(io::Error::other("OneDrive stored something different from what was sent. The earlier version is in the file's version history on the OneDrive website"))
        } else {
            let _ = self.erase(&made.id);
            Err(io::Error::other("OneDrive stored something different from what was sent, so it was removed again"))
        }
    }
}

// ---- Connecting ---------------------------------------------------------------------------

/// Continue a sign-in with its refresh token. Blocking.
pub fn open(p: &ConnectionProfile, secret: Option<&str>, steps: Option<&mut Vec<TestStep>>) -> Result<OneDrive, OpenError> {
    if CLIENT_ID.is_empty() {
        return Err(OpenError::Failed(not_offered()));
    }
    open_at(&places(), p, secret, steps)
}

pub fn not_offered() -> NexusError {
    NexusError::new(ErrorKind::Unsupported, "This version of NEXUS can't sign in to OneDrive.").op("connect").provider("onedrive")
}

fn open_at(at: &Places, p: &ConnectionProfile, secret: Option<&str>, mut steps: Option<&mut Vec<TestStep>>) -> Result<OneDrive, OpenError> {
    let mut t = Instant::now();
    let mut record = |name: &str, ok: bool, detail: String| {
        if let Some(v) = steps.as_deref_mut() {
            v.push(TestStep { name: name.into(), ok, detail, millis: t.elapsed().as_millis() as u64 });
        }
        t = Instant::now();
    };
    let Some(secret) = secret else { return Err(OpenError::NeedsSecret { rejected: false }) };
    let tokens = match at.app.renew(secret) {
        Ok(t) => t,
        Err(Refused::SignInAgain) => {
            record("Sign in", false, "The saved sign-in is no longer accepted".into());
            return Err(OpenError::NeedsSecret { rejected: true });
        }
        Err(Refused::Failed(e)) => {
            record("Sign in", false, e.message.clone());
            return Err(OpenError::Failed(e.provider("onedrive")));
        }
    };
    record("Sign in", true, "Microsoft accepted the sign-in".into());
    let failed = |e: io::Error| OpenError::Failed(NexusError::new(ErrorKind::ConnectionFailed, format!("Could not open OneDrive: {e}.")).op("connect").provider("onedrive"));
    let mut d = OneDrive {
        pid: provider_id(p.id),
        name: p.name.clone(),
        http: Arc::new(oauth::http(&at.drive).map_err(failed)?),
        drive: at.drive.clone(),
        account: Account::new(at.app.clone(), tokens),
        who: String::new(),
        id: String::new(),
        start: p.start_path.clone().unwrap_or_else(|| "/".into()),
        held: Mutex::new(HashMap::new()),
    };
    let v = d.ask("GET", &format!("{}?$select=id,owner", at.drive.path()), None).inspect_err(|e| record("Open OneDrive", false, e.to_string())).map_err(failed)?;
    let owner = &v["owner"]["user"];
    d.id = v["id"].as_str().unwrap_or("").into();
    d.who = owner["email"].as_str().or(owner["displayName"].as_str()).unwrap_or("").chars().filter(|c| !c.is_control()).take(200).collect();
    record("Open OneDrive", true, "Opened your files".into());
    Ok(d)
}

impl Server for OneDrive {
    fn pid(&self) -> &str {
        &self.pid
    }
    fn provider(self: Arc<Self>) -> Arc<dyn StorageProvider> {
        Arc::new(OneDriveProvider(self))
    }
    fn vfs(self: Arc<Self>) -> Arc<dyn Vfs> {
        Arc::new(OneDriveFs(self))
    }
    fn folders(&self) -> (String, String) {
        ("/".into(), self.start.clone())
    }
    fn account(&self) -> Option<&str> {
        Some(self.who.as_str()).filter(|w| !w.is_empty())
    }
    fn keep_secret(&self, save: Box<dyn Fn(&str) + Send + Sync>) {
        self.account.keep(save)
    }
}

// ---- StorageProvider ------------------------------------------------------------------------

fn capabilities() -> CapabilitySet {
    CapabilitySet::from_fn(|c| match c {
        Capability::ListDirectory | Capability::MetadataRetrieval | Capability::CreateDirectory | Capability::Rename | Capability::QuotaInformation => Support::Native,
        // "Native" means recoverable: OneDrive has a recycle bin.
        Capability::Delete => Support::Native,
        Capability::Copy => Support::managed("Through the NEXUS transfer queue. A file appears only once all of it has arrived, and OneDrive's checksum of it is compared."),
        Capability::Move => Support::managed("Instant within OneDrive. To other storage NEXUS copies, verifies, then moves the original to OneDrive's recycle bin."),
        Capability::Upload | Capability::Download => Support::managed("Copy or move between OneDrive and other storage through the transfer queue."),
        Capability::AtomicOperations => Support::managed("A file is replaced in one step and keeps its sharing links. OneDrive itself refuses to replace a file that appeared meanwhile."),
        Capability::ServerSideCopy => Support::managed("Moves happen inside OneDrive. Copies pass through this PC."),
        Capability::FileWatching => Support::managed("NEXUS re-reads an open folder every 30 seconds."),
        Capability::VersionHistory => Support::planned("OneDrive keeps earlier versions; for now they are only on its website."),
        Capability::ReadFile | Capability::FilePreview => Support::managed("Previews read up to 256 KB of text, or an image of up to 20 MB, from OneDrive."),
        Capability::WriteFile => Support::managed("Edit with an editor of your choice: NEXUS downloads the file, watches it, and uploads every save, with a warning if the file in OneDrive changed meanwhile."),
        Capability::Permissions => Support::unsupported("Sharing is managed on the OneDrive website."),
        Capability::SymbolicLinks => Support::managed("Folders others shared with you are shown as links. NEXUS doesn't open them yet."),
        Capability::Checksums => Support::managed("SHA-256, SHA-512, SHA-1 and MD5 in Properties, computed by reading the file from OneDrive."),
        Capability::Search => Support::managed("Search by name or by text inside files, in a folder and every folder inside it; every file searched for text is read over the connection."),
        Capability::RecursiveScan => Support::managed("Analyze storage lists every folder over the connection (large trees take a while); finding duplicates reads the candidate files."),
        Capability::MetadataModification => Support::managed("Files you copy to OneDrive keep their date."),
        Capability::ResumableTransfers => Support::managed("Downloads continue where they stopped. Uploads go in parts and survive short interruptions, but an upload that fails starts that file again."),
    })
}

fn entry(path: &str, i: &Item) -> Entry {
    let dir = i.kind == VKind::Dir;
    Entry {
        name: if path == "/" { "/".into() } else { i.name.clone() },
        path: path.to_string(),
        kind: match i.kind {
            VKind::Dir => EntryKind::Directory,
            VKind::File => EntryKind::File,
            VKind::Link => EntryKind::Link,
            VKind::Other => EntryKind::Other,
        },
        link_target_kind: None,
        size: (i.kind == VKind::File).then_some(i.size),
        modified: i.modified,
        created: None,
        extension: (!dir).then(|| i.name.rfind('.').filter(|at| *at > 0).map(|at| i.name[at + 1..].to_lowercase())).flatten(),
        hidden: i.name.starts_with('.'),
        system: false,
        readonly: false,
        online_only: false,
    }
}

pub struct OneDriveProvider(pub Arc<OneDrive>);

impl OneDriveProvider {
    async fn run<T: Send + 'static>(&self, op: &str, path: &str, f: impl FnOnce(&OneDrive) -> io::Result<T> + Send + 'static) -> NexusResult<T> {
        let c = self.0.clone();
        let r = tokio::task::spawn_blocking(move || f(&c)).await.map_err(|e| NexusError::new(ErrorKind::Internal, "The request failed unexpectedly.").with_detail(e.to_string()).op(op))?;
        r.map_err(|e| {
            let n = if is_failure(&e) || e.kind() == K::ConnectionAborted {
                let kind = if e.kind() == K::TimedOut { ErrorKind::Timeout } else { ErrorKind::Unavailable };
                NexusError::new(kind, format!("{}: {e}.", self.0.name)).hint("Check your network, then try again.")
            } else if e.to_string().starts_with("You are signed out") {
                NexusError::new(ErrorKind::AuthenticationFailed, format!("{e}."))
            } else if matches!(e.kind(), K::Unsupported | K::ResourceBusy | K::InvalidInput) {
                NexusError::new(if e.kind() == K::Unsupported { ErrorKind::Unsupported } else { ErrorKind::Io }, format!("{e}."))
            } else {
                NexusError::from_io(&e, path)
            };
            n.op(op).provider(&self.0.pid)
        })
    }
}

#[async_trait]
impl StorageProvider for OneDriveProvider {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: self.0.pid.clone(), kind: ProviderKind::Cloud, display_name: self.0.name.clone() }
    }

    async fn capabilities(&self, _path: &str) -> NexusResult<CapabilitySet> {
        Ok(capabilities())
    }

    async fn list_dir(&self, path: &str) -> NexusResult<Listing> {
        let path = normalize(path)?;
        let p = path.clone();
        let (items, skipped) = self.run("list_directory", &path, move |c| c.items(&p)).await?;
        let entries = items.iter().map(|i| entry(&join(&path, &i.name), i)).collect();
        Ok(Listing { provider_id: self.0.pid.clone(), parent: parent(&path), path, entries, skipped })
    }

    async fn stat(&self, path: &str) -> NexusResult<Entry> {
        let path = normalize(path)?;
        let p = path.clone();
        let i = self.run("stat", &path, move |c| c.item(&p)).await?;
        let i = i.ok_or_else(|| NexusError::new(ErrorKind::NotFound, format!("\"{path}\" was not found in OneDrive.")).op("stat"))?;
        Ok(entry(&path, &i))
    }

    async fn create_dir(&self, parent_dir: &str, name: &str) -> NexusResult<Entry> {
        validate_name(name)?;
        let path = join(&normalize(parent_dir)?, name.trim());
        let p = path.clone();
        self.run("create_folder", name.trim(), move |c| c.make_dir(&p)).await?;
        self.stat(&path).await
    }

    async fn rename(&self, path: &str, new_name: &str) -> NexusResult<Entry> {
        validate_name(new_name)?;
        let path = normalize(path)?;
        let dir = parent(&path).ok_or_else(|| NexusError::new(ErrorKind::InvalidPath, "The top of OneDrive can't be renamed.").op("rename"))?;
        let to = join(&dir, new_name.trim());
        if to != path {
            let (a, b) = (path.clone(), to.clone());
            self.run("rename", new_name.trim(), move |c| c.relocate(&a, &b, false)).await?;
        }
        self.stat(&to).await
    }

    async fn delete(&self, paths: Vec<String>, permanent: bool) -> NexusResult<DeleteReport> {
        if permanent {
            return Err(NexusError::new(ErrorKind::Unsupported, "NEXUS can only move items to OneDrive's recycle bin, not delete them permanently.").op("delete").provider(&self.0.pid).hint("Delete without Shift. You can empty the recycle bin on the OneDrive website."));
        }
        let mut report = DeleteReport { deleted: vec![], failed: vec![], recycled: true };
        for p in paths {
            let r = match normalize(&p) {
                Ok(q) => self.run("delete", &p, move |c| c.remove(&q, |_| Ok(()))).await,
                Err(e) => Err(e),
            };
            match r {
                Ok(()) => report.deleted.push(p),
                Err(e) => report.failed.push(DeleteFailure { path: p, message: e.message }),
            }
        }
        Ok(report)
    }

    async fn space(&self, path: &str) -> NexusResult<Option<Space>> {
        let v = self.run("space", path, |c| c.ask("GET", &format!("{}?$select=quota", c.drive.path()), None)).await?;
        let q = &v["quota"];
        Ok(q["total"].as_u64().zip(q["remaining"].as_u64()).filter(|x| x.0 > 0).map(|(total_bytes, free_bytes)| Space { total_bytes, free_bytes }))
    }
}

// ---- Vfs (for the transfer engine) ------------------------------------------------------------

pub struct OneDriveFs(pub Arc<OneDrive>);

fn vstat(i: &Item) -> VStat {
    VStat { kind: i.kind, size: i.size, modified: i.modified }
}

impl Vfs for OneDriveFs {
    fn provider_id(&self) -> &str {
        &self.0.pid
    }
    fn join(&self, dir: &str, name: &str) -> String {
        join(dir, name)
    }
    fn file_name(&self, path: &str) -> Option<String> {
        base_name(path)
    }
    fn parent(&self, path: &str) -> Option<String> {
        parent(path)
    }
    fn same_path(&self, a: &str, b: &str) -> bool {
        a.trim_end_matches('/').to_lowercase() == b.trim_end_matches('/').to_lowercase()
    }
    fn is_within(&self, path: &str, ancestor: &str) -> bool {
        self.same_path(path, ancestor) || path.to_lowercase().starts_with(&format!("{}/", ancestor.trim_end_matches('/').to_lowercase()))
    }
    fn normalize(&self, path: &str) -> io::Result<String> {
        normalize(path).map_err(|e| io::Error::new(K::InvalidInput, e.message))
    }
    fn can_rename(&self, _from: &str, _to: &str) -> bool {
        true
    }
    fn lstat(&self, path: &str) -> io::Result<Option<VStat>> {
        if let Some(h) = self.0.held.lock().unwrap().get(path) {
            return Ok(Some(VStat { kind: VKind::File, size: h.size, modified: h.mtime }));
        }
        Ok(self.0.item(path)?.as_ref().map(vstat))
    }
    fn list(&self, path: &str) -> io::Result<Vec<(String, VStat)>> {
        Ok(self.0.items(path)?.0.iter().map(|i| (i.name.clone(), vstat(i))).collect())
    }
    fn mkdir_all(&self, path: &str) -> io::Result<()> {
        let mut need = vec![];
        let mut cur = path.to_string();
        loop {
            match self.0.item(&cur)? {
                Some(i) if i.kind == VKind::Dir => break,
                Some(_) => return Err(io::Error::new(K::AlreadyExists, format!("\"{cur}\" exists and is not a folder."))),
                None => {
                    let up = parent(&cur).ok_or_else(missing)?;
                    need.push(std::mem::replace(&mut cur, up));
                }
            }
        }
        for p in need.iter().rev() {
            match self.0.make_dir(p) {
                // Two transfers can need the same folder.
                Err(e) if e.kind() == K::AlreadyExists && matches!(self.0.item(p), Ok(Some(i)) if i.kind == VKind::Dir) => {}
                r => r?,
            }
        }
        Ok(())
    }
    fn rename(&self, from: &str, to: &str, replace: bool) -> io::Result<()> {
        let held = self.0.held.lock().unwrap().remove(from);
        match held {
            Some(h) if h.dst == to => self.0.settle(h, replace),
            Some(h) => {
                h.session.iter().for_each(Session::give_up);
                Err(io::Error::other("The upload was meant for another name"))
            }
            None => self.0.relocate(from, to, replace),
        }
    }
    fn remove_file(&self, path: &str) -> io::Result<()> {
        let held = self.0.held.lock().unwrap().remove(path);
        if let Some(h) = held {
            h.session.iter().for_each(Session::give_up);
            return Ok(());
        }
        self.0.remove(path, |i| if i.kind == VKind::Dir { Err(io::Error::new(K::IsADirectory, "It is a folder")) } else { Ok(()) })
    }
    fn remove_dir(&self, path: &str) -> io::Result<()> {
        self.0.remove(path, |i| match (i.kind, i.children) {
            (VKind::Dir, Some(0)) => Ok(()),
            (VKind::Dir, _) => Err(io::Error::new(K::DirectoryNotEmpty, "The folder is not empty")),
            _ => Err(io::Error::new(K::NotADirectory, "It is not a folder")),
        })
    }
    fn open_read(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        self.0.read(path, 0)
    }
    fn open_read_at(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        self.0.read(path, offset)
    }
    fn can_append(&self) -> bool {
        false
    }
    fn holds_uploads(&self) -> bool {
        true
    }
    fn identity(&self, path: &str) -> Option<String> {
        (!self.0.id.is_empty()).then(|| format!("onedrive/{}{}", self.0.id, path.to_lowercase()))
    }
    fn create(&self, _path: &str) -> io::Result<Box<dyn VWrite>> {
        Err(io::Error::new(K::Unsupported, "an upload needs the file's size"))
    }
    fn create_sized(&self, path: &str, size: u64, modified: Option<i64>) -> io::Result<Box<dyn VWrite>> {
        self.0.begin(None, path, size, modified)
    }
    fn create_for(&self, tmp: &str, dst: &str, size: u64, modified: Option<i64>) -> io::Result<Box<dyn VWrite>> {
        self.0.begin(Some(tmp), dst, size, modified)
    }
}
