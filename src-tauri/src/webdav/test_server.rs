//! A small WebDAV server on localhost over a real folder, for the tests.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const USER: &str = "me";
pub const PASSWORD: &str = "pässword:1";

/// Ways to misbehave, and what was asked.
#[derive(Default)]
pub struct Behaviour {
    /// Break off downloads after this many bytes.
    pub cut_download: AtomicU64,
    /// Answer uploads with 507.
    pub full: AtomicBool,
    /// Ignore Range.
    pub whole_files_only: AtomicBool,
    /// What to offer instead of Basic.
    pub sign_in: Mutex<Option<&'static str>>,
    /// Write links with another prefix, as behind a proxy.
    pub prefix: Mutex<Option<&'static str>>,
    /// Send every request elsewhere.
    pub redirect: Mutex<Option<String>>,
    /// Extra answers put into every listing.
    pub extra: Mutex<String>,
    /// "METHOD path authorized" of every request.
    pub log: Mutex<Vec<String>>,
}

pub struct TestServer {
    pub port: u16,
    pub root: tempfile::TempDir,
    pub how: Arc<Behaviour>,
}

pub fn start() -> TestServer {
    let root = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let how = Arc::new(Behaviour::default());
    let (dir, h) = (root.path().to_path_buf(), how.clone());
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (dir, h) = (dir.clone(), h.clone());
            std::thread::spawn(move || {
                let mut r = BufReader::new(s);
                while matches!(serve(&mut r, &dir, &h), Some(true)) {}
            });
        }
    });
    TestServer { port, root, how }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;")
}

fn describe(p: &Path, href: &str) -> String {
    let m = fs::metadata(p).unwrap();
    let kind = if m.is_dir() { "<D:resourcetype><D:collection/></D:resourcetype>".into() } else { format!("<D:resourcetype/><D:getcontentlength>{}</D:getcontentlength>", m.len()) };
    format!(
        "<D:response><D:href>{}</D:href><D:propstat><D:prop>{kind}<D:getlastmodified>Tue, 29 Feb 2028 10:20:30 GMT</D:getlastmodified><D:quota-available-bytes>750</D:quota-available-bytes><D:quota-used-bytes>250</D:quota-used-bytes></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat><D:propstat><D:prop><D:getcontentlength>999999</D:getcontentlength></D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat></D:response>",
        esc(href)
    )
}

