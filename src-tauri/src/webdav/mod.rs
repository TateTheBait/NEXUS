//! WebDAV folders (Nextcloud, ownCloud, many NAS devices), over HTTP or HTTPS.
//!
//! A connection is one folder on the server: the address the user was given. Paths in
//! NEXUS start there ("/" is that folder) and nothing outside it can be reached.

#[cfg(test)]
mod test_server;
#[cfg(test)]
mod tests;

use crate::db::{AuthMethod, ConnectionProfile};
use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::ops::{DeleteFailure, DeleteReport};
use crate::providers::capabilities::{Capability, CapabilitySet, Support};
use crate::providers::{Entry, EntryKind, Listing, ProviderInfo, ProviderKind, Space, StorageProvider};
use crate::server::{OpenError as DavOpenError, Server};
use crate::sftp::provider::{base_name, join, normalize, parent, validate_name};
use crate::sftp::session::TestStep;
use crate::transfer::vfs::{VKind, VStat, VWrite, Vfs};
use async_trait::async_trait;
use crate::web::{self, Failure, Http, Upload};
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::Instant;
use tauri::Url;

/// Longest answer read for a folder listing.
const LISTING_LIMIT: u64 = 64 << 20;

pub struct DavConn {
    /// `webdav:<id>`
    pub pid: String,
    pub name: String,
    http: Arc<Http>,
    /// `https://host[:port]`
    origin: String,
    /// The folder's path as sent to the server, without a slash at the end.
    base: String,
    /// The same path as the server writes it in its answers. A proxy in front of the server
    /// or a server that ignores case can make it differ.
    root: Vec<String>,
}

pub fn provider_id(id: i64) -> String {
    format!("webdav:{id}")
}

// ---- Address ------------------------------------------------------------------

/// The folder's address as typed; without a scheme it is taken as https.
pub fn address(typed: &str) -> NexusResult<Url> {
    let bad = |m: &str| NexusError::new(ErrorKind::InvalidPath, m.to_string()).op("save_connection");
    let t = typed.trim();
    if t.is_empty() {
        return Err(bad("Enter the server's WebDAV address."));
    }
    let full = match t.split_once("://") {
        None => format!("https://{t}"),
        Some((s, rest)) if s.eq_ignore_ascii_case("davs") => format!("https://{rest}"),
        Some((s, rest)) if s.eq_ignore_ascii_case("dav") => format!("http://{rest}"),
        Some((s, _)) if s.eq_ignore_ascii_case("https") || s.eq_ignore_ascii_case("http") => t.to_string(),
        Some(_) => return Err(bad("A WebDAV address starts with https://.")),
    };
    // The parser's own message is not shown: the address might contain a password.
    let url = Url::parse(&full).map_err(|_| bad("This is not a valid web address. It looks like https://cloud.example.com/remote.php/dav/files/name/."))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(bad("Enter the user name and password in their own boxes, not in the address."));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(bad("This is the address of a web page. Use the WebDAV address, without a ? or #."));
    }
    if url.host_str().unwrap_or("").is_empty() {
        return Err(bad("The address has no server name."));
    }
    Ok(url)
}

pub fn validate(p: &ConnectionProfile) -> NexusResult<()> {
    let bad = |m: &str| Err(NexusError::new(ErrorKind::InvalidPath, m.to_string()).op("save_connection"));
    address(&p.host)?;
    if p.auth != AuthMethod::Password {
        return bad("WebDAV signs in with a user name and password.");
    }
    if p.username.trim().is_empty() {
        return bad("Enter your user name on the server.");
    }
    if p.username.contains(':') {
        return bad("A WebDAV user name can't contain a colon.");
    }
    Ok(())
}

