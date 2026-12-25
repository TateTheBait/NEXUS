//! HTTP through WinHTTP, the client built into Windows: certificates are checked against
//! Windows' own store, and the system's proxy settings apply. Blocking.
//!
//! Redirects, cookies and automatic sign-in are off. A redirect must never carry the
//! password to another server, and Windows credentials are never offered.

use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Networking::WinHttp::*;
use zeroize::Zeroizing;

/// Not a file size or date problem: the server couldn't be reached or trusted.
#[derive(Debug)]
pub struct Failure {
    code: u32,
    cert: u32,
}

impl Failure {
    pub fn is_certificate(&self) -> bool {
        self.code == ERROR_WINHTTP_SECURE_FAILURE
    }
}

/// The server's certificate was not accepted.
pub fn is_certificate(e: &io::Error) -> bool {
    e.get_ref().and_then(|x| x.downcast_ref::<Failure>()).is_some_and(Failure::is_certificate)
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let has = |flag| self.cert & flag != 0;
        let text = match self.code {
            ERROR_WINHTTP_NAME_NOT_RESOLVED => "The server's name could not be found",
            ERROR_WINHTTP_CANNOT_CONNECT => "The server refused the connection or did not answer",
            ERROR_WINHTTP_TIMEOUT => "The server did not answer in time",
            ERROR_WINHTTP_CONNECTION_ERROR => "The connection to the server was lost",
            ERROR_WINHTTP_INVALID_SERVER_RESPONSE => "The server's answer was not valid HTTP",
            ERROR_WINHTTP_SECURE_FAILURE if has(WINHTTP_CALLBACK_STATUS_FLAG_CERT_REVOKED) => "The server's certificate has been revoked",
            ERROR_WINHTTP_SECURE_FAILURE if has(WINHTTP_CALLBACK_STATUS_FLAG_CERT_DATE_INVALID) => "The server's certificate has expired or is not valid yet",
            ERROR_WINHTTP_SECURE_FAILURE if has(WINHTTP_CALLBACK_STATUS_FLAG_CERT_CN_INVALID) => "The server's certificate is for a different address",
            ERROR_WINHTTP_SECURE_FAILURE if has(WINHTTP_CALLBACK_STATUS_FLAG_INVALID_CA) => "The server's certificate was not issued by an authority Windows trusts",
            ERROR_WINHTTP_SECURE_FAILURE => "A secure connection to the server could not be made",
            code => return write!(f, "The request to the server failed (Windows error {code})"),
        };
        f.write_str(text)
    }
}

impl std::error::Error for Failure {}

impl From<Failure> for io::Error {
    fn from(e: Failure) -> Self {
        // Never NotFound: that means a missing file to the callers.
        let kind = match e.code {
            ERROR_WINHTTP_TIMEOUT => io::ErrorKind::TimedOut,
            ERROR_WINHTTP_NAME_NOT_RESOLVED | ERROR_WINHTTP_CANNOT_CONNECT => io::ErrorKind::HostUnreachable,
            ERROR_WINHTTP_INVALID_SERVER_RESPONSE => io::ErrorKind::InvalidData,
            _ => io::ErrorKind::ConnectionAborted,
        };
        io::Error::new(kind, e)
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A WinHTTP handle; they may be used from any thread.
struct Handle(*mut c_void);
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn last() -> Failure {
    Failure { code: unsafe { GetLastError() }, cert: 0 }
}

fn handle(h: *mut c_void) -> Result<Handle, Failure> {
    if h.is_null() {
        Err(last())
    } else {
        Ok(Handle(h))
    }
}

/// Keeps why a certificate was refused. `context` is the request's `cert` field.
unsafe extern "system" fn on_status(_: *mut c_void, context: usize, status: u32, info: *mut c_void, len: u32) {
    if status == WINHTTP_CALLBACK_STATUS_SECURE_FAILURE && context != 0 && !info.is_null() && len >= 4 {
        (*(context as *const AtomicU32)).store(*(info as *const u32), Ordering::Relaxed);
    }
}

/// One server.
pub struct Http {
    // Closed in this order.
    connection: Handle,
    _session: Handle,
    secure: bool,
    authorization: Option<Zeroizing<String>>,
}

impl Http {
    pub fn new(host: &str, port: u16, secure: bool) -> io::Result<Self> {
        let agent = wide(concat!("NEXUS/", env!("CARGO_PKG_VERSION")));
        let session = handle(unsafe { WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0) })?;
        unsafe {
            WinHttpSetTimeouts(session.0, 10_000, 15_000, 60_000, 60_000);
            WinHttpSetStatusCallback(session.0, Some(on_status), WINHTTP_CALLBACK_STATUS_SECURE_FAILURE, 0);
        }
        // TLS 1.2 and newer only. Windows 10 may not know 1.3 here, so fall back to 1.2 alone.
        for protocols in [WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2] {
            if unsafe { WinHttpSetOption(session.0, WINHTTP_OPTION_SECURE_PROTOCOLS, (&protocols as *const u32).cast(), 4) } != 0 {
                break;
            }
        }
        let connection = handle(unsafe { WinHttpConnect(session.0, wide(host).as_ptr(), port, 0) })?;
        Ok(Self { connection, _session: session, secure, authorization: None })
    }

    /// Sent with every request from now on.
    pub fn sign_in(&mut self, user: &str, password: &str) {
        use base64::Engine;
        let pair = Zeroizing::new(format!("{user}:{password}"));
        let coded = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(pair.as_bytes()));
        self.authorization = Some(Zeroizing::new(format!("Authorization: Basic {}\r\n", coded.as_str())));
    }

