//! One FTP control connection, and the data connections it opens. Blocking.
//!
//! With encryption on, nothing but `AUTH TLS` is ever sent in the clear, and file data is
//! encrypted too. A server that refuses either is an error; there is no quiet fallback.

use schannel::schannel_cred::{Direction, Protocol, SchannelCred};
use schannel::tls_stream::{Builder, HandshakeError, TlsStream};
use socket2::{SockRef, TcpKeepalive};
use std::io::{self, ErrorKind as K, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

const CONNECT: Duration = Duration::from_secs(12);
const ANSWER: Duration = Duration::from_secs(60);
const LINE_LIMIT: usize = 16 * 1024;
const REPLY_LIMIT: usize = 1 << 20;

/// The connection itself failed, as opposed to the server refusing one thing.
#[derive(Debug)]
pub struct Failure {
    text: String,
    pub certificate: bool,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}
impl std::error::Error for Failure {}

pub fn failure(kind: K, text: impl Into<String>) -> io::Error {
    io::Error::new(kind, Failure { text: text.into(), certificate: false })
}

pub fn is_failure(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|x| x.is::<Failure>())
}

pub fn is_certificate(e: &io::Error) -> bool {
    e.get_ref().and_then(|x| x.downcast_ref::<Failure>()).is_some_and(|f| f.certificate)
}

/// A network error in words. Never NotFound: that means a missing file to the callers.
fn net(e: io::Error) -> io::Error {
    if is_failure(&e) {
        return e;
    }
    match e.kind() {
        K::TimedOut | K::WouldBlock => failure(K::TimedOut, "The server did not answer in time"),
        _ => failure(K::ConnectionAborted, "The connection to the server was lost"),
    }
}

// ---- Replies --------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Reply {
    pub code: u16,
    pub lines: Vec<String>,
}

impl Reply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.code)
    }
    /// The command itself is unknown to the server, or not offered.
    pub fn unknown(&self) -> bool {
        matches!(self.code, 500 | 501 | 502 | 504)
    }
    /// The server's own words, shortened and without control characters.
    pub fn text(&self) -> String {
        let t = self.lines.last().map(String::as_str).unwrap_or("");
        let t = t.get(4..).unwrap_or("").trim().trim_end_matches('.');
        t.chars().filter(|c| !c.is_control()).take(200).collect()
    }
    pub fn says(&self, words: &[&str]) -> bool {
        let t = self.lines.join(" ").to_lowercase();
        words.iter().any(|w| t.contains(w))
    }

    /// What a refusal means. FTP has one code (550) for most problems, so its text decides.
    pub fn refused(&self) -> io::Error {
        let said = self.text();
        let (kind, text) = match self.code {
            421 => return failure(K::ConnectionAborted, format!("The server closed the connection: {said}")),
            452 | 552 => (K::StorageFull, "There is not enough space on the server".to_string()),
            _ if self.says(&["no space", "disk full", "quota"]) => (K::StorageFull, "There is not enough space on the server".to_string()),
            522 | 425 | 534 if self.says(&["reuse", "resum"]) => (K::Unsupported, format!("The server didn't accept the encrypted file connection: {said}")),
            _ if self.unknown() => (K::Unsupported, format!("The server doesn't offer this: {said}")),
            _ if self.says(&["not empty"]) => (K::DirectoryNotEmpty, "The folder is not empty".into()),
            _ if self.says(&["no such", "not found", "cannot find", "not exist", "n't exist"]) => (K::NotFound, "It no longer exists on the server".into()),
            _ if self.says(&["already exist", "file exists"]) => (K::AlreadyExists, "An item with this name already exists".into()),
            _ if self.says(&["denied", "permission", "not allowed", "not permitted", "read-only"]) => (K::PermissionDenied, format!("The server doesn't allow this: {said}")),
            450 => (K::ResourceBusy, format!("The server says it is busy: {said}")),
            c => (K::Other, format!("The server refused this ({c}: {said})")),
        };
        io::Error::new(kind, text)
    }
}

/// The port in `229 Entering Extended Passive Mode (|||6446|)`.
fn epsv_port(text: &str) -> Option<u16> {
    let inner = text.rsplit_once('(')?.1.split_once(')')?.0;
    let sep = inner.chars().next()?;
    inner.split(sep).nth(3)?.parse().ok().filter(|p| *p != 0)
}

