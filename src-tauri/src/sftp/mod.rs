//! Saved connections (SQLite, no secrets), secrets (Windows Credential
//! Manager), SSH host-key trust, and live sessions registered as `sftp:<id>`
//! `smb:<id>`, `webdav:<id>`, `ftp:<id>`, `s3:<id>`, `onedrive:<id>`, `dropbox:<id>` or
//! `google_drive:<id>` providers.
//! SMB specifics live in `crate::smb`; WebDAV, FTP, S3 and cloud drives are behind `crate::server`.

pub mod agent;
pub mod provider;
pub mod session;
pub mod host_ca;
#[cfg(any(test, feature = "dev-sftp-server"))]
pub mod test_server;

use crate::db::{AuthMethod, ConnectionProfile, Store};
use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::providers::ProviderRegistry;
use crate::transfer::vfs::Vfs;
use crate::smb;
use crate::vault;
use crate::server::{self, Server};
use crate::{cloud, ftp, oauth, s3, webdav};
use provider::{SftpConn, SftpFs, SftpProvider};
use serde::Serialize;
use session::{HostKeyCheck, HostKeyInfo, OpenError, TestStep};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zeroize::Zeroizing;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ConnectOutcome {
    Connected {
        #[serde(rename = "providerId")]
        provider_id: String,
        home: String,
        #[serde(rename = "startPath")]
        start_path: String,
    },
    /// First connection to this server: show the fingerprint and ask.
    HostKeyUnknown { key: HostKeyInfo },
    /// The server's key changed. NEXUS refused to connect.
    HostKeyChanged { key: HostKeyInfo, error: NexusError },
    /// Ask for a password or key passphrase. `rejected` = the one tried was wrong.
    NeedsSecret { what: String, rejected: bool },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestReport {
    pub ok: bool,
    pub steps: Vec<TestStep>,
    pub outcome: Option<ConnectOutcome>,
    pub error: Option<NexusError>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionState {
    #[serde(flatten)]
    pub profile: ConnectionProfile,
    pub provider_id: String,
    pub connected: bool,
    pub has_saved_secret: bool,
    pub status: ConnStatus,
    /// Why the connection is in this state (an error message or progress); never a secret.
    pub status_detail: Option<String>,
}

/// What the sidebar shows for a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnStatus {
    Disconnected,
    Connecting,
    Connected,
    /// The session dropped; NEXUS is connecting again by itself.
    Reconnecting,
    /// The server needs the password or passphrase again (connect to enter it).
    AuthRequired,
    Error,
    /// The server can't be reached (offline, wrong address, timed out).
    Unavailable,
}

/// Waits between automatic reconnect attempts after a session drops.
const RECONNECT_DELAYS: [u64; 3] = [0, 3, 10];

type Notify = Arc<dyn Fn() + Send + Sync>;

struct PendingKey {
    info: HostKeyInfo,
    openssh: String,
}

pub struct SftpManager {
    store: Arc<Store>,
    registry: Arc<ProviderRegistry>,
    conns: Mutex<HashMap<i64, Arc<SftpConn>>>,
    smb: Mutex<HashMap<i64, Arc<smb::SmbConn>>>,
    /// WebDAV and FTP.
    servers: Mutex<HashMap<i64, Arc<dyn Server>>>,
    /// Keys presented by servers the user has not decided about yet, by "host:port".
    pending: Mutex<HashMap<String, PendingKey>>,
    status: Mutex<HashMap<i64, (ConnStatus, Option<String>)>>,
    /// The secret a live session signed in with, in memory only, so a dropped
    /// session can reconnect without asking. Wiped on disconnect.
    session_secrets: Mutex<HashMap<i64, Zeroizing<String>>>,
    /// Sessions that dropped and should be reconnected by `reconnect_dropped`.
    dropped: Mutex<HashSet<i64>>,
    notify: Mutex<Option<Notify>>,
    prompts: Arc<PromptHub>,
    /// Sign-ins waiting for the browser; set to give up.
    sign_ins: Mutex<HashMap<i64, Arc<AtomicBool>>>,
}

/// A server question waiting for the user, as sent to the UI (no secrets in it).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptRequest {
    pub request_id: u64,
    pub connection_id: i64,
    pub connection_name: String,
    #[serde(flatten)]
    pub prompt: session::AuthPrompt,
}

pub type PromptEmit = Arc<dyn Fn(&PromptRequest) + Send + Sync>;
type Answers = Option<Vec<Zeroizing<String>>>;

/// Server questions (one-time codes and the like) waiting for answers from the UI.
#[derive(Default)]
pub struct PromptHub {
    emit: Mutex<Option<PromptEmit>>,
    waiting: Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Answers>>>,
    next: std::sync::atomic::AtomicU64,
}

