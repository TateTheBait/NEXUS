//! A real SSH + SFTP server on 127.0.0.1 that serves one local folder.
//!
//! Used by the integration tests and by `cargo run --example dev_sftp_server`
//! for trying NEXUS against a live server. It speaks the real protocol (key
//! exchange, host key, password/public-key auth, SFTP v3); it is not a mock.
//! Never part of the shipped app (behind the `dev-sftp-server` feature).

use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{SftpHandle, Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode, Version};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::net::TcpListener;

/// Make new sessions advertise posix-rename@openssh.com and then fail it, like
/// some non-OpenSSH servers do (tests only).
/// Permission bits set through setstat, per real path (Windows can't store them).
pub static MODES: std::sync::Mutex<std::collections::BTreeMap<PathBuf, u32>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
/// Accept chmod but don't apply it, as some hosting panels do.
pub static IGNORE_CHMOD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static BROKEN_POSIX_RENAME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct TestServer {
    pub port: u16,
    pub host_key: PublicKey,
    pub root: PathBuf,
    /// When set, sign-in needs the password and then this code (keyboard-interactive).
    pub otp: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone)]
struct Accounts {
    user: String,
    password: String,
    authorized: Option<PublicKey>,
    otp: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}

/// Start serving `root`. Accepts `user`/`password`, and `authorized` keys if given.
pub async fn start(root: PathBuf, user: &str, password: &str, authorized: Option<PublicKey>, port: u16) -> std::io::Result<TestServer> {
    start_with(root, user, password, authorized, port, None).await
}

/// Makes the server's host certificate from its host key and port.
pub type CertMaker = Box<dyn FnOnce(&PrivateKey, u16) -> russh::keys::Certificate + Send>;

/// As `start`, optionally also presenting a host certificate.
pub async fn start_with(root: PathBuf, user: &str, password: &str, authorized: Option<PublicKey>, port: u16, cert: Option<CertMaker>) -> std::io::Result<TestServer> {
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).expect("host key");
    let host_key = key.public_key().clone();
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let port = listener.local_addr()?.port();
    let certificates = cert.map(|make| vec![make(&key, port)]).unwrap_or_default();
    let config = Arc::new(server::Config {
        keys: vec![key],
        certificates,
        auth_rejection_time: std::time::Duration::from_millis(50),
        auth_rejection_time_initial: Some(std::time::Duration::from_millis(0)),
        ..Default::default()
    });
    let otp = std::sync::Arc::new(std::sync::Mutex::new(None));
    let accounts = Accounts { user: user.into(), password: password.into(), authorized, otp: otp.clone() };
    let served = root.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else { break };
            let handler = SshHandler { accounts: accounts.clone(), root: served.clone(), channels: HashMap::new(), ki_stage: 0 };
            let config = config.clone();
            tokio::spawn(async move {
                if let Ok(s) = server::run_stream(config, socket, handler).await {
                    let _ = s.await;
                }
            });
        }
    });
    Ok(TestServer { port, host_key, root, otp, task })
}

struct SshHandler {
    accounts: Accounts,
    root: PathBuf,
    channels: HashMap<ChannelId, Channel<Msg>>,
    ki_stage: u8,
}