pub(crate) fn encode(segment: &str) -> String {
    let mut s = String::with_capacity(segment.len());
    for b in segment.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

pub(crate) fn decode(segment: &str) -> Option<String> {
    let b = segment.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = |c: Option<&u8>| (*c? as char).to_digit(16);
            out.push((hex(b.get(i + 1))? * 16 + hex(b.get(i + 2))?) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The folders of a link in the server's answer. Split before decoding, so an encoded
/// slash can't make up a folder.
fn href_segments(href: &str) -> Option<Vec<String>> {
    let path = match href.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("", |i| &rest[i..]),
        None => href,
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    path.split('/').filter(|s| !s.is_empty()).map(decode).collect()
}

// ---- Answers ------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
struct Item {
    path: Vec<String>,
    dir: bool,
    size: Option<u64>,
    modified: Option<i64>,
    free: Option<i64>,
    used: Option<i64>,
}

/// "Mon, 12 Jan 1998 09:25:56 GMT" as milliseconds since 1970.
pub(crate) fn http_date(s: &str) -> Option<i64> {
    let mut w = s.split_once(',')?.1.split_whitespace();
    let day = w.next()?.parse().ok()?;
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|m| Some(*m) == s.split_whitespace().nth(2))? as i64 + 1;
    w.next()?;
    let year = w.next()?.parse().ok()?;
    let mut t = w.next()?.split(':').map(|x| x.parse::<i64>().ok());
    crate::archive::civil_ms(year, month, day, t.next()??, t.next()??, t.next()??)
}

/// Read a 207 Multi-Status body. The second value counts items whose link made no sense.
fn parse_multistatus(xml: &str) -> io::Result<(Vec<Item>, u32)> {
    use quick_xml::events::Event;
    let bad = |m: String| io::Error::new(io::ErrorKind::InvalidData, m);
    let mut r = quick_xml::Reader::from_str(xml);
    let (mut items, mut skipped) = (vec![], 0);
    let mut open: Vec<String> = vec![];
    let mut text = String::new();
    let mut seen_root = false;
    // The response being read; the properties of one propstat count only once its status is known.
    let (mut href, mut item, mut found, mut gone) = (None::<String>, Item::default(), Item::default(), false);
    let mut ok = true;
    loop {
        let ev = r.read_event().map_err(|e| bad(format!("The server's answer could not be read: {e}")))?;
        let start = match &ev {
            Event::Start(e) | Event::Empty(e) => Some(e.local_name().into_inner().to_string()),
            _ => None,
        };
        let empty = matches!(ev, Event::Empty(_));
        match ev {
            Event::Start(_) | Event::Empty(_) => {
                let name = start.unwrap_or_default();
                seen_root |= name == "multistatus";
                match name.as_str() {
                    "response" => (href, item, gone) = (None, Item::default(), false),
                    "propstat" => (found, ok) = (Item::default(), true),
                    "collection" if open.last().is_some_and(|p| p == "resourcetype") => found.dir = true,
                    _ => {}
                }
                text.clear();
                if !empty {
                    open.push(name);
                }
            }
            Event::Text(t) => text.push_str(&t.xml10_content()),
            Event::CData(t) => text.push_str(&t.into_inner()),
            Event::GeneralRef(g) => {
                let c = if g.is_char_ref() { g.resolve_char_ref().ok().flatten() } else { crate::office::entity(&g.xml10_content()) };
                text.extend(c);
            }
            Event::End(_) => {
                let name = open.pop().unwrap_or_default();
                let inside = open.last().map(String::as_str).unwrap_or("");
                let t = text.trim();
                match (inside, name.as_str()) {
                    ("response", "href") => href = Some(t.to_string()),
                    ("response", "status") => gone = !t.contains(" 2"),
                    ("propstat", "status") => ok = t.contains(" 200"),
                    ("prop", "getcontentlength") => found.size = t.parse().ok(),
                    ("prop", "getlastmodified") => found.modified = http_date(t),
                    ("prop", "quota-available-bytes") => found.free = t.parse().ok(),
                    ("prop", "quota-used-bytes") => found.used = t.parse().ok(),
                    ("response", "propstat") if ok => {
                        item.dir |= found.dir;
                        item.size = item.size.or(found.size);
                        item.modified = item.modified.or(found.modified);
                        item.free = item.free.or(found.free);
                        item.used = item.used.or(found.used);
                    }
                    (_, "response") if !gone => match href.take().as_deref().and_then(href_segments) {
                        Some(path) => items.push(Item { path, ..std::mem::take(&mut item) }),
                        None => skipped += 1,
                    },
                    _ => {}
                }
                text.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !seen_root || !open.is_empty() {
        return Err(bad("The server's answer is not a WebDAV listing, or it was cut off".into()));
    }
    Ok((items, skipped))
}

/// What a status other than success means for the item that was asked for.
fn refused(status: u16) -> io::Error {
    use io::ErrorKind as K;
    let (kind, text) = match status {
        401 => (K::PermissionDenied, "The server no longer accepts the user name and password. Disconnect and connect again".into()),
        403 => (K::PermissionDenied, "The server doesn't allow this".into()),
        404 | 410 => (K::NotFound, "It no longer exists on the server".into()),
        409 => (K::NotFound, "The folder it belongs in doesn't exist on the server".into()),
        412 => (K::AlreadyExists, "An item with this name already exists".into()),
        405 | 501 => (K::Unsupported, "The server doesn't offer this".into()),
        413 => (K::FileTooLarge, "The file is larger than the server accepts".into()),
        423 => (K::ResourceBusy, "It is locked on the server, probably because someone has it open".into()),
        507 => (K::StorageFull, "There is not enough space on the server".into()),
        429 | 502 | 503 | 504 => (K::Other, format!("The server is busy or not available right now (status {status})")),
        300..=399 => (K::Other, "The server moved this to another address, which NEXUS doesn't follow".into()),
        _ => (K::Other, format!("The server reported a problem (status {status})")),
    };
    io::Error::new(kind, text)
}

/// Success for a change. 207 means that a part of it failed.
fn done(status: u16) -> io::Result<()> {
    match status {
        200 | 201 | 204 => Ok(()),
        207 => Err(io::Error::other("The server could not do this for every item inside")),
        s => Err(refused(s)),
    }
}

const WANTED: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?><d:propfind xmlns:d=\"DAV:\"><d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/></d:prop></d:propfind>";
const WANTED_SPACE: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?><d:propfind xmlns:d=\"DAV:\"><d:prop><d:quota-available-bytes/><d:quota-used-bytes/></d:prop></d:propfind>";

fn propfind(http: &Arc<Http>, target: &str, depth: &str, body: &str) -> io::Result<web::Answer> {
    http.call("PROPFIND", target, &[("Depth", depth), ("Content-Type", "application/xml; charset=utf-8")], body.as_bytes())
}

impl DavConn {
    /// How a path is written in a request. Folders end with a slash, as some servers insist.
    fn target(&self, path: &str, dir: bool) -> String {
        let mut t = self.base.clone();
        for s in path.split('/').filter(|s| !s.is_empty()) {
            t.push('/');
            t.push_str(&encode(s));
        }
        if dir || t.is_empty() {
            t.push('/');
        }
        t
    }

    fn ask(&self, path: &str, dir: bool, depth: &str, body: &str) -> io::Result<(Vec<Item>, u32)> {
        let dir = dir || path == "/";
        let mut a = propfind(&self.http, &self.target(path, dir), depth, body)?;
        if !dir && matches!(a.status, 301 | 302 | 307 | 308) {
            // Usually only to add the slash of a folder. The same server is asked, whatever it says.
            a = propfind(&self.http, &self.target(path, true), depth, body)?;
        }
        if a.status != 207 {
            return Err(refused(a.status));
        }
        parse_multistatus(&a.text(LISTING_LIMIT)?)
    }

    fn item(&self, path: &str) -> io::Result<Option<Item>> {
        match self.ask(path, false, "0", WANTED) {
            Ok((items, _)) => items.into_iter().next().map(Some).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "The server's answer left out the item that was asked for")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Everything in a folder, with names that are safe to use in a path.
    fn items(&self, path: &str) -> io::Result<(Vec<(String, Item)>, u32)> {
        let (items, mut skipped) = self.ask(path, true, "1", WANTED)?;
        let depth = self.root.len() + path.split('/').filter(|s| !s.is_empty()).count();
        let me = items.iter().find(|i| i.path.len() == depth).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "The server's answer left out the folder that was asked for"))?;
        if !me.dir {
            return Err(io::Error::new(io::ErrorKind::NotADirectory, "It is not a folder"));
        }
        let me = me.path.clone();
        let mut inside = vec![];
        for i in items {
            if i.path == me {
                continue;
            }
            match i.path.split_last() {
                Some((name, dir)) if dir == me && validate_name(name).is_ok() && name.trim() == name && !name.contains(char::is_control) => inside.push((name.clone(), i)),
                _ => skipped += 1,
            }
        }
        Ok((inside, skipped))
    }

    /// MOVE. The server itself refuses to replace anything unless `replace` is set.
    fn relocate(&self, from: &str, to: &str, replace: bool) -> io::Result<()> {
        let dir = self.item(from)?.ok_or_else(|| refused(404))?.dir;
        let destination = format!("{}{}", self.origin, self.target(to, dir));
        let a = self.http.call("MOVE", &self.target(from, dir), &[("Destination", &destination), ("Overwrite", if replace { "T" } else { "F" })], &[])?;
        done(a.status)
    }

    fn make_dir(&self, path: &str) -> io::Result<()> {
        match self.http.call("MKCOL", &self.target(path, true), &[], &[])?.status {
            405 => Err(refused(412)),
            s => done(s),
        }
    }

    /// DELETE. The server removes a folder with everything in it, so `dir` must be what
    /// the caller found there.
    fn erase(&self, path: &str, dir: bool) -> io::Result<()> {
        done(self.http.call("DELETE", &self.target(path, dir), &[], &[])?.status)
    }
}

// ---- Connecting -----------------------------------------------------------------

fn connect_error(e: io::Error, host: &str) -> NexusError {
    let certificate = e.get_ref().and_then(|x| x.downcast_ref::<Failure>()).is_some_and(Failure::is_certificate);
    let (kind, hint) = if certificate {
        (
            ErrorKind::ConnectionFailed,
            "NEXUS did not connect, and sent no password. Use the exact address the certificate was issued for. If this is your own device with its own certificate, install that certificate in Windows as a trusted root, or give the device a certificate from a public authority.",
        )
    } else {
        match e.kind() {
            io::ErrorKind::TimedOut => (ErrorKind::Timeout, "Check that the server is on and that the address and port are right."),
            io::ErrorKind::InvalidData => (ErrorKind::Unsupported, "Check that this is the WebDAV address, not the address of the website."),
            _ => (ErrorKind::ConnectionFailed, "Check the address, that the server is on, and your network connection. If it only answers on http://, its address must start with that."),
        }
    };
    NexusError::new(kind, format!("Could not connect to {host}: {e}.")).op("connect").provider("webdav").hint(hint)
}

/// Sign in and open the folder. Blocking. The password is sent only after the server's
/// certificate was accepted and the server asked for one.
pub fn open(p: &ConnectionProfile, secret: Option<&str>, mut steps: Option<&mut Vec<TestStep>>) -> Result<DavConn, DavOpenError> {
    use DavOpenError::Failed;
    let url = address(&p.host).map_err(Failed)?;
    let host = url.host_str().unwrap_or_default().to_string();
    let secure = url.scheme() == "https";
    let port = url.port_or_known_default().unwrap_or(443);
    let base = url.path().trim_end_matches('/').to_string();
    let target = format!("{base}/");
    let mut t = Instant::now();
    let mut record = |name: &str, ok: bool, detail: String| {
        if let Some(v) = steps.as_deref_mut() {
            v.push(TestStep { name: name.into(), ok, detail, millis: t.elapsed().as_millis() as u64 });
        }
        t = Instant::now();
    };
    let fail = |kind, m: String, hint: &str| Failed(NexusError::new(kind, m).op("connect").provider("webdav").hint(hint));

    // 1. Reach the server, and see how it wants people to sign in.
    let mut http = Http::new(&host, port, secure).map_err(|e| Failed(connect_error(e, &host)))?;
    let first = Arc::new(http);
    let answer = match propfind(&first, &target, "0", WANTED) {
        Ok(a) => a,
        Err(e) => {
            record("Connect", false, e.to_string());
            return Err(Failed(connect_error(e, &host)));
        }
    };
    record("Connect", true, if secure { format!("Reached {host}; its certificate is valid") } else { format!("Reached {host}, without encryption") });
    if matches!(answer.status, 300..=399) {
        record("Sign in", false, "The server points to another address".into());
        // Only where to; an address can carry private values after the question mark.
        let to = answer.location().and_then(|l| url.join(&l).ok()).map(|mut u| {
            u.set_query(None);
            u.set_fragment(None);
            let _ = u.set_username("");
            let _ = u.set_password(None);
            u.to_string()
        });
        return Err(fail(
            ErrorKind::ConnectionFailed,
            match to {
                Some(to) => format!("{host} points to another address: {to}"),
                None => format!("{host} points to another address."),
            },
            "NEXUS doesn't follow this by itself, so your password can't end up somewhere unexpected. If you trust that address and it is the WebDAV address, use it here.",
        ));
    }
    if answer.status == 401 {
        let methods: Vec<String> = answer.sign_in_methods().iter().filter_map(|m| m.split_whitespace().next().map(str::to_ascii_lowercase)).collect();
        if !methods.iter().any(|m| m == "basic") {
            record("Sign in", false, format!("The server offers only: {}", methods.join(", ")));
            return Err(fail(ErrorKind::Unsupported, format!("{host} asks for a kind of sign-in NEXUS doesn't support yet ({}).", methods.join(", ")), "NEXUS signs in to WebDAV with \"Basic\" sign-in. The server's administrator may be able to turn it on (over https)."));
        }
    }
    drop(answer);

    // 2. Sign in.
    let Some(password) = secret else { return Err(DavOpenError::NeedsSecret { rejected: false }) };
    http = Arc::into_inner(first).expect("the first answer is closed");
    http.sign_in(p.username.trim(), password);
    let http = Arc::new(http);
    let answer = propfind(&http, &target, "0", WANTED).map_err(|e| Failed(connect_error(e, &host)))?;
    if answer.status == 401 {
        record("Sign in", false, "User name or password not accepted".into());
        return Err(DavOpenError::NeedsSecret { rejected: true });
    }
    record("Sign in", true, format!("Signed in as {}", p.username.trim()));

    // 3. The folder itself.
    let not_dav = "Copy the WebDAV address from the server's settings or help; it usually has a path after the server name. For Nextcloud it looks like https://cloud.example.com/remote.php/dav/files/USERNAME/.";
    let root = match answer.status {
        207 => match answer.text(LISTING_LIMIT).and_then(|x| parse_multistatus(&x)) {
            Ok((items, _)) => items.into_iter().next(),
            Err(e) => {
                record("Open folder", false, e.to_string());
                return Err(Failed(connect_error(e, &host)));
            }
        },
        403 => {
            record("Open folder", false, "Not allowed".into());
            return Err(fail(ErrorKind::PermissionDenied, format!("This account is not allowed to open this folder on {host}."), "Check the folder in the address, or ask the server's administrator."));
        }
        404 | 409 | 410 => {
            record("Open folder", false, "Nothing at this address".into());
            return Err(fail(ErrorKind::NotFound, format!("{host} has no folder at this address."), not_dav));
        }
        s => {
            record("Open folder", false, format!("The server answered with status {s}"));
            return Err(fail(ErrorKind::Unsupported, format!("{host} answers, but not as a WebDAV server (status {s})."), not_dav));
        }
    };
    let Some(root) = root.filter(|r| r.dir) else {
        record("Open folder", false, "Not a folder".into());
        return Err(fail(ErrorKind::InvalidPath, format!("This address on {host} is not a folder."), not_dav));
    };
    record("Open folder", true, "The folder can be opened".into());
    Ok(DavConn { pid: provider_id(p.id), name: p.name.clone(), http, origin: url.origin().ascii_serialization(), base, root: root.path })
}

impl Server for DavConn {
    fn pid(&self) -> &str {
        &self.pid
    }
    fn provider(self: Arc<Self>) -> Arc<dyn StorageProvider> {
        Arc::new(DavProvider(self))
    }
    fn vfs(self: Arc<Self>) -> Arc<dyn Vfs> {
        Arc::new(DavFs(self))
    }
}

// ---- StorageProvider --------------------------------------------------------------

pub fn capabilities() -> CapabilitySet {
    CapabilitySet::from_fn(|c| match c {
        Capability::ListDirectory | Capability::MetadataRetrieval | Capability::CreateDirectory | Capability::Rename => Support::Native,
        Capability::Delete => Support::managed("Permanent for NEXUS, which asks first. Some servers, such as Nextcloud, keep deleted items in a trash of their own."),
        Capability::Copy => Support::managed("Through the NEXUS transfer queue: temporary file, size verification, then rename into place."),
        Capability::Move => Support::managed("A rename on the same server; to other storage NEXUS copies, verifies, then deletes the source."),
        Capability::Upload | Capability::Download => Support::managed("Copy or move between this server and other storage through the transfer queue."),
        Capability::AtomicOperations => Support::managed("The server refuses by itself to replace an existing item. Whether replacing one happens in a single step depends on the server."),
        Capability::ServerSideCopy => Support::planned("WebDAV servers can copy by themselves, but NEXUS doesn't use that yet: copies within the server pass through this PC."),
        Capability::FileWatching => Support::managed("WebDAV has no change notifications, so NEXUS re-reads an open folder every 5 seconds and refreshes it when something changed."),
        Capability::VersionHistory => Support::unsupported("Not part of basic WebDAV. A server that keeps versions itself shows them on its website."),
        Capability::ReadFile | Capability::FilePreview => Support::managed("Previews read up to 256 KB of text, or an image of up to 20 MB, from the server."),
        Capability::WriteFile => Support::managed("Edit with an editor of your choice: NEXUS downloads the file, watches it, and uploads every save, with a warning if the server copy changed meanwhile."),
        Capability::Permissions => Support::unsupported("Basic WebDAV has no permissions to show or change."),
        Capability::SymbolicLinks => Support::unsupported("WebDAV shows only files and folders."),
        Capability::Checksums => Support::managed("SHA-256, SHA-512, SHA-1 and MD5 in Properties, computed by reading the file from the server."),
        Capability::QuotaInformation => Support::managed("Free space is shown in Properties when the server reports it and has a limit."),
        Capability::Search => Support::managed("Search by name or by text inside files, in a folder and every folder inside it; every file searched for text is read over the connection."),
        Capability::RecursiveScan => Support::managed("Analyze storage lists every folder over the connection (large trees take a while); finding duplicates reads the candidate files from the server."),
        Capability::MetadataModification => Support::managed("Uploads ask the server to keep the file's date. Nextcloud and ownCloud do; many others use the time of the upload."),
        Capability::ResumableTransfers => Support::managed("Downloads continue where they stopped. An upload that breaks off starts that file again, because WebDAV can't add to a file."),
    })
}

fn entry(path: &str, name: &str, i: &Item) -> Entry {
    Entry {
        name: name.to_string(),
        path: path.to_string(),
        kind: if i.dir { EntryKind::Directory } else { EntryKind::File },
        link_target_kind: None,
        size: i.size.filter(|_| !i.dir),
        modified: i.modified,
        created: None,
        extension: (!i.dir).then(|| name.rfind('.').filter(|at| *at > 0).map(|at| name[at + 1..].to_lowercase())).flatten(),
        hidden: name.starts_with('.'),
        system: false,
        readonly: false,
        online_only: false,
    }
}

pub struct DavProvider(pub Arc<DavConn>);

impl DavProvider {
    /// Run a blocking request off the async runtime.
    async fn run<T: Send + 'static>(&self, op: &str, path: &str, f: impl FnOnce(&DavConn) -> io::Result<T> + Send + 'static) -> NexusResult<T> {
        let c = self.0.clone();
        let r = tokio::task::spawn_blocking(move || f(&c)).await.map_err(|e| NexusError::new(ErrorKind::Internal, "The request failed unexpectedly.").with_detail(e.to_string()).op(op))?;
        r.map_err(|e| self.explain(op, path, &e))
    }

    fn explain(&self, op: &str, path: &str, e: &io::Error) -> NexusError {
        use io::ErrorKind as K;
        if e.get_ref().is_some_and(|x| x.is::<Failure>()) {
            let kind = if e.kind() == K::TimedOut { ErrorKind::Timeout } else { ErrorKind::Unavailable };
            return NexusError::new(kind, format!("{}: {e}.", self.0.name)).op(op).provider(&self.0.pid).hint("Check your network and that the server is on, then try again.");
        }
        let mut n = NexusError::from_io(e, path).op(op).provider(&self.0.pid);
        if e.to_string().contains("no longer accepts") {
            n = NexusError::new(ErrorKind::AuthenticationFailed, format!("{e}.")).op(op).provider(&self.0.pid);
        }
        n
    }
}

#[async_trait]
impl StorageProvider for DavProvider {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: self.0.pid.clone(), kind: ProviderKind::WebDav, display_name: self.0.name.clone() }
    }

    async fn capabilities(&self, _path: &str) -> NexusResult<CapabilitySet> {
        Ok(capabilities())
    }

    async fn space(&self, path: &str) -> NexusResult<Option<Space>> {
        let path = normalize(path)?;
        let p = path.clone();
        let (items, _) = self.run("space", &path, move |c| c.ask(&p, true, "0", WANTED_SPACE)).await?;
        // A negative number is a server's way to say "no limit" or "unknown".
        Ok(items.first().and_then(|i| match (i.free, i.used) {
            (Some(free), Some(used)) if free >= 0 && used >= 0 => Some(Space { total_bytes: free.saturating_add(used) as u64, free_bytes: free as u64 }),
            _ => None,
        }))
    }

    async fn list_dir(&self, path: &str) -> NexusResult<Listing> {
        let path = normalize(path)?;
        let p = path.clone();
        let (items, skipped) = self.run("list_directory", &path, move |c| c.items(&p)).await?;
        let entries = items.iter().map(|(name, i)| entry(&join(&path, name), name, i)).collect();
        Ok(Listing { provider_id: self.0.pid.clone(), parent: parent(&path), path, entries, skipped })
    }

    async fn stat(&self, path: &str) -> NexusResult<Entry> {
        let path = normalize(path)?;
        let p = path.clone();
        let i = self.run("stat", &path, move |c| c.item(&p)).await?;
        let i = i.ok_or_else(|| NexusError::new(ErrorKind::NotFound, format!("\"{path}\" was not found on the server.")).op("stat"))?;
        Ok(entry(&path, &base_name(&path).unwrap_or_else(|| "/".into()), &i))
    }

    async fn create_dir(&self, parent_dir: &str, name: &str) -> NexusResult<Entry> {
        validate_name(name)?;
        let path = join(&normalize(parent_dir)?, name.trim());
        let p = path.clone();
        self.run("create_folder", name.trim(), move |c| {
            // Asked first, because 405 can also mean that the server allows no new folders at all.
            if c.item(&p)?.is_some() {
                return Err(refused(412));
            }
            c.make_dir(&p)
        })
        .await?;
        self.stat(&path).await
    }

    async fn rename(&self, path: &str, new_name: &str) -> NexusResult<Entry> {
        validate_name(new_name)?;
        let path = normalize(path)?;
        let dir = parent(&path).ok_or_else(|| NexusError::new(ErrorKind::InvalidPath, "This connection's own folder can't be renamed.").op("rename"))?;
        let target = join(&dir, new_name.trim());
        if target != path {
            let (from, to) = (path.clone(), target.clone());
            self.run("rename", new_name.trim(), move |c| c.relocate(&from, &to, false)).await?;
        }
        self.stat(&target).await
    }

    async fn delete(&self, paths: Vec<String>, permanent: bool) -> NexusResult<DeleteReport> {
        if !permanent {
            return Err(NexusError::new(ErrorKind::Unsupported, "WebDAV has no Recycle Bin that NEXUS could use, so items can only be deleted permanently.")
                .op("delete")
                .provider(&self.0.pid)
                .hint("Confirm a permanent delete to continue."));
        }
        let mut report = DeleteReport { deleted: vec![], failed: vec![], recycled: false };
        for p in paths {
            let path = match normalize(&p) {
                Ok(p) if p != "/" => p,
                _ => {
                    report.failed.push(DeleteFailure { path: p, message: "This connection's own folder can't be deleted.".into() });
                    continue;
                }
            };
            let q = path.clone();
            let r = self.run("delete", &path, move |c| c.item(&q)?.ok_or_else(|| refused(404)).and_then(|i| c.erase(&q, i.dir))).await;
            match r {
                Ok(()) => report.deleted.push(path),
                Err(e) => report.failed.push(DeleteFailure { path, message: e.message }),
            }
        }
        Ok(report)
    }
}

// ---- Vfs (for the transfer engine) ------------------------------------------------

pub struct DavFs(pub Arc<DavConn>);

fn vstat(i: &Item) -> VStat {
    // A file without a size can't be verified after copying, so it isn't treated as one.
    let kind = if i.dir { VKind::Dir } else if i.size.is_some() { VKind::File } else { VKind::Other };
    VStat { kind, size: if kind == VKind::File { i.size.unwrap_or(0) } else { 0 }, modified: i.modified }
}

struct Sending(Option<Upload>);

impl Write for Sending {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let u = self.0.as_mut().ok_or_else(|| io::Error::other("the upload has ended"))?;
        u.write(buf).map_err(|e| {
            // The server may have broken off with a reason, such as a full disk.
            let lost = e.kind() == io::ErrorKind::ConnectionAborted;
            match lost.then(|| u.refusal()).flatten() {
                Some(s) if s >= 300 => refused(s),
                _ => e,
            }
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl VWrite for Sending {
    fn finish(mut self: Box<Self>, _modified: Option<i64>) -> io::Result<()> {
        done(self.0.take().ok_or_else(|| io::Error::other("the upload has ended"))?.finish()?)
    }
}

impl Vfs for DavFs {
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
        a.trim_end_matches('/') == b.trim_end_matches('/')
    }
    fn is_within(&self, path: &str, ancestor: &str) -> bool {
        path == ancestor || path.starts_with(&format!("{}/", ancestor.trim_end_matches('/')))
    }
    fn normalize(&self, path: &str) -> io::Result<String> {
        normalize(path).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.message))
    }
    fn can_rename(&self, _from: &str, _to: &str) -> bool {
        true
    }

    fn lstat(&self, path: &str) -> io::Result<Option<VStat>> {
        Ok(self.0.item(path)?.as_ref().map(vstat))
    }

    fn list(&self, path: &str) -> io::Result<Vec<(String, VStat)>> {
        Ok(self.0.items(path)?.0.iter().map(|(n, i)| (n.clone(), vstat(i))).collect())
    }

    fn mkdir_all(&self, path: &str) -> io::Result<()> {
        let mut cur = String::new();
        for seg in path.split('/').filter(|s| !s.is_empty()) {
            cur = format!("{cur}/{seg}");
            match self.0.item(&cur)? {
                Some(i) if i.dir => {}
                Some(_) => return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("\"{cur}\" exists and is not a folder."))),
                None => match self.0.make_dir(&cur) {
                    // Another transfer made it in the meantime.
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    r => r?,
                },
            }
        }
        Ok(())
    }

    fn rename(&self, from: &str, to: &str, replace: bool) -> io::Result<()> {
        self.0.relocate(from, to, replace)
    }

    fn remove_file(&self, path: &str) -> io::Result<()> {
        // DELETE would take a folder with everything in it.
        match self.0.item(path)? {
            Some(i) if i.dir => Err(io::Error::new(io::ErrorKind::IsADirectory, "It is a folder now")),
            Some(_) => self.0.erase(path, false),
            None => Err(refused(404)),
        }
    }

    fn remove_dir(&self, path: &str) -> io::Result<()> {
        let (items, skipped) = self.0.items(path)?;
        if !items.is_empty() || skipped > 0 {
            return Err(io::Error::new(io::ErrorKind::DirectoryNotEmpty, "The folder is not empty"));
        }
        self.0.erase(path, true)
    }

    fn open_read(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        let a = self.0.http.call("GET", &self.0.target(path, false), &[], &[])?;
        if a.status != 200 {
            return Err(refused(a.status));
        }
        Ok(Box::new(a))
    }

    fn open_read_at(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        if offset == 0 {
            return self.open_read(path);
        }
        let a = self.0.http.call("GET", &self.0.target(path, false), &[("Range", &format!("bytes={offset}-"))], &[])?;
        match a.status {
            206 if a.content_range().is_some_and(|r| r.trim().starts_with(&format!("bytes {offset}-"))) => Ok(Box::new(a)),
            206 => Err(io::Error::new(io::ErrorKind::InvalidData, "The server sent a different part of the file than was asked for")),
            // The server only sends whole files.
            200 => skip_to(Box::new(a), offset),
            // Nothing after `offset`: exactly the end, or a shorter file than expected.
            416 => skip_to(self.open_read(path)?, offset),
            s => Err(refused(s)),
        }
    }

    fn can_append(&self) -> bool {
        false
    }

    fn create(&self, _path: &str) -> io::Result<Box<dyn VWrite>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "an upload needs the file's size"))
    }

    fn create_sized(&self, path: &str, size: u64, modified: Option<i64>) -> io::Result<Box<dyn VWrite>> {
        // Understood by Nextcloud and ownCloud; other servers ignore it.
        let date = modified.filter(|m| *m > 0).map(|m| (m / 1000).to_string());
        let mut headers = vec![("Content-Type", "application/octet-stream")];
        headers.extend(date.iter().map(|d| ("X-OC-Mtime", d.as_str())));
        Ok(Box::new(Sending(Some(self.0.http.upload(&self.0.target(path, false), size, &headers)?))))
    }
}

pub(crate) fn skip_to(mut r: Box<dyn Read + Send>, offset: u64) -> io::Result<Box<dyn Read + Send>> {
    if io::copy(&mut (&mut r).take(offset), &mut io::sink())? != offset {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the file is shorter than expected"));
    }
    Ok(r)
}
