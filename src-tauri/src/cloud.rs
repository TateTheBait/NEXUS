//! What cloud drives have in common. A drive says how to do the single steps (`Drive`); the
//! rest is here: browsing, moving without losing anything, and uploads.
//!
//! An upload stays open, its last part unsent, until the transfer engine renames the
//! temporary file into place. The file then appears complete under its real name, and the
//! service's checksum of it is compared.

use crate::db::ConnectionProfile;
use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::oauth::{Account, App, Refused, Tokens};
use crate::ops::{DeleteFailure, DeleteReport};
use crate::providers::capabilities::CapabilitySet;
use crate::providers::{Entry, EntryKind, Listing, ProviderInfo, ProviderKind, Space, StorageProvider};
use crate::server::{OpenError, Server};
use crate::sftp::provider::{base_name, join, normalize, parent, validate_name};
use crate::sftp::session::TestStep;
use crate::transfer::vfs::{VKind, VStat, VWrite, Vfs};
use crate::web::{Answer, Failure};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{self, ErrorKind as K, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---- The services ---------------------------------------------------------------------

/// A service that is signed in to in the browser.
pub struct Service {
    /// Also the start of the provider id.
    pub protocol: &'static str,
    pub label: &'static str,
    /// NEXUS' registration with it, made by the project's owner. Not a secret. Empty until
    /// then; the service is not offered without it.
    pub client_id: &'static str,
    pub app: fn() -> App,
}

pub const fn id(built_in: Option<&'static str>) -> &'static str {
    match built_in {
        Some(id) => id,
        None => "",
    }
}

pub const SERVICES: &[Service] = &[
    Service { protocol: "onedrive", label: "OneDrive", client_id: id(option_env!("NEXUS_ONEDRIVE_CLIENT_ID")), app: || crate::onedrive::places().app },
    Service { protocol: "dropbox", label: "Dropbox", client_id: id(option_env!("NEXUS_DROPBOX_CLIENT_ID")), app: || crate::dropbox::places().app },
    Service { protocol: "google_drive", label: "Google Drive", client_id: id(option_env!("NEXUS_GOOGLE_DRIVE_CLIENT_ID")), app: || crate::google_drive::places().app },
];

pub fn service(protocol: &str) -> Option<&'static Service> {
    SERVICES.iter().find(|s| s.protocol == protocol)
}

impl Service {
    /// Whether this build can sign in to it.
    pub fn offered(&self) -> NexusResult<()> {
        if !self.client_id.is_empty() {
            return Ok(());
        }
        Err(NexusError::new(ErrorKind::Unsupported, format!("This version of NEXUS can't sign in to {}.", self.label)).op("connect").provider(self.protocol))
    }
}

// ---- One drive --------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub kind: VKind,
    pub size: u64,
    pub modified: Option<i64>,
    /// How many items a folder has, if known.
    pub children: Option<u64>,
    pub hash: Option<String>,
    /// Changes with the contents; empty if the service has none that NEXUS uses.
    pub rev: String,
    /// Not a file, but the service can save it as one with this ending.
    pub saves_as: Option<&'static str>,
}

/// What every connected drive has.
pub struct Base {
    pub pid: String,
    pub name: String,
    pub account: Account,
    /// The account's name, and an id that is the same for every connection to it.
    pub who: String,
    pub id: String,
    /// The folder to show first.
    start: String,
    held: Mutex<HashMap<String, Held>>,
    /// The last few documents that were saved as files.
    exports: Mutex<Vec<Export>>,
}

struct Export {
    id: String,
    modified: Option<i64>,
    data: Arc<Vec<u8>>,
}

pub trait Hash: Send {
    fn update(&mut self, data: &[u8]);
    /// As the service writes it.
    fn text(&self) -> String;
}

