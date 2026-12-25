//! OneDrive (personal accounts) through Microsoft Graph.
//!
//! Paths are `/folder/file` from the top of the drive; like on Windows, upper and lower case
//! are the same. Deleting puts items into OneDrive's own recycle bin. Replacing a file keeps
//! its sharing links.

mod hash;
#[cfg(test)]
mod test_server;
#[cfg(test)]
mod tests;

use crate::cloud::{bad, missing, not_a_folder, pause, taken, time, usable, written, Base, Drive, Hash, Item, Session, Steps, BUSY, MOST_ITEMS};
use crate::db::ConnectionProfile;
use crate::error::{ErrorKind, NexusError};
use crate::oauth::{self, App};
use crate::providers::capabilities::{Capability, CapabilitySet, Support};
use crate::providers::Space;
use crate::server::OpenError;
use crate::sftp::provider::{base_name, parent};
use crate::sftp::session::TestStep;
use crate::transfer::vfs::VKind;
use crate::web::{Answer, Http};
use hash::QuickXor;
use serde_json::{json, Value};
use std::io::{self, ErrorKind as K, Read, Write};
use std::sync::Arc;
use std::time::Duration;
use tauri::Url;

const NAME: &str = "OneDrive";
/// Parts must be a multiple of 320 KiB.
const PART: usize = 32 * 320 * 1024;
const ANSWER_LIMIT: u64 = 32 << 20;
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
            client_id: crate::cloud::service("onedrive").map_or("", |s| s.client_id).into(),
            client_secret: String::new(),
            local: "localhost",
            authorize: url("https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize"),
            token: url("https://login.microsoftonline.com/consumers/oauth2/v2.0/token"),
            scope: "Files.ReadWrite offline_access",
            extra: &[("response_mode", "query"), ("prompt", "select_account")],
            // Microsoft ignores the port of a localhost address.
            ports: &[0],
        },
        drive: url("https://graph.microsoft.com/v1.0/me/drive"),
    }
}

pub struct OneDrive {
    base: Base,
    http: Arc<Http>,
    drive: Url,
}

// ---- Items ----------------------------------------------------------------------------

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
        return Err(bad(NAME));
    }
    Ok(Item {
        id: v["id"].as_str().ok_or_else(|| bad(NAME))?.into(),
        name: v["name"].as_str().ok_or_else(|| bad(NAME))?.into(),
        kind,
        size: if kind == VKind::Dir { 0 } else { size.unwrap_or(0) },
        modified: time(&v["fileSystemInfo"]["lastModifiedDateTime"]).or_else(|| time(&v["lastModifiedDateTime"])),
        children: v["folder"]["childCount"].as_u64(),
        hash: v["file"]["hashes"]["quickXorHash"].as_str().map(Into::into),
        rev: String::new(),
        saves_as: None,
    })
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
            (_, 404 | 410) => return missing(NAME),
            (_, 403) => (K::PermissionDenied, format!("OneDrive doesn't allow this ({more})")),
            (_, 409 | 412) => return taken(),
            (_, 400) => (K::InvalidInput, format!("OneDrive doesn't accept this, perhaps because of the name ({more})")),
            (_, 429 | 500 | 502 | 503 | 504 | 509) => (K::Other, format!("OneDrive is busy or not available right now ({more})")),
            _ => (K::Other, format!("OneDrive reported a problem ({more})")),
        };
        io::Error::new(kind, text)
    }
}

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
            let token = self.base.account.token(refused.as_ref().map(|t: &zeroize::Zeroizing<String>| t.as_str()))?;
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
        serde_json::from_str(&a.text(ANSWER_LIMIT)?).map_err(|_| bad(NAME))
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

struct Parts {
    http: Arc<Http>,
    target: String,
    size: u64,
}

enum Sent {
    More,
    Done(Value),
}