/// The port in `227 Entering Passive Mode (h1,h2,h3,h4,p1,p2)`. The address in it is ignored:
/// behind a router it is often wrong, and a hostile server could name someone else's.
fn pasv_port(text: &str) -> Option<u16> {
    let numbers = text.split(|c: char| !(c.is_ascii_digit() || c == ',')).find(|s| s.matches(',').count() == 5)?;
    let n: Vec<u8> = numbers.split(',').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    Some(u16::from(n[4]) * 256 + u16::from(n[5])).filter(|p| *p != 0)
}

// ---- Connections ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encryption {
    /// Plain FTP: only when the user chose it.
    None,
    /// `AUTH TLS` on the normal port.
    Explicit,
    /// Encrypted from the first byte (port 990).
    Implicit,
}

pub struct Target {
    pub host: String,
    pub port: u16,
    pub encryption: Encryption,
    /// Shared by every connection, so Windows resumes the first one's session for the
    /// file connections. Many servers insist on that.
    cred: Option<SchannelCred>,
}

impl Target {
    pub fn new(host: &str, port: u16, encryption: Encryption) -> io::Result<Self> {
        let cred = match encryption {
            Encryption::None => None,
            _ => Some(SchannelCred::builder().enabled_protocols(&[Protocol::Tls12, Protocol::Tls13]).acquire(Direction::Outbound).map_err(|_| failure(K::Other, "Windows could not prepare a secure connection"))?),
        };
        Ok(Self { host: host.into(), port, encryption, cred })
    }

    /// Encrypt a connection. Windows checks the certificate, its dates, its name and who issued it.
    fn secure(&self, tcp: TcpStream) -> io::Result<Wire> {
        let cred = self.cred.clone().ok_or_else(|| failure(K::Other, "Encryption is off for this connection"))?;
        let mut b = Builder::new();
        b.domain(&self.host);
        #[cfg(test)]
        super::tests::trust_test_server(&mut b, self.port);
        match b.connect(cred, tcp) {
            Ok(s) => Ok(Wire::Secure(Box::new(s))),
            Err(HandshakeError::Failure(e)) => Err(tls_error(e)),
            Err(HandshakeError::Interrupted(_)) => Err(failure(K::TimedOut, "The server did not answer in time")),
        }
    }
}

fn tls_error(e: io::Error) -> io::Error {
    let code = e.raw_os_error().unwrap_or(0) as u32;
    let text = match code {
        0x800B_0101 | 0x8009_0328 => "The server's certificate has expired or is not valid yet",
        0x800B_010F | 0x8009_0322 => "The server's certificate is for a different address",
        0x800B_0109 | 0x800B_010A | 0x800B_0112 | 0x8009_0325 => "The server's certificate was not issued by an authority Windows trusts",
        0x800B_010C | 0x8009_2010 => "The server's certificate has been revoked",
        0x800B_0000..=0x800B_FFFF | 0x8009_6000..=0x8009_6FFF => "The server's certificate is not valid",
        0x8009_0000..=0x8009_FFFF => return failure(K::ConnectionAborted, "A secure connection to the server could not be made"),
        _ => return net(e),
    };
    io::Error::new(K::ConnectionAborted, Failure { text: text.into(), certificate: true })
}

pub enum Wire {
    Plain(TcpStream),
    Secure(Box<TlsStream<TcpStream>>),
}

impl Wire {
    fn tcp(&self) -> &TcpStream {
        match self {
            Wire::Plain(t) => t,
            Wire::Secure(s) => s.get_ref(),
        }
    }

    /// Say that everything was sent, and wait until the server has taken it. Closing at once
    /// could make Windows reset the connection and lose the end of the file.
    fn end_sending(mut self) -> io::Result<()> {
        if let Wire::Secure(s) = &mut self {
            s.flush().map_err(net)?;
            let _ = s.shutdown();
        }
        let mut tcp = self.tcp();
        let _ = tcp.shutdown(Shutdown::Write);
        let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
        let mut rest = [0; 1024];
        for _ in 0..64 {
            if !matches!(tcp.read(&mut rest), Ok(n) if n > 0) {
                break;
            }
        }
        Ok(())
    }
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Wire::Plain(t) => t.read(buf),
            Wire::Secure(s) => s.read(buf),
        }
        .map_err(net)
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Wire::Plain(t) => t.write(buf),
            Wire::Secure(s) => s.write(buf),
        }
        .map_err(net)
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Wire::Plain(t) => t.flush(),
            Wire::Secure(s) => s.flush(),
        }
        .map_err(net)
    }
}

