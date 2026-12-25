//! Google Drive ("My Drive") through the Drive API, version 3.
//!
//! Google knows items by id, not by path, and lets several items in a folder have the same
//! name. NEXUS finds a path's items name by name. Items that share a name are shown with part
//! of their id, as in `Report [x7Kq2pAb].pdf`; the plain name then means none of them, so that
//! NEXUS never guesses. Google also never refuses a name that is taken: that is checked here,
//! as late as possible. Deleted items go to Google Drive's trash.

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
use crate::sftp::provider::{base_name, join, parent};
use crate::sftp::session::TestStep;
use crate::transfer::vfs::VKind;
use crate::web::{Answer, Http};
use crate::webdav::encode;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, ErrorKind as K, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::Url;

const NAME: &str = "Google Drive";
/// Parts must be a multiple of 256 KiB.
const PART: usize = 8 << 20;
const ANSWER_LIMIT: u64 = 32 << 20;
const FOLDER: &str = "application/vnd.google-apps.folder";
/// What Google can save its own documents as: the ending, and the type to ask for.
const EXPORTS: &[(&str, &str, &str)] = &[
    ("application/vnd.google-apps.document", ".docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("application/vnd.google-apps.spreadsheet", ".xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    ("application/vnd.google-apps.presentation", ".pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    ("application/vnd.google-apps.drawing", ".pdf", "application/pdf"),
];
/// Google itself stops at 10 MB.
const EXPORT_LIMIT: u64 = 64 << 20;
const FIELDS: &str = "id,name,mimeType,size,modifiedTime,md5Checksum,headRevisionId";
/// How long a folder's id is used without asking again.
const FRESH: Duration = Duration::from_secs(15);

/// Where the services are; tests put their own here.
#[derive(Clone)]
pub struct Places {
    pub app: App,
    pub api: Url,
}

pub fn places() -> Places {
    let url = |s: &str| Url::parse(s).expect("a fixed address");
    Places {
        app: App {
            service: "Google",
            client_id: crate::cloud::service("google_drive").map_or("", |s| s.client_id).into(),
            client_secret: crate::cloud::id(option_env!("NEXUS_GOOGLE_DRIVE_CLIENT_SECRET")).into(),
            local: "127.0.0.1",
            authorize: url("https://accounts.google.com/o/oauth2/v2/auth"),
            token: url("https://oauth2.googleapis.com/token"),
            scope: "https://www.googleapis.com/auth/drive",
            extra: &[],
            ports: &[0],
        },
        api: url("https://www.googleapis.com"),
    }
}

pub struct GoogleDrive {
    base: Base,
    http: Arc<Http>,
    api: Url,
    /// The id of the top folder.
    root: String,
    folders: Mutex<HashMap<String, (String, Instant)>>,
    /// Held while a folder is looked for and made: Google would make a second one.
    making: Mutex<()>,
}

// ---- Items and names ------------------------------------------------------------------------

fn item(v: &Value) -> io::Result<Item> {
    let get = |k: &str| v[k].as_str();
    let kind = match get("mimeType").unwrap_or("") {
        FOLDER => VKind::Dir,
        "application/vnd.google-apps.shortcut" => VKind::Link,
        // Docs, Sheets and so on have no contents that could be downloaded as they are.
        m if m.starts_with("application/vnd.google-apps.") => VKind::Other,
        _ => VKind::File,
    };
    let size = get("size").and_then(|s| s.parse().ok());
    if kind == VKind::File && size.is_none() {
        return Err(bad(NAME));
    }
    Ok(Item {
        id: get("id").ok_or_else(|| bad(NAME))?.into(),
        name: get("name").ok_or_else(|| bad(NAME))?.into(),
        kind,
        size: if kind == VKind::Dir { 0 } else { size.unwrap_or(0) },
        modified: time(&v["modifiedTime"]),
        children: None,
        hash: get("md5Checksum").map(Into::into),
        rev: get("headRevisionId").unwrap_or("").into(),
        saves_as: get("mimeType").and_then(|m| EXPORTS.iter().find(|e| e.0 == m)).map(|e| e.1),
    })
}

fn tail(id: &str) -> String {
    let c: Vec<char> = id.chars().collect();
    c[c.len().saturating_sub(8)..].iter().collect()
}

/// Where the ending starts; folders and names like ".git" have none.
fn ending(name: &str) -> usize {
    name.rfind('.').filter(|at| *at > 0).unwrap_or(name.len())
}

/// How an item is shown whose name others have, too.
fn marked(name: &str, id: &str) -> String {
    let at = ending(name);
    format!("{} [{}]{}", &name[..at], tail(id), &name[at..])
}

/// The name and the id's end that a shown name was made from.
fn unmarked(shown: &str) -> Option<(String, String)> {
    shown.rmatch_indices(" [").find_map(|(start, _)| {
        let end = start + shown[start..].find(']')?;
        let (name, id) = (format!("{}{}", &shown[..start], &shown[end + 1..]), &shown[start + 2..end]);
        (!id.is_empty() && !name.is_empty() && marked(&name, id) == shown).then(|| (name, id.into()))
    })
}

fn mark_same_names(items: &mut [Item]) {
    let mut count: HashMap<String, u32> = HashMap::new();
    for i in items.iter() {
        *count.entry(i.name.clone()).or_default() += 1;
    }
    for i in items.iter_mut().filter(|i| count[&i.name] > 1) {
        i.name = marked(&i.name, &i.id);
    }
}

fn unclear(name: &str) -> io::Error {
    io::Error::new(K::InvalidInput, format!("Google Drive has several items called \"{name}\" in this folder. Rename them first"))
}

// ---- Requests -------------------------------------------------------------------------------

struct Refusal {
    status: u16,
    reason: String,
    wait: Option<u64>,
}

impl Refusal {
    fn read(a: Answer) -> Self {
        let status = a.status;
        let wait = a.named("Retry-After").and_then(|v| v.trim().parse().ok());
        let v: Value = a.text(1 << 20).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let e = &v["error"];
        let reason = e["errors"][0]["reason"].as_str().or(e["status"].as_str()).unwrap_or("");
        Self { status, reason: reason.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(60).collect(), wait }
    }

    /// Too many requests: this one was not done, and may work in a moment.
    fn later(&self) -> bool {
        self.status == 429 || (self.status == 403 && matches!(self.reason.as_str(), "rateLimitExceeded" | "userRateLimitExceeded" | "sharingRateLimitExceeded"))
    }

    fn error(&self) -> io::Error {
        let more = if self.reason.is_empty() { format!("status {}", self.status) } else { self.reason.clone() };
        let (kind, text): (_, String) = match (self.reason.as_str(), self.status) {
            (_, 401) => return oauth::signed_out(),
            ("storageQuotaExceeded" | "teamDriveFileLimitExceeded", _) => (K::StorageFull, "There is not enough space in Google Drive".into()),
            ("cannotDownloadAbusiveFile", _) => (K::PermissionDenied, "Google considers this file harmful and won't hand it out".into()),
            ("exportSizeLimitExceeded", _) => (K::Unsupported, "This document is too large for Google to hand out as a file (more than 10 MB). Download it on the Google website".into()),
            ("fileNotDownloadable", _) => (K::Unsupported, "This exists only on the Google Drive website and can't be downloaded".into()),
            ("insufficientPermissions" | "ACCESS_TOKEN_SCOPE_INSUFFICIENT", _) => (K::PermissionDenied, "Google didn't give NEXUS permission for this. Disconnect, then connect and sign in again, and allow access to your files".into()),
            ("numChildrenInNonRootLimitExceeded", _) => (K::Other, "This Google Drive folder can't hold more items".into()),
            ("accessNotConfigured" | "SERVICE_DISABLED", _) => (K::PermissionDenied, "The Google Drive API isn't switched on for this version of NEXUS".into()),
            ("insufficientFilePermissions" | "cannotDownloadFile", _) => (K::PermissionDenied, "Google Drive doesn't allow you to do this with this item. It may belong to someone else".into()),
            (_, 404) => return missing(NAME),
            _ if self.later() || BUSY.contains(&self.status) => (K::Other, format!("Google Drive is busy or not available right now ({more})")),
            (_, 403) => (K::PermissionDenied, format!("Google Drive doesn't allow this ({more})")),
            _ => (K::Other, format!("Google Drive reported a problem ({more})")),
        };
        io::Error::new(kind, text)
    }
}

/// In a search, where names stand between single quotes.
fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

impl GoogleDrive {
    /// `again`: doing it twice does no harm, so it may be repeated after any failure.
    fn send(&self, method: &str, target: &str, headers: &[(&str, &str)], body: &[u8], again: bool) -> io::Result<Result<Answer, Refusal>> {
        let mut refused = None;
        let mut tries = 0;
        loop {
            tries += 1;
            let token = self.base.account.token(refused.as_ref().map(|t: &zeroize::Zeroizing<String>| t.as_str()))?;
            let auth = zeroize::Zeroizing::new(format!("Bearer {}", token.as_str()));
            let mut h = vec![("Authorization", auth.as_str())];
            h.extend_from_slice(headers);
            let a = self.http.call(method, target, &h, body)?;
            if (200..300).contains(&a.status) {
                return Ok(Ok(a));
            }
            if a.status == 401 && refused.is_none() {
                refused = Some(token);
                continue;
            }
            let r = Refusal::read(a);
            if tries < 6 && (r.later() || (again && BUSY.contains(&r.status))) {
                std::thread::sleep(wait(r.wait, tries));
                continue;
            }
            return Ok(Err(r));
        }
    }

    fn ask(&self, method: &str, target: &str, body: Option<&Value>, again: bool) -> io::Result<Value> {
        let text = body.map(Value::to_string).unwrap_or_default();
        let json = [("Content-Type", "application/json; charset=UTF-8")];
        let a = self.send(method, target, if body.is_some() { &json } else { &[] }, text.as_bytes(), again)?.map_err(|r| r.error())?;
        serde_json::from_str(&a.text(ANSWER_LIMIT)?).map_err(|_| bad(NAME))
    }

    /// Everything a search finds.
    fn search(&self, q: &str) -> io::Result<Vec<Item>> {
        let first = format!("/drive/v3/files?q={}&pageSize=1000&fields={}", encode(q), encode(&format!("nextPageToken,files({FIELDS})")));
        let mut target = first.clone();
        let mut all = vec![];
        loop {
            let v = self.ask("GET", &target, None, true)?;
            for x in v["files"].as_array().ok_or_else(|| bad(NAME))? {
                all.push(item(x)?);
            }
            if all.len() > MOST_ITEMS {
                return Err(io::Error::new(K::FileTooLarge, "The folder has too many items to list"));
            }
            match v["nextPageToken"].as_str() {
                Some(t) => target = format!("{first}&pageToken={}", encode(t)),
                None => return Ok(all),
            }
        }
    }

    fn named(&self, folder: &str, name: &str) -> io::Result<Vec<Item>> {
        let mut v = self.search(&format!("{} in parents and trashed = false and name = {}", quoted(folder), quoted(name)))?;
        // Google may be more generous, for example about upper and lower case.
        v.retain(|i| i.name == name);
        Ok(v)
    }

    /// The item that is shown as `shown` in a folder.
    fn find(&self, folder: &str, shown: &str) -> io::Result<Option<Item>> {
        let mut v = self.named(folder, shown)?;
        if v.is_empty() {
            let Some((name, id)) = unmarked(shown) else { return Ok(None) };
            v = self.named(folder, &name)?;
            v.retain(|i| tail(&i.id) == id);
            v.iter_mut().for_each(|i| i.name = shown.into());
        }
        if v.len() > 1 {
            return Err(unclear(shown));
        }
        Ok(v.pop())
    }

    fn remember(&self, path: &str, id: &str) {
        let mut f = self.folders.lock().unwrap();
        if f.len() > 20_000 {
            f.clear();
        }
        f.insert(path.into(), (id.into(), Instant::now()));
    }

    fn forget(&self) {
        self.folders.lock().unwrap().clear();
    }

    /// The id of a folder. `None` if there is none at this path, or it is something else.
    fn folder(&self, path: &str) -> io::Result<Option<String>> {
        let Some((up, name)) = parent(path).zip(base_name(path)) else { return Ok(Some(self.root.clone())) };
        if let Some((id, _)) = self.folders.lock().unwrap().get(path).filter(|f| f.1.elapsed() < FRESH) {
            return Ok(Some(id.clone()));
        }
        let Some(up) = self.folder(&up)? else { return Ok(None) };
        let i = self.find(&up, &name)?.filter(|i| i.kind == VKind::Dir);
        if let Some(i) = &i {
            self.remember(path, &i.id);
        }
        Ok(i.map(|i| i.id))
    }

    fn by_id(&self, id: &str, fields: &str) -> io::Result<Value> {
        self.ask("GET", &format!("/drive/v3/files/{}?fields={}", encode(id), encode(fields)), None, true)
    }
}

// ---- Uploads --------------------------------------------------------------------------------

struct Sending {
    drive: Arc<GoogleDrive>,
    dst: String,
    size: u64,
    old: Option<Item>,
    about: Value,
    /// The address of the upload. An empty file has none.
    target: Option<String>,
}

enum Sent {
    More,
    Done(Value),
}

impl Sending {
    fn once(&self, target: &str, at: u64, data: &[u8]) -> io::Result<Answer> {
        let range = format!("bytes {at}-{}/{}", at + data.len() as u64 - 1, self.size);
        // The address itself is the permission; it needs no token.
        let mut up = self.drive.http.upload(target, data.len() as u64, &[("Content-Range", &range)])?;
        for piece in data.chunks(64 << 10) {
            if let Err(e) = up.write_all(piece) {
                return up.refused().filter(|a| a.status >= 300).ok_or(e);
            }
        }
        up.answer()
    }

    /// Send the bytes that start at `at`. Broken connections are continued where they broke.
    fn deliver(&self, at: u64, data: &[u8]) -> io::Result<Sent> {
        let target = self.target.as_deref().ok_or_else(|| bad(NAME))?;
        let end = at + data.len() as u64;
        let mut tries = 0;
        let mut answer = self.once(target, at, data);
        loop {
            tries += 1;
            let (problem, asked) = match answer {
                Ok(a) if matches!(a.status, 200 | 201) => return serde_json::from_str(&a.text(1 << 20)?).map(Sent::Done).map_err(|_| bad(NAME)),
                Ok(a) if a.status == 308 => {
                    // How much has arrived: "bytes=0-42", or nothing yet.
                    let next = match a.named("Range") {
                        Some(r) => r.trim().rsplit('-').next().and_then(|n| n.parse::<u64>().ok()).ok_or_else(|| bad(NAME))? + 1,
                        None => 0,
                    };
                    if next == end && end < self.size {
                        return Ok(Sent::More);
                    }
                    if !(at..end).contains(&next) || tries >= 12 {
                        return Err(io::Error::other("Google Drive lost part of this upload"));
                    }
                    answer = self.once(target, next, &data[(next - at) as usize..]);
                    continue;
                }
                Ok(a) => {
                    let r = Refusal::read(a);
                    if !r.later() && !BUSY.contains(&r.status) {
                        return Err(if matches!(r.status, 404 | 410) { io::Error::other("Google Drive has given up this upload") } else { r.error() });
                    }
                    (r.error(), r.wait)
                }
                Err(e) => (e, None),
            };
            if tries >= 12 {
                return Err(problem);
            }
            std::thread::sleep(wait(asked, tries.min(5)));
            answer = self.drive.http.call("PUT", target, &[("Content-Range", &format!("bytes */{}", self.size))], &[]);
        }
    }

    /// Google would make a second file with the same name, or replace what someone else has
    /// just saved, so look again right before the file is made.
    fn unchanged(&self) -> io::Result<()> {
        let now = self.drive.item(&self.dst)?;
        match (&self.old, now) {
            (None, None) => Ok(()),
            (Some(o), Some(n)) if o.id == n.id && o.rev == n.rev => Ok(()),
            _ => Err(taken()),
        }
    }
}

impl Session for Sending {
    fn part(&mut self, at: u64, data: &[u8]) -> io::Result<()> {
        match self.deliver(at, data)? {
            Sent::More => Ok(()),
            Sent::Done(_) => Err(io::Error::other("Google Drive ended the upload too early")),
        }
    }

    fn last(&mut self, at: u64, data: &[u8]) -> io::Result<Item> {
        self.unchanged()?;
        let v = if self.target.is_some() {
            match self.deliver(at, data)? {
                Sent::Done(v) => v,
                Sent::More => return Err(io::Error::other("Google Drive says part of the file is missing")),
            }
        } else {
            // An empty file: everything about it, and then nothing.
            let body = format!("--nexus\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{}\r\n--nexus\r\nContent-Type: application/octet-stream\r\n\r\n\r\n--nexus--", self.about);
            let (method, target) = address(self.old.as_ref(), "multipart");
            let a = self.drive.send(method, &target, &[("Content-Type", "multipart/related; boundary=nexus")], body.as_bytes(), false)?.map_err(|r| r.error())?;
            serde_json::from_str(&a.text(1 << 20)?).map_err(|_| bad(NAME))?
        };
        if v["size"].is_string() && v["md5Checksum"].is_string() {
            return item(&v);
        }
        item(&self.drive.by_id(v["id"].as_str().ok_or_else(|| bad(NAME))?, FIELDS)?)
    }
    // Google drops unfinished uploads after a week. They aren't visible.
}

fn address(old: Option<&Item>, how: &str) -> (&'static str, String) {
    let (method, id) = match old {
        Some(o) => ("PATCH", format!("/{}", encode(&o.id))),
        None => ("POST", String::new()),
    };
    (method, format!("/upload/drive/v3/files{id}?uploadType={how}&fields={}", encode(FIELDS)))
}

struct Md5(md5::Context);

impl Hash for Md5 {
    fn update(&mut self, data: &[u8]) {
        self.0.consume(data)
    }
    fn text(&self) -> String {
        format!("{:x}", self.0.clone().finalize())
    }
}

impl Drive for GoogleDrive {
    const PART: usize = PART;
    const CASE_ONLY: bool = true;
    const FOLDS_CASE: bool = false;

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
        Box::new(Md5(md5::Context::new()))
    }

    fn item(&self, path: &str) -> io::Result<Option<Item>> {
        let Some((up, name)) = parent(path).zip(base_name(path)) else {
            return Ok(Some(Item { id: self.root.clone(), name: "/".into(), kind: VKind::Dir, size: 0, modified: None, children: None, hash: None, rev: String::new(), saves_as: None }));
        };
        match self.folder(&up)? {
            Some(f) => self.find(&f, &name),
            None => Ok(None),
        }
    }

    fn items(&self, path: &str) -> io::Result<(Vec<Item>, u32)> {
        let Some(id) = self.folder(path)? else {
            return Err(match self.item(path)?.map(|i| i.kind) {
                None => missing(NAME),
                Some(VKind::Link) => io::Error::new(K::Unsupported, "This is a shortcut. Open it on the Google Drive website"),
                Some(_) => not_a_folder(),
            });
        };
        let mut all = self.search(&format!("{} in parents and trashed = false", quoted(&id)))?;
        let found = all.len();
        all.retain(|i| usable(&i.name));
        let skipped = (found - all.len()) as u32;
        mark_same_names(&mut all);
        for i in all.iter().filter(|i| i.kind == VKind::Dir) {
            self.remember(&join(path, &i.name), &i.id);
        }
        Ok((all, skipped))
    }

    fn make_dir(&self, path: &str) -> io::Result<()> {
        let (up, name) = parent(path).zip(base_name(path)).ok_or_else(taken)?;
        let _one = self.making.lock().unwrap();
        // Also what was made a moment ago, which a search may not find yet.
        if self.folder(path)?.is_some() || self.item(path)?.is_some() {
            return Err(taken());
        }
        let up = self.folder(&up)?.ok_or_else(|| missing(NAME))?;
        let v = self.ask("POST", "/drive/v3/files?fields=id", Some(&json!({ "name": name, "mimeType": FOLDER, "parents": [up] })), false)?;
        self.remember(path, v["id"].as_str().ok_or_else(|| bad(NAME))?);
        Ok(())
    }

    fn put_at(&self, item: &Item, folder: &Item, _folder_path: &str, name: &str) -> io::Result<()> {
        let v = self.by_id(&item.id, "parents")?;
        let old: Vec<&str> = v["parents"].as_array().map(|p| p.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let mut target = format!("/drive/v3/files/{}?fields=id", encode(&item.id));
        if old != [folder.id.as_str()] {
            // Google would accept a folder inside itself only to lose it.
            let mut at = folder.id.clone();
            while item.kind == VKind::Dir && at != self.root {
                if at == item.id {
                    return Err(io::Error::new(K::InvalidInput, "A folder can't be moved into itself"));
                }
                match self.by_id(&at, "parents")?["parents"][0].as_str() {
                    Some(up) => at = up.into(),
                    None => break,
                }
            }
            target += &format!("&addParents={}", encode(&folder.id));
            if !old.is_empty() {
                target += &format!("&removeParents={}", encode(&old.join(",")));
            }
        }
        self.ask("PATCH", &target, Some(&json!({ "name": name })), true)?;
        self.forget();
        Ok(())
    }

    fn erase(&self, item: &Item) -> io::Result<()> {
        self.ask("PATCH", &format!("/drive/v3/files/{}?fields=id", encode(&item.id)), Some(&json!({ "trashed": true })), true)?;
        self.forget();
        Ok(())
    }

    fn read(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let i = self.item(path)?.ok_or_else(|| missing(NAME))?;
        match i.kind {
            VKind::File => {}
            VKind::Dir => return Err(io::Error::new(K::IsADirectory, "It is a folder")),
            VKind::Link => return Err(io::Error::new(K::Unsupported, "This is a shortcut. Open it on the Google Drive website")),
            VKind::Other => return Err(io::Error::new(K::Unsupported, "Google Docs, Sheets and similar files exist only on the Google website. Copy it to this PC to get it as an Office file")),
        }
        if offset >= i.size && offset > 0 {
            return if offset == i.size { Ok(Box::new(io::empty())) } else { Err(io::Error::new(K::UnexpectedEof, "The file is shorter than expected")) };
        }
        let range = format!("bytes={offset}-");
        let h = [("Range", range.as_str())];
        let a = self.send("GET", &format!("/drive/v3/files/{}?alt=media", encode(&i.id)), if offset > 0 { &h } else { &[] }, &[], true)?.map_err(|r| r.error())?;
        match a.status {
            206 if a.content_range().is_some_and(|r| r.trim().starts_with(&format!("bytes {offset}-"))) => Ok(Box::new(a)),
            200 if offset == 0 => Ok(Box::new(a)),
            200 => crate::webdav::skip_to(Box::new(a), offset),
            _ => Err(io::Error::new(K::InvalidData, "Google Drive sent a different part of the file than was asked for")),
        }
    }

    fn export(&self, item: &Item) -> io::Result<Vec<u8>> {
        let (_, _, mime) = EXPORTS.iter().find(|e| Some(e.1) == item.saves_as).ok_or(K::Unsupported)?;
        let a = self.send("GET", &format!("/drive/v3/files/{}/export?mimeType={}", encode(&item.id), encode(mime)), &[], &[], true)?.map_err(|r| r.error())?;
        let mut data = vec![];
        a.take(EXPORT_LIMIT + 1).read_to_end(&mut data)?;
        if data.is_empty() || data.len() as u64 > EXPORT_LIMIT {
            return Err(bad(NAME));
        }
        Ok(data)
    }

    fn space(&self) -> io::Result<Option<Space>> {
        let v = self.ask("GET", "/drive/v3/about?fields=storageQuota", None, true)?;
        let n = |k: &str| v["storageQuota"][k].as_str().and_then(|s| s.parse::<u64>().ok());
        // Accounts without a limit have none to show.
        Ok(n("limit").filter(|t| *t > 0).zip(n("usage")).map(|(total_bytes, used)| Space { total_bytes, free_bytes: total_bytes.saturating_sub(used) }))
    }

    fn begin(self: &Arc<Self>, dst: &str, size: u64, modified: Option<i64>, old: Option<&Item>) -> io::Result<Box<dyn Session>> {
        let mut about = json!({});
        if old.is_none() {
            let (up, name) = parent(dst).zip(base_name(dst)).ok_or_else(taken)?;
            about = json!({ "name": name, "parents": [self.folder(&up)?.ok_or_else(|| missing(NAME))?] });
        }
        if let Some(m) = modified {
            about["modifiedTime"] = json!(written(m));
        }
        let mut s = Sending { drive: self.clone(), dst: dst.into(), size, old: old.cloned(), about, target: None };
        if size > 0 {
            let (method, target) = address(old, "resumable");
            let headers = [("Content-Type", "application/json; charset=UTF-8"), ("X-Upload-Content-Length", &size.to_string())];
            let a = self.send(method, &target, &headers, s.about.to_string().as_bytes(), true)?.map_err(|r| r.error())?;
            let url = a.location().and_then(|l| Url::parse(&l).ok()).ok_or_else(|| bad(NAME))?;
            if url.origin() != self.api.origin() {
                return Err(bad(NAME));
            }
            s.target = Some(format!("{}?{}", url.path(), url.query().unwrap_or("")));
        }
        Ok(Box::new(s))
    }
}

// ---- Connecting -------------------------------------------------------------------------------

/// Continue a sign-in with its refresh token. Blocking.
pub fn open(p: &ConnectionProfile, secret: Option<&str>, steps: Option<&mut Vec<TestStep>>) -> Result<GoogleDrive, OpenError> {
    open_at(&places(), p, secret, steps)
}

fn open_at(at: &Places, p: &ConnectionProfile, secret: Option<&str>, steps: Option<&mut Vec<TestStep>>) -> Result<GoogleDrive, OpenError> {
    let mut steps = Steps::new(steps);
    let tokens = crate::cloud::resume(&at.app, "google_drive", secret, &mut steps)?;
    let failed = |e: io::Error| OpenError::Failed(NexusError::new(ErrorKind::ConnectionFailed, format!("Could not open Google Drive: {e}.")).op("connect").provider("google_drive"));
    let mut d = GoogleDrive {
        base: Base::new("google_drive", p, &at.app, tokens),
        http: Arc::new(oauth::http(&at.api).map_err(failed)?),
        api: at.api.clone(),
        root: String::new(),
        folders: Mutex::default(),
        making: Mutex::default(),
    };
    let r = d.ask("GET", "/drive/v3/about?fields=user", None, true).and_then(|v| Ok((v, d.by_id("root", "id")?)));
    let (v, root) = r.inspect_err(|e| steps.add("Open Google Drive", false, &e.to_string())).map_err(failed)?;
    d.root = root["id"].as_str().ok_or_else(|| failed(bad(NAME)))?.into();
    let user = &v["user"];
    d.base.belongs_to(&user["permissionId"], [&user["emailAddress"], &user["displayName"]]);
    steps.add("Open Google Drive", true, "Opened your files");
    Ok(d)
}

fn capabilities() -> CapabilitySet {
    CapabilitySet::from_fn(|c| match c {
        Capability::ListDirectory | Capability::MetadataRetrieval | Capability::CreateDirectory | Capability::Rename | Capability::QuotaInformation => Support::Native,
        // "Native" means recoverable: Google Drive has a trash.
        Capability::Delete => Support::Native,
        Capability::Copy => Support::managed("Through the NEXUS transfer queue. A file appears only once all of it has arrived, and Google's checksum of it is compared."),
        Capability::Move => Support::managed("Instant within Google Drive. To other storage NEXUS copies, verifies, then moves the original to Google Drive's trash. Google Docs can only be copied out, and shortcuts not at all."),
        Capability::Upload | Capability::Download => Support::managed("Copy or move between Google Drive and other storage through the transfer queue. Google Docs, Sheets and Slides are saved as Word, Excel and PowerPoint files of up to 10 MB."),
        Capability::AtomicOperations => Support::managed("A file is replaced in one step and keeps its sharing. NEXUS checks right before that nobody changed it; Google itself doesn't."),
        Capability::ServerSideCopy => Support::managed("Moves happen inside Google Drive. Copies pass through this PC."),
        Capability::FileWatching => Support::managed("NEXUS re-reads an open folder every 30 seconds."),
        Capability::VersionHistory => Support::planned("Google Drive keeps earlier versions for a while; for now they are only on its website."),
        Capability::ReadFile | Capability::FilePreview => Support::managed("Previews read up to 256 KB of text, or an image of up to 20 MB, from Google Drive."),
        Capability::WriteFile => Support::managed("Edit with an editor of your choice: NEXUS downloads the file, watches it, and uploads every save, with a warning if the file in Google Drive changed meanwhile."),
        Capability::Permissions => Support::unsupported("Sharing is managed on the Google Drive website."),
        Capability::SymbolicLinks => Support::managed("Shortcuts are shown as links, never followed."),
        Capability::Checksums => Support::managed("SHA-256, SHA-512, SHA-1 and MD5 in Properties, computed by reading the file from Google Drive."),
        Capability::Search => Support::managed("Search by name or by text inside files, in a folder and every folder inside it; every file searched for text is read over the connection."),
        Capability::RecursiveScan => Support::managed("Analyze storage lists every folder over the connection (large trees take a while); finding duplicates reads the candidate files."),
        Capability::MetadataModification => Support::managed("Files you copy to Google Drive keep their date."),
        Capability::ResumableTransfers => Support::managed("Downloads continue where they stopped. Uploads go in parts and survive short interruptions, but an upload that fails starts that file again."),
    })
}
