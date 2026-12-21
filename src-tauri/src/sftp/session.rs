//! Opening one SFTP session: TCP → SSH handshake → host-key decision →
//! authentication → SFTP subsystem. Each stage is recorded as a diagnostic
//! step so "Test connection" can show exactly where it stopped.
//!
//! Security rules enforced here:
//! - Unknown host keys are never accepted silently; the caller gets the
//!   fingerprint and must ask the user.
//! - A changed host key is refused outright.
//! - Secrets are never included in errors, steps or logs.

use super::agent;
use crate::db::{AuthMethod, ConnectionProfile, KnownHost};
use crate::error::{ErrorKind, NexusError};
use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::MethodKind;
use russh_sftp::client::SftpSession;
use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const AUTH_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a server question (e.g. a one-time code) waits for the user.
/// OpenSSH's default LoginGraceTime is 120 s, so stay under it.
pub const PROMPT_WAIT: Duration = Duration::from_secs(110);

/// One question from the server (keyboard-interactive).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptItem {
    pub text: String,
    /// false: the answer is secret (shown as dots).
    pub echo: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthPrompt {
    pub name: String,
    pub instructions: String,
    pub prompts: Vec<PromptItem>,
}

/// Asks the user the server's questions; `None` = cancelled or no answer in time.
pub type Prompter = Arc<dyn Fn(AuthPrompt) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<zeroize::Zeroizing<String>>>> + Send>> + Send + Sync>;