impl PromptHub {
    fn prompter(self: &Arc<Self>, connection_id: i64, connection_name: String) -> Option<session::Prompter> {
        // No UI listening (tests without one, or shutting down): nobody can answer.
        self.emit.lock().unwrap().as_ref()?;
        let hub = self.clone();
        Some(Arc::new(move |prompt| {
            let hub = hub.clone();
            let name = connection_name.clone();
            Box::pin(async move {
                let request_id = hub.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                let (tx, rx) = tokio::sync::oneshot::channel();
                hub.waiting.lock().unwrap().insert(request_id, tx);
                let emit = hub.emit.lock().unwrap().clone();
                if let Some(emit) = emit {
                    emit(&PromptRequest { request_id, connection_id, connection_name: name, prompt });
                }
                let r = tokio::time::timeout(session::PROMPT_WAIT, rx).await;
                hub.waiting.lock().unwrap().remove(&request_id);
                match r {
                    Ok(Ok(a)) => a,
                    _ => None,
                }
            })
        }))
    }

    /// The user answered (or cancelled with `None`).
    pub fn answer(&self, request_id: u64, answers: Option<Vec<String>>) -> NexusResult<()> {
        let tx = self.waiting.lock().unwrap().remove(&request_id).ok_or_else(|| NexusError::new(ErrorKind::NotFound, "The server stopped waiting for this answer. Connect again.").op("authenticate"))?;
        let _ = tx.send(answers.map(|v| v.into_iter().map(Zeroizing::new).collect()));
        Ok(())
    }
}

/// What the user is asked for.
fn secret_name(protocol: &str) -> &'static str {
    if protocol == "s3" {
        "secret access key"
    } else if server::in_browser(protocol) {
        "browser sign-in"
    } else {
        "password"
    }
}

fn secret_target(protocol: &str, id: i64) -> String {
    // One place, whether or not the connection is encrypted.
    let protocol = if protocol == "ftps" { "ftp" } else { protocol };
    // Tests use their own namespace so they can never touch a real saved secret.
    if cfg!(test) {
        vault::target(&format!("test-{protocol}"), &id.to_string())
    } else {
        vault::target(protocol, &id.to_string())
    }
}

pub fn provider_id_for(p: &ConnectionProfile) -> String {
    match p.protocol.as_str() {
        "smb" => smb::provider_id(p.id),
        "webdav" => webdav::provider_id(p.id),
        "ftp" | "ftps" => ftp::provider_id(p.id),
        "s3" => s3::provider_id(p.id),
        c if server::in_browser(c) => format!("{c}:{}", p.id),
        _ => provider::provider_id(p.id),
    }
}

/// "Unavailable" for problems reaching the server, "Error" for everything else.
fn status_for_error(e: &NexusError) -> ConnStatus {
    match e.kind {
        ErrorKind::Timeout | ErrorKind::Unavailable | ErrorKind::NotConnected | ErrorKind::ConnectionFailed => ConnStatus::Unavailable,
        ErrorKind::AuthenticationFailed => ConnStatus::AuthRequired,
        _ => ConnStatus::Error,
    }
}

fn pending_key(host: &str, port: u16) -> String {
    format!("{}:{port}", host.trim().to_ascii_lowercase())
}

pub fn validate_profile(p: &ConnectionProfile) -> NexusResult<()> {
    let bad = |m: &str| Err(NexusError::new(ErrorKind::InvalidPath, m.to_string()).op("save_connection"));
    match p.protocol.as_str() {
        "sftp" => {}
        "smb" => return smb::validate(p),
        "webdav" => return webdav::validate(p),
        "ftp" | "ftps" => return ftp::validate(p),
        "s3" => return s3::validate(p),
        c if server::in_browser(c) => return Ok(()),
        _ => return Err(NexusError::new(ErrorKind::Unsupported, "Only SFTP, SMB, WebDAV, FTP and S3 connections are available so far.").op("save_connection")),
    }
    if p.auth == AuthMethod::Windows {
        return bad("SFTP can't use your Windows sign-in. Choose a password, a private key or the SSH agent.");
    }
    let host = p.host.trim();
    if host.is_empty() {
        return bad("Enter the server's address.");
    }
    if host.contains(char::is_whitespace) || host.contains('/') || host.contains('@') {
        return bad("Enter only the server name or IP address, without \"sftp://\", a user name, or a path.");
    }
    if p.port == 0 {
        return bad("Enter a port between 1 and 65535 (SSH normally uses 22).");
    }
    if p.username.trim().is_empty() {
        return bad("Enter the user name you sign in to the server with.");
    }
    if p.auth == AuthMethod::PrivateKey && p.key_path.as_deref().unwrap_or("").trim().is_empty() {
        return bad("Choose the private key file to sign in with.");
    }
    if let Some(sp) = p.start_path.as_deref().filter(|s| !s.trim().is_empty()) {
        provider::normalize(sp).map_err(|e| e.op("save_connection"))?;
    }
    Ok(())
}