impl server::Handler for SshHandler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if self.accounts.otp.lock().unwrap().is_some() {
            // Two-factor mode: only keyboard-interactive (password, then a code).
            return Ok(Auth::Reject { proceed_with_methods: Some(russh::MethodSet::from(&[russh::MethodKind::KeyboardInteractive][..])), partial_success: false });
        }
        if user == self.accounts.user && password == self.accounts.password {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_keyboard_interactive<'a>(&'a mut self, user: &str, _submethods: &str, response: Option<server::Response<'a>>) -> Result<Auth, Self::Error> {
        let Some(code) = self.accounts.otp.lock().unwrap().clone() else { return Ok(Auth::reject()) };
        let ask = |text: &'static str, echo: bool| Auth::Partial { name: "".into(), instructions: "".into(), prompts: vec![(text.into(), echo)].into() };
        let Some(mut r) = response else {
            self.ki_stage = 0;
            return Ok(ask("Password: ", false));
        };
        let answer = r.next().map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        match self.ki_stage {
            0 if user == self.accounts.user && answer == self.accounts.password => {
                self.ki_stage = 1;
                Ok(ask("Verification code: ", false))
            }
            1 if answer == code => Ok(Auth::Accept),
            _ => Ok(Auth::reject()),
        }
    }

    async fn auth_publickey(&mut self, user: &str, key: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        let ok = user == self.accounts.user && self.accounts.authorized.as_ref().is_some_and(|k| k.key_data() == key.public_key.key_data());
        Ok(if ok { Auth::Accept } else { Auth::reject() })
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: server::ChannelOpenHandle, _session: &mut Session) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(&mut self, channel_id: ChannelId, name: &str, session: &mut Session) -> Result<(), Self::Error> {
        match (name, self.channels.remove(&channel_id)) {
            ("sftp", Some(ch)) => {
                session.channel_success(channel_id)?;
                russh_sftp::server::run(ch.into_stream(), FsHandler { root: self.root.clone(), handles: HashMap::new(), next: 1 }).await;
            }
            _ => session.channel_failure(channel_id)?,
        }
        Ok(())
    }
}

enum Open {
    Dir(Option<Vec<File>>),
    File(fs::File),
}

/// SFTP v3 over a local folder. Paths are virtual POSIX paths under `root`.
struct FsHandler {
    root: PathBuf,
    handles: HashMap<Vec<u8>, Open>,
    next: u64,
}

fn ok(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: "Ok".into(), language_tag: "en-US".into() }
}

