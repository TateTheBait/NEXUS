//! FTP servers, encrypted (FTPS) or not. Paths are the server's own, as with SFTP.
//!
//! FTP does one thing at a time per connection, so a connection in NEXUS is a small pool of
//! signed-in sessions: a transfer keeps one busy while folders are browsed on another.

mod control;
pub(crate) mod listing;
#[cfg(test)]
mod test_server;
#[cfg(test)]
mod tests;

use crate::db::{AuthMethod, ConnectionProfile};
use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::ops::{DeleteFailure, DeleteReport};
use crate::providers::capabilities::{Capability, CapabilitySet, Support};
use crate::providers::{Entry, EntryKind, Listing, ProviderInfo, ProviderKind, StorageProvider};
use crate::server::{OpenError, Server};
use crate::sftp::provider::{base_name, join, normalize, parent, validate_name};
use crate::sftp::session::TestStep;
use crate::transfer::vfs::{VKind, VStat, VWrite, Vfs};
use async_trait::async_trait;
use control::{failure, is_certificate, is_failure, Encryption, Session, SignIn, Target, Wire};
use listing::Item;
use std::io::{self, ErrorKind as K, Read, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const LISTING_LIMIT: u64 = 64 << 20;
/// Idle sessions kept for the next request.
const KEEP: usize = 4;

struct Pool {
    idle: Vec<(Session, Instant)>,
    busy: usize,
}

pub struct FtpConn {
    /// `ftp:<id>`, encrypted or not.
    pub pid: String,
    pub name: String,
    home: String,
    start: String,
    target: Arc<Target>,
    user: String,
    password: Zeroizing<String>,
    pool: Mutex<Pool>,
    freed: Condvar,
}

pub fn provider_id(id: i64) -> String {
    format!("ftp:{id}")
}

pub fn validate(p: &ConnectionProfile) -> NexusResult<()> {
    let bad = |m: &str| Err(NexusError::new(ErrorKind::InvalidPath, m.to_string()).op("save_connection"));
    let host = p.host.trim();
    if host.is_empty() {
        return bad("Enter the server's address.");
    }
    if host.contains(char::is_whitespace) || host.contains(['/', '@']) {
        return bad("Enter only the server name or IP address, without \"ftp://\", a user name, or a path.");
    }
    if p.port == 0 {
        return bad("Enter a port between 1 and 65535 (FTP normally uses 21).");
    }
    if p.protocol == "ftp" && p.port == 990 {
        return bad("Port 990 is for encrypted FTP. Choose the encrypted connection, or another port.");
    }
    if p.auth != AuthMethod::Password {
        return bad("FTP signs in with a user name and password.");
    }
    if p.username.trim().is_empty() {
        return bad("Enter your user name on the server, or \"anonymous\" if it is open to everyone.");
    }
    if p.username.contains(char::is_control) {
        return bad("The user name contains an invalid character.");
    }
    if let Some(sp) = p.start_path.as_deref().filter(|s| !s.trim().is_empty()) {
        normalize(sp).map_err(|e| e.op("save_connection"))?;
    }
    Ok(())
}

// ---- Sessions -------------------------------------------------------------------

/// A session borrowed from the pool. It goes back unless its state is unknown.
struct Lease<'a> {
    conn: &'a FtpConn,
    s: Option<Session>,
}

impl std::ops::Deref for Lease<'_> {
    type Target = Session;
    fn deref(&self) -> &Session {
        self.s.as_ref().expect("held until dropped")
    }
}
impl std::ops::DerefMut for Lease<'_> {
    fn deref_mut(&mut self) -> &mut Session {
        self.s.as_mut().expect("held until dropped")
    }
}
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if let Some(s) = self.s.take() {
            self.conn.give_back(s);
        }
    }
}

impl FtpConn {
    fn give_back(&self, s: Session) {
        let mut p = self.pool.lock().unwrap();
        p.busy -= 1;
        let mut done = Some(s);
        if p.idle.len() < KEEP && !done.as_ref().is_some_and(|s| s.dead) {
            p.idle.extend(done.take().map(|s| (s, Instant::now())));
        }
        drop(p);
        self.freed.notify_one();
    }