impl SftpManager {
    pub fn new(store: Arc<Store>, registry: Arc<ProviderRegistry>) -> Self {
        Self {
            store,
            registry,
            conns: Mutex::new(HashMap::new()),
            smb: Mutex::new(HashMap::new()),
            servers: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            status: Mutex::new(HashMap::new()),
            session_secrets: Mutex::new(HashMap::new()),
            dropped: Mutex::new(HashSet::new()),
            notify: Mutex::new(None),
            prompts: Arc::new(PromptHub::default()),
            sign_ins: Mutex::new(HashMap::new()),
        }
    }

    /// Server questions during sign-in are sent here (the app shows a dialog).
    pub fn on_prompt(&self, f: PromptEmit) {
        *self.prompts.emit.lock().unwrap() = Some(f);
    }

    pub fn answer_prompt(&self, request_id: u64, answers: Option<Vec<String>>) -> NexusResult<()> {
        self.prompts.answer(request_id, answers)
    }

    /// Called whenever a connection's status changes (the app emits an event).
    pub fn on_change(&self, f: Notify) {
        *self.notify.lock().unwrap() = Some(f);
    }

    fn set_status(&self, id: i64, s: ConnStatus, detail: Option<String>) {
        let changed = self.status.lock().unwrap().insert(id, (s, detail.clone())) != Some((s, detail));
        if changed {
            let n = self.notify.lock().unwrap().clone();
            if let Some(n) = n {
                n();
            }
        }
    }

    pub fn status_of(&self, id: i64) -> (ConnStatus, Option<String>) {
        self.status.lock().unwrap().get(&id).cloned().unwrap_or((ConnStatus::Disconnected, None))
    }

    /// Record the result of a connection attempt.
    fn record(&self, id: i64, r: &NexusResult<ConnectOutcome>) {
        let (s, d) = match r {
            Ok(ConnectOutcome::Connected { .. }) => (ConnStatus::Connected, None),
            Ok(ConnectOutcome::NeedsSecret { rejected, what }) => (
                ConnStatus::AuthRequired,
                Some(if *rejected { format!("The server didn't accept the {what}. Connect to try again.") } else { format!("Connect to enter the {what}.") }),
            ),
            Ok(ConnectOutcome::HostKeyUnknown { .. }) => (ConnStatus::Disconnected, Some("The server's key hasn't been confirmed yet.".into())),
            Ok(ConnectOutcome::HostKeyChanged { .. }) => (ConnStatus::Error, Some("The server's key changed, so NEXUS refused to connect. Connect to review it.".into())),
            Err(e) => (status_for_error(e), Some(e.message.clone())),
        };
        self.set_status(id, s, d);
    }

    /// Reconnect sessions that dropped, when that needs no input from the user
    /// (a key without passphrase, the SSH agent, a saved password, or the
    /// password still held for this session). Run periodically by the app.
    pub async fn reconnect_dropped(&self) {
        // Notice sessions that closed since the last look.
        let ids: Vec<i64> = self.conns.lock().unwrap().keys().copied().collect();
        for id in ids {
            let _ = self.live(id);
        }
        let todo: Vec<i64> = self.dropped.lock().unwrap().drain().collect();
        for id in todo {
            let Ok(profile) = self.store.get_connection(id) else { continue };
            let secret = self.session_secrets.lock().unwrap().get(&id).map(|s| s.as_str().to_string());
            let needs_input = profile.auth == AuthMethod::Password && secret.is_none() && !profile.remember_secret;
            if needs_input {
                self.set_status(id, ConnStatus::AuthRequired, Some("The connection was lost. Connect to sign in again.".into()));
                continue;
            }
            for (i, wait) in RECONNECT_DELAYS.iter().enumerate() {
                tokio::time::sleep(Duration::from_secs(*wait)).await;
                // The user disconnected (or connected) meanwhile: stop.
                if !matches!(self.status_of(id).0, ConnStatus::Reconnecting | ConnStatus::Error) || self.live(id).is_some() {
                    break;
                }
                self.set_status(id, ConnStatus::Reconnecting, Some(format!("The connection was lost. Reconnecting (attempt {} of {})…", i + 1, RECONNECT_DELAYS.len())));
                let r = self.connect_inner(id, secret.clone(), false, false).await;
                let last = i + 1 == RECONNECT_DELAYS.len();
                match &r {
                    Err(_) if !last => continue,
                    _ => {
                        self.record(id, &r);
                        break;
                    }
                }
            }
        }
    }

    fn live(&self, id: i64) -> Option<Arc<SftpConn>> {
        let mut conns = self.conns.lock().unwrap();
        match conns.get(&id) {
            Some(c) if c.is_open() => Some(c.clone()),
            Some(_) => {
                // Dropped by the server or the network: reconnect_dropped takes it from here.
                conns.remove(&id);
                drop(conns);
                self.registry.remove(&provider::provider_id(id));
                self.dropped.lock().unwrap().insert(id);
                self.set_status(id, ConnStatus::Reconnecting, Some("The connection was lost. Reconnecting…".into()));
                None
            }
            None => None,
        }
    }