/// A file being sent.
pub trait Session: Send {
    /// One full part, not the last.
    fn part(&mut self, at: u64, data: &[u8]) -> io::Result<()>;
    /// The last part, after which the file exists.
    fn last(&mut self, at: u64, data: &[u8]) -> io::Result<Item>;
    fn give_up(&mut self) {}
}

pub trait Drive: Send + Sync + Sized + 'static {
    const PART: usize;
    /// The service can change only the upper and lower case of a name.
    const CASE_ONLY: bool;
    /// "a" and "A" are the same item.
    const FOLDS_CASE: bool = true;
    fn service(&self) -> &'static str;
    fn base(&self) -> &Base;
    fn capabilities() -> CapabilitySet;
    fn hasher() -> Box<dyn Hash>;
    fn item(&self, path: &str) -> io::Result<Option<Item>>;
    /// The items of a folder with usable names (`usable`), and how many haven't one.
    fn items(&self, path: &str) -> io::Result<(Vec<Item>, u32)>;
    /// Fails if there is something already.
    fn make_dir(&self, path: &str) -> io::Result<()>;
    /// Move and rename. Fails if there is something already.
    fn put_at(&self, item: &Item, folder: &Item, folder_path: &str, name: &str) -> io::Result<()>;
    /// Into the service's own recycle bin.
    fn erase(&self, item: &Item) -> io::Result<()>;
    /// Why the user shouldn't delete this here, if so.
    fn keep(&self, _item: &Item) -> io::Result<()> {
        Ok(())
    }
    fn read(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>>;
    /// The file an item with `saves_as` becomes.
    fn export(&self, _item: &Item) -> io::Result<Vec<u8>> {
        Err(K::Unsupported.into())
    }
    fn space(&self) -> io::Result<Option<Space>>;
    /// Start sending a file. `old` is what it may replace, and nothing else.
    fn begin(self: &Arc<Self>, dst: &str, size: u64, modified: Option<i64>, old: Option<&Item>) -> io::Result<Box<dyn Session>>;
}

// ---- Helpers for the drives ---------------------------------------------------------------

pub const MOST_ITEMS: usize = 500_000;
pub const BUSY: [u16; 6] = [429, 500, 502, 503, 504, 509];

/// `2024-02-29T10:20:30.5Z`
pub fn time(v: &Value) -> Option<i64> {
    let digits: String = v.as_str()?.split('.').next()?.chars().filter(char::is_ascii_digit).collect();
    crate::ftp::listing::from_stamp(&digits)
}

pub fn written(ms: i64) -> String {
    let s = crate::ftp::listing::stamp(ms);
    format!("{}-{}-{}T{}:{}:{}Z", &s[..4], &s[4..6], &s[6..8], &s[8..10], &s[10..12], &s[12..14])
}

/// How long to wait before the next try. Services say how long when they are too busy.
pub fn pause(a: &Answer, tries: u64) -> Duration {
    wait(a.named("Retry-After").and_then(|v| v.trim().parse().ok()), tries)
}
pub fn wait(asked: Option<u64>, tries: u64) -> Duration {
    let secs = asked.unwrap_or(tries * tries);
    if cfg!(test) {
        Duration::from_millis(secs.min(20))
    } else {
        Duration::from_secs(secs.clamp(1, 60))
    }
}

/// Safe to use as one part of a path.
pub fn usable(name: &str) -> bool {
    validate_name(name).is_ok() && !name.contains(char::is_control)
}

pub fn bad(service: &str) -> io::Error {
    io::Error::new(K::InvalidData, format!("{service}'s answer could not be read"))
}
pub fn missing(service: &str) -> io::Error {
    io::Error::new(K::NotFound, format!("It no longer exists in {service}"))
}
pub fn taken() -> io::Error {
    io::Error::new(K::AlreadyExists, "An item with this name already exists")
}
pub fn not_a_folder() -> io::Error {
    io::Error::new(K::NotADirectory, "It is not a folder")
}
fn is_failure(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|x| x.is::<Failure>())
}