    /// `target` is the path as it goes over the wire, already percent-encoded.
    fn open(self: &Arc<Self>, method: &str, target: &str, headers: &[(&str, &str)]) -> io::Result<Call> {
        let flags = WINHTTP_FLAG_ESCAPE_DISABLE | if self.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let req = handle(unsafe { WinHttpOpenRequest(self.connection.0, wide(method).as_ptr(), wide(target).as_ptr(), null(), null(), null(), flags) })?;
        let off = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        // Without this a redirect could be followed with the password, so it is not optional.
        if unsafe { WinHttpSetOption(req.0, WINHTTP_OPTION_DISABLE_FEATURE, (&off as *const u32).cast(), 4) } == 0 {
            return Err(last().into());
        }
        let mut lines = Zeroizing::new(self.authorization.as_ref().map(|a| a.to_string()).unwrap_or_default());
        for (k, v) in headers {
            if v.contains(['\r', '\n']) {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "a header can't contain a line break"));
            }
            lines.push_str(&format!("{k}: {v}\r\n"));
        }
        if !lines.is_empty() {
            let w = Zeroizing::new(wide(&lines));
            if unsafe { WinHttpAddRequestHeaders(req.0, w.as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_ADD) } == 0 {
                return Err(last().into());
            }
        }
        Ok(Call { req, cert: Box::new(AtomicU32::new(0)), _http: self.clone() })
    }

    /// A request with a small body or none, and its answer's status and headers.
    pub fn call(self: &Arc<Self>, method: &str, target: &str, headers: &[(&str, &str)], body: &[u8]) -> io::Result<Answer> {
        // Reading twice changes nothing, so a kept connection that had gone stale is no error.
        let tries = if matches!(method, "GET" | "HEAD" | "PROPFIND") { 2 } else { 1 };
        let mut n = 1;
        loop {
            let call = self.open(method, target, headers)?;
            let r = call.send(body).and_then(|_| call.receive());
            match r {
                Ok(status) => return Ok(Answer { left: call.number(WINHTTP_QUERY_CONTENT_LENGTH), status, call }),
                Err(e) if n < tries && e.code == ERROR_WINHTTP_CONNECTION_ERROR => n += 1,
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Start sending a file of exactly `size` bytes.
    pub fn upload(self: &Arc<Self>, target: &str, size: u64, headers: &[(&str, &str)]) -> io::Result<Upload> {
        self.upload_by("PUT", target, size, headers)
    }

    pub fn upload_by(self: &Arc<Self>, method: &str, target: &str, size: u64, headers: &[(&str, &str)]) -> io::Result<Upload> {
        let length = size.to_string();
        let mut all = vec![("Content-Length", length.as_str())];
        all.extend_from_slice(headers);
        let call = self.open(method, target, &all)?;
        call.send(&[])?;
        Ok(Upload { call, left: size })
    }
}

struct Call {
    // Closed before the connection it belongs to.
    req: Handle,
    cert: Box<AtomicU32>,
    _http: Arc<Http>,
}

impl Call {
    fn check(&self, ok: i32) -> Result<(), Failure> {
        if ok != 0 {
            return Ok(());
        }
        Err(Failure { cert: self.cert.load(Ordering::Relaxed), ..last() })
    }

    fn send(&self, body: &[u8]) -> Result<(), Failure> {
        let context = &*self.cert as *const AtomicU32 as usize;
        let data = if body.is_empty() { null() } else { body.as_ptr().cast() };
        self.check(unsafe { WinHttpSendRequest(self.req.0, null(), 0, data, body.len() as u32, body.len() as u32, context) })
    }

    fn receive(&self) -> Result<u16, Failure> {
        self.check(unsafe { WinHttpReceiveResponse(self.req.0, null_mut()) })?;
        Ok(self.number(WINHTTP_QUERY_STATUS_CODE).unwrap_or(0) as u16)
    }

    fn header(&self, which: u32, index: &mut u32) -> Option<String> {
        let mut len = 0u32;
        let at = *index;
        unsafe { WinHttpQueryHeaders(self.req.0, which, null(), null_mut(), &mut len, index) };
        if len == 0 {
            return None;
        }
        *index = at;
        let mut buf = vec![0u16; len as usize / 2 + 1];
        let ok = unsafe { WinHttpQueryHeaders(self.req.0, which, null(), buf.as_mut_ptr().cast(), &mut len, index) };
        (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize / 2]))
    }

    fn named(&self, name: &str) -> Option<String> {
        let name = wide(name);
        let mut buf = vec![0u16; 4096];
        let mut len = buf.len() as u32 * 2;
        let ok = unsafe { WinHttpQueryHeaders(self.req.0, WINHTTP_QUERY_CUSTOM, name.as_ptr(), buf.as_mut_ptr().cast(), &mut len, null_mut()) };
        (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize / 2]))
    }

    fn number(&self, which: u32) -> Option<u64> {
        self.header(which, &mut 0)?.trim().parse().ok()
    }
}

