//! Signing in to a cloud account in the user's own browser (OAuth 2.0 for native apps,
//! RFC 8252, with PKCE). NEXUS never sees the password. It receives a one-time code on a
//! local address and exchanges it for tokens; only the refresh token is ever stored, in
//! Windows Credential Manager.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::web::Http;
use base64::Engine;
use rand::Rng;
use sha2::{Digest, Sha256};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::Url;
use zeroize::Zeroizing;

/// How NEXUS is registered with a provider. Nothing in here is secret.
#[derive(Clone)]
pub struct App {
    pub service: &'static str,
    pub client_id: String,
    /// Google gives desktop apps a "client secret" to build into the program and says itself
    /// that it isn't treated as one. Empty for the others.
    pub client_secret: String,
    /// How the provider wants the local address written: `localhost` or `127.0.0.1`.
    pub local: &'static str,
    pub authorize: Url,
    pub token: Url,
    pub scope: &'static str,
    /// More for the address of the sign-in page.
    pub extra: &'static [(&'static str, &'static str)],
    /// Ports to wait on, tried in this order; 0 is any. Some providers accept only the exact
    /// addresses that were registered.
    pub ports: &'static [u16],
}

/// Shows the user a page in their browser.
pub type OpenPage = Box<dyn Fn(&str) -> NexusResult<()> + Send>;

pub struct Tokens {
    access: Zeroizing<String>,
    pub refresh: Zeroizing<String>,
    until: Instant,
}

fn random() -> String {
    let mut b = Zeroizing::new([0u8; 32]);
    rand::rng().fill_bytes(b.as_mut_slice());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b.as_slice())
}

fn form(fields: &[(&str, &str)]) -> Zeroizing<String> {
    let mut s = Zeroizing::new(String::new());
    for (k, v) in fields {
        if !s.is_empty() {
            s.push('&');
        }
        s.push_str(k);
        s.push('=');
        s.push_str(&crate::webdav::encode(v));
    }
    s
}

pub fn http(url: &Url) -> io::Result<Http> {
    let host = url.host_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "an address without a server"))?;
    Http::new(host, url.port_or_known_default().unwrap_or(443), url.scheme() == "https")
}

pub enum Refused {
    /// The provider no longer accepts the sign-in (expired, revoked, password changed).
    SignInAgain,
    Failed(NexusError),
}

impl App {
    fn ask(&self, fields: &[(&str, &str)]) -> Result<Tokens, Refused> {
        let mut fields = fields.to_vec();
        if !self.client_secret.is_empty() {
            fields.push(("client_secret", &self.client_secret));
        }
        let failed = |m: String| Refused::Failed(NexusError::new(ErrorKind::ConnectionFailed, m).op("sign_in"));
        let net = |e: io::Error| failed(format!("Could not reach {}'s sign-in server: {e}.", self.service));
        let http = Arc::new(http(&self.token).map_err(net)?);
        let a = http.call("POST", self.token.path(), &[("Content-Type", "application/x-www-form-urlencoded"), ("Accept", "application/json")], form(&fields).as_bytes()).map_err(net)?;
        let status = a.status;
        let text = Zeroizing::new(a.text(1 << 20).map_err(net)?);
        let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        if status != 200 {
            // Only the short code: the description can contain account details.
            let code: String = v["error"].as_str().unwrap_or("").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(40).collect();
            return Err(match code.as_str() {
                "invalid_grant" | "interaction_required" | "consent_required" | "login_required" => Refused::SignInAgain,
                "" => failed(format!("{}'s sign-in server answered with status {status}.", self.service)),
                c => failed(format!("{} refused the sign-in ({c}).", self.service)),
            });
        }
        let get = |k: &str| v[k].as_str().filter(|s| !s.is_empty() && !s.contains(['\r', '\n']));
        let access = get("access_token").ok_or_else(|| failed(format!("{}'s sign-in server gave an answer NEXUS doesn't understand.", self.service)))?;
        let secs = v["expires_in"].as_u64().or_else(|| v["expires_in"].as_str()?.parse().ok()).unwrap_or(3600);
        Ok(Tokens {
            access: Zeroizing::new(access.into()),
            refresh: Zeroizing::new(get("refresh_token").unwrap_or_default().into()),
            until: Instant::now() + Duration::from_secs(secs.clamp(60, 86_400) - 45),
        })
    }

    pub fn renew(&self, refresh: &str) -> Result<Tokens, Refused> {
        let mut t = self.ask(&[("client_id", &self.client_id), ("grant_type", "refresh_token"), ("refresh_token", refresh), ("scope", self.scope)])?;
        if t.refresh.is_empty() {
            t.refresh = Zeroizing::new(refresh.into());
        }
        Ok(t)
    }