/// The steps of a connection test, if one is wanted.
pub struct Steps<'a> {
    list: Option<&'a mut Vec<TestStep>>,
    since: Instant,
}

impl<'a> Steps<'a> {
    pub fn new(list: Option<&'a mut Vec<TestStep>>) -> Self {
        Self { list, since: Instant::now() }
    }
    pub fn add(&mut self, name: &str, ok: bool, detail: &str) {
        if let Some(v) = self.list.as_deref_mut() {
            v.push(TestStep { name: name.into(), ok, detail: detail.into(), millis: self.since.elapsed().as_millis() as u64 });
        }
        self.since = Instant::now();
    }
}

/// Continue a sign-in with its refresh token. Blocking.
pub fn resume(app: &App, protocol: &str, secret: Option<&str>, steps: &mut Steps) -> Result<Tokens, OpenError> {
    let Some(secret) = secret else { return Err(OpenError::NeedsSecret { rejected: false }) };
    match app.renew(secret) {
        Ok(t) => {
            steps.add("Sign in", true, &format!("{} accepted the sign-in", app.service));
            Ok(t)
        }
        Err(Refused::SignInAgain) => {
            steps.add("Sign in", false, "The saved sign-in is no longer accepted");
            Err(OpenError::NeedsSecret { rejected: true })
        }
        Err(Refused::Failed(e)) => {
            steps.add("Sign in", false, &e.message);
            Err(OpenError::Failed(e.provider(protocol)))
        }
    }
}

impl Base {
    pub fn new(protocol: &str, p: &ConnectionProfile, app: &App, tokens: Tokens) -> Self {
        Self {
            pid: format!("{protocol}:{}", p.id),
            name: p.name.clone(),
            account: Account::new(app.clone(), tokens),
            who: String::new(),
            id: String::new(),
            start: p.start_path.clone().unwrap_or_else(|| "/".into()),
            held: Mutex::default(),
            exports: Mutex::default(),
        }
    }

    pub fn belongs_to(&mut self, id: &Value, names: [&Value; 2]) {
        self.id = id.as_str().unwrap_or("").into();
        self.who = names.iter().find_map(|v| v.as_str()).unwrap_or("").chars().filter(|c| !c.is_control()).take(200).collect();
    }
}

impl<D: Drive> Server for D {
    fn pid(&self) -> &str {
        &self.base().pid
    }
    fn provider(self: Arc<Self>) -> Arc<dyn StorageProvider> {
        Arc::new(CloudProvider(self))
    }
    fn vfs(self: Arc<Self>) -> Arc<dyn Vfs> {
        Arc::new(CloudFs(self))
    }
    fn folders(&self) -> (String, String) {
        ("/".into(), self.base().start.clone())
    }
    fn account(&self) -> Option<&str> {
        Some(self.base().who.as_str()).filter(|w| !w.is_empty())
    }
    fn keep_secret(&self, save: Box<dyn Fn(&str) + Send + Sync>) {
        self.base().account.keep(save)
    }
}

// ---- Changes ------------------------------------------------------------------------------

fn relocate<D: Drive>(d: &D, from: &str, to: &str, replace: bool) -> io::Result<()> {
    let fixed = || io::Error::new(K::InvalidInput, format!("The top of {} can't be moved", d.service()));
    let (dir, name) = (parent(to).ok_or_else(fixed)?, base_name(to).ok_or_else(fixed)?);
    parent(from).ok_or_else(fixed)?;
    let it = d.item(from)?.ok_or_else(|| missing(d.service()))?;
    let there = d.item(to)?.filter(|t| t.id != it.id);
    if there.as_ref().is_some_and(|t| !replace || t.kind != VKind::File || it.kind != VKind::File) {
        return Err(taken());
    }
    let folder = d.item(&dir)?.filter(|x| x.kind == VKind::Dir).ok_or_else(|| missing(d.service()))?;
    let put = |i: &Item, n: &str| d.put_at(i, &folder, &dir, n);
    let Some(old) = there else {
        if D::CASE_ONLY || from.to_lowercase() != to.to_lowercase() || from == to {
            return put(&it, &name);
        }
        // "a" to "A" goes through another name.
        put(&it, &format!("{name}.nexus-rename"))?;
        return put(&it, &name).inspect_err(|_| {
            let _ = put(&it, &it.name);
        });
    };
    // Set the old file aside first, so that a failure leaves one of the two in place.
    put(&old, &format!("{name}.nexus-old"))?;
    if let Err(e) = put(&it, &name) {
        let _ = put(&old, &name);
        return Err(e);
    }
    d.erase(&old)
}

