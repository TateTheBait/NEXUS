//! SMB (Windows file sharing / NAS) connections.
//!
//! NEXUS does not speak SMB itself: it asks Windows to sign in to the share
//! (`WNetAddConnection2W`, a temporary connection without a drive letter),
//! exactly as Explorer does, and then reads `\\server\share` paths through the
//! local provider. The connection is scoped: paths outside the share are refused.

use crate::db::{AuthMethod, ConnectionProfile};
use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::ops::DeleteReport;
use crate::providers::capabilities::CapabilitySet;
use crate::providers::local::{normalize_local_path, LocalProvider};
use crate::providers::{Entry, Listing, ProviderInfo, ProviderKind, StorageProvider};
use crate::sftp::session::TestStep;
use async_trait::async_trait;
use std::net::ToSocketAddrs;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct SmbConn {
    pub id: i64,
    pub pid: String,
    pub name: String,
    /// `\\server\share`
    pub root: String,
    /// Folder to open first (inside `root`).
    pub start: String,
    /// NEXUS created the Windows connection and should remove it on disconnect.
    pub created: bool,
}

pub fn provider_id(id: i64) -> String {
    format!("smb:{id}")
}

/// Share (and optional sub-folder) as typed by the user: `media` or `media\films`.
pub fn share_parts(p: &ConnectionProfile) -> NexusResult<(String, String)> {
    let raw = p.start_path.as_deref().unwrap_or("").trim().replace('/', "\\");
    let raw = raw.trim_matches('\\');
    let parts: Vec<&str> = raw.split('\\').filter(|s| !s.is_empty()).collect();
    let bad = |m: &str| Err(NexusError::new(ErrorKind::InvalidPath, m.to_string()).op("save_connection"));
    if parts.is_empty() {
        return bad("Enter the name of the shared folder, for example \"media\".");
    }
    for s in &parts {
        if *s == "." || *s == ".." || s.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (c as u32) < 32) {
            return bad("The share or folder name contains characters Windows does not allow.");
        }
    }
    Ok((parts[0].to_string(), parts[1..].join("\\")))
}

pub fn unc_root(p: &ConnectionProfile) -> NexusResult<String> {
    let (share, _) = share_parts(p)?;
    Ok(format!("\\\\{}\\{}", p.host.trim(), share))
}

pub fn validate(p: &ConnectionProfile) -> NexusResult<()> {
    let host = p.host.trim();
    let bad = |m: &str| Err(NexusError::new(ErrorKind::InvalidPath, m.to_string()).op("save_connection"));
    if host.is_empty() {
        return bad("Enter the server's name or IP address.");
    }
    if host.contains(['\\', '/', '@', ' ']) {
        return bad("Enter only the server name or IP address, without backslashes or a share name.");
    }
    share_parts(p)?;
    match p.auth {
        AuthMethod::Windows => {}
        AuthMethod::Password if p.username.trim().is_empty() => return bad("Enter the user name for this server."),
        AuthMethod::Password => {}
        AuthMethod::PrivateKey | AuthMethod::Agent => return bad("SMB shares can't use SSH keys. Choose your Windows account or a user name and password."),
    }
    Ok(())
}

/// Is `path` the share root or inside it? (Windows paths: case-insensitive.)
fn within(root: &str, path: &str) -> bool {
    let r = root.trim_end_matches('\\').to_lowercase();
    let p = path.trim_end_matches('\\').to_lowercase();
    p == r || p.starts_with(&format!("{r}\\"))
}

// ---- Windows networking --------------------------------------------------------