#[derive(Debug, PartialEq)]
enum Ki {
    Success,
    /// Rejected; `asked` = the user answered at least one question.
    Failure { asked: bool },
    /// The server asked something and nobody can answer (background reconnect).
    NeedsUser,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostKeyInfo {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    /// `SHA256:…`, as printed by `ssh-keygen -l`.
    pub fingerprint: String,
    /// For a changed key: the fingerprint NEXUS had stored.
    pub previous_fingerprint: Option<String>,
}

#[derive(Debug, Clone)]
pub enum HostKeyCheck {
    Trusted { source: &'static str },
    Unknown { info: HostKeyInfo, openssh: String },
    Changed { info: HostKeyInfo },
    Unsupported { reason: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestStep {
    pub name: String,
    pub ok: bool,
    pub detail: String,
    pub millis: u64,
}

pub enum OpenError {
    /// The user must decide about the host key before connecting.
    HostKey(HostKeyCheck),
    /// A password / passphrase is required and was not supplied.
    NeedsSecret { what: &'static str, rejected: bool },
    Failed(NexusError),
}

impl From<NexusError> for OpenError {
    fn from(e: NexusError) -> Self {
        OpenError::Failed(e)
    }
}

pub struct Opened {
    pub handle: Handle<Client>,
    pub sftp: SftpSession,
    pub home: String,
    pub host_key_source: &'static str,
}

pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

pub struct Client {
    host: String,
    port: u16,
    known: Vec<KnownHost>,
    cas: super::host_ca::HostCas,
    outcome: Arc<Mutex<Option<HostKeyCheck>>>,
}

impl Client {
    fn decide(&self, key: &PublicKey) -> HostKeyCheck {
        let algorithm = key.algorithm().to_string();
        let fp = fingerprint(key);
        let info = |prev: Option<String>| HostKeyInfo {
            host: self.host.clone(),
            port: self.port,
            algorithm: algorithm.clone(),
            fingerprint: fp.clone(),
            previous_fingerprint: prev,
        };
        // 1. Keys the user accepted in NEXUS.
        if let Some(k) = self.known.iter().find(|k| k.algorithm == algorithm) {
            return match PublicKey::from_openssh(&k.public_key) {
                Ok(stored) if stored.key_data() == key.key_data() => HostKeyCheck::Trusted { source: "NEXUS trusted hosts" },
                _ => HostKeyCheck::Changed { info: info(Some(k.fingerprint.clone())) },
            };
        }
        // 2. The user's OpenSSH known_hosts (read-only). A mismatch there is also a refusal.
        match keys::check_known_hosts(&self.host, self.port, key) {
            Ok(true) => return HostKeyCheck::Trusted { source: "your OpenSSH known_hosts file" },
            Err(keys::Error::KeyChanged { .. }) => return HostKeyCheck::Changed { info: info(Some("(recorded in your OpenSSH known_hosts file)".into())) },
            _ => {}
        }
        HostKeyCheck::Unknown { info: info(None), openssh: key.to_openssh().unwrap_or_default() }
    }
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let decision = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => self.decide(key),
            PublicKeyOrCertificate::Certificate(cert) => {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                match self.cas.verify(cert, &self.host, self.port, now) {
                    Ok(_) => HostKeyCheck::Trusted { source: "a certificate authority in your OpenSSH known_hosts file" },
                    // Never fall back to trusting the key: a bad certificate is a refusal.
                    Err(reason) => HostKeyCheck::Unsupported { reason },
                }
            }
        };
        let ok = matches!(decision, HostKeyCheck::Trusted { .. });
        *self.outcome.lock().unwrap() = Some(decision);
        Ok(ok)
    }
}

struct Steps<'a> {
    out: Option<&'a mut Vec<TestStep>>,
    t: Instant,
}

impl Steps<'_> {
    fn record(&mut self, name: &str, ok: bool, detail: impl Into<String>) {
        let millis = self.t.elapsed().as_millis() as u64;
        self.t = Instant::now();
        if let Some(v) = self.out.as_deref_mut() {
            v.push(TestStep { name: name.into(), ok, detail: detail.into(), millis });
        }
    }
}

fn conn_err(p: &ConnectionProfile, e: &russh::Error) -> NexusError {
    let target = format!("{}:{}", p.host, p.port);
    let (kind, message, hint) = match e {
        russh::Error::IO(io) => match io.kind() {
            std::io::ErrorKind::ConnectionRefused => (
                ErrorKind::ConnectionFailed,
                format!("{target} refused the connection."),
                "Check the port number, and that an SSH server is running on that computer.",
            ),
            std::io::ErrorKind::TimedOut => (
                ErrorKind::Timeout,
                format!("{target} did not answer."),
                "Check the address, that the computer is on, and that a firewall allows SSH.",
            ),
            _ if io.to_string().to_lowercase().contains("no such host") || io.raw_os_error() == Some(11001) => (
                ErrorKind::ConnectionFailed,
                format!("The server name \"{}\" could not be found.", p.host),
                "Check the spelling of the host name, or use its IP address.",
            ),
            _ => (ErrorKind::ConnectionFailed, format!("Could not connect to {target}."), "Check the address and your network connection."),
        },
        russh::Error::NoCommonAlgo { .. } => (
            ErrorKind::ConnectionFailed,
            format!("{target} and NEXUS have no encryption method in common."),
            "The server may be very old or configured to allow only legacy algorithms.",
        ),
        russh::Error::Disconnect | russh::Error::HUP => (
            ErrorKind::ConnectionFailed,
            format!("{target} closed the connection during setup."),
            "The server may limit connections or block this address. Check its logs.",
        ),
        _ => (ErrorKind::ConnectionFailed, format!("The SSH connection to {target} failed."), "Check the address and port."),
    };
    // russh error text never contains credentials.
    NexusError::new(kind, message).with_detail(e.to_string()).op("connect").provider("sftp").hint(hint)
}

fn auth_failed(p: &ConnectionProfile, methods: &[MethodKind]) -> NexusError {
    let offered: Vec<&str> = methods.iter().map(<&str>::from).collect();
    let hint = match p.auth {
        AuthMethod::Password if !methods.contains(&MethodKind::Password) && !methods.contains(&MethodKind::KeyboardInteractive) => {
            "This server does not accept passwords. Use a private key instead.".to_string()
        }
        AuthMethod::PrivateKey if !methods.contains(&MethodKind::PublicKey) => "This server does not accept key authentication.".to_string(),
        AuthMethod::Password => "Check the user name and password. Passwords are case-sensitive.".to_string(),
        AuthMethod::PrivateKey => "Check the user name, and that this key's public half is in ~/.ssh/authorized_keys on the server.".to_string(),
        AuthMethod::Windows => "SFTP can't use your Windows sign-in.".to_string(),
        AuthMethod::Agent if !methods.contains(&MethodKind::PublicKey) => "This server does not accept key authentication.".to_string(),
        AuthMethod::Agent => "None of the keys in the SSH agent is accepted for this user. Check the user name, and that the key's public half is in ~/.ssh/authorized_keys on the server.".to_string(),
    };
    NexusError::new(ErrorKind::AuthenticationFailed, format!("The server rejected the login for \"{}\".", p.username))
        .with_detail(format!("Server accepts: {}", if offered.is_empty() { "(none listed)".into() } else { offered.join(", ") }))
        .op("authenticate")
        .provider("sftp")
        .hint(hint)
}

async fn with_timeout<T>(d: Duration, what: &str, f: impl std::future::Future<Output = Result<T, russh::Error>>) -> Result<T, russh::Error> {
    match tokio::time::timeout(d, f).await {
        Ok(r) => r,
        Err(_) => Err(russh::Error::IO(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("{what} timed out")))),
    }
}