/// Delete the item at `path` if it is what the caller thinks.
fn remove<D: Drive>(d: &D, path: &str, ok: impl Fn(&Item) -> io::Result<()>) -> io::Result<()> {
    if path == "/" {
        return Err(io::Error::new(K::InvalidInput, format!("The top of {} can't be deleted", d.service())));
    }
    let i = d.item(path)?.ok_or_else(|| missing(d.service()))?;
    ok(&i)?;
    d.keep(&i)?;
    d.erase(&i)
}

// ---- Uploads --------------------------------------------------------------------------------

/// All of a file but its last part, which waits here.
struct Held {
    dst: String,
    size: u64,
    modified: Option<i64>,
    last: Vec<u8>,
    hash: String,
    session: Box<dyn Session>,
    /// What was at `dst` when the upload began.
    old: Option<Item>,
}

struct Sending<D: Drive> {
    drive: Arc<D>,
    tmp: Option<String>,
    held: Option<Held>,
    sent: u64,
    hash: Box<dyn Hash>,
}

fn begin<D: Drive>(d: &Arc<D>, tmp: Option<&str>, dst: &str, size: u64, modified: Option<i64>) -> io::Result<Box<dyn VWrite>> {
    let modified = modified.filter(|m| *m > 0);
    let old = d.item(dst)?;
    if old.as_ref().is_some_and(|i| i.kind != VKind::File) {
        return Err(taken());
    }
    let session = d.begin(dst, size, modified, old.as_ref())?;
    let held = Held { dst: dst.into(), size, modified, last: vec![], hash: String::new(), session, old };
    Ok(Box::new(Sending { drive: d.clone(), tmp: tmp.map(Into::into), held: Some(held), sent: 0, hash: D::hasher() }))
}

