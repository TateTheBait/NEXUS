//! An open SFTP connection, exposed two ways:
//! - `SftpProvider`: the `StorageProvider` the browser lists and operates on.
//! - `SftpFs`: the blocking `Vfs` the transfer engine copies through.
//!
//! Remote paths are POSIX: absolute, `/`-separated, case-sensitive.

use super::session::Client;
use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::ops::{DeleteFailure, DeleteReport};
use crate::providers::capabilities::{Capability, CapabilitySet, Support};
use crate::providers::{Entry, EntryKind, Listing, ProviderInfo, ProviderKind, StorageProvider};
use crate::transfer::vfs::{VKind, VStat, VWrite, Vfs};
use async_trait::async_trait;
use russh::client::Handle;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::fs::{File as RemoteFile, Metadata};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use std::io::{self, Read, Write};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::runtime::Handle as Rt;

pub struct SftpConn {
    pub id: i64,
    /// `sftp:<id>`
    pub pid: String,
    pub name: String,
    pub host: String,
    pub home: String,
    pub handle: Handle<Client>,
    pub sftp: SftpSession,
    pub rt: Rt,
}

impl SftpConn {
    pub fn provider_id(&self) -> String {
        self.pid.clone()
    }
    pub fn is_open(&self) -> bool {
        !self.handle.is_closed()
    }
}

pub fn provider_id(conn_id: i64) -> String {
    format!("sftp:{conn_id}")
}

// ---- Paths ------------------------------------------------------------------