/// The usual PAM "Password:" question, which NEXUS answers with the saved password.
fn is_password_prompt(prompts: &[russh::client::Prompt]) -> bool {
    prompts.len() == 1 && !prompts[0].echo && prompts[0].prompt.to_lowercase().contains("password")
}

/// Keyboard-interactive sign-in. The first password question is answered with
/// `password`; every other question (one-time codes, "Verification code:",
/// several questions at once) goes to the user through `prompter`.
async fn keyboard_interactive(handle: &mut Handle<Client>, user: &str, password: Option<&str>, prompter: Option<&Prompter>) -> Result<Ki, russh::Error> {
    let mut r = handle.authenticate_keyboard_interactive_start(user, None).await?;
    let mut used_password = false;
    let mut asked = false;
    for _ in 0..8 {
        match r {
            KeyboardInteractiveAuthResponse::Success => return Ok(Ki::Success),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(Ki::Failure { asked }),
            KeyboardInteractiveAuthResponse::InfoRequest { name, instructions, prompts } => {
                let answers: Vec<String> = if prompts.is_empty() {
                    vec![]
                } else if let (false, Some(pw), true) = (used_password, password, is_password_prompt(&prompts)) {
                    used_password = true;
                    vec![pw.to_string()]
                } else {
                    let Some(ask) = prompter else { return Ok(Ki::NeedsUser) };
                    let q = AuthPrompt { name, instructions, prompts: prompts.iter().map(|p| PromptItem { text: p.prompt.clone(), echo: p.echo }).collect() };
                    let Some(a) = ask(q).await else { return Ok(Ki::Cancelled) };
                    if a.len() != prompts.len() {
                        return Ok(Ki::Cancelled);
                    }
                    asked = true;
                    a.iter().map(|s| s.as_str().to_string()).collect()
                };
                r = handle.authenticate_keyboard_interactive_respond(answers).await?;
            }
        }
    }
    Ok(Ki::Failure { asked })
}