#[cfg(windows)]
mod net {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::NetworkManagement::WNet::{WNetAddConnection2W, WNetCancelConnection2W, CONNECT_TEMPORARY, NETRESOURCEW, RESOURCETYPE_DISK};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// `None` credentials = the current Windows sign-in.
    pub fn add(remote: &str, user: Option<&str>, password: Option<&str>) -> u32 {
        let mut r = wide(remote);
        let u = user.map(wide);
        let mut p = password.map(wide);
        let res = NETRESOURCEW {
            dwScope: 0,
            dwType: RESOURCETYPE_DISK,
            dwDisplayType: 0,
            dwUsage: 0,
            lpLocalName: null_mut(),
            lpRemoteName: r.as_mut_ptr(),
            lpComment: null_mut(),
            lpProvider: null_mut(),
        };
        let code = unsafe {
            WNetAddConnection2W(&res, p.as_ref().map_or(null(), |v| v.as_ptr()), u.as_ref().map_or(null(), |v| v.as_ptr()), CONNECT_TEMPORARY)
        };
        if let Some(p) = p.as_mut() {
            p.iter_mut().for_each(|c| *c = 0);
        }
        code
    }

    pub fn cancel(remote: &str) -> u32 {
        let r = wide(remote);
        unsafe { WNetCancelConnection2W(r.as_ptr(), 0, 0) }
    }
}

#[cfg(not(windows))]
mod net {
    pub fn add(_: &str, _: Option<&str>, _: Option<&str>) -> u32 {
        50 // ERROR_NOT_SUPPORTED
    }
    pub fn cancel(_: &str) -> u32 {
        0
    }
}

pub enum SmbOpenError {
    NeedsSecret { rejected: bool },
    Failed(NexusError),
}

fn wnet_error(code: u32, p: &ConnectionProfile, root: &str) -> SmbOpenError {
    let host = p.host.trim();
    let (kind, msg, hint): (ErrorKind, String, String) = match code {
        1326 | 86 => return SmbOpenError::NeedsSecret { rejected: true },
        1219 => (
            ErrorKind::AuthenticationFailed,
            format!("Windows is already connected to {host} with a different account."),
            "Windows allows only one account per server name. Disconnect the other connection (for example a mapped drive to this server), or connect using the server's other name or IP address.".into(),
        ),
        53 | 1203 => (
            ErrorKind::ConnectionFailed,
            format!("{host} could not be reached as a file server."),
            "Check the name, that the device is on, and that file sharing (SMB) is enabled on it and allowed through its firewall.".into(),
        ),
        67 => (ErrorKind::NotFound, format!("{host} has no share named \"{}\".", root.rsplit('\\').next().unwrap_or("")), "Check the share name. Names are what the server shares, not folder paths on its disk.".into()),
        5 => (ErrorKind::PermissionDenied, format!("This account is not allowed to open {root}."), "Ask the server's administrator for access, or sign in with another account.".into()),
        1222 => (ErrorKind::ConnectionFailed, "This PC is not connected to a network.".into(), "Check your network connection.".into()),
        1331 => (ErrorKind::AuthenticationFailed, "The account is disabled on the server.".into(), "Ask the server's administrator.".into()),
        1909 => (ErrorKind::AuthenticationFailed, "The account is locked out on the server.".into(), "Wait, or ask the server's administrator to unlock it.".into()),
        1330 => (ErrorKind::AuthenticationFailed, "The account's password has expired.".into(), "Change the password on the server first.".into()),
        1327 | 1385 => (ErrorKind::AuthenticationFailed, "The server does not allow this account to sign in over the network.".into(), "Accounts without a password, or with sign-in restrictions, are often refused over the network.".into()),
        1311 => (ErrorKind::AuthenticationFailed, "No server is available to check this account.".into(), "If this is a domain account, check you can reach the domain.".into()),
        _ => (ErrorKind::ConnectionFailed, format!("Windows could not connect to {root}."), "Check the server name, share name and account.".into()),
    };
    SmbOpenError::Failed(NexusError::new(kind, msg).with_detail(format!("Windows error {code}")).op("connect").provider("smb").hint(hint))
}