fn serve(r: &mut BufReader<TcpStream>, root: &Path, how: &Behaviour) -> Option<bool> {
    let mut line = String::new();
    if r.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut w = line.split_whitespace();
    let (method, target) = (w.next()?.to_string(), w.next()?.to_string());
    let mut headers = HashMap::new();
    loop {
        let mut l = String::new();
        r.read_line(&mut l).ok()?;
        match l.trim_end().split_once(": ") {
            Some((k, v)) => headers.insert(k.to_ascii_lowercase(), v.to_string()),
            None => break,
        };
    }
    let get = |k: &str| headers.get(k).map(String::as_str);
    let length: u64 = get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut out = r.get_ref().try_clone().ok()?;
    let mut answer = |status: &str, extra: &str, body: &[u8]| {
        let _ = out.write_all(format!("HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\n\r\n", body.len()).as_bytes());
        let _ = out.write_all(body);
    };

    use base64::Engine;
    let want = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{USER}:{PASSWORD}")));
    let signed_in = get("authorization") == Some(&want);
    how.log.lock().unwrap().push(format!("{method} {target} {}", get("authorization").is_some()));

    if method == "PUT" {
        // Straight to disk as it arrives, like simple servers do.
        if !signed_in || how.full.load(Ordering::SeqCst) {
            answer(if signed_in { "507 Insufficient Storage" } else { "401 Unauthorized" }, "Connection: close\r\n", b"");
            return None;
        }
        let mut f = fs::File::create(local(root, &target)?).ok()?;
        std::io::copy(&mut r.by_ref().take(length), &mut f).ok()?;
        answer("201 Created", "", b"");
        return Some(true);
    }
    let mut body = vec![0; length as usize];
    r.read_exact(&mut body).ok()?;
    if let Some(to) = &*how.redirect.lock().unwrap() {
        answer("302 Found", &format!("Location: {to}\r\n"), b"");
        return Some(true);
    }
    if !signed_in {
        let offer = how.sign_in.lock().unwrap().unwrap_or("Basic realm=\"files\"");
        answer("401 Unauthorized", &format!("WWW-Authenticate: {offer}\r\n"), b"");
        return Some(true);
    }
    let Some(p) = local(root, &target) else {
        answer("404 Not Found", "", b"");
        return Some(true);
    };
    let dir = p.is_dir();
    if !p.exists() && method != "MKCOL" {
        answer("404 Not Found", "", b"");
        return Some(true);
    }
    match method.as_str() {
        "PROPFIND" if dir && !target.ends_with('/') => answer("301 Moved Permanently", &format!("Location: {target}/\r\n"), b""),
        "PROPFIND" => {
            let shown = match *how.prefix.lock().unwrap() {
                Some(x) => target.replacen("/dav", x, 1),
                None => target.clone(),
            };
            let mut x = format!("<?xml version=\"1.0\"?><D:multistatus xmlns:D=\"DAV:\">{}", describe(&p, &shown));
            if dir && get("depth") == Some("1") {
                for e in fs::read_dir(&p).unwrap().flatten() {
                    let slash = if e.path().is_dir() { "/" } else { "" };
                    x += &describe(&e.path(), &format!("{shown}{}{slash}", super::encode(&e.file_name().to_string_lossy())));
                }
                x += &how.extra.lock().unwrap();
            }
            answer("207 Multi-Status", "Content-Type: application/xml\r\n", (x + "</D:multistatus>").as_bytes());
        }
        "GET" => {
            let mut data = fs::read(&p).ok()?;
            let mut head = ("200 OK", String::new());
            let from = get("range").filter(|_| !how.whole_files_only.load(Ordering::SeqCst)).and_then(|r| r.strip_prefix("bytes=")?.strip_suffix('-')?.parse::<usize>().ok());
            if let Some(from) = from {
                if from >= data.len() {
                    answer("416 Range Not Satisfiable", "", b"");
                    return Some(true);
                }
                head = ("206 Partial Content", format!("Content-Range: bytes {from}-{}/{}\r\n", data.len() - 1, data.len()));
                data.drain(..from);
            }
            let cut = how.cut_download.load(Ordering::SeqCst) as usize;
            if cut > 0 && cut < data.len() {
                let _ = out.write_all(format!("HTTP/1.1 {}\r\nContent-Length: {}\r\n\r\n", head.0, data.len()).as_bytes());
                let _ = out.write_all(&data[..cut]);
                let _ = out.shutdown(std::net::Shutdown::Both);
                return None;
            }
            answer(head.0, &head.1, &data);
        }
        "MKCOL" => match fs::create_dir(&p) {
            Ok(()) => answer("201 Created", "", b""),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => answer("405 Method Not Allowed", "", b""),
            Err(_) => answer("409 Conflict", "", b""),
        },
        "DELETE" => {
            let _ = if dir { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
            answer("204 No Content", "", b"");
        }
        "MOVE" => {
            let to = local(root, get("destination")?.strip_prefix(&format!("http://{}", get("host")?))?)?;
            let taken = to.exists() && !to.to_string_lossy().eq_ignore_ascii_case(&p.to_string_lossy());
            if taken && get("overwrite") == Some("F") {
                answer("412 Precondition Failed", "", b"");
            } else {
                match fs::rename(&p, &to) {
                    Ok(()) => answer(if taken { "204 No Content" } else { "201 Created" }, "", b""),
                    Err(_) => answer("409 Conflict", "", b""),
                }
            }
        }
        _ => answer("405 Method Not Allowed", "", b""),
    }
    Some(true)
}

/// The file behind `/dav/...`.
fn local(root: &Path, target: &str) -> Option<PathBuf> {
    let mut p = root.to_path_buf();
    let segs = super::href_segments(target)?;
    let (first, rest) = segs.split_first()?;
    if first != "dav" {
        return None;
    }
    p.extend(rest);
    Some(p)
}