/// Open a session. `steps`, when given, receives a diagnostic trail.
pub async fn open(profile: &ConnectionProfile, secret: Option<&str>, known: Vec<KnownHost>, steps: Option<&mut Vec<TestStep>>, prompter: Option<Prompter>) -> Result<Opened, OpenError> {
    let mut st = Steps { out: steps, t: Instant::now() };
    let p = profile;

    // Load the key before touching the network so a missing passphrase is asked for up front.
    let key = if p.auth == AuthMethod::PrivateKey {
        let path = p.key_path.as_deref().unwrap_or("").trim();
        if path.is_empty() {
            return Err(NexusError::new(ErrorKind::InvalidPath, "Choose a private key file for this connection.").op("connect").into());
        }
        match keys::load_secret_key(path, secret) {
            Ok(k) => {
                st.record("Private key", true, format!("{} key loaded", k.algorithm()));
                Some(Arc::new(k))
            }
            Err(keys::Error::KeyIsEncrypted) => return Err(OpenError::NeedsSecret { what: "passphrase", rejected: secret.is_some() }),
            Err(keys::Error::IO(e)) => {
                st.record("Private key", false, e.to_string());
                return Err(NexusError::from_io(&e, path).op("load_key").into());
            }
            Err(e) => {
                st.record("Private key", false, e.to_string());
                let rejected = secret.is_some() && e.to_string().to_lowercase().contains("decrypt");
                if rejected {
                    return Err(OpenError::NeedsSecret { what: "passphrase", rejected: true });
                }
                return Err(NexusError::new(ErrorKind::InvalidPath, "This file is not a private key NEXUS can read.")
                    .with_detail(e.to_string())
                    .op("load_key")
                    .hint("Use an OpenSSH private key (for example id_ed25519). PuTTY .ppk files must be exported to OpenSSH format first.")
                    .into());
            }
        }
    } else if p.auth == AuthMethod::Agent {
        None
    } else {
        if secret.is_none() {
            return Err(OpenError::NeedsSecret { what: "password", rejected: false });
        }
        None
    };
    // Reach the agent before the network too, so "agent not running" is reported plainly.
    let mut agent = if p.auth == AuthMethod::Agent {
        match agent::connect().await {
            Ok((mut a, fallback)) => match a.request_identities().await {
                Ok(ids) if !ids.is_empty() => {
                    st.record("SSH agent", true, format!("{} key{} available", ids.len(), if ids.len() == 1 { "" } else { "s" }));
                    Some((a, ids))
                }
                Ok(_) => {
                    st.record("SSH agent", false, "The agent has no keys");
                    return Err(agent::no_keys().into());
                }
                Err(e) => {
                    let detail = match fallback {
                        Some(why) => format!("{why}; Pageant: not running ({e})"),
                        None => e.to_string(),
                    };
                    st.record("SSH agent", false, detail.clone());
                    return Err(agent::unreachable(Some(detail)).into());
                }
            },
            Err(e) => {
                st.record("SSH agent", false, e.detail.clone().unwrap_or_else(|| e.message.clone()));
                return Err(e.into());
            }
        }
    } else {
        None
    };

    let outcome = Arc::new(Mutex::new(None));
    let cas = super::host_ca::HostCas::load_default();
    // Ask for a host certificate only when an authority is trusted for this host.
    let preferred = if cas.for_host(p.host.trim(), p.port).is_empty() {
        russh::Preferred::default()
    } else {
        russh::Preferred { host_key_certificates: std::borrow::Cow::Owned(russh::Preferred::DEFAULT.key.to_vec()), ..Default::default() }
    };
    let handler = Client { host: p.host.clone(), port: p.port, known, cas, outcome: outcome.clone() };
    let config = Arc::new(client::Config {
        preferred,
        inactivity_timeout: None,
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 3,
        nodelay: true,
        ..Default::default()
    });
    let addr = (p.host.trim().to_string(), p.port);
    let connected = with_timeout(CONNECT_TIMEOUT, "Connecting", client::connect(config, addr, handler)).await;
    let decision = outcome.lock().unwrap().take();
    let mut handle = match connected {
        Ok(h) => h,
        Err(e) => {
            if let Some(d) = decision.filter(|d| !matches!(d, HostKeyCheck::Trusted { .. })) {
                st.record("Connect", true, format!("Reached {}:{}", p.host, p.port));
                let detail = match &d {
                    HostKeyCheck::Unknown { info, .. } => format!("New server key {} — needs your confirmation", info.fingerprint),
                    HostKeyCheck::Changed { info } => format!("Server key CHANGED to {}", info.fingerprint),
                    HostKeyCheck::Unsupported { reason } => reason.clone(),
                    HostKeyCheck::Trusted { .. } => unreachable!(),
                };
                st.record("Server identity", false, detail);
                return Err(OpenError::HostKey(d));
            }
            st.record("Connect", false, e.to_string());
            return Err(conn_err(p, &e).into());
        }
    };
    let source = match decision {
        Some(HostKeyCheck::Trusted { source }) => source,
        _ => "NEXUS trusted hosts",
    };
    st.record("Connect", true, format!("SSH session with {}:{}", p.host, p.port));
    st.record("Server identity", true, format!("Host key matches {source}"));

    // Authenticate.
    let auth = async {
        if let Some((client, ids)) = agent.as_mut() {
            // Offer each key the agent holds until one is accepted (as OpenSSH does).
            let hash = handle.best_supported_rsa_hash().await?.flatten();
            let mut last = None;
            for id in ids.iter() {
                let key = id.public_key().into_owned();
                match handle.authenticate_publickey_with(&p.username, key, hash, client).await {
                    Ok(AuthResult::Success) => return Ok((AuthResult::Success, None)),
                    Ok(r) => last = Some(r),
                    // The agent declined to sign (e.g. a confirm-required key was refused); try the next.
                    Err(_) => continue,
                }
            }
            let r = last.unwrap_or(AuthResult::Failure { remaining_methods: russh::MethodSet::empty(), partial_success: false });
            return Ok((r, None));
        }
        match &key {
            Some(k) => {
                let hash = handle.best_supported_rsa_hash().await?.flatten();
                let r = handle.authenticate_publickey(&p.username, PrivateKeyWithHashAlg::new(k.clone(), hash)).await?;
                Ok::<_, russh::Error>((r, None::<()>))
            }
            None => {
                let pw = secret.unwrap_or_default();
                let r = handle.authenticate_password(&p.username, pw).await?;
                Ok((r, None))
            }
        }
    };
    let (result, _) = match with_timeout(AUTH_TIMEOUT, "Signing in", auth).await {
        Ok(x) => x,
        Err(e) => {
            st.record("Sign in", false, e.to_string());
            return Err(conn_err(p, &e).into());
        }
    };
    // Keyboard-interactive: instead of a password the server takes, or as a second
    // step after a key or password (partial success), e.g. a one-time code.
    let mut ki = None;
    if let AuthResult::Failure { remaining_methods, partial_success } = &result {
        let password_way = p.auth == AuthMethod::Password && !partial_success;
        if remaining_methods.contains(&MethodKind::KeyboardInteractive) && (password_way || *partial_success) {
            let pw = if password_way || p.auth == AuthMethod::Password { secret } else { None };
            let wait = if prompter.is_some() { AUTH_TIMEOUT + PROMPT_WAIT } else { AUTH_TIMEOUT };
            match with_timeout(wait, "Signing in", keyboard_interactive(&mut handle, &p.username, pw, prompter.as_ref())).await {
                Ok(k) => ki = Some(k),
                Err(e) => {
                    st.record("Sign in", false, e.to_string());
                    return Err(conn_err(p, &e).into());
                }
            }
        }
    }
    let ok = matches!(result, AuthResult::Success) || ki == Some(Ki::Success);
    if !ok {
        match ki {
            Some(Ki::NeedsUser) => {
                st.record("Sign in", false, "The server asks an extra question (e.g. a one-time code).");
                let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
                return Err(NexusError::new(ErrorKind::AuthenticationFailed, "The server asks an extra question when signing in (such as a one-time code).")
                    .op("authenticate")
                    .provider("sftp")
                    .hint("Connect from the Connections list to answer it.")
                    .into());
            }
            Some(Ki::Cancelled) => {
                st.record("Sign in", false, "Cancelled, or no answer in time.");
                let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
                return Err(NexusError::new(ErrorKind::Cancelled, "Signing in was cancelled, or the server's question wasn't answered in time.").op("authenticate").provider("sftp").into());
            }
            Some(Ki::Failure { asked: true }) => {
                st.record("Sign in", false, "The server didn't accept the answers.");
                let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
                return Err(NexusError::new(ErrorKind::AuthenticationFailed, "The server didn't accept the answers (for example the password or the one-time code).")
                    .op("authenticate")
                    .provider("sftp")
                    .hint("One-time codes change every few seconds; connect again and use a fresh code.")
                    .into());
            }
            _ => {}
        }
        let methods: Vec<MethodKind> = match &result {
            AuthResult::Failure { remaining_methods, .. } => remaining_methods.to_vec(),
            AuthResult::Success => vec![],
        };
        st.record("Sign in", false, "Rejected by the server");
        if p.auth == AuthMethod::Password && (methods.contains(&MethodKind::Password) || methods.contains(&MethodKind::KeyboardInteractive)) {
            let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
            return Err(OpenError::NeedsSecret { what: "password", rejected: true });
        }
        let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
        return Err(auth_failed(p, &methods).into());
    }
    st.record("Sign in", true, format!("Signed in as {}", p.username));

    // SFTP subsystem.
    let sftp = async {
        let channel = handle.channel_open_session().await.map_err(|e| e.to_string())?;
        channel.request_subsystem(true, "sftp").await.map_err(|e| e.to_string())?;
        let s = SftpSession::new(channel.into_stream()).await.map_err(|e| e.to_string())?;
        let home = s.canonicalize(".").await.map_err(|e| e.to_string())?;
        Ok::<_, String>((s, home))
    };
    let (sftp, home) = match tokio::time::timeout(Duration::from_secs(20), sftp).await {
        Ok(Ok(x)) => x,
        Ok(Err(e)) => {
            st.record("SFTP", false, e.clone());
            let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
            return Err(NexusError::new(ErrorKind::Unsupported, "Signed in, but the server did not start SFTP.")
                .with_detail(e)
                .op("connect")
                .provider("sftp")
                .hint("SFTP may be disabled on this server (the \"Subsystem sftp\" line in sshd_config), or this account may be limited to a shell.")
                .into());
        }
        Err(_) => {
            st.record("SFTP", false, "Timed out");
            return Err(NexusError::new(ErrorKind::Timeout, "The server did not start SFTP in time.").op("connect").provider("sftp").into());
        }
    };
    st.record("SFTP", true, format!("Home folder {home}"));
    Ok(Opened { handle, sftp, home, host_key_source: source })
}