/// Normalize a remote path lexically: absolute, single slashes, no `.`/`..`.
pub fn normalize(path: &str) -> NexusResult<String> {
    if path.contains('\0') {
        return Err(NexusError::new(ErrorKind::InvalidPath, "The path contains an invalid character."));
    }
    let p = path.trim();
    if !p.starts_with('/') {
        return Err(NexusError::new(ErrorKind::InvalidPath, format!("\"{p}\" is not a full server path. Server paths start with /.")));
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

pub fn parent(path: &str) -> Option<String> {
    if path == "/" || path.is_empty() {
        return None;
    }
    let t = path.trim_end_matches('/');
    match t.rfind('/') {
        Some(0) => Some("/".into()),
        Some(i) => Some(t[..i].into()),
        None => None,
    }
}

pub fn base_name(path: &str) -> Option<String> {
    let t = path.trim_end_matches('/');
    if t.is_empty() {
        return None;
    }
    t.rsplit('/').next().filter(|s| !s.is_empty()).map(String::from)
}

/// Names on the server: no `/`, no NUL, not `.`/`..`, not empty.
pub fn validate_name(name: &str) -> NexusResult<()> {
    let n = name.trim();
    let bad = n.is_empty() || n == "." || n == ".." || n.contains('/') || n.contains('\0');
    if bad || n.len() > 255 {
        return Err(NexusError::new(ErrorKind::InvalidPath, "That name can't be used on the server.")
            .hint("Names can't be empty, \".\" or \"..\", or contain \"/\"."));
    }
    Ok(())
}

// ---- Errors -----------------------------------------------------------------

fn to_io(e: SftpError) -> io::Error {
    match e {
        SftpError::Status(s) => {
            let kind = match s.status_code {
                StatusCode::NoSuchFile => io::ErrorKind::NotFound,
                StatusCode::PermissionDenied => io::ErrorKind::PermissionDenied,
                StatusCode::OpUnsupported => io::ErrorKind::Unsupported,
                StatusCode::Eof => io::ErrorKind::UnexpectedEof,
                StatusCode::NoConnection | StatusCode::ConnectionLost => io::ErrorKind::ConnectionAborted,
                _ => io::ErrorKind::Other,
            };
            let msg = if s.error_message.is_empty() { s.status_code.to_string() } else { s.error_message };
            io::Error::new(kind, msg)
        }
        SftpError::Timeout => io::Error::new(io::ErrorKind::TimedOut, "The server did not answer in time."),
        SftpError::IO(m) => io::Error::new(io::ErrorKind::ConnectionAborted, format!("Connection problem: {m}")),
        other => io::Error::other(other.to_string()),
    }
}

fn nexus(conn: &SftpConn, op: &str, path: &str, e: SftpError) -> NexusError {
    let closed = !conn.is_open();
    let io = to_io(e);
    if closed || io.kind() == io::ErrorKind::ConnectionAborted {
        return NexusError::new(ErrorKind::NotConnected, format!("The connection to {} was lost.", conn.name))
            .with_detail(io.to_string())
            .op(op)
            .provider(&conn.pid)
            .hint("Reconnect from Remote & Cloud in the sidebar.");
    }
    let mut err = NexusError::from_io(&io, path).op(op).provider(&conn.pid);
    if err.detail.is_none() {
        err = err.with_detail(io.to_string());
    }
    err
}

fn kind_of(md: &Metadata) -> EntryKind {
    if md.is_symlink() {
        EntryKind::Link
    } else if md.is_dir() {
        EntryKind::Directory
    } else if md.is_regular() {
        EntryKind::File
    } else {
        EntryKind::Other
    }
}

fn entry(path: &str, name: &str, md: &Metadata) -> Entry {
    let kind = kind_of(md);
    let extension = if kind == EntryKind::File {
        name.rfind('.').filter(|i| *i > 0).map(|i| name[i + 1..].to_lowercase())
    } else {
        None
    };
    Entry {
        name: name.to_string(),
        path: path.to_string(),
        kind,
        link_target_kind: None,
        size: if kind == EntryKind::File { md.size } else { None },
        modified: md.mtime.map(|t| t as i64 * 1000),
        created: None,
        extension,
        hidden: name.starts_with('.'),
        system: false,
        readonly: md.permissions.map(|m| m & 0o222 == 0).unwrap_or(false),
        online_only: false,
    }
}

pub fn capabilities() -> CapabilitySet {
    CapabilitySet::from_fn(|c| match c {
        Capability::ListDirectory | Capability::MetadataRetrieval | Capability::CreateDirectory | Capability::Rename => Support::Native,
        Capability::Delete => Support::managed("Permanent: SFTP servers have no Recycle Bin. NEXUS deletes folders item by item and asks first."),
        Capability::Copy => Support::managed("Through the NEXUS transfer queue: temporary file, size verification, then rename into place."),
        Capability::Move => Support::managed("Rename on the same server; to other storage NEXUS copies, verifies, then deletes the source."),
        Capability::Upload | Capability::Download => Support::managed("Copy or move between this server and other storage through the transfer queue."),
        Capability::AtomicOperations => Support::managed("Replacing an existing file is atomic only if the server supports the posix-rename@openssh.com extension."),
        Capability::ServerSideCopy => Support::unsupported("SFTP version 3 has no copy command, so copies within the server pass through this PC."),
        Capability::FileWatching => Support::managed("SFTP has no change notifications, so NEXUS re-reads an open folder every 5 seconds and refreshes it when something changed."),
        Capability::VersionHistory => Support::unsupported("SFTP has no file versions."),
        Capability::ReadFile | Capability::FilePreview => Support::managed("Previews read up to 256 KB of text, or an image of up to 20 MB, from the server."),
        Capability::WriteFile => Support::managed("Edit with an editor of your choice: NEXUS downloads the file, watches it, and uploads every save (atomically when the server allows), with a warning if the server copy changed meanwhile."),
        Capability::Permissions => Support::managed("Properties shows the owner and Unix permissions of the selected item and can change them (chmod), if the server allows."),
        Capability::SymbolicLinks => Support::managed("Links are listed and marked, but never followed or copied: copying a folder skips the links in it and reports them."),
        Capability::Checksums => Support::managed("SHA-256, SHA-512, SHA-1 and MD5 in Properties, computed by reading the file from the server."),
        Capability::QuotaInformation => Support::managed("Free space is shown in Properties when the server offers the statvfs@openssh.com extension (OpenSSH does; some others don't)."),
        Capability::Search => Support::managed("Search by name or by text inside files, in a folder and every folder inside it; every file searched for text is read over the connection."),
        Capability::RecursiveScan => Support::managed("Analyze storage lists every folder over the connection (large trees take a while); finding duplicates reads the candidate files from the server."),
        Capability::MetadataModification => Support::managed("Unix permissions can be changed in Properties. Changing timestamps is not offered."),
        Capability::ResumableTransfers => Support::managed("An upload or download that fails part-way (e.g. the connection drops) keeps what arrived; Retry continues from there after checking it against the source."),
    })
}

// ---- StorageProvider ------------------------------------------------------------

pub struct SftpProvider(pub Arc<SftpConn>);

impl SftpProvider {
    async fn lstat(&self, path: &str) -> NexusResult<Option<Metadata>> {
        match self.0.sftp.symlink_metadata(path).await {
            Ok(m) => Ok(Some(m)),
            Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(None),
            Err(e) => Err(nexus(&self.0, "stat", path, e)),
        }
    }

    /// The server may be case-insensitive (e.g. Windows): `stat("README.md")`
    /// then finds `readme.md`. A listing tells whether the exact name exists.
    async fn exact_name_exists(&self, dir: &str, name: &str) -> NexusResult<bool> {
        let rd = self.0.sftp.read_dir(dir).await.map_err(|e| nexus(&self.0, "rename", dir, e))?;
        Ok(rd.into_iter().any(|i| i.file_name() == name))
    }

    async fn delete_tree(&self, path: &str) -> Result<(), NexusError> {
        let c = &self.0;
        let md = self.lstat(path).await?.ok_or_else(|| NexusError::new(ErrorKind::NotFound, "It no longer exists.").op("delete"))?;
        if md.is_dir() && !md.is_symlink() {
            let rd = c.sftp.read_dir(path).await.map_err(|e| nexus(c, "delete", path, e))?;
            for item in rd {
                let name = item.file_name();
                if name == "." || name == ".." {
                    continue;
                }
                Box::pin(self.delete_tree(&join(path, &name))).await?;
            }
            c.sftp.remove_dir(path).await.map_err(|e| nexus(c, "delete", path, e))
        } else {
            // Removes a link itself, never its target.
            c.sftp.remove_file(path).await.map_err(|e| nexus(c, "delete", path, e))
        }
    }
}

fn unix_perms(md: &Metadata) -> crate::providers::UnixPermissions {
    crate::providers::UnixPermissions { mode: md.permissions.unwrap_or(0) & 0o7777, uid: md.uid, gid: md.gid, user: md.user.clone(), group: md.group.clone() }
}

#[async_trait]
impl StorageProvider for SftpProvider {
    async fn space(&self, path: &str) -> NexusResult<Option<crate::providers::Space>> {
        let path = normalize(path)?;
        match self.0.sftp.fs_info(path.clone()).await {
            Ok(Some(v)) => {
                let unit = if v.fragment_size > 0 { v.fragment_size } else { v.block_size };
                Ok(Some(crate::providers::Space { total_bytes: v.blocks.saturating_mul(unit), free_bytes: v.blocks_avail.saturating_mul(unit) }))
            }
            // The server doesn't offer statvfs@openssh.com.
            Ok(None) => Ok(None),
            Err(e) => Err(nexus(&self.0, "space", &path, e)),
        }
    }

    async fn unix_permissions(&self, path: &str) -> NexusResult<Option<crate::providers::UnixPermissions>> {
        let path = normalize(path)?;
        let md = self.lstat(&path).await?.ok_or_else(|| NexusError::new(ErrorKind::NotFound, format!("\"{path}\" was not found on the server.")).op("permissions"))?;
        Ok(md.permissions.map(|_| unix_perms(&md)))
    }

    async fn set_unix_mode(&self, path: &str, mode: u32) -> NexusResult<crate::providers::UnixPermissions> {
        if mode > 0o7777 {
            return Err(NexusError::new(ErrorKind::InvalidPath, "Permissions are four octal digits at most, e.g. 644 or 0755.").op("permissions"));
        }
        let path = normalize(path)?;
        let md = self.lstat(&path).await?.ok_or_else(|| NexusError::new(ErrorKind::NotFound, format!("\"{path}\" was not found on the server.")).op("permissions"))?;
        if md.is_symlink() {
            // setstat follows links: it would change the link's target instead.
            return Err(NexusError::new(ErrorKind::Unsupported, "This is a link; change the permissions of the item it points to instead.").op("permissions"));
        }
        // Keep the file-type bits; only the permission bits change. Nothing else is sent.
        let attrs = FileAttributes { permissions: Some((md.permissions.unwrap_or(0) & !0o7777) | mode), ..FileAttributes::empty() };
        self.0.sftp.set_metadata(path.clone(), attrs).await.map_err(|e| nexus(&self.0, "permissions", &path, e))?;
        let after = self.lstat(&path).await?.ok_or_else(|| NexusError::new(ErrorKind::NotFound, "The item disappeared while its permissions were changed.").op("permissions"))?;
        let p = unix_perms(&after);
        if p.mode != mode {
            return Err(NexusError::new(ErrorKind::Io, format!("The server kept the permissions at {:04o} instead of {:04o}.", p.mode, mode))
                .op("permissions")
                .hint("Some servers (for example game or hosting panels) don't allow changing permissions."));
        }
        Ok(p)
    }

    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: self.0.provider_id(), kind: ProviderKind::Sftp, display_name: self.0.name.clone() }
    }

    async fn capabilities(&self, _path: &str) -> NexusResult<CapabilitySet> {
        Ok(capabilities())
    }

    async fn list_dir(&self, path: &str) -> NexusResult<Listing> {
        let c = &self.0;
        let path = normalize(path)?;
        let rd = c.sftp.read_dir(path.clone()).await.map_err(|e| nexus(c, "list_directory", &path, e))?;
        let mut entries = Vec::new();
        for item in rd {
            let name = item.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let md = item.metadata();
            let mut e = entry(&join(&path, &name), &name, &md);
            if e.kind == EntryKind::Link {
                // Resolve only to know whether to show it as a folder; never followed for operations.
                if let Ok(target) = c.sftp.metadata(e.path.clone()).await {
                    e.link_target_kind = Some(kind_of(&target));
                }
            }
            entries.push(e);
        }
        Ok(Listing { provider_id: c.provider_id(), parent: parent(&path), path, entries, skipped: 0 })
    }

    async fn stat(&self, path: &str) -> NexusResult<Entry> {
        let path = normalize(path)?;
        let md = self.lstat(&path).await?.ok_or_else(|| NexusError::new(ErrorKind::NotFound, format!("\"{path}\" was not found on the server.")).op("stat"))?;
        let name = base_name(&path).unwrap_or_else(|| "/".into());
        Ok(entry(&path, &name, &md))
    }

    async fn create_dir(&self, parent_dir: &str, name: &str) -> NexusResult<Entry> {
        validate_name(name)?;
        let parent_dir = normalize(parent_dir)?;
        let path = join(&parent_dir, name.trim());
        if self.lstat(&path).await?.is_some() {
            return Err(NexusError::new(ErrorKind::AlreadyExists, format!("\"{}\" already exists here.", name.trim())).op("create_folder"));
        }
        self.0.sftp.create_dir(path.clone()).await.map_err(|e| nexus(&self.0, "create_folder", &path, e))?;
        self.stat(&path).await
    }

    async fn rename(&self, path: &str, new_name: &str) -> NexusResult<Entry> {
        validate_name(new_name)?;
        let path = normalize(path)?;
        let dir = parent(&path).ok_or_else(|| NexusError::new(ErrorKind::InvalidPath, "The server root can't be renamed.").op("rename"))?;
        let target = join(&dir, new_name.trim());
        if target == path {
            return self.stat(&path).await;
        }
        // SFTP v3 rename semantics vary by server; never let it replace anything.
        if self.lstat(&target).await?.is_some() && self.exact_name_exists(&dir, new_name.trim()).await? {
            return Err(NexusError::new(ErrorKind::AlreadyExists, format!("\"{}\" already exists here.", new_name.trim())).op("rename"));
        }
        self.0.sftp.rename(path.clone(), target.clone()).await.map_err(|e| nexus(&self.0, "rename", &path, e))?;
        self.stat(&target).await
    }

    async fn delete(&self, paths: Vec<String>, permanent: bool) -> NexusResult<DeleteReport> {
        if !permanent {
            return Err(NexusError::new(ErrorKind::Unsupported, "SFTP servers have no Recycle Bin, so items can only be deleted permanently.")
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
            match self.delete_tree(&path).await {
                Ok(()) => report.deleted.push(path),
                Err(e) => report.failed.push(DeleteFailure { path, message: e.message }),
            }
        }
        Ok(report)
    }
}

// ---- Vfs (blocking, for the transfer engine) ----------------------------------------

pub struct SftpFs(pub Arc<SftpConn>);

impl SftpFs {
    fn block<T>(&self, f: impl std::future::Future<Output = Result<T, SftpError>>) -> io::Result<T> {
        self.0.rt.block_on(f).map_err(to_io)
    }
}

fn vstat(md: &Metadata) -> VStat {
    let kind = match kind_of(md) {
        EntryKind::File => VKind::File,
        EntryKind::Directory => VKind::Dir,
        EntryKind::Link => VKind::Link,
        EntryKind::Other => VKind::Other,
    };
    VStat { kind, size: if kind == VKind::File { md.size.unwrap_or(0) } else { 0 }, modified: md.mtime.map(|t| t as i64 * 1000) }
}

struct RemoteReader {
    file: RemoteFile,
    rt: Rt,
}

impl Read for RemoteReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let f = &mut self.file;
        self.rt.block_on(f.read(buf))
    }
}