    /// Open the provider's sign-in page and wait for the answer. Blocking.
    pub fn sign_in(&self, open: &dyn Fn(&str) -> NexusResult<()>, stop: &AtomicBool, wait: Duration) -> NexusResult<Tokens> {
        let fail = |k, m: String| NexusError::new(k, m).op("sign_in");
        let local = |e: io::Error| fail(ErrorKind::Internal, "NEXUS could not listen for the answer from the browser.".into()).with_detail(e.to_string());
        let mut four = Err(io::Error::other("no port to wait on"));
        for p in self.ports {
            four = TcpListener::bind((Ipv4Addr::LOCALHOST, *p));
            if four.is_ok() {
                break;
            }
        }
        let four = four.map_err(local)?;
        let port = four.local_addr().map_err(local)?.port();
        // "localhost" can mean either; if the other is taken by someone else the browser tries both.
        let six = TcpListener::bind((Ipv6Addr::LOCALHOST, port)).ok();
        let doors: Vec<TcpListener> = std::iter::once(four).chain(six).collect();
        for d in &doors {
            d.set_nonblocking(true).map_err(local)?;
        }
        let back = format!("http://{}:{port}", self.local);
        let (state, verifier) = (random(), Zeroizing::new(random()));
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut page = self.authorize.clone();
        page.query_pairs_mut().extend_pairs([
            ("client_id", self.client_id.as_str()),
            ("response_type", "code"),
            ("redirect_uri", &back),
            ("scope", self.scope),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        page.query_pairs_mut().extend_pairs(self.extra);
        open(page.as_str())?;

        let end = Instant::now() + wait;
        let code = 'wait: loop {
            for (s, _) in doors.iter().filter_map(|d| d.accept().ok()) {
                match answer(s, &state) {
                    Some(Ok(code)) => break 'wait code,
                    Some(Err(why)) if why == "access_denied" => return Err(fail(ErrorKind::Cancelled, "The sign-in was cancelled in the browser.".into())),
                    Some(Err(why)) => return Err(fail(ErrorKind::AuthenticationFailed, format!("{} refused the sign-in ({why}).", self.service))),
                    None => {}
                }
            }
            if stop.load(Ordering::Relaxed) {
                return Err(fail(ErrorKind::Cancelled, "The sign-in was cancelled.".into()));
            }
            if Instant::now() > end {
                return Err(fail(ErrorKind::Timeout, "The sign-in in the browser wasn't finished in time.".into()));
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let t = self.ask(&[("client_id", &self.client_id), ("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", &back), ("code_verifier", &verifier)]);
        match t {
            Ok(t) if !t.refresh.is_empty() => Ok(t),
            Ok(_) => Err(fail(ErrorKind::AuthenticationFailed, format!("{} didn't allow NEXUS to stay signed in.", self.service))),
            Err(Refused::SignInAgain) => Err(fail(ErrorKind::AuthenticationFailed, "The sign-in expired before it was finished. Try again.".into())),
            Err(Refused::Failed(e)) => Err(e),
        }
    }
}

/// One request to the local address. `None`: not the answer that is waited for. Any program
/// and any web page can send requests here; only the right `state` counts.
fn answer(s: TcpStream, state: &str) -> Option<Result<Zeroizing<String>, String>> {
    s.set_nonblocking(false).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut line = Zeroizing::new(String::new());
    BufReader::new((&s).take(16 << 10)).read_line(&mut line).ok()?;
    let found = (|| {
        let target = line.strip_prefix("GET ")?.split(' ').next()?;
        let url = Url::parse("http://localhost").ok()?.join(target).ok()?;
        let get = |k: &str| url.query_pairs().find(|p| p.0 == k).map(|p| p.1.into_owned());
        if url.path() != "/" || get("state")? != state {
            return None;
        }
        match (get("code"), get("error")) {
            (Some(c), None) => Some(Ok(Zeroizing::new(c))),
            (_, e) => Some(Err(e.unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(40).collect())),
        }
    })();
    let (status, text) = match &found {
        Some(Ok(_)) => ("200 OK", "You are signed in. You can close this page and go back to NEXUS."),
        Some(Err(_)) => ("200 OK", "The sign-in didn't work. You can close this page and go back to NEXUS."),
        None => ("404 Not Found", "Nothing here."),
    };
    let body = format!("<!doctype html><meta charset=\"utf-8\"><title>NEXUS</title><p style=\"font:16px system-ui;margin:4em auto;max-width:30em\">{text}</p>");
    let _ = (&s).write_all(format!("HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
    found
}

type Save = Box<dyn Fn(&str) + Send + Sync>;

/// A signed-in account. Gets new access tokens as the old ones run out.
pub struct Account {
    app: App,
    now: Mutex<Tokens>,
    save: Mutex<Option<Save>>,
}

impl Account {
    pub fn new(app: App, t: Tokens) -> Self {
        Self { app, now: Mutex::new(t), save: Mutex::new(None) }
    }

    /// Called now, and whenever the provider replaces the refresh token.
    pub fn keep(&self, save: Save) {
        save(&self.now.lock().unwrap().refresh);
        *self.save.lock().unwrap() = Some(save);
    }

    /// A token for the next request. `refused`: one that the server just turned down.
    pub fn token(&self, refused: Option<&str>) -> io::Result<Zeroizing<String>> {
        // Held while asking, so parallel transfers don't all ask.
        let mut now = self.now.lock().unwrap();
        if Instant::now() < now.until && refused != Some(now.access.as_str()) {
            return Ok(now.access.clone());
        }
        let t = self.app.renew(&now.refresh).map_err(|r| match r {
            Refused::SignInAgain => signed_out(),
            // Not a missing file or a refusal: worth trying again.
            Refused::Failed(e) => io::Error::new(io::ErrorKind::ConnectionAborted, e.message.trim_end_matches('.').to_string()),
        })?;
        if t.refresh != now.refresh {
            if let Some(f) = &*self.save.lock().unwrap() {
                f(&t.refresh);
            }
        }
        *now = t;
        Ok(now.access.clone())
    }
}

pub fn signed_out() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "You are signed out of this account. Disconnect and connect again")
}