    /// A signed-in session that nobody else is using.
    fn take(&self) -> io::Result<Session> {
        let give_up = Instant::now() + Duration::from_secs(30);
        loop {
            let idle = {
                let mut p = self.pool.lock().unwrap();
                p.busy += 1;
                p.idle.pop()
            };
            let r = match idle {
                Some((mut s, since)) => {
                    // Servers hang up on quiet sessions.
                    let quiet = since.elapsed();
                    if quiet < Duration::from_secs(10) || (quiet < Duration::from_secs(600) && s.cmd("NOOP", None).is_ok_and(|r| r.ok())) {
                        return Ok(s);
                    }
                    s.dead = true;
                    self.pool.lock().unwrap().busy -= 1;
                    continue;
                }
                None => Session::reach(&self.target).map_err(SignIn::Failed).and_then(|mut s| s.sign_in(&self.user, &self.password).map(|()| s)),
            };
            let mut p = self.pool.lock().unwrap();
            let e = match r {
                Ok(s) => return Ok(s),
                Err(SignIn::Rejected) => io::Error::new(K::PermissionDenied, "The server no longer accepts the user name and password. Disconnect and connect again"),
                Err(SignIn::Busy(m)) => failure(K::Other, m),
                Err(SignIn::Failed(e)) => e,
            };
            p.busy -= 1;
            // Many servers allow only a few connections: wait for one of ours to be free.
            let left = give_up.saturating_duration_since(Instant::now());
            if p.busy == 0 && p.idle.is_empty() || left.is_zero() || is_certificate(&e) {
                return Err(e);
            }
            if p.idle.is_empty() {
                drop(self.freed.wait_timeout(p, left.min(Duration::from_secs(3))).unwrap());
            }
        }
    }

    fn lease(&self) -> io::Result<Lease<'_>> {
        Ok(Lease { conn: self, s: Some(self.take()?) })
    }
}

// ---- Requests -------------------------------------------------------------------

fn missing() -> io::Error {
    io::Error::new(K::NotFound, "It no longer exists on the server")
}
fn taken() -> io::Error {
    io::Error::new(K::AlreadyExists, "An item with this name already exists")
}

/// Everything in a folder, with names that are safe to use in a path.
fn items(s: &mut Session, path: &str) -> io::Result<(Vec<Item>, u32)> {
    // Entered first: LIST would read a folder name with spaces or a dash as options, and an
    // unknown folder would look like an empty one.
    let r = s.cmd("CWD", Some(path))?;
    if !r.ok() {
        let e = r.refused();
        return Err(if e.kind() == K::Other { io::Error::new(K::NotFound, "The folder does not exist or can't be opened") } else { e });
    }
    loop {
        let mlsd = s.features.mlst;
        let mut started = if mlsd {
            s.data("MLSD", None, 0)?
        } else if s.features.unix {
            // With the hidden files.
            s.data("LIST", Some("-a"), 0)?
        } else {
            s.data("LIST", None, 0)?
        };
        if !mlsd && s.features.unix && started.is_err() {
            started = s.data("LIST", None, 0)?;
        }
        let mut wire = match started {
            Ok(w) => w,
            Err(r) if mlsd && r.unknown() => {
                s.features.mlst = false;
                continue;
            }
            // Some servers refuse to list an empty folder.
            Err(r) if r.says(&["no files", "empty"]) => return Ok((vec![], 0)),
            Err(r) => return Err(r.refused()),
        };
        let mut bytes = vec![];
        let read = (&mut wire).take(LISTING_LIMIT + 1).read_to_end(&mut bytes);
        drop(wire);
        if let Err(e) = read {
            s.dead = true;
            return Err(e);
        }
        if bytes.len() as u64 > LISTING_LIMIT {
            s.dead = true;
            return Err(io::Error::new(K::FileTooLarge, "The folder has too many items to list"));
        }
        s.done()?;
        // A name that isn't UTF-8 could be shown but not used: count it as skipped.
        let (mut text, mut skipped) = (String::with_capacity(bytes.len()), 0);
        for line in bytes.split(|b| *b == b'\n') {
            match std::str::from_utf8(line) {
                Ok(l) => {
                    text.push_str(l);
                    text.push('\n');
                }
                Err(_) => skipped += 1,
            }
        }
        let now = crate::transfer::vfs::ms(std::time::SystemTime::now()).unwrap_or(0);
        let (mut items, odd) = listing::parse(&text, mlsd, now);
        let all = items.len();
        items.retain(|i| validate_name(&i.name).is_ok() && i.name.trim() == i.name && !i.name.contains(char::is_control));
        let unsafe_names = (all - items.len()) as u32;
        return Ok((items, skipped + odd + unsafe_names));
    }
}