struct RemoteWriter {
    file: Option<RemoteFile>,
    conn: Arc<SftpConn>,
    path: String,
}

impl Write for RemoteWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let f = self.file.as_mut().ok_or_else(|| io::Error::other("file closed"))?;
        self.conn.rt.block_on(f.write(buf))
    }
    fn flush(&mut self) -> io::Result<()> {
        let f = self.file.as_mut().ok_or_else(|| io::Error::other("file closed"))?;
        self.conn.rt.block_on(f.flush())
    }
}

impl VWrite for RemoteWriter {
    fn finish(mut self: Box<Self>, modified: Option<i64>) -> io::Result<()> {
        let mut f = self.file.take().ok_or_else(|| io::Error::other("file closed"))?;
        let conn = self.conn.clone();
        conn.rt.block_on(async {
            f.flush().await?;
            f.shutdown().await
        })?;
        if let Some(ms) = modified.filter(|m| *m >= 0) {
            let secs = (ms / 1000) as u32;
            let attrs = FileAttributes { mtime: Some(secs), atime: Some(secs), ..Default::default() };
            // Best effort: some servers refuse setting times.
            let _ = conn.rt.block_on(conn.sftp.set_metadata(self.path.clone(), attrs));
        }
        Ok(())
    }
}

impl Drop for RemoteWriter {
    fn drop(&mut self) {
        if let Some(mut f) = self.file.take() {
            let _ = self.conn.rt.block_on(f.shutdown());
        }
    }
}