impl Parts {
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
                Ok(a) if matches!(a.status, 200 | 201) => return Ok(Sent::Done(serde_json::from_str(&a.text(1 << 20)?).map_err(|_| bad(NAME))?)),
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
    /// `None` for an empty file, which can't be sent in parts.
    parts: Option<Parts>,
    dst: String,
    modified: Option<i64>,
    replace: bool,
}

impl Session for Sending {
    fn part(&mut self, at: u64, data: &[u8]) -> io::Result<()> {
        match self.parts.as_ref().map(|p| p.part(at, data)) {
            Some(Ok(Sent::More)) => Ok(()),
            Some(Err(e)) => Err(e),
            _ => Err(io::Error::other("OneDrive ended the upload too early")),
        }
    }

    fn last(&mut self, at: u64, data: &[u8]) -> io::Result<Item> {
        let d = &self.drive;
        if let Some(p) = &self.parts {
            return match p.part(at, data)? {
                Sent::Done(v) => item(&v),
                Sent::More => Err(io::Error::other("OneDrive says part of the file is missing")),
            };
        }
        let how = if self.replace { "replace" } else { "fail" };
        let i = item(&d.ask("PUT", &format!("{}?@microsoft.graph.conflictBehavior={how}", d.at(&self.dst, "/content")), None)?)?;
        if let Some(m) = self.modified {
            let body = json!({ "fileSystemInfo": { "lastModifiedDateTime": written(m) } });
            d.ask("PATCH", &format!("{}/items/{}", d.drive.path(), crate::webdav::encode(&i.id)), Some(&body))?;
        }
        Ok(i)
    }

    fn give_up(&mut self) {
        self.parts.iter().for_each(Parts::give_up);
    }
}