fn folder(name: String) -> Item {
    Item { name, kind: VKind::Dir, size: None, modified: None }
}

/// One item, without following a link where the server lets us see it.
fn item(s: &mut Session, path: &str) -> io::Result<Option<Item>> {
    let name = base_name(path).unwrap_or_default();
    if name.is_empty() {
        return Ok(Some(folder(name)));
    }
    if s.features.mlst {
        let r = s.cmd("MLST", Some(path))?;
        if r.ok() {
            return match r.lines.iter().find_map(|l| listing::own_facts(l)) {
                Some(i) => Ok(Some(Item { name, ..i })),
                None => Err(failure(K::InvalidData, "The server's answer about an item made no sense")),
            };
        }
        if !r.unknown() {
            let e = r.refused();
            return if is_failure(&e) || e.kind() == K::PermissionDenied { Err(e) } else { Ok(None) };
        }
        s.features.mlst = false;
    }
    // Older servers. A listing of the parent would say more, but asking for it with every
    // file would make copying into a large folder very slow.
    let size = s.cmd("SIZE", Some(path))?;
    let is_dir = s.cmd("CWD", Some(path))?.ok();
    // Some servers tell a size for folders too.
    if size.code == 213 && !is_dir {
        let modified = s.cmd("MDTM", Some(path))?;
        let modified = (modified.code == 213).then(|| listing::from_stamp(&modified.text())).flatten();
        if let Ok(n) = size.text().parse() {
            return Ok(Some(Item { name, kind: VKind::File, size: Some(n), modified }));
        }
    }
    if is_dir || size.unknown() {
        let found = match items(s, &parent(path).unwrap_or_else(|| "/".into())) {
            Ok((all, _)) => all.into_iter().find(|i| i.name == name),
            Err(e) if is_dir && !is_failure(&e) => None,
            Err(e) => return Err(e),
        };
        return Ok(found.or_else(|| is_dir.then(|| folder(name))));
    }
    Ok(None)
}

fn make_dir(s: &mut Session, path: &str) -> io::Result<()> {
    let r = s.cmd("MKD", Some(path))?;
    if r.ok() {
        return Ok(());
    }
    let e = r.refused();
    Err(if !is_failure(&e) && item(s, path)?.is_some() { taken() } else { e })
}

fn rename_now(s: &mut Session, from: &str, to: &str) -> io::Result<()> {
    let r = s.cmd("RNFR", Some(from))?;
    if r.code != 350 {
        return Err(r.refused());
    }
    let r = s.cmd("RNTO", Some(to))?;
    if r.ok() {
        Ok(())
    } else {
        Err(r.refused())
    }
}

/// Rename. Many servers replace whatever is in the way without asking, so it is checked
/// first; FTP has no way to check and rename in one step.
fn relocate(s: &mut Session, from: &str, to: &str, replace: bool) -> io::Result<()> {
    if !replace {
        // The same name in other capitals can be the item itself or, on Unix, another one.
        let itself = from.to_lowercase() == to.to_lowercase();
        let exists = if itself {
            let name = base_name(to).unwrap_or_default();
            items(s, &parent(to).unwrap_or_else(|| "/".into()))?.0.iter().any(|i| i.name == name)
        } else {
            item(s, to)?.is_some()
        };
        if exists {
            return Err(taken());
        }
        return rename_now(s, from, to);
    }
    let Err(e) = rename_now(s, from, to) else { return Ok(()) };
    if is_failure(&e) || item(s, from)?.is_none() || !item(s, to)?.is_some_and(|i| i.kind != VKind::Dir) {
        return Err(e);
    }
    // Windows servers never replace. Set the old file aside, and put it back if this fails.
    let mut aside = None;
    for n in 1..100 {
        let p = format!("{to}.nexus-old{n}");
        if item(s, &p)?.is_none() {
            aside = Some(p);
            break;
        }
    }
    let aside = aside.ok_or(e)?;
    rename_now(s, to, &aside)?;
    if let Err(e) = rename_now(s, from, to) {
        return Err(match rename_now(s, &aside, to) {
            Ok(()) => e,
            Err(_) => io::Error::new(e.kind(), format!("{e}. The previous file is now called \"{aside}\"")),
        });
    }
    let _ = s.cmd("DELE", Some(&aside));
    Ok(())
}