/// Open (sign in to) the share. Blocking. Returns whether NEXUS created the Windows connection.
pub fn open(p: &ConnectionProfile, secret: Option<&str>, mut steps: Option<&mut Vec<TestStep>>) -> Result<bool, SmbOpenError> {
    let root = unc_root(p).map_err(SmbOpenError::Failed)?;
    let mut t = Instant::now();
    let mut record = |name: &str, ok: bool, detail: String| {
        if let Some(v) = steps.as_deref_mut() {
            v.push(TestStep { name: name.into(), ok, detail, millis: t.elapsed().as_millis() as u64 });
        }
        t = Instant::now();
    };

    // 1. Reach the server on the SMB port, so "unreachable" is told apart from "wrong password".
    let host = p.host.trim();
    let addrs: Vec<_> = match (host, 445).to_socket_addrs() {
        Ok(a) => a.collect(),
        Err(e) => {
            record("Find server", false, e.to_string());
            return Err(SmbOpenError::Failed(
                NexusError::new(ErrorKind::ConnectionFailed, format!("The server name \"{host}\" could not be found."))
                    .with_detail(e.to_string())
                    .op("connect")
                    .provider("smb")
                    .hint("Check the spelling, or use the server's IP address."),
            ));
        }
    };
    let reached = addrs.iter().find_map(|a| std::net::TcpStream::connect_timeout(a, Duration::from_secs(5)).ok().map(|_| *a));
    match reached {
        Some(a) => record("Connect", true, format!("Reached {a} (SMB port 445)")),
        None => {
            record("Connect", false, "No answer on port 445".into());
            return Err(SmbOpenError::Failed(
                NexusError::new(ErrorKind::ConnectionFailed, format!("{host} did not answer on the file-sharing port (445)."))
                    .op("connect")
                    .provider("smb")
                    .hint("Check that the device is on, that file sharing (SMB) is enabled, and that its firewall allows it."),
            ));
        }
    }

    // 2. Sign in.
    let created = match p.auth {
        AuthMethod::Windows => {
            // Already reachable with the current sign-in (or an existing connection)? Then nothing to add.
            if std::fs::metadata(&root).is_ok() {
                record("Sign in", true, "Using your Windows sign-in".into());
                false
            } else {
                match net::add(&root, None, None) {
                    0 => {
                        record("Sign in", true, "Signed in with your Windows account".into());
                        true
                    }
                    1326 | 86 => {
                        record("Sign in", false, "Your Windows account was not accepted".into());
                        return Err(SmbOpenError::Failed(
                            NexusError::new(ErrorKind::AuthenticationFailed, format!("{host} did not accept your Windows account."))
                                .op("connect")
                                .provider("smb")
                                .hint("Choose \"User name and password\" and enter an account that exists on the server."),
                        ));
                    }
                    code => {
                        record("Sign in", false, format!("Windows error {code}"));
                        return Err(wnet_error(code, p, &root));
                    }
                }
            }
        }
        AuthMethod::Password => {
            let Some(pw) = secret else {
                return Err(SmbOpenError::NeedsSecret { rejected: false });
            };
            match net::add(&root, Some(p.username.trim()), Some(pw)) {
                0 => {
                    record("Sign in", true, format!("Signed in as {}", p.username.trim()));
                    true
                }
                code => {
                    record("Sign in", false, if code == 1326 || code == 86 { "User name or password not accepted".into() } else { format!("Windows error {code}") });
                    return Err(wnet_error(code, p, &root));
                }
            }
        }
        AuthMethod::PrivateKey | AuthMethod::Agent => return Err(SmbOpenError::Failed(validate(p).err().unwrap_or_else(|| NexusError::new(ErrorKind::Unsupported, "Unsupported sign-in method.")))),
    };

    // 3. Open the share / start folder.
    let (_, sub) = share_parts(p).map_err(SmbOpenError::Failed)?;
    let start = if sub.is_empty() { root.clone() } else { format!("{root}\\{sub}") };
    match std::fs::read_dir(&start) {
        Ok(_) => {
            record("Open share", true, format!("Opened {start}"));
            Ok(created)
        }
        Err(e) => {
            record("Open share", false, e.to_string());
            if created {
                net::cancel(&root);
            }
            Err(SmbOpenError::Failed(NexusError::from_io(&e, &start).op("connect").provider("smb")))
        }
    }
}