impl<D: Drive> Write for Sending<D> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let h = self.held.as_mut().ok_or_else(|| io::Error::other("the upload has ended"))?;
        if self.sent + (h.last.len() + data.len()) as u64 > h.size {
            return Err(io::Error::new(K::InvalidData, "The file became longer while it was being sent"));
        }
        if h.last.len() == D::PART && !data.is_empty() {
            h.session.part(self.sent, &h.last)?;
            self.sent += h.last.len() as u64;
            h.last.clear();
        }
        let n = data.len().min(D::PART - h.last.len());
        h.last.extend_from_slice(&data[..n]);
        self.hash.update(&data[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<D: Drive> VWrite for Sending<D> {
    fn finish(mut self: Box<Self>, _modified: Option<i64>) -> io::Result<()> {
        if self.held.as_ref().is_none_or(|h| self.sent + h.last.len() as u64 != h.size) {
            return Err(io::Error::new(K::UnexpectedEof, "The file became shorter while it was being sent"));
        }
        let Some(mut h) = self.held.take() else { return Ok(()) };
        h.hash = self.hash.text();
        match self.tmp.take() {
            Some(t) => {
                if let Some(mut old) = self.drive.base().held.lock().unwrap().insert(t, h) {
                    old.session.give_up();
                }
                Ok(())
            }
            None => settle(self.drive.as_ref(), h, true),
        }
    }
}

impl<D: Drive> Drop for Sending<D> {
    fn drop(&mut self) {
        if let Some(h) = &mut self.held {
            h.session.give_up();
        }
    }
}

/// Finish a held upload under its real name, and compare what arrived.
fn settle<D: Drive>(d: &D, mut h: Held, replace: bool) -> io::Result<()> {
    let r = complete(d, &mut h, replace);
    if r.is_err() {
        h.session.give_up();
    }
    r
}

fn complete<D: Drive>(d: &D, h: &mut Held, replace: bool) -> io::Result<()> {
    if !replace && d.item(&h.dst)?.is_some() {
        return Err(taken());
    }
    let made = match h.session.last(h.size - h.last.len() as u64, &h.last) {
        Ok(i) => i,
        // The answer may have been lost after the file was stored.
        Err(e) => match d.item(&h.dst) {
            Ok(Some(i)) if i.size == h.size && i.hash.as_deref() == Some(&h.hash) && !h.old.as_ref().is_some_and(|o| !o.rev.is_empty() && o.rev == i.rev) => i,
            _ => return Err(e),
        },
    };
    // Not every answer has the checksum yet.
    let made = if made.hash.is_none() && h.size > 0 { d.item(&h.dst)?.ok_or_else(|| missing(d.service()))? } else { made };
    if made.size == h.size && made.hash.as_deref().is_none_or(|x| x == h.hash) {
        return Ok(());
    }
    let name = d.service();
    if h.old.is_some() {
        Err(io::Error::other(format!("{name} stored something different from what was sent. The earlier version is in the file's version history on the {name} website")))
    } else {
        let _ = d.erase(&made);
        Err(io::Error::other(format!("{name} stored something different from what was sent, so it was removed again")))
    }
}

// ---- StorageProvider ------------------------------------------------------------------------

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

pub struct CloudProvider<D>(pub Arc<D>);

impl<D: Drive> CloudProvider<D> {
    async fn run<T: Send + 'static>(&self, op: &str, path: &str, f: impl FnOnce(&D) -> io::Result<T> + Send + 'static) -> NexusResult<T> {
        let c = self.0.clone();
        let r = tokio::task::spawn_blocking(move || f(&c)).await.map_err(|e| NexusError::new(ErrorKind::Internal, "The request failed unexpectedly.").with_detail(e.to_string()).op(op))?;
        r.map_err(|e| {
            let n = if is_failure(&e) || e.kind() == K::ConnectionAborted {
                let kind = if e.kind() == K::TimedOut { ErrorKind::Timeout } else { ErrorKind::Unavailable };
                NexusError::new(kind, format!("{}: {e}.", self.0.base().name)).hint("Check your network, then try again.")
            } else if e.to_string().starts_with("You are signed out") {
                NexusError::new(ErrorKind::AuthenticationFailed, format!("{e}."))
            } else if e.kind() == K::PermissionDenied && e.get_ref().is_some() {
                // The drives say why.
                NexusError::new(ErrorKind::PermissionDenied, format!("{e}."))
            } else if matches!(e.kind(), K::Unsupported | K::ResourceBusy | K::InvalidInput) {
                NexusError::new(if e.kind() == K::Unsupported { ErrorKind::Unsupported } else { ErrorKind::Io }, format!("{e}."))
            } else {
                NexusError::from_io(&e, path)
            };
            n.op(op).provider(&self.0.base().pid)
        })
    }
}

#[async_trait]
impl<D: Drive> StorageProvider for CloudProvider<D> {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: self.0.base().pid.clone(), kind: ProviderKind::Cloud, display_name: self.0.base().name.clone() }
    }

    async fn capabilities(&self, _path: &str) -> NexusResult<CapabilitySet> {
        Ok(D::capabilities())
    }

    async fn list_dir(&self, path: &str) -> NexusResult<Listing> {
        let path = normalize(path)?;
        let p = path.clone();
        let (items, skipped) = self.run("list_directory", &path, move |c| c.items(&p)).await?;
        let entries = items.iter().map(|i| entry(&join(&path, &i.name), i)).collect();
        Ok(Listing { provider_id: self.0.base().pid.clone(), parent: parent(&path), path, entries, skipped })
    }

    async fn stat(&self, path: &str) -> NexusResult<Entry> {
        let path = normalize(path)?;
        let p = path.clone();
        let i = self.run("stat", &path, move |c| c.item(&p)).await?;
        let i = i.ok_or_else(|| NexusError::new(ErrorKind::NotFound, format!("\"{path}\" was not found in {}.", self.0.service())).op("stat"))?;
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
        let dir = parent(&path).ok_or_else(|| NexusError::new(ErrorKind::InvalidPath, format!("The top of {} can't be renamed.", self.0.service())).op("rename"))?;
        let to = join(&dir, new_name.trim());
        if to != path {
            let (a, b) = (path.clone(), to.clone());
            self.run("rename", new_name.trim(), move |c| relocate(c, &a, &b, false)).await?;
        }
        self.stat(&to).await
    }

    async fn delete(&self, paths: Vec<String>, permanent: bool) -> NexusResult<DeleteReport> {
        if permanent {
            let s = self.0.service();
            return Err(NexusError::new(ErrorKind::Unsupported, format!("NEXUS can't delete items from {s} permanently, only so that they can be restored on its website.")).op("delete").provider(&self.0.base().pid).hint("Delete without Shift."));
        }
        let mut report = DeleteReport { deleted: vec![], failed: vec![], recycled: true };
        for p in paths {
            let r = match normalize(&p) {
                Ok(q) => self.run("delete", &p, move |c| remove(c, &q, |_| Ok(()))).await,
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
        self.run("space", path, |c| c.space()).await
    }
}

/// Between a document's path and the name of the file it is saved as. No real path has it.
const AS: &str = "//";

/// The document at `path` as a file. The service makes a new one every time, a little
/// different and of a size nobody knows before, so one transfer has to see the same one.
fn exported<D: Drive>(d: &D, path: &str) -> io::Result<Option<(VStat, Arc<Vec<u8>>)>> {
    let Some(i) = d.item(path)? else { return Ok(None) };
    if i.saves_as.is_none() {
        return Err(io::Error::new(K::InvalidData, "It is no longer a document"));
    }
    let seen = || d.base().exports.lock().unwrap().iter().find(|e| e.id == i.id && e.modified == i.modified).map(|e| e.data.clone());
    let data = match seen() {
        Some(data) => data,
        None => {
            let data = Arc::new(d.export(&i)?);
            let mut all = d.base().exports.lock().unwrap();
            all.retain(|e| e.id != i.id);
            if all.len() >= 6 {
                all.remove(0);
            }
            all.push(Export { id: i.id.clone(), modified: i.modified, data: data.clone() });
            data
        }
    };
    Ok(Some((VStat { kind: VKind::File, size: data.len() as u64, modified: i.modified }, data)))
}

// ---- Vfs (for the transfer engine) ------------------------------------------------------------

pub struct CloudFs<D>(pub Arc<D>);

fn fold<D: Drive>(path: &str) -> String {
    if D::FOLDS_CASE { path.to_lowercase() } else { path.into() }
}

fn vstat(i: &Item) -> VStat {
    VStat { kind: i.kind, size: i.size, modified: i.modified }
}

impl<D: Drive> Vfs for CloudFs<D> {
    fn provider_id(&self) -> &str {
        &self.0.base().pid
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
        fold::<D>(a.trim_end_matches('/')) == fold::<D>(b.trim_end_matches('/'))
    }
    fn is_within(&self, path: &str, ancestor: &str) -> bool {
        self.same_path(path, ancestor) || fold::<D>(path).starts_with(&format!("{}/", fold::<D>(ancestor.trim_end_matches('/'))))
    }
    fn normalize(&self, path: &str) -> io::Result<String> {
        normalize(path).map_err(|e| io::Error::new(K::InvalidInput, e.message))
    }
    fn can_rename(&self, _from: &str, _to: &str) -> bool {
        true
    }
    fn lstat(&self, path: &str) -> io::Result<Option<VStat>> {
        if let Some(h) = self.0.base().held.lock().unwrap().get(path) {
            return Ok(Some(VStat { kind: VKind::File, size: h.size, modified: h.modified }));
        }
        if let Some((doc, _)) = path.split_once(AS) {
            return Ok(exported(self.0.as_ref(), doc)?.map(|e| e.0));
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
                    let up = parent(&cur).ok_or_else(|| missing(self.0.service()))?;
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
        let held = self.0.base().held.lock().unwrap().remove(from);
        match held {
            Some(h) if h.dst == to => settle(self.0.as_ref(), h, replace),
            Some(mut h) => {
                h.session.give_up();
                Err(io::Error::other("The upload was meant for another name"))
            }
            None => relocate(self.0.as_ref(), from, to, replace),
        }
    }
    fn remove_file(&self, path: &str) -> io::Result<()> {
        let held = self.0.base().held.lock().unwrap().remove(path);
        if let Some(mut h) = held {
            h.session.give_up();
            return Ok(());
        }
        remove(self.0.as_ref(), path, |i| if i.kind == VKind::Dir { Err(io::Error::new(K::IsADirectory, "It is a folder")) } else { Ok(()) })
    }
    fn remove_dir(&self, path: &str) -> io::Result<()> {
        remove(self.0.as_ref(), path, |i| {
            if i.kind != VKind::Dir {
                return Err(not_a_folder());
            }
            let empty = match i.children {
                Some(n) => n == 0,
                None => self.0.items(path).map(|(v, more)| v.is_empty() && more == 0)?,
            };
            if empty { Ok(()) } else { Err(io::Error::new(K::DirectoryNotEmpty, "The folder is not empty")) }
        })
    }
    fn open_read(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        self.open_read_at(path, 0)
    }
    fn open_read_at(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        if let Some((doc, _)) = path.split_once(AS) {
            let (_, data) = exported(self.0.as_ref(), doc)?.ok_or_else(|| missing(self.0.service()))?;
            let rest = data.get(offset as usize..).ok_or(K::UnexpectedEof)?;
            return Ok(Box::new(io::Cursor::new(rest.to_vec())));
        }
        self.0.read(path, offset)
    }
    fn exported(&self, path: &str) -> io::Result<Option<(String, String)>> {
        Ok(self.0.item(path)?.and_then(|i| {
            let end = i.saves_as?;
            let name = if i.name.to_lowercase().ends_with(end) { i.name } else { i.name + end };
            Some((format!("{path}{AS}{name}"), name))
        }))
    }
    fn can_append(&self) -> bool {
        false
    }
    fn holds_uploads(&self) -> bool {
        true
    }
    fn identity(&self, path: &str) -> Option<String> {
        let b = self.0.base();
        (!b.id.is_empty()).then(|| format!("{}/{}{}", self.0.service(), b.id, fold::<D>(path)))
    }
    fn create(&self, _path: &str) -> io::Result<Box<dyn VWrite>> {
        Err(io::Error::new(K::Unsupported, "an upload needs the file's size"))
    }
    fn create_sized(&self, path: &str, size: u64, modified: Option<i64>) -> io::Result<Box<dyn VWrite>> {
        begin(&self.0, None, path, size, modified)
    }
    fn create_for(&self, tmp: &str, dst: &str, size: u64, modified: Option<i64>) -> io::Result<Box<dyn VWrite>> {
        begin(&self.0, Some(tmp), dst, size, modified)
    }
}