/// Delete an item, and a folder with everything in it. Links are removed, never followed.
fn erase(s: &mut Session, path: &str, kind: VKind, depth: u32) -> io::Result<()> {
    // Tried for folders too: some servers show a link to a folder as a folder, and going into
    // it would delete what it points to. DELE removes the link and refuses a real folder.
    let r = s.cmd("DELE", Some(path))?;
    if r.ok() {
        return Ok(());
    }
    let refused = r.refused();
    if kind != VKind::Dir || is_failure(&refused) {
        return Err(refused);
    }
    if depth > 200 {
        return Err(io::Error::other("The folders are nested too deeply"));
    }
    if s.cmd("RMD", Some(path))?.ok() {
        return Ok(());
    }
    for i in items(s, path)?.0 {
        erase(s, &join(path, &i.name), i.kind, depth + 1)?;
    }
    let r = s.cmd("RMD", Some(path))?;
    if r.ok() {
        Ok(())
    } else {
        Err(r.refused())
    }
}

// ---- Connecting -------------------------------------------------------------------

fn connect_error(e: io::Error, t: &Target) -> NexusError {
    let (kind, hint) = if is_certificate(&e) {
        (
            ErrorKind::ConnectionFailed,
            "NEXUS did not sign in, and sent no password. Use the exact server name the certificate was issued for; a web host often tells you a different name for FTP than your own domain. If this is your own device with its own certificate, install that certificate in Windows as a trusted root.",
        )
    } else {
        match e.kind() {
            K::TimedOut => (ErrorKind::Timeout, "Check that the server is on, and that the address and port are right."),
            K::InvalidData => (ErrorKind::Unsupported, "Check the port. FTP normally uses 21, and 990 when it is encrypted from the start. Port 22 is SFTP, which is a different choice in NEXUS."),
            K::Unsupported if t.encryption == Encryption::None => (ErrorKind::Unsupported, "Choose the encrypted connection (FTPS) for this server."),
            K::Unsupported => (ErrorKind::Unsupported, "NEXUS did not continue without encryption. Ask the server's administrator about FTPS or SFTP; only use unencrypted FTP if you accept that others could read your password and files."),
            K::PermissionDenied => (ErrorKind::AuthenticationFailed, "Check the user name, or ask the server's administrator."),
            _ => (ErrorKind::ConnectionFailed, "Check the address and port, that the server is on, and your network connection."),
        }
    };
    NexusError::new(kind, format!("Could not connect to {}: {e}.", t.host)).op("connect").provider("ftp").hint(hint)
}