impl Vfs for SftpFs {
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
        let a = ancestor.trim_end_matches('/');
        path == ancestor || path.starts_with(&format!("{a}/"))
    }
    fn normalize(&self, path: &str) -> io::Result<String> {
        normalize(path).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.message))
    }
    fn can_rename(&self, _from: &str, _to: &str) -> bool {
        true
    }

    fn lstat(&self, path: &str) -> io::Result<Option<VStat>> {
        match self.0.rt.block_on(self.0.sftp.symlink_metadata(path)) {
            Ok(m) => Ok(Some(vstat(&m))),
            Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(None),
            Err(e) => Err(to_io(e)),
        }
    }

    fn list(&self, path: &str) -> io::Result<Vec<(String, VStat)>> {
        let rd = self.block(self.0.sftp.read_dir(path))?;
        Ok(rd.filter(|i| i.file_name() != "." && i.file_name() != "..").map(|i| (i.file_name(), vstat(&i.metadata()))).collect())
    }

    fn mkdir_all(&self, path: &str) -> io::Result<()> {
        let mut cur = String::new();
        for seg in path.split('/').filter(|s| !s.is_empty()) {
            cur = format!("{cur}/{seg}");
            match self.lstat(&cur)? {
                Some(st) if st.kind == VKind::Dir => continue,
                Some(_) => return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("\"{cur}\" exists and is not a folder."))),
                None => self.block(self.0.sftp.create_dir(cur.clone()))?,
            }
        }
        Ok(())
    }

    fn rename(&self, from: &str, to: &str, replace: bool) -> io::Result<()> {
        if replace && self.lstat(to)?.is_some() {
            // Atomic where the server supports posix-rename. Some servers advertise it but
            // fail it (e.g. game-panel SFTP servers), so any failure falls back to setting the
            // old file aside, and it is put back if the new one can't take its place.
            if matches!(self.0.rt.block_on(self.0.sftp.posix_rename(from, to)), Ok(true)) {
                return Ok(());
            }
            let aside = (1..).map(|n| format!("{to}.nexus-old{n}")).find(|p| !matches!(self.lstat(p), Ok(Some(_)))).expect("unbounded range");
            self.block(self.0.sftp.rename(to, aside.clone()))?;
            if let Err(e) = self.block(self.0.sftp.rename(from, to)) {
                return Err(match self.block(self.0.sftp.rename(aside.clone(), to)) {
                    Ok(()) => e,
                    Err(_) => io::Error::new(e.kind(), format!("{e} The previous version is kept as \"{aside}\".")),
                });
            }
            let _ = self.block(self.0.sftp.remove_file(aside));
            return Ok(());
        }
        self.block(self.0.sftp.rename(from, to))
    }

    fn remove_file(&self, path: &str) -> io::Result<()> {
        self.block(self.0.sftp.remove_file(path))
    }
    fn remove_dir(&self, path: &str) -> io::Result<()> {
        self.block(self.0.sftp.remove_dir(path))
    }

    /// The uploaded file is a new one with the server's default mode; without this, replacing
    /// a script would lose its execute bit and a private file would become readable by others.
    fn keep_attributes(&self, existing: &str, new: &str) {
        let mode = |p: &str| self.block(self.0.sftp.symlink_metadata(p)).ok().and_then(|m| m.permissions);
        if let (Some(old), Some(now)) = (mode(existing), mode(new)) {
            if (old ^ now) & 0o7777 != 0 {
                let attrs = FileAttributes { permissions: Some((now & !0o7777) | (old & 0o7777)), ..FileAttributes::empty() };
                let _ = self.block(self.0.sftp.set_metadata(new, attrs));
            }
        }
    }

    fn open_read(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        let file = self.block(self.0.sftp.open(path))?;
        Ok(Box::new(RemoteReader { file, rt: self.0.rt.clone() }))
    }

    fn open_read_at(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let mut file = self.block(self.0.sftp.open(path))?;
        self.0.rt.block_on(file.seek(io::SeekFrom::Start(offset)))?;
        Ok(Box::new(RemoteReader { file, rt: self.0.rt.clone() }))
    }

    fn create(&self, path: &str) -> io::Result<Box<dyn VWrite>> {
        let file = self.block(self.0.sftp.create(path))?;
        Ok(Box::new(RemoteWriter { file: Some(file), conn: self.0.clone(), path: path.to_string() }))
    }

    fn append(&self, path: &str, offset: u64) -> io::Result<Box<dyn VWrite>> {
        // WRITE without TRUNCATE, then write at an explicit offset: servers differ on APPEND.
        let mut file = self.block(self.0.sftp.open_with_flags(path, OpenFlags::WRITE))?;
        let size = self.block(file.metadata())?.size;
        if size != Some(offset) {
            return Err(io::Error::other("the partial file changed size"));
        }
        self.0.rt.block_on(file.seek(io::SeekFrom::Start(offset)))?;
        Ok(Box::new(RemoteWriter { file: Some(file), conn: self.0.clone(), path: path.to_string() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_paths() {
        assert_eq!(normalize("/home//me/./docs/../x/").unwrap(), "/home/me/x");
        assert_eq!(normalize("/..").unwrap(), "/");
        assert!(normalize("relative/path").is_err());
        assert!(normalize("/a\0b").is_err());
        assert_eq!(join("/", "etc"), "/etc");
        assert_eq!(join("/home/me", "a.txt"), "/home/me/a.txt");
        assert_eq!(parent("/home/me"), Some("/home".into()));
        assert_eq!(parent("/home"), Some("/".into()));
        assert_eq!(parent("/"), None);
        assert_eq!(base_name("/home/me/a.txt"), Some("a.txt".into()));
        assert_eq!(base_name("/"), None);
        assert!(validate_name("ok:name on linux").is_ok());
        assert!(validate_name("a/b").is_err());
        assert!(validate_name("..").is_err());
    }
}