/// A received answer; reading it gives the body.
pub struct Answer {
    call: Call,
    pub status: u16,
    /// What is still to come, if the server said.
    left: Option<u64>,
}

impl Answer {
    pub fn location(&self) -> Option<String> {
        self.call.header(WINHTTP_QUERY_LOCATION, &mut 0)
    }

    pub fn content_range(&self) -> Option<String> {
        self.call.header(WINHTTP_QUERY_CONTENT_RANGE, &mut 0)
    }

    /// Any header by its name.
    pub fn named(&self, name: &str) -> Option<String> {
        self.call.named(name)
    }

    /// The Content-Length header; for HEAD, the size of what was asked about.
    pub fn length(&self) -> Option<u64> {
        self.call.number(WINHTTP_QUERY_CONTENT_LENGTH)
    }

    /// The ways to sign in that the server offers, one line each.
    pub fn sign_in_methods(&self) -> Vec<String> {
        let mut at = 0;
        let mut all = vec![];
        while let Some(m) = self.call.header(WINHTTP_QUERY_WWW_AUTHENTICATE, &mut at) {
            all.push(m);
            if all.len() == 20 {
                break;
            }
        }
        all
    }

    /// The whole body as text, up to `limit` bytes.
    pub fn text(mut self, limit: u64) -> io::Result<String> {
        let mut v = Vec::new();
        (&mut self).take(limit + 1).read_to_end(&mut v)?;
        if v.len() as u64 > limit {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "The server's answer is too long"));
        }
        String::from_utf8(v).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "The server's answer is not valid text"))
    }
}

impl Read for Answer {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.left == Some(0) {
            return Ok(0);
        }
        let mut n = 0u32;
        self.call.check(unsafe { WinHttpReadData(self.call.req.0, buf.as_mut_ptr().cast(), buf.len().min(1 << 20) as u32, &mut n) })?;
        if let Some(left) = &mut self.left {
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "The connection ended before the whole file had arrived"));
            }
            *left = left.saturating_sub(n as u64);
        }
        Ok(n as usize)
    }
}

/// A file being sent. Dropped before `finish`, the request is broken off.
pub struct Upload {
    call: Call,
    left: u64,
}

impl Upload {
    /// The server's answer to the whole file.
    pub fn finish(self) -> io::Result<u16> {
        if self.left > 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "The file became shorter while it was being sent"));
        }
        Ok(self.call.receive()?)
    }

    /// The whole answer, once everything was sent.
    pub fn answer(self) -> io::Result<Answer> {
        let status = self.call.receive()?;
        Ok(Answer { left: self.call.number(WINHTTP_QUERY_CONTENT_LENGTH), status, call: self.call })
    }

    /// The answer of a server that stopped taking data, if it gave one.
    pub fn refused(self) -> Option<Answer> {
        self.answer().ok()
    }

    /// Why the server stopped taking data, if it said so.
    pub fn refusal(&self) -> Option<u16> {
        self.call.receive().ok()
    }
}

impl Write for Upload {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if buf.len() as u64 > self.left {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "The file became longer while it was being sent"));
        }
        let mut n = 0u32;
        self.call.check(unsafe { WinHttpWriteData(self.call.req.0, buf.as_ptr().cast(), buf.len().min(1 << 20) as u32, &mut n) })?;
        self.left -= n as u64;
        Ok(n as usize)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