/// Connect, sign in and open the first folder. Blocking. The password is sent only after
/// encryption is on and the certificate was accepted, unless plain FTP was chosen.
pub fn open(p: &ConnectionProfile, secret: Option<&str>, mut steps: Option<&mut Vec<TestStep>>) -> Result<FtpConn, OpenError> {
    use OpenError::Failed;
    validate(p).map_err(Failed)?;
    let encryption = match (p.protocol.as_str(), p.port) {
        ("ftp", _) => Encryption::None,
        (_, 990) => Encryption::Implicit,
        _ => Encryption::Explicit,
    };
    let mut t = Instant::now();
    let mut record = |name: &str, ok: bool, detail: String| {
        if let Some(v) = steps.as_deref_mut() {
            v.push(TestStep { name: name.into(), ok, detail, millis: t.elapsed().as_millis() as u64 });
        }
        t = Instant::now();
    };
    let target = Arc::new(Target::new(p.host.trim(), p.port, encryption).map_err(|e| Failed(NexusError::new(ErrorKind::Internal, format!("{e}.")).op("connect")))?);

    let mut s = match Session::reach(&target) {
        Ok(s) => s,
        Err(e) => {
            record("Connect", false, e.to_string());
            return Err(Failed(connect_error(e, &target)));
        }
    };
    record("Connect", true, if encryption == Encryption::None { format!("Reached {}, without encryption", target.host) } else { format!("Reached {}; encrypted, and its certificate is valid", target.host) });

    let user = p.username.trim();
    let password = match secret {
        Some(x) => Zeroizing::new(x.to_string()),
        // By custom, open servers take anything here.
        None if user.eq_ignore_ascii_case("anonymous") => Zeroizing::new("anonymous@".into()),
        None => return Err(OpenError::NeedsSecret { rejected: false }),
    };
    if password.contains(['\r', '\n', '\0']) {
        return Err(Failed(NexusError::new(ErrorKind::AuthenticationFailed, "The password contains a line break, which FTP can't send.").op("connect").provider("ftp")));
    }
    match s.sign_in(user, &password) {
        Ok(()) => record("Sign in", true, format!("Signed in as {user}")),
        Err(SignIn::Rejected) => {
            record("Sign in", false, "User name or password not accepted".into());
            return Err(OpenError::NeedsSecret { rejected: true });
        }
        Err(SignIn::Busy(m)) => {
            record("Sign in", false, m.clone());
            return Err(Failed(NexusError::new(ErrorKind::ConnectionFailed, format!("{}: {m}.", target.host)).op("connect").provider("ftp").hint("Close other programs that use this server, or try again later.")));
        }
        Err(SignIn::Failed(e)) => {
            record("Sign in", false, e.to_string());
            return Err(Failed(connect_error(e, &target)));
        }
    }

    // The account's own folder is where the server puts us.
    let home = (|| {
        let r = s.cmd("PWD", None).ok().filter(|r| r.code == 257)?;
        let line = r.lines.last()?.clone();
        let (from, to) = (line.find('"')? + 1, line.rfind('"')?);
        normalize(&line.get(from..to)?.replace("\"\"", "\"")).ok()
    })()
    .unwrap_or_else(|| "/".into());
    let start = match p.start_path.as_deref().filter(|x| !x.trim().is_empty()) {
        Some(x) => normalize(x).map_err(Failed)?,
        None => home.clone(),
    };
    // Also shows that file connections get through firewalls, which is what fails most often.
    if let Err(e) = items(&mut s, &start) {
        record("Open folder", false, e.to_string());
        return Err(Failed(if is_failure(&e) || e.kind() == K::Unsupported {
            NexusError::new(ErrorKind::ConnectionFailed, format!("Signed in to {}, but the folder could not be listed: {e}.", target.host))
                .op("connect")
                .provider("ftp")
                .hint("FTP uses a second connection for listings and files. A firewall on the server's side has to let its passive ports through; ask the server's administrator.")
        } else {
            NexusError::from_io(&e, &start).op("connect").provider("ftp").hint("Check the start folder, or leave it empty.")
        }));
    }
    record("Open folder", true, format!("Opened {start}"));
    Ok(FtpConn {
        pid: provider_id(p.id),
        name: p.name.clone(),
        home,
        start,
        target,
        user: user.into(),
        password,
        pool: Mutex::new(Pool { idle: vec![(s, Instant::now())], busy: 0 }),
        freed: Condvar::new(),
    })
}

impl Server for FtpConn {
    fn pid(&self) -> &str {
        &self.pid
    }
    fn folders(&self) -> (String, String) {
        (self.home.clone(), self.start.clone())
    }
    fn provider(self: Arc<Self>) -> Arc<dyn StorageProvider> {
        Arc::new(FtpProvider(self))
    }
    fn vfs(self: Arc<Self>) -> Arc<dyn Vfs> {
        Arc::new(FtpFs(self))
    }
}

// ---- StorageProvider ----------------------------------------------------------------

fn capabilities() -> CapabilitySet {
    CapabilitySet::from_fn(|c| match c {
        Capability::ListDirectory | Capability::MetadataRetrieval | Capability::CreateDirectory | Capability::Rename => Support::Native,
        Capability::Delete => Support::managed("Permanent: FTP servers have no Recycle Bin. NEXUS asks first, and empties a folder item by item."),
        Capability::Copy => Support::managed("Through the NEXUS transfer queue: temporary file, size verification, then rename into place."),
        Capability::Move => Support::managed("A rename on the same server; to other storage NEXUS copies, verifies, then deletes the source."),
        Capability::Upload | Capability::Download => Support::managed("Copy or move between this server and other storage through the transfer queue."),
        Capability::AtomicOperations => Support::managed("FTP can't rename only if the name is free: NEXUS checks first, but another program could take the name in between."),
        Capability::ServerSideCopy => Support::unsupported("FTP has no copy command, so copies within the server pass through this PC."),
        Capability::FileWatching => Support::managed("FTP has no change notifications, so NEXUS re-reads an open folder every 5 seconds and refreshes it when something changed."),
        Capability::VersionHistory => Support::unsupported("FTP has no file versions."),
        Capability::ReadFile | Capability::FilePreview => Support::managed("Previews read up to 256 KB of text, or an image of up to 20 MB, from the server."),
        Capability::WriteFile => Support::managed("Edit with an editor of your choice: NEXUS downloads the file, watches it, and uploads every save, with a warning if the server copy changed meanwhile."),
        Capability::Permissions => Support::unsupported("FTP has no standard way to show or change permissions."),
        Capability::SymbolicLinks => Support::managed("Links are marked where the server shows them as links, and are never copied."),
        Capability::Checksums => Support::managed("SHA-256, SHA-512, SHA-1 and MD5 in Properties, computed by reading the file from the server."),
        Capability::QuotaInformation => Support::unsupported("FTP has no standard way to ask for free space."),
        Capability::Search => Support::managed("Search by name or by text inside files, in a folder and every folder inside it; every file searched for text is read over the connection."),
        Capability::RecursiveScan => Support::managed("Analyze storage lists every folder over the connection (large trees take a while); finding duplicates reads the candidate files from the server."),
        Capability::MetadataModification => Support::managed("Uploads keep the file's date if the server offers it (MFMT); others use the time of the upload."),
        Capability::ResumableTransfers => Support::managed("An upload or download that breaks off keeps what arrived; Retry continues from there after checking it against the source."),
    })
}