fn io_status(e: std::io::Error) -> StatusCode {
    match e.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

fn virt(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for s in path.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}

impl FsHandler {
    fn real(&self, path: &str) -> PathBuf {
        let v = virt(path);
        let mut p = self.root.clone();
        for s in v.split('/').filter(|s| !s.is_empty()) {
            p.push(s);
        }
        p
    }

    fn new_handle(&mut self, o: Open) -> SftpHandle {
        let h = format!("h{}", self.next).into_bytes();
        self.next += 1;
        self.handles.insert(h.clone(), o);
        SftpHandle::from(h)
    }

    fn attrs(p: &Path, follow: bool) -> Result<FileAttributes, StatusCode> {
        let md = if follow { fs::metadata(p) } else { fs::symlink_metadata(p) }.map_err(io_status)?;
        let mut a = FileAttributes::from(&md);
        if let Some(m) = MODES.lock().unwrap().get(p) {
            a.permissions = Some((a.permissions.unwrap_or(0) & !0o7777) | m);
        }
        Ok(a)
    }
}

impl russh_sftp::server::Handler for FsHandler {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _version: u32, _extensions: HashMap<String, String>) -> Result<Version, Self::Error> {
        let mut v = Version::new();
        if BROKEN_POSIX_RENAME.load(std::sync::atomic::Ordering::SeqCst) {
            v.extensions.insert(russh_sftp::extensions::POSIX_RENAME.to_string(), "1".to_string());
        }
        Ok(v)
    }

    /// Only reached when BROKEN_POSIX_RENAME advertises posix-rename: fail it, as some servers do.
    async fn extended(&mut self, _id: u32, _request: String, _data: Vec<u8>) -> Result<russh_sftp::protocol::Packet, Self::Error> {
        Err(StatusCode::Failure)
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        Ok(Name { id, files: vec![File::dummy(virt(&path))] })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        Ok(Attrs { id, attrs: Self::attrs(&self.real(&path), true)? })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        Ok(Attrs { id, attrs: Self::attrs(&self.real(&path), false)? })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        match self.handles.get(handle.as_bytes()) {
            Some(Open::File(f)) => Ok(Attrs { id, attrs: FileAttributes::from(&f.metadata().map_err(io_status)?) }),
            _ => Err(StatusCode::Failure),
        }
    }

    async fn setstat(&mut self, id: u32, path: String, attrs: FileAttributes) -> Result<Status, Self::Error> {
        // Windows has no Unix permissions: remember them, as a real server would apply them.
        if let Some(m) = attrs.permissions {
            if !IGNORE_CHMOD.load(std::sync::atomic::Ordering::SeqCst) {
                MODES.lock().unwrap().insert(self.real(&path), m & 0o7777);
            }
        }
        if let Some(m) = attrs.mtime {
            let f = fs::OpenOptions::new().write(true).open(self.real(&path)).map_err(io_status)?;
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(m as u64)).map_err(io_status)?;
        }
        Ok(ok(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        let p = self.real(&path);
        let mut files = Vec::new();
        for item in fs::read_dir(&p).map_err(io_status)? {
            let item = item.map_err(io_status)?;
            let md = item.metadata().map_err(io_status)?;
            files.push(File::new(item.file_name().to_string_lossy().into_owned(), FileAttributes::from(&md)));
        }
        let handle = self.new_handle(Open::Dir(Some(files)));
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        match self.handles.get_mut(handle.as_bytes()) {
            Some(Open::Dir(files)) => match files.take() {
                Some(f) => Ok(Name { id, files: f }),
                None => Err(StatusCode::Eof),
            },
            _ => Err(StatusCode::Failure),
        }
    }

    async fn open(&mut self, id: u32, filename: String, pflags: OpenFlags, _attrs: FileAttributes) -> Result<Handle, Self::Error> {
        let p = self.real(&filename);
        let f = fs::OpenOptions::new()
            .read(pflags.contains(OpenFlags::READ))
            .write(pflags.contains(OpenFlags::WRITE))
            .create(pflags.contains(OpenFlags::CREATE))
            .truncate(pflags.contains(OpenFlags::TRUNCATE))
            .create_new(pflags.contains(OpenFlags::EXCLUDE))
            .open(&p)
            .map_err(io_status)?;
        let handle = self.new_handle(Open::File(f));
        Ok(Handle { id, handle })
    }

    async fn read(&mut self, id: u32, handle: SftpHandle, offset: u64, len: u32) -> Result<Data, Self::Error> {
        let Some(Open::File(f)) = self.handles.get_mut(handle.as_bytes()) else { return Err(StatusCode::Failure) };
        f.seek(SeekFrom::Start(offset)).map_err(io_status)?;
        let mut buf = vec![0u8; len as usize];
        let n = f.read(&mut buf).map_err(io_status)?;
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        buf.truncate(n);
        Ok(Data { id, data: buf })
    }

    async fn write(&mut self, id: u32, handle: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, Self::Error> {
        let Some(Open::File(f)) = self.handles.get_mut(handle.as_bytes()) else { return Err(StatusCode::Failure) };
        f.seek(SeekFrom::Start(offset)).map_err(io_status)?;
        f.write_all(&data).map_err(io_status)?;
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.handles.remove(handle.as_bytes());
        Ok(ok(id))
    }

    async fn mkdir(&mut self, id: u32, path: String, _attrs: FileAttributes) -> Result<Status, Self::Error> {
        fs::create_dir(self.real(&path)).map_err(io_status)?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        fs::remove_dir(self.real(&path)).map_err(io_status)?;
        Ok(ok(id))
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        fs::remove_file(self.real(&filename)).map_err(io_status)?;
        MODES.lock().unwrap().remove(&self.real(&filename));
        Ok(ok(id))
    }

    async fn rename(&mut self, id: u32, oldpath: String, newpath: String) -> Result<Status, Self::Error> {
        // Like OpenSSH's SFTP v3 rename: refuse to replace an existing target.
        // The served folder is on a case-insensitive Windows drive, so compare exact names.
        let to = self.real(&newpath);
        let exists = match (to.parent(), to.file_name()) {
            (Some(dir), Some(name)) => fs::read_dir(dir).map_err(io_status)?.flatten().any(|e| e.file_name() == name),
            _ => true,
        };
        if exists {
            return Err(StatusCode::Failure);
        }
        fs::rename(self.real(&oldpath), &to).map_err(io_status)?;
        // A file's permissions belong to the file, not to its name.
        let mut modes = MODES.lock().unwrap();
        if let Some(m) = modes.remove(&self.real(&oldpath)) {
            modes.insert(to, m);
        }
        Ok(ok(id))
    }
}