fn dial(addr: &SocketAddr) -> io::Result<TcpStream> {
    let tcp = TcpStream::connect_timeout(addr, CONNECT)?;
    tcp.set_read_timeout(Some(ANSWER))?;
    tcp.set_write_timeout(Some(ANSWER))?;
    let _ = tcp.set_nodelay(true);
    // Routers forget quiet connections, and this one is quiet during a long file.
    let _ = SockRef::from(&tcp).set_tcp_keepalive(&TcpKeepalive::new().with_time(Duration::from_secs(45)).with_interval(Duration::from_secs(15)));
    Ok(tcp)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Features {
    /// MLST and MLSD: listings made for programs, with exact sizes and UTC dates.
    pub mlst: bool,
    /// MFMT: set a file's date.
    pub mfmt: bool,
    pub unix: bool,
}

pub enum SignIn {
    /// Wrong user name or password.
    Rejected,
    /// The server has too many connections already.
    Busy(String),
    Failed(io::Error),
}

pub struct Session {
    target: std::sync::Arc<Target>,
    wire: Option<Wire>,
    peer: IpAddr,
    buf: Vec<u8>,
    pub features: Features,
    epsv: bool,
    /// Its state is unknown (an answer is missing or a file was broken off): don't use it again.
    pub dead: bool,
}

impl Session {
    /// Connect, and encrypt unless plain FTP was chosen. No user name or password is sent.
    pub fn reach(target: &std::sync::Arc<Target>) -> io::Result<Self> {
        let addrs: Vec<SocketAddr> = (target.host.as_str(), target.port).to_socket_addrs().map_err(|_| failure(K::HostUnreachable, "The server's name could not be found"))?.collect();
        let mut last = failure(K::HostUnreachable, "The server's name could not be found");
        let mut tcp = None;
        for a in addrs.iter().take(4) {
            match dial(a) {
                Ok(t) => {
                    tcp = Some(t);
                    break;
                }
                Err(e) if e.kind() == K::TimedOut => last = net(e),
                Err(_) => last = failure(K::HostUnreachable, "The server refused the connection or can't be reached"),
            }
        }
        let tcp = tcp.ok_or(last)?;
        let peer = tcp.peer_addr().map_err(net)?.ip();
        let wire = if target.encryption == Encryption::Implicit { target.secure(tcp)? } else { Wire::Plain(tcp) };
        let mut s = Self { target: target.clone(), wire: Some(wire), peer, buf: vec![], features: Features::default(), epsv: true, dead: false };
        let mut hello = s.reply().map_err(|e| if e.kind() == K::InvalidData { e } else { failure(e.kind(), format!("{e} (no FTP greeting)")) })?;
        if hello.code == 120 {
            hello = s.reply()?;
        }
        if !hello.ok() {
            return Err(hello.refused());
        }
        if target.encryption == Encryption::Explicit {
            let r = s.cmd("AUTH", Some("TLS"))?;
            if r.code != 234 {
                return Err(io::Error::new(K::Unsupported, format!("The server doesn't offer encryption: {}", r.text())));
            }
            // Anything already here was sent before encryption, perhaps by someone in between.
            if !s.buf.is_empty() {
                return Err(failure(K::InvalidData, "The server sent unexpected data before encryption started"));
            }
            match s.wire.take() {
                Some(Wire::Plain(tcp)) => s.wire = Some(target.secure(tcp)?),
                _ => return Err(failure(K::ConnectionAborted, "The connection to the server was lost")),
            }
        }
        Ok(s)
    }

    pub fn sign_in(&mut self, user: &str, password: &str) -> Result<(), SignIn> {
        let busy = |r: &Reply| r.code == 421 || r.says(&["too many", "maximum", "connection limit"]);
        let mut r = self.cmd("USER", Some(user)).map_err(SignIn::Failed)?;
        let asked = r.code == 331;
        if asked {
            r = self.cmd("PASS", Some(password)).map_err(SignIn::Failed)?;
        }
        if !r.ok() {
            // The server's words are not repeated after PASS; it could quote the password.
            return Err(match r.code {
                _ if busy(&r) => SignIn::Busy("The server doesn't accept more connections right now".into()),
                530 if self.target.encryption == Encryption::None && r.says(&["tls", "ssl", "encrypt", "secure"]) => {
                    SignIn::Failed(io::Error::new(K::Unsupported, "The server only allows signing in with encryption"))
                }
                332 => SignIn::Failed(io::Error::new(K::Unsupported, "The server asks for an extra \"account\" name, which NEXUS doesn't support")),
                530 if !asked => SignIn::Failed(io::Error::new(K::PermissionDenied, format!("The server doesn't let this user sign in: {}", r.text()))),
                530 | 430 => SignIn::Rejected,
                c => SignIn::Failed(io::Error::other(format!("The server refused the sign-in (code {c})"))),
            });
        }
        self.prepare().map_err(SignIn::Failed)
    }

    fn prepare(&mut self) -> io::Result<()> {
        if self.target.encryption != Encryption::None {
            self.cmd("PBSZ", Some("0"))?;
            let r = self.cmd("PROT", Some("P"))?;
            if !r.ok() {
                return Err(io::Error::new(K::Unsupported, format!("The server doesn't encrypt files, only the sign-in: {}", r.text())));
            }
        }
        let feat = self.cmd("FEAT", None)?;
        if feat.ok() {
            let has = |f: &str| feat.lines.iter().any(|l| l.trim().split([' ', ';']).next().is_some_and(|w| w.eq_ignore_ascii_case(f)));
            self.features.mlst = has("MLST");
            self.features.mfmt = has("MFMT");
            if has("UTF8") {
                self.cmd("OPTS", Some("UTF8 ON"))?;
            }
        }
        self.features.unix = self.cmd("SYST", None)?.says(&["unix"]);
        // Never translate line endings.
        let r = self.cmd("TYPE", Some("I"))?;
        if r.ok() {
            Ok(())
        } else {
            Err(r.refused())
        }
    }

    // ---- Commands ----

    fn wire(&mut self) -> io::Result<&mut Wire> {
        self.wire.as_mut().ok_or_else(|| failure(K::ConnectionAborted, "The connection to the server was lost"))
    }

    pub fn cmd(&mut self, verb: &str, arg: Option<&str>) -> io::Result<Reply> {
        self.send(verb, arg)?;
        self.reply()
    }

    fn send(&mut self, verb: &str, arg: Option<&str>) -> io::Result<()> {
        let line = zeroize::Zeroizing::new(match arg {
            // A line break would start another command.
            Some(a) if a.contains(['\r', '\n', '\0']) => return Err(io::Error::new(K::InvalidInput, "Names with line breaks can't be used over FTP")),
            Some(a) => format!("{verb} {a}\r\n"),
            None => format!("{verb}\r\n"),
        });
        let r = self.wire().and_then(|w| w.write_all(line.as_bytes()).and_then(|()| w.flush()));
        self.dead |= r.is_err();
        r
    }

    fn line(&mut self) -> io::Result<String> {
        loop {
            if let Some(i) = self.buf.iter().position(|b| *b == b'\n') {
                let l: Vec<u8> = self.buf.drain(..=i).collect();
                return Ok(String::from_utf8_lossy(&l).trim_end_matches(['\r', '\n']).to_string());
            }
            if self.buf.len() > LINE_LIMIT {
                return Err(failure(K::InvalidData, "This is not an FTP server"));
            }
            let mut b = [0; 4096];
            let n = self.wire()?.read(&mut b)?;
            if n == 0 {
                return Err(failure(K::ConnectionAborted, "The server closed the connection"));
            }
            self.buf.extend_from_slice(&b[..n]);
        }
    }

    pub fn reply(&mut self) -> io::Result<Reply> {
        let r = self.read_reply();
        self.dead |= r.as_ref().map_or(true, |r| r.code == 421);
        r
    }

    fn read_reply(&mut self) -> io::Result<Reply> {
        let first = self.line()?;
        let b = first.as_bytes();
        let code = first.get(..3).filter(|c| c.bytes().all(|b| b.is_ascii_digit())).and_then(|c| c.parse::<u16>().ok()).filter(|c| (100..600).contains(c));
        let Some(code) = code else { return Err(failure(K::InvalidData, "This is not an FTP server")) };
        let more = b.get(3) == Some(&b'-');
        let end = format!("{code} ");
        let mut size = first.len();
        let mut lines = vec![first];
        if !more {
            return Ok(Reply { code, lines });
        }
        loop {
            let l = self.line()?;
            size += l.len();
            if size > REPLY_LIMIT {
                return Err(failure(K::InvalidData, "The server's answer is too long"));
            }
            let last = l.starts_with(&end) || l.trim_end() == end.trim_end();
            lines.push(l);
            if last {
                return Ok(Reply { code, lines });
            }
        }
    }

    // ---- Data connections ----

    fn passive(&mut self) -> io::Result<u16> {
        if self.epsv {
            let r = self.cmd("EPSV", None)?;
            if let Some(p) = Some(&r).filter(|r| r.code == 229).and_then(|r| epsv_port(&r.lines.join(" "))) {
                return Ok(p);
            }
            self.epsv = false;
        }
        let r = self.cmd("PASV", None)?;
        if r.code != 227 {
            return Err(r.refused());
        }
        pasv_port(r.lines.join(" ").get(3..).unwrap_or("")).ok_or_else(|| failure(K::InvalidData, "The server's answer about its file connection made no sense"))
    }

    /// Start a transfer. `Ok(Err(reply))`: the server refused, and the session is fine.
    pub fn data(&mut self, verb: &str, arg: Option<&str>, from: u64) -> io::Result<Result<Wire, Reply>> {
        let port = self.passive()?;
        let tcp = dial(&SocketAddr::new(self.peer, port)).map_err(|_| {
            self.dead = true;
            failure(K::ConnectionAborted, format!("The server's file connection (port {port}) can't be reached; a firewall may be blocking the server's passive ports"))
        })?;
        if from > 0 {
            let r = self.cmd("REST", Some(&from.to_string()))?;
            if r.code != 350 {
                return Ok(Err(r));
            }
        }
        let r = self.cmd(verb, arg)?;
        if !(100..200).contains(&r.code) {
            return Ok(Err(r));
        }
        if self.target.encryption == Encryption::None {
            return Ok(Ok(Wire::Plain(tcp)));
        }
        let target = self.target.clone();
        target.secure(tcp).map(Ok).map_err(|e| {
            // The server usually says why.
            self.quick();
            let said = self.reply().ok().filter(|r| r.code >= 400).map(|r| r.refused());
            self.dead = true;
            said.filter(|_| !is_certificate(&e)).unwrap_or(e)
        })
    }

    /// The answer that ends a transfer.
    pub fn done(&mut self) -> io::Result<()> {
        let r = self.reply()?;
        if r.ok() {
            Ok(())
        } else {
            Err(r.refused())
        }
    }

    pub fn end_upload(&mut self, wire: Wire) -> io::Result<()> {
        let sent = wire.end_sending();
        let r = self.done();
        self.dead |= sent.is_err();
        r.and(sent)
    }

    /// Don't wait long for the next answer; it may never come.
    pub fn quick(&mut self) {
        if let Some(w) = &self.wire {
            let _ = w.tcp().set_read_timeout(Some(Duration::from_secs(5)));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.dead {
            let _ = self.send("QUIT", None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passive_answers() {
        assert_eq!(epsv_port("229 Entering Extended Passive Mode (|||6446|)"), Some(6446));
        assert_eq!(epsv_port("229 ok"), None);
        assert_eq!(pasv_port(" Entering Passive Mode (10,0,0,1,4,210)."), Some(1234));
        assert_eq!(pasv_port(" =10,0,0,1,4,210"), Some(1234));
        assert_eq!(pasv_port(" (10,0,0,1,4,999)"), None);
        assert_eq!(pasv_port(" (10,0,0,1,0,0)"), None);
    }

    #[test]
    fn refusals_are_understood() {
        let k = |code, t: &str| Reply { code, lines: vec![format!("{code} {t}")] }.refused().kind();
        assert_eq!(k(550, "No such file or directory"), K::NotFound);
        assert_eq!(k(550, "The system cannot find the file specified."), K::NotFound);
        assert_eq!(k(550, "Permission denied."), K::PermissionDenied);
        assert_eq!(k(550, "Cannot create a file when that file already exists."), K::AlreadyExists);
        assert_eq!(k(552, "Quota exceeded"), K::StorageFull);
        assert_eq!(k(502, "Command not implemented"), K::Unsupported);
        assert_eq!(k(550, "Failed"), K::Other);
    }
}