fn entry(path: &str, i: &Item) -> Entry {
    let file = i.kind == VKind::File;
    Entry {
        name: if i.name.is_empty() { "/".into() } else { i.name.clone() },
        path: path.to_string(),
        kind: match i.kind {
            VKind::File => EntryKind::File,
            VKind::Dir => EntryKind::Directory,
            VKind::Link => EntryKind::Link,
            VKind::Other => EntryKind::Other,
        },
        link_target_kind: None,
        size: i.size.filter(|_| file),
        modified: i.modified,
        created: None,
        extension: file.then(|| i.name.rfind('.').filter(|at| *at > 0).map(|at| i.name[at + 1..].to_lowercase())).flatten(),
        hidden: i.name.starts_with('.'),
        system: false,
        readonly: false,
        online_only: false,
    }
}

pub struct FtpProvider(pub Arc<FtpConn>);

impl FtpProvider {
    /// Run blocking requests off the async runtime.
    async fn run<T: Send + 'static>(&self, op: &str, path: &str, f: impl FnOnce(&mut Session) -> io::Result<T> + Send + 'static) -> NexusResult<T> {
        let c = self.0.clone();
        let r = tokio::task::spawn_blocking(move || f(&mut *c.lease()?)).await.map_err(|e| NexusError::new(ErrorKind::Internal, "The request failed unexpectedly.").with_detail(e.to_string()).op(op))?;
        r.map_err(|e| {
            if is_failure(&e) {
                let kind = if e.kind() == K::TimedOut { ErrorKind::Timeout } else { ErrorKind::Unavailable };
                return NexusError::new(kind, format!("{}: {e}.", self.0.name)).op(op).provider(&self.0.pid).hint("Check your network and that the server is on, then try again.");
            }
            if e.to_string().contains("no longer accepts") {
                return NexusError::new(ErrorKind::AuthenticationFailed, format!("{e}.")).op(op).provider(&self.0.pid);
            }
            NexusError::from_io(&e, path).op(op).provider(&self.0.pid)
        })
    }
}