impl Drive for OneDrive {
    const PART: usize = PART;
    const CASE_ONLY: bool = true;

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
        Box::new(QuickXor::new())
    }

    fn item(&self, path: &str) -> io::Result<Option<Item>> {
        match self.send("GET", &format!("{}?{FIELDS}", self.at(path, "")), None)? {
            Ok(a) => item(&serde_json::from_str(&a.text(ANSWER_LIMIT)?).map_err(|_| bad(NAME))?).map(Some),
            Err(r) if r.status == 404 => Ok(None),
            Err(r) => Err(r.error()),
        }
    }

    fn items(&self, path: &str) -> io::Result<(Vec<Item>, u32)> {
        let (mut all, mut skipped) = (vec![], 0);
        let mut next = Some(format!("{}?{FIELDS}&$top=200", self.at(path, "/children")));
        while let Some(target) = next {
            let v = self.ask("GET", &target, None).map_err(|e| {
                // OneDrive answers "not found" for the children of a file, too.
                match (e.kind(), self.item(path)) {
                    (K::NotFound, Ok(Some(i))) if i.kind == VKind::Link => no_link(),
                    (K::NotFound, Ok(Some(i))) if i.kind != VKind::Dir => not_a_folder(),
                    _ => e,
                }
            })?;
            for x in v["value"].as_array().ok_or_else(|| bad(NAME))? {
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
            next = match v["@odata.nextLink"].as_str() {
                None => None,
                Some(link) => {
                    // The token must not go to another server.
                    let u = Url::parse(link).map_err(|_| bad(NAME))?;
                    if u.origin() != self.drive.origin() {
                        return Err(bad(NAME));
                    }
                    Some(format!("{}?{}", u.path(), u.query().unwrap_or("")))
                }
            };
        }
        // A file is an "empty folder" to some answers; make sure before showing nothing.
        if all.is_empty() && skipped == 0 && path != "/" {
            match self.item(path)?.ok_or_else(|| missing(NAME))?.kind {
                VKind::Dir => {}
                VKind::Link => return Err(no_link()),
                _ => return Err(not_a_folder()),
            }
        }
        Ok((all, skipped))
    }

    fn make_dir(&self, path: &str) -> io::Result<()> {
        let (dir, name) = (parent(path).ok_or_else(taken)?, base_name(path).ok_or_else(taken)?);
        let body = json!({ "name": name, "folder": {}, "@microsoft.graph.conflictBehavior": "fail" });
        self.ask("POST", &self.at(&dir, "/children"), Some(&body)).map(drop)
    }

    fn put_at(&self, item: &Item, folder: &Item, _folder_path: &str, name: &str) -> io::Result<()> {
        let target = format!("{}/items/{}", self.drive.path(), crate::webdav::encode(&item.id));
        let body = json!({ "name": name, "parentReference": { "id": folder.id }, "@microsoft.graph.conflictBehavior": "fail" });
        self.ask("PATCH", &target, Some(&body)).map(drop)
    }

    fn erase(&self, item: &Item) -> io::Result<()> {
        self.send("DELETE", &format!("{}/items/{}", self.drive.path(), crate::webdav::encode(&item.id)), None)?.map(drop).map_err(|r| r.error())
    }


    fn read(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let a = self.send("GET", &self.at(path, "/content"), None)?.map_err(|r| r.error())?;
        let url = a.location().and_then(|l| Url::parse(&l).ok()).ok_or_else(|| bad(NAME))?;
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


    fn space(&self) -> io::Result<Option<Space>> {
        let v = self.ask("GET", &format!("{}?$select=quota", self.drive.path()), None)?;
        let q = &v["quota"];
        Ok(q["total"].as_u64().zip(q["remaining"].as_u64()).filter(|x| x.0 > 0).map(|(total_bytes, free_bytes)| Space { total_bytes, free_bytes }))
    }

    fn begin(self: &Arc<Self>, dst: &str, size: u64, modified: Option<i64>, old: Option<&Item>) -> io::Result<Box<dyn Session>> {
        let replace = old.is_some();
        let parts = if size == 0 {
            None
        } else {
            let mut about = json!({ "@microsoft.graph.conflictBehavior": if replace { "replace" } else { "fail" } });
            if let Some(m) = modified {
                about["fileSystemInfo"] = json!({ "lastModifiedDateTime": written(m) });
            }
            let v = self.ask("POST", &self.at(dst, "/createUploadSession"), Some(&json!({ "item": about })))?;
            let url = v["uploadUrl"].as_str().and_then(|u| Url::parse(u).ok()).ok_or_else(|| bad(NAME))?;
            Some(Parts { http: self.beside(&url)?, target: rest(&url), size })
        };
        Ok(Box::new(Sending { drive: self.clone(), parts, dst: dst.into(), modified, replace }))
    }
}

// ---- Connecting ---------------------------------------------------------------------------

/// Continue a sign-in with its refresh token. Blocking.
pub fn open(p: &ConnectionProfile, secret: Option<&str>, steps: Option<&mut Vec<TestStep>>) -> Result<OneDrive, OpenError> {
    open_at(&places(), p, secret, steps)
}

fn open_at(at: &Places, p: &ConnectionProfile, secret: Option<&str>, steps: Option<&mut Vec<TestStep>>) -> Result<OneDrive, OpenError> {
    let mut steps = Steps::new(steps);
    let tokens = crate::cloud::resume(&at.app, "onedrive", secret, &mut steps)?;
    let failed = |e: io::Error| OpenError::Failed(NexusError::new(ErrorKind::ConnectionFailed, format!("Could not open OneDrive: {e}.")).op("connect").provider("onedrive"));
    let mut d = OneDrive { base: Base::new("onedrive", p, &at.app, tokens), http: Arc::new(oauth::http(&at.drive).map_err(failed)?), drive: at.drive.clone() };
    let v = d.ask("GET", &format!("{}?$select=id,owner", at.drive.path()), None).inspect_err(|e| steps.add("Open OneDrive", false, &e.to_string())).map_err(failed)?;
    let owner = &v["owner"]["user"];
    d.base.belongs_to(&v["id"], [&owner["email"], &owner["displayName"]]);
    steps.add("Open OneDrive", true, "Opened your files");
    Ok(d)
}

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