    pub fn list(&self) -> NexusResult<Vec<ConnectionState>> {
        let profiles = self.store.list_connections()?;
        Ok(profiles
            .into_iter()
            .map(|p| {
                let connected = match p.protocol.as_str() {
                    "smb" => self.smb.lock().unwrap().contains_key(&p.id),
                    x if server::handles(x) => self.servers.lock().unwrap().contains_key(&p.id),
                    _ => self.live(p.id).is_some(),
                };
                let has_saved_secret = p.remember_secret && vault::load(&secret_target(&p.protocol, p.id)).ok().flatten().is_some();
                let (mut status, mut status_detail) = self.status_of(p.id);
                if connected {
                    (status, status_detail) = (ConnStatus::Connected, None);
                } else if status == ConnStatus::Connected {
                    status = ConnStatus::Disconnected;
                }
                ConnectionState { provider_id: provider_id_for(&p), connected, has_saved_secret, status, status_detail, profile: p }
            })
            .collect())
    }

    /// Save a profile. `secret` (if given) is stored in Credential Manager only when
    /// `remember_secret` is on; turning it off removes any stored secret.
    pub fn save(&self, mut p: ConnectionProfile, secret: Option<String>) -> NexusResult<ConnectionProfile> {
        if p.protocol != "smb" && !server::handles(&p.protocol) {
            p.protocol = "sftp".into();
        }
        p.host = p.host.trim().to_string();
        p.username = p.username.trim().to_string();
        if p.protocol == "smb" {
            p.port = 445;
            p.key_path = None;
            if p.auth == AuthMethod::Windows {
                p.username.clear();
                p.remember_secret = false;
            }
            p.start_path = p.start_path.map(|s| s.trim().replace('/', "\\").trim_matches('\\').to_string());
            if p.name.trim().is_empty() {
                p.name = smb::unc_root(&p).unwrap_or_else(|_| p.host.clone());
            }
        } else if let Some(service) = cloud::service(&p.protocol) {
            p.host = service.label.into();
            p.port = 443;
            p.auth = AuthMethod::Password;
            p.key_path = None;
            p.start_path = p.start_path.filter(|s| !s.trim().is_empty()).map(|s| provider::normalize(&format!("/{}", s.trim().replace('\\', "/")))).transpose()?;
            if p.name.trim().is_empty() {
                p.name = service.label.into();
            }
        } else if p.protocol == "s3" {
            let (url, typed) = s3::address(&p.host)?;
            p.host = url.to_string();
            p.port = url.port_or_known_default().unwrap_or(443);
            p.key_path = None;
            p.start_path = s3::bucket_path(p.start_path.as_deref().unwrap_or(""))?.or(typed);
            if p.name.trim().is_empty() {
                p.name = p.start_path.as_deref().map(|b| b.trim_start_matches('/')).or(url.host_str()).unwrap_or("S3").to_string();
            }
        } else if p.protocol == "webdav" {
            // Checked before anything is stored, so a password typed into the address is never kept.
            let url = webdav::address(&p.host)?;
            p.host = url.to_string();
            p.port = url.port_or_known_default().unwrap_or(443);
            p.key_path = None;
            p.start_path = None;
            if p.name.trim().is_empty() {
                p.name = url.host_str().unwrap_or("WebDAV").to_string();
            }
        } else {
            if p.name.trim().is_empty() {
                p.name = format!("{}@{}", p.username, p.host);
            }
            p.start_path = p.start_path.filter(|s| !s.trim().is_empty()).map(|s| provider::normalize(&s)).transpose()?;
            p.key_path = p.key_path.filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_string());
            if server::handles(&p.protocol) {
                p.key_path = None;
            }
            if p.auth == AuthMethod::Agent {
                // The agent holds the keys: there is no file or secret to keep.
                p.key_path = None;
                p.remember_secret = false;
            }
        }
        validate_profile(&p)?;
        let saved = self.store.save_connection(&p)?;
        let target = secret_target(&saved.protocol, saved.id);
        if server::in_browser(&saved.protocol) {
            // The connection may be open and about to save, or not save, its next sign-in.
            if let Some(c) = self.servers.lock().unwrap().get(&saved.id) {
                self.keep_sign_in(&saved, c.as_ref());
            }
        }
        if !saved.remember_secret {
            vault::delete(&target)?;
        } else if let Some(s) = secret.filter(|s| !s.is_empty()) {
            vault::store(&target, &saved.username, &s)?;
        }
        Ok(saved)
    }

    pub fn delete(&self, id: i64) -> NexusResult<()> {
        self.disconnect(id);
        let protocol = self.store.get_connection(id).map(|p| p.protocol).unwrap_or_else(|_| "sftp".into());
        vault::delete(&secret_target(&protocol, id))?;
        self.store.delete_connection(id)
    }

    pub fn disconnect(&self, id: i64) {
        self.dropped.lock().unwrap().remove(&id);
        self.session_secrets.lock().unwrap().remove(&id);
        self.set_status(id, ConnStatus::Disconnected, None);
        if let Some(c) = self.smb.lock().unwrap().remove(&id) {
            self.registry.remove(&c.pid);
            smb::close(&c);
        }
        self.cancel_sign_in(id);
        if let Some(c) = self.servers.lock().unwrap().remove(&id) {
            // A transfer that is still running must not save a sign-in again.
            c.keep_secret(Box::new(|_| {}));
            self.registry.remove(c.pid());
        }
        let conn = self.conns.lock().unwrap().remove(&id);
        self.registry.remove(&provider::provider_id(id));
        if let Some(c) = conn {
            let c2 = c.clone();
            c.rt.spawn(async move {
                let _ = c2.sftp.close().await;
                let _ = c2.handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
            });
        }
    }

    fn record_pending(&self, d: &HostKeyCheck) {
        if let HostKeyCheck::Unknown { info, openssh } = d {
            self.pending.lock().unwrap().insert(pending_key(&info.host, info.port), PendingKey { info: info.clone(), openssh: openssh.clone() });
        }
    }

    fn outcome_for(&self, e: OpenError) -> Result<ConnectOutcome, NexusError> {
        match e {
            OpenError::HostKey(d) => {
                self.record_pending(&d);
                match d {
                    HostKeyCheck::Unknown { info, .. } => Ok(ConnectOutcome::HostKeyUnknown { key: info }),
                    HostKeyCheck::Changed { info } => Ok(ConnectOutcome::HostKeyChanged { error: session::host_key_changed_error(&info), key: info }),
                    other => Err(session::open_error_to_nexus(OpenError::HostKey(other))),
                }
            }
            OpenError::NeedsSecret { what, rejected } => Ok(ConnectOutcome::NeedsSecret { what: what.into(), rejected }),
            OpenError::Failed(e) => Err(e),
        }
    }

    /// Connect a saved profile. `secret` overrides the stored one; when `remember`
    /// is true and the connection succeeds, it is saved to Credential Manager.
    pub async fn connect(&self, id: i64, secret: Option<String>, remember: bool) -> NexusResult<ConnectOutcome> {
        // A connect by the user takes over from any automatic reconnect.
        self.dropped.lock().unwrap().remove(&id);
        if self.live(id).is_none() {
            self.set_status(id, ConnStatus::Connecting, None);
        }
        let r = self.connect_inner(id, secret, remember, true).await;
        self.record(id, &r);
        r
    }

    /// `interactive`: the user started this, so server questions can be put to them.
    async fn connect_inner(&self, id: i64, secret: Option<String>, remember: bool, interactive: bool) -> NexusResult<ConnectOutcome> {
        let profile = self.store.get_connection(id)?;
        if profile.protocol == "smb" {
            return self.connect_smb(profile, secret, remember).await;
        }
        if server::handles(&profile.protocol) {
            return self.connect_server(profile, secret, remember).await;
        }
        let start = |home: &str| profile.start_path.clone().unwrap_or_else(|| home.to_string());
        if let Some(c) = self.live(id) {
            return Ok(ConnectOutcome::Connected { provider_id: c.provider_id(), start_path: start(&c.home), home: c.home.clone() });
        }
        let from_vault = secret.is_none();
        let secret = match secret {
            _ if profile.auth == AuthMethod::Agent => None,
            Some(s) => Some(s),
            None if profile.remember_secret => vault::load(&secret_target("sftp", id))?,
            None => None,
        };
        let known = self.store.known_hosts_for(&profile.host, profile.port)?;
        let prompter = if interactive { self.prompts.prompter(id, profile.name.clone()) } else { None };
        let opened = match session::open(&profile, secret.as_deref(), known, None, prompter).await {
            Ok(o) => o,
            Err(OpenError::NeedsSecret { what, rejected }) => {
                // A saved secret that the server rejects: ask again rather than fail.
                return Ok(ConnectOutcome::NeedsSecret { what: what.into(), rejected: rejected || (from_vault && secret.is_some()) });
            }
            Err(e) => return self.outcome_for(e),
        };
        if remember {
            if let Some(s) = secret.as_deref().filter(|_| !from_vault) {
                vault::store(&secret_target("sftp", id), &profile.username, s)?;
                if !profile.remember_secret {
                    let mut p = profile.clone();
                    p.remember_secret = true;
                    self.store.save_connection(&p)?;
                }
            }
        }
        let conn = Arc::new(SftpConn {
            id,
            pid: provider::provider_id(id),
            name: profile.name.clone(),
            host: profile.host.clone(),
            home: opened.home.clone(),
            handle: opened.handle,
            sftp: opened.sftp,
            rt: tokio::runtime::Handle::current(),
        });
        self.registry.register(Arc::new(SftpProvider(conn.clone())));
        self.conns.lock().unwrap().insert(id, conn.clone());
        match secret {
            Some(s) if profile.auth != AuthMethod::Agent => {
                self.session_secrets.lock().unwrap().insert(id, Zeroizing::new(s));
            }
            _ => {
                self.session_secrets.lock().unwrap().remove(&id);
            }
        }
        let _ = self.store.touch_connection(id);
        Ok(ConnectOutcome::Connected { provider_id: conn.provider_id(), start_path: start(&opened.home), home: opened.home })
    }

    async fn connect_smb(&self, profile: ConnectionProfile, secret: Option<String>, remember: bool) -> NexusResult<ConnectOutcome> {
        let id = profile.id;
        let start = smb::start_path(&profile)?;
        if let Some(c) = self.smb.lock().unwrap().get(&id) {
            return Ok(ConnectOutcome::Connected { provider_id: c.pid.clone(), home: c.root.clone(), start_path: c.start.clone() });
        }
        let from_vault = secret.is_none();
        let secret = match secret {
            Some(s) => Some(s),
            None if profile.remember_secret && profile.auth == AuthMethod::Password => vault::load(&secret_target("smb", id))?,
            None => None,
        };
        let p2 = profile.clone();
        let s2 = secret.clone();
        let created = match smb_blocking(move || smb::open(&p2, s2.as_deref(), None)).await? {
            Ok(c) => c,
            Err(smb::SmbOpenError::NeedsSecret { rejected }) => {
                return Ok(ConnectOutcome::NeedsSecret { what: "password".into(), rejected: rejected || (from_vault && secret.is_some()) })
            }
            Err(smb::SmbOpenError::Failed(e)) => return Err(e),
        };
        if remember && profile.auth == AuthMethod::Password {
            if let Some(s) = secret.as_deref().filter(|_| !from_vault) {
                vault::store(&secret_target("smb", id), &profile.username, s)?;
                if !profile.remember_secret {
                    let mut p = profile.clone();
                    p.remember_secret = true;
                    self.store.save_connection(&p)?;
                }
            }
        }
        let conn = Arc::new(smb::SmbConn { id, pid: smb::provider_id(id), name: profile.name.clone(), root: smb::unc_root(&profile)?, start: start.clone(), created });
        self.registry.register(Arc::new(smb::SmbProvider(conn.clone())));
        self.smb.lock().unwrap().insert(id, conn.clone());
        let _ = self.store.touch_connection(id);
        Ok(ConnectOutcome::Connected { provider_id: conn.pid.clone(), home: conn.root.clone(), start_path: start })
    }

    async fn connect_server(&self, profile: ConnectionProfile, secret: Option<String>, remember: bool) -> NexusResult<ConnectOutcome> {
        let id = profile.id;
        let connected = |c: &dyn Server| {
            let (home, start_path) = c.folders();
            ConnectOutcome::Connected { provider_id: c.pid().into(), home, start_path }
        };
        if let Some(c) = self.servers.lock().unwrap().get(&id) {
            return Ok(connected(c.as_ref()));
        }
        let from_vault = secret.is_none();
        let secret = match secret {
            Some(s) => Some(s),
            None if profile.remember_secret => vault::load(&secret_target(&profile.protocol, id))?,
            None => None,
        }
        .map(Zeroizing::new);
        let (p2, s2) = (profile.clone(), secret.clone());
        let conn = match server_blocking(move || server::open(&p2, s2.as_deref().map(String::as_str), None)).await? {
            Ok(c) => c,
            Err(server::OpenError::NeedsSecret { rejected }) => return Ok(ConnectOutcome::NeedsSecret { what: secret_name(&profile.protocol).into(), rejected }),
            Err(server::OpenError::Failed(e)) => return Err(e),
        };
        if server::in_browser(&profile.protocol) {
            if let Some(who) = conn.account().filter(|w| *w != profile.username) {
                let mut p = profile.clone();
                p.username = who.into();
                self.store.save_connection(&p)?;
            }
            self.keep_sign_in(&profile, conn.as_ref());
        } else if remember {
            if let Some(s) = secret.as_deref().filter(|_| !from_vault) {
                vault::store(&secret_target(&profile.protocol, id), &profile.username, s)?;
                if !profile.remember_secret {
                    let mut p = profile.clone();
                    p.remember_secret = true;
                    self.store.save_connection(&p)?;
                }
            }
        }
        self.registry.register(conn.clone().provider());
        let r = connected(conn.as_ref());
        self.servers.lock().unwrap().insert(id, conn);
        let _ = self.store.touch_connection(id);
        Ok(r)
    }

    /// Save a cloud sign-in now and whenever it changes, or stop doing so.
    fn keep_sign_in(&self, p: &ConnectionProfile, c: &dyn Server) {
        if !p.remember_secret {
            return c.keep_secret(Box::new(|_| {}));
        }
        let (target, who) = (secret_target(&p.protocol, p.id), c.account().unwrap_or_default().to_string());
        // If it can't be saved, the user is asked to sign in again next time.
        c.keep_secret(Box::new(move |s| drop(vault::store(&target, &who, s))));
    }

    /// The service a saved cloud connection belongs to.
    pub fn cloud_service(&self, id: i64) -> NexusResult<&'static cloud::Service> {
        let p = self.store.get_connection(id)?;
        cloud::service(&p.protocol).ok_or_else(|| NexusError::new(ErrorKind::Unsupported, "This connection doesn't sign in through a browser.").op("sign_in"))
    }

    /// Let the user sign in to a cloud connection in their browser, then connect. `open`
    /// shows them the page.
    pub async fn sign_in(&self, id: i64, app: oauth::App, open: oauth::OpenPage) -> NexusResult<ConnectOutcome> {
        self.cloud_service(id)?;
        let stop = Arc::new(AtomicBool::new(false));
        if let Some(old) = self.sign_ins.lock().unwrap().insert(id, stop.clone()) {
            old.store(true, Ordering::Relaxed);
        }
        self.set_status(id, ConnStatus::Connecting, None);
        let mine = stop.clone();
        let r = tokio::task::spawn_blocking(move || app.sign_in(&*open, &mine, Duration::from_secs(300)))
            .await
            .unwrap_or_else(|e| Err(NexusError::new(ErrorKind::Internal, "The sign-in failed unexpectedly.").with_detail(e.to_string()).op("sign_in")));
        // Finished in the browser just after it was cancelled here, or after another try began.
        let current = {
            let mut all = self.sign_ins.lock().unwrap();
            let current = all.get(&id).is_some_and(|s| Arc::ptr_eq(s, &stop));
            if current {
                all.remove(&id);
            }
            current
        };
        let r = match r {
            Ok(_) if !current || stop.load(Ordering::Relaxed) => Err(NexusError::new(ErrorKind::Cancelled, "The sign-in was cancelled.").op("sign_in")),
            Ok(t) => self.connect(id, Some(t.refresh.to_string()), false).await,
            Err(e) => Err(e),
        };
        if current && r.is_err() {
            self.set_status(id, ConnStatus::Disconnected, None);
        }
        r
    }

    pub fn cancel_sign_in(&self, id: i64) {
        if let Some(s) = self.sign_ins.lock().unwrap().remove(&id) {
            s.store(true, Ordering::Relaxed);
        }
    }

    /// Try a profile (saved or not) without keeping the session.
    pub async fn test(&self, profile: ConnectionProfile, secret: Option<String>) -> TestReport {
        let mut steps = Vec::new();
        if let Err(e) = validate_profile(&profile) {
            return TestReport { ok: false, steps, outcome: None, error: Some(e) };
        }
        let secret = match secret {
            Some(s) if !s.is_empty() => Some(s),
            _ if profile.id > 0 && profile.remember_secret => vault::load(&secret_target(&profile.protocol, profile.id)).ok().flatten(),
            _ => None,
        };
        if profile.protocol == "smb" {
            return self.test_smb(profile, secret).await;
        }
        if server::handles(&profile.protocol) {
            let what = secret_name(&profile.protocol);
            let r = server_blocking(move || {
                let mut steps = vec![];
                let r = server::open(&profile, secret.as_deref(), Some(&mut steps));
                (r, steps)
            })
            .await;
            let (outcome, error, steps) = match r {
                Ok((Ok(_), steps)) => return TestReport { ok: true, steps, outcome: None, error: None },
                Ok((Err(server::OpenError::NeedsSecret { rejected }), steps)) => (Some(ConnectOutcome::NeedsSecret { what: what.into(), rejected }), None, steps),
                Ok((Err(server::OpenError::Failed(e)), steps)) => (None, Some(e), steps),
                Err(e) => (None, Some(e), vec![]),
            };
            return TestReport { ok: false, steps, outcome, error };
        }
        let known = match self.store.known_hosts_for(&profile.host, profile.port) {
            Ok(k) => k,
            Err(e) => return TestReport { ok: false, steps, outcome: None, error: Some(e) },
        };
        let prompter = self.prompts.prompter(profile.id, profile.name.clone());
        match session::open(&profile, secret.as_deref(), known, Some(&mut steps), prompter).await {
            Ok(o) => {
                let _ = o.sftp.close().await;
                let _ = o.handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
                TestReport { ok: true, steps, outcome: None, error: None }
            }
            Err(e) => match self.outcome_for(e) {
                Ok(outcome) => TestReport { ok: false, steps, outcome: Some(outcome), error: None },
                Err(err) => TestReport { ok: false, steps, outcome: None, error: Some(err) },
            },
        }
    }

    async fn test_smb(&self, profile: ConnectionProfile, secret: Option<String>) -> TestReport {
        // If NEXUS already holds this share open, testing must not tear that connection down.
        let keep = profile.id > 0 && self.smb.lock().unwrap().contains_key(&profile.id);
        let p2 = profile.clone();
        let r = smb_blocking(move || {
            let mut steps = Vec::new();
            let r = smb::open(&p2, secret.as_deref(), Some(&mut steps));
            if let Ok(true) = r {
                if !keep {
                    if let Ok(root) = smb::unc_root(&p2) {
                        smb::close(&smb::SmbConn { id: 0, pid: String::new(), name: String::new(), root, start: String::new(), created: true });
                    }
                }
            }
            (r, steps)
        })
        .await;
        match r {
            Ok((Ok(_), steps)) => TestReport { ok: true, steps, outcome: None, error: None },
            Ok((Err(smb::SmbOpenError::NeedsSecret { rejected }), steps)) => {
                TestReport { ok: false, steps, outcome: Some(ConnectOutcome::NeedsSecret { what: "password".into(), rejected }), error: None }
            }
            Ok((Err(smb::SmbOpenError::Failed(e)), steps)) => TestReport { ok: false, steps, outcome: None, error: Some(e) },
            Err(e) => TestReport { ok: false, steps: vec![], outcome: None, error: Some(e) },
        }
    }

    /// Trust the key a server just presented. The fingerprint must match what the
    /// user was shown, so a different key can't slip in between prompt and click.
    pub fn trust_host_key(&self, host: &str, port: u16, fingerprint: &str) -> NexusResult<()> {
        let k = pending_key(host, port);
        let pending = self.pending.lock().unwrap().remove(&k);
        match pending {
            Some(p) if p.info.fingerprint == fingerprint => {
                self.store.trust_host_key(&p.info.host, p.info.port, &p.info.algorithm, &p.openssh, &p.info.fingerprint)
            }
            _ => Err(NexusError::new(ErrorKind::HostKeyRejected, "That server key is no longer waiting for a decision.")
                .op("trust_host_key")
                .hint("Connect again to see the server's current key.")),
        }
    }

    pub fn forget_host_keys(&self, host: &str, port: u16) -> NexusResult<usize> {
        self.store.forget_host_keys(host, port)
    }

    pub fn vfs(&self, provider_id: &str) -> NexusResult<Arc<dyn Vfs>> {
        if let Some(id) = provider_id.strip_prefix("smb:").and_then(|s| s.parse::<i64>().ok()) {
            // SMB paths are ordinary \\server\share paths once Windows has signed in.
            return if self.smb.lock().unwrap().contains_key(&id) {
                Ok(Arc::new(crate::transfer::vfs::LocalFs))
            } else {
                Err(NexusError::new(ErrorKind::NotConnected, "This share is not connected.")
                    .provider(provider_id)
                    .hint("Connect to it from Remote & Cloud in the sidebar, then try again."))
            };
        }
        if let Some(id) = ["webdav:", "ftp:", "s3:", "onedrive:", "dropbox:", "google_drive:"].iter().find_map(|p| provider_id.strip_prefix(p)).and_then(|s| s.parse::<i64>().ok()) {
            return match self.servers.lock().unwrap().get(&id) {
                Some(c) => Ok(c.clone().vfs()),
                None => Err(NexusError::new(ErrorKind::NotConnected, "This server is not connected.")
                    .provider(provider_id)
                    .hint("Connect to it from Remote & Cloud in the sidebar, then try again.")),
            };
        }
        let id: i64 = provider_id.strip_prefix("sftp:").and_then(|s| s.parse().ok()).ok_or_else(|| {
            NexusError::new(ErrorKind::UnknownProvider, format!("No storage provider named \"{provider_id}\" is available."))
        })?;
        match self.live(id) {
            Some(c) => Ok(Arc::new(SftpFs(c))),
            None => Err(NexusError::new(ErrorKind::NotConnected, "This server is not connected.")
                .provider(provider_id)
                .hint("Connect to it from Remote & Cloud in the sidebar, then try again.")),
        }
    }
}

#[cfg(test)]
mod tests;

/// Windows networking calls block (sometimes for a long time on an unreachable
/// server), so they run off the async runtime with an upper bound.
async fn smb_blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> NexusResult<T> {
    match tokio::time::timeout(std::time::Duration::from_secs(45), tokio::task::spawn_blocking(f)).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(NexusError::new(ErrorKind::Internal, "The connection attempt failed unexpectedly.").with_detail(e.to_string())),
        Err(_) => Err(NexusError::new(ErrorKind::Timeout, "Windows did not finish connecting within 45 seconds.").op("connect").provider("smb")),
    }
}

async fn server_blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> NexusResult<T> {
    let late = || NexusError::new(ErrorKind::Timeout, "The server did not finish answering within a minute.").op("connect");
    match tokio::time::timeout(Duration::from_secs(60), tokio::task::spawn_blocking(f)).await {
        Ok(r) => r.map_err(|e| NexusError::new(ErrorKind::Internal, "The connection attempt failed unexpectedly.").with_detail(e.to_string())),
        Err(_) => Err(late()),
    }
}