#[async_trait]
impl StorageProvider for FtpProvider {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: self.0.pid.clone(), kind: ProviderKind::Ftp, display_name: self.0.name.clone() }
    }

    async fn capabilities(&self, _path: &str) -> NexusResult<CapabilitySet> {
        Ok(capabilities())
    }

    async fn list_dir(&self, path: &str) -> NexusResult<Listing> {
        let path = normalize(path)?;
        let p = path.clone();
        let (items, skipped) = self.run("list_directory", &path, move |s| items(s, &p)).await?;
        let entries = items.iter().map(|i| entry(&join(&path, &i.name), i)).collect();
        Ok(Listing { provider_id: self.0.pid.clone(), parent: parent(&path), path, entries, skipped })
    }

    async fn stat(&self, path: &str) -> NexusResult<Entry> {
        let path = normalize(path)?;
        let p = path.clone();
        let i = self.run("stat", &path, move |s| item(s, &p)).await?;
        let i = i.ok_or_else(|| NexusError::new(ErrorKind::NotFound, format!("\"{path}\" was not found on the server.")).op("stat"))?;
        Ok(entry(&path, &i))
    }

    async fn create_dir(&self, parent_dir: &str, name: &str) -> NexusResult<Entry> {
        validate_name(name)?;
        let path = join(&normalize(parent_dir)?, name.trim());
        let p = path.clone();
        self.run("create_folder", name.trim(), move |s| {
            // Some servers answer "created" about a folder that is already there.
            if item(s, &p)?.is_some() {
                return Err(taken());
            }
            make_dir(s, &p)
        })
        .await?;
        self.stat(&path).await
    }

    async fn rename(&self, path: &str, new_name: &str) -> NexusResult<Entry> {
        validate_name(new_name)?;
        let path = normalize(path)?;
        let dir = parent(&path).ok_or_else(|| NexusError::new(ErrorKind::InvalidPath, "The server root can't be renamed.").op("rename"))?;
        let target = join(&dir, new_name.trim());
        if target != path {
            let (from, to) = (path.clone(), target.clone());
            self.run("rename", new_name.trim(), move |s| relocate(s, &from, &to, false)).await?;
        }
        self.stat(&target).await
    }

    async fn delete(&self, paths: Vec<String>, permanent: bool) -> NexusResult<DeleteReport> {
        if !permanent {
            return Err(NexusError::new(ErrorKind::Unsupported, "FTP servers have no Recycle Bin, so items can only be deleted permanently.")
                .op("delete")
                .provider(&self.0.pid)
                .hint("Confirm a permanent delete to continue."));
        }
        let mut report = DeleteReport { deleted: vec![], failed: vec![], recycled: false };
        for p in paths {
            let path = match normalize(&p) {
                Ok(p) if p != "/" => p,
                _ => {
                    report.failed.push(DeleteFailure { path: p, message: "The server root can't be deleted.".into() });
                    continue;
                }
            };
            let q = path.clone();
            let r = self.run("delete", &path, move |s| item(s, &q)?.ok_or_else(missing).and_then(|i| erase(s, &q, i.kind, 0))).await;
            match r {
                Ok(()) => report.deleted.push(path),
                Err(e) => report.failed.push(DeleteFailure { path, message: e.message }),
            }
        }
        Ok(report)
    }
}

// ---- Vfs (for the transfer engine) ----------------------------------------------------

pub struct FtpFs(pub Arc<FtpConn>);

/// A transfer under way: its session is busy until the server's last word.
struct Transfer {
    conn: Arc<FtpConn>,
    s: Option<Session>,
    wire: Option<Wire>,
}

impl Transfer {
    fn start(conn: &Arc<FtpConn>, verb: &str, path: &str, from: u64) -> io::Result<Self> {
        let mut lease = conn.lease()?;
        match lease.data(verb, Some(path), from)? {
            Ok(wire) => Ok(Self { conn: conn.clone(), s: lease.s.take(), wire: Some(wire) }),
            Err(r) => Err(r.refused()),
        }
    }
    fn release(&mut self) {
        if let Some(s) = self.s.take() {
            self.conn.give_back(s);
        }
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        // Broken off part-way. Closing both connections ends it on the server too.
        if let Some(s) = &mut self.s {
            s.dead = true;
        }
        self.wire = None;
        self.release();
    }
}

struct Receiving(Transfer);

impl Read for Receiving {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let t = &mut self.0;
        let Some(w) = t.wire.as_mut() else { return Ok(0) };
        let n = w.read(buf)?;
        if n == 0 && !buf.is_empty() {
            // The connection also ends when the server gives up; only its answer tells.
            t.wire = None;
            let r = t.s.as_mut().map_or(Ok(()), Session::done);
            t.release();
            r?;
        }
        Ok(n)
    }
}

struct Sending {
    t: Transfer,
    path: String,
}