pub fn close(conn: &SmbConn) {
    if conn.created {
        // Not forced: if Windows still has files open there, it keeps the connection.
        net::cancel(&conn.root);
    }
}

pub fn start_path(p: &ConnectionProfile) -> NexusResult<String> {
    let root = unc_root(p)?;
    let (_, sub) = share_parts(p)?;
    Ok(if sub.is_empty() { root } else { format!("{root}\\{sub}") })
}

// ---- Provider -------------------------------------------------------------------

pub struct SmbProvider(pub Arc<SmbConn>);

impl SmbProvider {
    fn check(&self, path: &str, op: &str) -> NexusResult<String> {
        let p = normalize_local_path(path)?.to_string_lossy().into_owned();
        if !within(&self.0.root, &p) {
            return Err(NexusError::new(ErrorKind::PathTraversal, format!("\"{p}\" is outside {}.", self.0.root))
                .op(op)
                .provider(&self.0.pid)
                .hint("Open other shares or drives from the sidebar."));
        }
        Ok(p)
    }
    fn tag(&self, e: NexusError) -> NexusError {
        if e.provider.is_none() || e.provider.as_deref() == Some("local") {
            e.provider(&self.0.pid)
        } else {
            e
        }
    }
}

#[async_trait]
impl StorageProvider for SmbProvider {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: self.0.pid.clone(), kind: ProviderKind::Smb, display_name: self.0.name.clone() }
    }

    async fn capabilities(&self, path: &str) -> NexusResult<CapabilitySet> {
        let p = self.check(path, "capabilities")?;
        LocalProvider.capabilities(&p).await.map_err(|e| self.tag(e))
    }

    async fn list_dir(&self, path: &str) -> NexusResult<Listing> {
        let p = self.check(path, "list_directory")?;
        let mut l = LocalProvider.list_dir(&p).await.map_err(|e| self.tag(e))?;
        l.provider_id = self.0.pid.clone();
        // Never offer "up" out of the share.
        let at_root = l.path.trim_end_matches('\\').eq_ignore_ascii_case(self.0.root.trim_end_matches('\\'));
        if at_root || l.parent.as_deref().is_some_and(|par| !within(&self.0.root, par)) {
            l.parent = None;
        }
        Ok(l)
    }

    async fn stat(&self, path: &str) -> NexusResult<Entry> {
        let p = self.check(path, "stat")?;
        LocalProvider.stat(&p).await.map_err(|e| self.tag(e))
    }

    async fn create_dir(&self, parent: &str, name: &str) -> NexusResult<Entry> {
        let p = self.check(parent, "create_folder")?;
        LocalProvider.create_dir(&p, name).await.map_err(|e| self.tag(e))
    }

    async fn rename(&self, path: &str, new_name: &str) -> NexusResult<Entry> {
        let p = self.check(path, "rename")?;
        if p.trim_end_matches('\\').eq_ignore_ascii_case(self.0.root.trim_end_matches('\\')) {
            return Err(NexusError::new(ErrorKind::InvalidPath, "A share can't be renamed from here.").op("rename"));
        }
        LocalProvider.rename(&p, new_name).await.map_err(|e| self.tag(e))
    }

    async fn delete(&self, paths: Vec<String>, permanent: bool) -> NexusResult<DeleteReport> {
        let mut checked = Vec::with_capacity(paths.len());
        for p in &paths {
            let c = self.check(p, "delete")?;
            if c.trim_end_matches('\\').eq_ignore_ascii_case(self.0.root.trim_end_matches('\\')) {
                return Err(NexusError::new(ErrorKind::InvalidPath, "The share itself can't be deleted.").op("delete"));
            }
            checked.push(c);
        }
        // Network shares have no Recycle Bin; ops::delete refuses a non-permanent delete there.
        LocalProvider.delete(checked, permanent).await.map_err(|e| self.tag(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prof(host: &str, share: &str, auth: AuthMethod, user: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: 0,
            protocol: "smb".into(),
            name: String::new(),
            host: host.into(),
            port: 445,
            username: user.into(),
            auth,
            key_path: None,
            start_path: Some(share.into()),
            remember_secret: false,
            last_connected_at: None,
        }
    }

    #[test]
    fn share_names_and_scoping() {
        let p = prof("nas", "media\\films", AuthMethod::Windows, "");
        assert_eq!(unc_root(&p).unwrap(), "\\\\nas\\media");
        assert_eq!(start_path(&p).unwrap(), "\\\\nas\\media\\films");
        assert_eq!(start_path(&prof("nas", "/media/", AuthMethod::Windows, "")).unwrap(), "\\\\nas\\media");
        assert!(validate(&prof("nas", "", AuthMethod::Windows, "")).is_err());
        assert!(validate(&prof("nas", "media\\..\\x", AuthMethod::Windows, "")).is_err());
        assert!(validate(&prof("\\\\nas", "media", AuthMethod::Windows, "")).is_err());
        assert!(validate(&prof("nas", "media", AuthMethod::Password, "")).is_err(), "password sign-in needs a user");
        assert!(validate(&prof("nas", "media", AuthMethod::PrivateKey, "me")).is_err());
        assert!(within("\\\\nas\\media", "\\\\NAS\\Media\\films"));
        assert!(within("\\\\nas\\media", "\\\\nas\\media\\"));
        assert!(!within("\\\\nas\\media", "\\\\nas\\media2"));
        assert!(!within("\\\\nas\\media", "\\\\nas\\other"));
    }
}

/// Live tests against this PC's own SMB server through the `C$` admin share.
/// Ignored by default: they need the Server service, admin shares, and an
/// account allowed to use them. Run with `cargo test -- --ignored smb::live`.
#[cfg(all(test, windows))]
mod live {
    use super::*;
    use crate::db::Store;
    use crate::providers::ProviderRegistry;
    use crate::sftp::{ConnectOutcome, SftpManager};
    use crate::transfer::{ConflictPolicy, JobStatus, TransferKind, TransferManager};
    use std::fs;

    fn manager() -> (Arc<SftpManager>, Arc<ProviderRegistry>) {
        let registry = Arc::new(ProviderRegistry::default());
        registry.register(Arc::new(LocalProvider));
        (Arc::new(SftpManager::new(Arc::new(Store::in_memory()), registry.clone())), registry)
    }

    fn profile(host: &str, share: &str, auth: AuthMethod, user: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: 0,
            protocol: "smb".into(),
            name: String::new(),
            host: host.into(),
            port: 445,
            username: user.into(),
            auth,
            key_path: None,
            start_path: Some(share.into()),
            remember_secret: false,
            last_connected_at: None,
        }
    }

    /// `C:\...\tmp` → `C$\...\tmp`
    fn admin_share_path(p: &std::path::Path) -> String {
        let s = p.to_string_lossy();
        format!("{}$\\{}", &s[..1], s[3..].trim_end_matches('\\'))
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs this PC's SMB server and the C$ admin share"]
    async fn windows_sign_in_browse_operate_and_transfer() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("hello.txt"), "hi").unwrap();
        let (mgr, registry) = manager();
        let saved = mgr.save(profile("localhost", &admin_share_path(dir.path()), AuthMethod::Windows, ""), None).unwrap();
        assert!(saved.name.starts_with("\\\\localhost\\"));

        let report = mgr.test(saved.clone(), None).await;
        assert!(report.ok, "{report:?}");
        let names: Vec<_> = report.steps.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Connect", "Sign in", "Open share"]);

        let out = mgr.connect(saved.id, None, false).await.unwrap();
        let ConnectOutcome::Connected { provider_id, start_path, .. } = out else { panic!("{out:?}") };
        assert_eq!(provider_id, format!("smb:{}", saved.id));
        let p = registry.get(&provider_id).unwrap();

        let l = p.list_dir(&start_path).await.unwrap();
        assert_eq!(l.provider_id, provider_id);
        assert!(l.entries.iter().any(|e| e.name == "hello.txt"));

        let made = p.create_dir(&start_path, "made over smb").await.unwrap();
        assert!(dir.path().join("made over smb").is_dir());
        let renamed = p.rename(&made.path, "renamed").await.unwrap();
        assert!(renamed.path.ends_with("\\renamed"));
        // Network shares have no Recycle Bin: a recoverable delete is refused, never made permanent.
        assert_eq!(p.delete(vec![renamed.path.clone()], false).await.unwrap_err().kind, ErrorKind::Unsupported);
        assert!(dir.path().join("renamed").exists());
        let r = p.delete(vec![renamed.path.clone()], true).await.unwrap();
        assert_eq!(r.deleted.len(), 1);
        assert!(!dir.path().join("renamed").exists());

        // Scoped to the share.
        assert_eq!(p.list_dir("C:\\").await.unwrap_err().kind, ErrorKind::PathTraversal);
        assert_eq!(p.list_dir("\\\\localhost\\ADMIN$").await.unwrap_err().kind, ErrorKind::PathTraversal);

        // Upload through the transfer engine.
        let local = tempfile::tempdir().unwrap();
        let data: Vec<u8> = (0..1_500_000u32).map(|i| (i % 253) as u8).collect();
        fs::write(local.path().join("upload.bin"), &data).unwrap();
        let m2 = mgr.clone();
        let t = TransferManager::new(
            Arc::new(|_| {}),
            2,
            Arc::new(move |id: &str| if id == "local" { Ok(Arc::new(crate::transfer::vfs::LocalFs) as Arc<dyn crate::transfer::vfs::Vfs>) } else { m2.vfs(id) }),
        );
        let job = t.start(TransferKind::Copy, "local", vec![local.path().join("upload.bin").to_string_lossy().into()], &provider_id, &start_path, ConflictPolicy::Ask).unwrap();
        let snap = loop {
            let s = t.get(job).unwrap();
            if s.status.is_finished() {
                break s;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        assert_eq!(snap.status, JobStatus::Completed, "{snap:?}");
        assert_eq!(fs::read(dir.path().join("upload.bin")).unwrap(), data);

        mgr.disconnect(saved.id);
        assert_eq!(registry.get(&provider_id).err().unwrap().kind, ErrorKind::NotConnected);
        assert_eq!(mgr.vfs(&provider_id).err().unwrap().kind, ErrorKind::NotConnected);
        // NEXUS did not create the Windows connection (the share was already reachable), so it left it alone.
        assert!(fs::metadata(dir.path()).is_ok());
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs this PC's SMB server"]
    async fn wrong_credentials_and_missing_password() {
        let (mgr, _) = manager();
        // A user name that does not exist, so no real account is affected.
        let saved = mgr.save(profile("127.0.0.1", "IPC$", AuthMethod::Password, "nexus-no-such-user"), None).unwrap();
        let out = mgr.connect(saved.id, None, false).await.unwrap();
        assert!(matches!(out, ConnectOutcome::NeedsSecret { rejected: false, .. }), "{out:?}");
        match mgr.connect(saved.id, Some("definitely wrong".into()), false).await {
            Ok(ConnectOutcome::NeedsSecret { rejected: true, .. }) => {}
            Err(e) if e.kind == ErrorKind::AuthenticationFailed => {}
            other => panic!("expected the login to be refused, got {other:?}"),
        }
        assert!(mgr.list().unwrap().iter().all(|c| !c.connected));
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs network stack; takes ~5 s"]
    async fn unreachable_server_is_reported_at_the_connect_step() {
        let (mgr, _) = manager();
        // 192.0.2.0/24 is reserved for documentation (RFC 5737) and never answers.
        let r = mgr.test(profile("192.0.2.1", "share", AuthMethod::Windows, ""), None).await;
        assert!(!r.ok);
        assert_eq!(r.steps.last().unwrap().name, "Connect");
        assert_eq!(r.error.unwrap().kind, ErrorKind::ConnectionFailed);
    }
}