/// Turns an `OpenError` into a plain error for callers that cannot prompt.
pub fn open_error_to_nexus(e: OpenError) -> NexusError {
    match e {
        OpenError::Failed(e) => e,
        OpenError::NeedsSecret { what, rejected } => NexusError::new(
            if rejected { ErrorKind::AuthenticationFailed } else { ErrorKind::InvalidPath },
            if rejected { format!("The {what} was not accepted.") } else { format!("A {what} is needed to connect.") },
        )
        .op("connect")
        .provider("sftp"),
        OpenError::HostKey(HostKeyCheck::Changed { info }) => host_key_changed_error(&info),
        OpenError::HostKey(HostKeyCheck::Unsupported { reason }) => NexusError::new(ErrorKind::HostKeyRejected, reason).op("connect").provider("sftp"),
        OpenError::HostKey(_) => NexusError::new(ErrorKind::HostKeyRejected, "The server's identity has not been confirmed yet.").op("connect").provider("sftp"),
    }
}

pub fn host_key_changed_error(info: &HostKeyInfo) -> NexusError {
    NexusError::new(
        ErrorKind::HostKeyRejected,
        format!("The identity of {}:{} has CHANGED. NEXUS did not connect.", info.host, info.port),
    )
    .with_detail(format!(
        "Expected {}; the server presented {} {}.",
        info.previous_fingerprint.as_deref().unwrap_or("a different key"),
        info.algorithm,
        info.fingerprint
    ))
    .op("connect")
    .provider("sftp")
    .hint("This can mean the server was reinstalled — or that someone is intercepting the connection. Ask the server's administrator for its key fingerprint before trusting the new key.")
}