impl Write for Sending {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let w = self.t.wire.as_mut().ok_or_else(|| io::Error::other("the upload has ended"))?;
        w.write(buf).map_err(|e| {
            // The server may have broken off with a reason, such as a full disk.
            self.t.wire = None;
            let said = self.t.s.as_mut().and_then(|s| {
                s.quick();
                s.done().err()
            });
            said.filter(|x| !is_failure(x)).unwrap_or(e)
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl VWrite for Sending {
    fn finish(mut self: Box<Self>, modified: Option<i64>) -> io::Result<()> {
        let ended = || io::Error::other("the upload has ended");
        let wire = self.t.wire.take().ok_or_else(ended)?;
        let s = self.t.s.as_mut().ok_or_else(ended)?;
        s.end_upload(wire)?;
        if let Some(m) = modified.filter(|m| *m > 0 && s.features.mfmt) {
            // Best effort, like on other storage.
            let _ = s.cmd("MFMT", Some(&format!("{} {}", listing::stamp(m), self.path)));
        }
        self.t.release();
        Ok(())
    }
}

fn vstat(i: &Item) -> VStat {
    // A file without a size can't be verified after copying, so it isn't treated as one.
    let kind = if i.kind == VKind::File && i.size.is_none() { VKind::Other } else { i.kind };
    VStat { kind, size: if kind == VKind::File { i.size.unwrap_or(0) } else { 0 }, modified: i.modified }
}

impl Vfs for FtpFs {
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
        normalize(path).map_err(|e| io::Error::new(K::InvalidInput, e.message))
    }
    fn can_rename(&self, _from: &str, _to: &str) -> bool {
        true
    }

    fn lstat(&self, path: &str) -> io::Result<Option<VStat>> {
        Ok(item(&mut *self.0.lease()?, path)?.as_ref().map(vstat))
    }

    fn list(&self, path: &str) -> io::Result<Vec<(String, VStat)>> {
        Ok(items(&mut *self.0.lease()?, path)?.0.iter().map(|i| (i.name.clone(), vstat(i))).collect())
    }

    fn mkdir_all(&self, path: &str) -> io::Result<()> {
        let mut s = self.0.lease()?;
        // Upwards first: an account may not be allowed to look at the folders above its own.
        let mut wanted = vec![];
        let mut cur = path.to_string();
        loop {
            match item(&mut s, &cur)? {
                Some(i) if i.kind == VKind::Dir || i.kind == VKind::Link => break,
                Some(_) => return Err(io::Error::new(K::AlreadyExists, format!("\"{cur}\" exists and is not a folder."))),
                None => {}
            }
            let up = parent(&cur);
            wanted.push(cur);
            match up {
                Some(p) => cur = p,
                None => break,
            }
        }
        for p in wanted.iter().rev() {
            match make_dir(&mut s, p) {
                // Another transfer made it in the meantime.
                Err(e) if e.kind() == K::AlreadyExists => {}
                r => r?,
            }
        }
        Ok(())
    }

    fn rename(&self, from: &str, to: &str, replace: bool) -> io::Result<()> {
        relocate(&mut *self.0.lease()?, from, to, replace)
    }

    fn remove_file(&self, path: &str) -> io::Result<()> {
        let r = self.0.lease()?.cmd("DELE", Some(path))?;
        if r.ok() {
            Ok(())
        } else {
            Err(r.refused())
        }
    }

    fn remove_dir(&self, path: &str) -> io::Result<()> {
        let mut s = self.0.lease()?;
        // A few servers remove a folder with everything in it.
        let (inside, skipped) = items(&mut s, path)?;
        if !inside.is_empty() || skipped > 0 {
            return Err(io::Error::new(K::DirectoryNotEmpty, "The folder is not empty"));
        }
        let r = s.cmd("RMD", Some(path))?;
        if r.ok() {
            Ok(())
        } else {
            Err(r.refused())
        }
    }

    fn open_read(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(Receiving(Transfer::start(&self.0, "RETR", path, 0)?)))
    }

    fn open_read_at(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        match Transfer::start(&self.0, "RETR", path, offset) {
            Ok(t) => Ok(Box::new(Receiving(t))),
            // The server can't start in the middle.
            Err(e) if offset > 0 && e.kind() == K::Unsupported => {
                let mut r = self.open_read(path)?;
                if io::copy(&mut (&mut r).take(offset), &mut io::sink())? != offset {
                    return Err(io::Error::new(K::UnexpectedEof, "the file is shorter than expected"));
                }
                Ok(r)
            }
            Err(e) => Err(e),
        }
    }

    fn create(&self, path: &str) -> io::Result<Box<dyn VWrite>> {
        Ok(Box::new(Sending { t: Transfer::start(&self.0, "STOR", path, 0)?, path: path.into() }))
    }

    fn append(&self, path: &str, offset: u64) -> io::Result<Box<dyn VWrite>> {
        // APPE adds at the end, wherever that is now.
        if self.lstat(path)?.map(|s| s.size) != Some(offset) {
            return Err(io::Error::new(K::InvalidData, "The partial file changed on the server"));
        }
        Ok(Box::new(Sending { t: Transfer::start(&self.0, "APPE", path, 0)?, path: path.into() }))
    }
}
