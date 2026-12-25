//! A stand-in for Google Drive on localhost, in memory. Like Google, it finds items by id and
//! never refuses a name that is taken.

use super::FOLDER;
use crate::oauth::App;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use tauri::Url;

#[derive(Clone)]
pub struct Node {
    pub name: String,
    pub parent: String,
    pub mime: String,
    pub data: Vec<u8>,
    pub date: String,
    pub trashed: bool,
    rev: String,
}

struct Upload {
    id: Option<String>,
    about: Value,
    size: usize,
    got: Vec<u8>,
    made: Option<Value>,
}

#[derive(Default)]
pub struct State {
    pub nodes: BTreeMap<String, Node>,
    uploads: HashMap<String, Upload>,
    pub challenge: String,
    access: String,
    refresh: String,
    count: u64,
    /// Refuse this many requests, as too many.
    pub busy: u32,
    /// Take this many bytes of the next part, then break the connection.
    pub cut_upload: Option<usize>,
    /// Keep only this much of the next part, and say so.
    pub keep_less: Option<usize>,
    /// Do the next upload request, then break the connection instead of answering.
    pub lose_answer: bool,
    pub cut_download: usize,
    pub damage: bool,
    pub full: bool,
    pub page: usize,
    pub others: Vec<String>,
    /// Documents that were converted.
    pub converted: Vec<String>,
}

impl State {
    fn next(&mut self) -> u64 {
        self.count += 1;
        self.count
    }
    pub fn add(&mut self, parent: &str, name: &str, mime: &str, data: &[u8]) -> String {
        let id = format!("1a_b-C{:08}", self.next());
        let rev = format!("r{}", self.next());
        self.nodes.insert(id.clone(), Node { name: name.into(), parent: parent.into(), mime: mime.into(), data: data.into(), date: "2028-02-29T10:20:30.500Z".into(), trashed: false, rev });
        id
    }
    /// Make or change what is at `path`, and give its id.
    pub fn put(&mut self, path: &str, data: Option<&[u8]>) -> String {
        if path.is_empty() {
            return "0ROOT".into();
        }
        let (dir, name) = path.rsplit_once('/').unwrap();
        let up = self.put_dir(dir);
        let rev = format!("r{}", self.next());
        if let Some((id, n)) = self.nodes.iter_mut().find(|(_, n)| n.parent == up && n.name == name && !n.trashed) {
            if let Some(d) = data {
                n.data = d.into();
                n.rev = rev;
            }
            return id.clone();
        }
        self.add(&up, name, if data.is_some() { "text/plain" } else { FOLDER }, data.unwrap_or(b""))
    }
    fn put_dir(&mut self, dir: &str) -> String {
        if dir.is_empty() { "0ROOT".into() } else { self.put(dir, None) }
    }
    pub fn all(&self, path: &str) -> Vec<&Node> {
        let mut at = vec!["0ROOT".to_string()];
        let mut found = vec![];
        for name in path.split('/').skip(1) {
            let hits: Vec<_> = self.nodes.iter().filter(|(_, n)| at.contains(&n.parent) && n.name == name && !n.trashed).collect();
            at = hits.iter().map(|h| h.0.clone()).collect();
            found = hits.into_iter().map(|h| h.1).collect();
        }
        found
    }
    pub fn expire(&mut self, all: bool) {
        self.access = "none".into();
        if all {
            self.refresh = "none".into();
        }
    }
    pub fn forget_uploads(&mut self) {
        self.uploads.clear();
    }
    fn show(&self, id: &str) -> Value {
        if id == "0ROOT" {
            return json!({ "id": id, "name": "My Drive", "mimeType": FOLDER });
        }
        let n = &self.nodes[id];
        let mut v = json!({ "id": id, "name": n.name, "mimeType": n.mime, "modifiedTime": n.date, "parents": [n.parent] });
        if !n.mime.starts_with("application/vnd.google-apps.") {
            v["size"] = json!(n.data.len().to_string());
            v["md5Checksum"] = json!(format!("{:x}", md5::compute(&n.data)));
            v["headRevisionId"] = json!(n.rev);
        }
        v
    }
    fn store(&mut self, id: Option<String>, about: &Value, mut data: Vec<u8>) -> Reply {
        if self.full {
            return no(403, "storageQuotaExceeded");
        }
        if self.damage {
            data[0] ^= 1;
        }
        let id = match id {
            Some(id) => {
                let rev = format!("r{}", self.next());
                let n = self.nodes.get_mut(&id).unwrap();
                (n.data, n.rev) = (data, rev);
                assert!(about["name"].is_null() && about["parents"].is_null());
                id
            }
            None => self.add(about["parents"][0].as_str().unwrap(), about["name"].as_str().unwrap(), "application/octet-stream", &data),
        };
        if let Some(d) = about["modifiedTime"].as_str() {
            self.nodes.get_mut(&id).unwrap().date = d.into();
        }
        yes(self.show(&id))
    }
}

pub struct TestServer {
    pub port: u16,
    pub state: Arc<Mutex<State>>,
}

pub fn start() -> TestServer {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(State { refresh: "first".into(), page: 1000, ..State::default() }));
    let st = state.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let st = st.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s);
                while serve(&mut r, &st, port).is_some() {}
            });
        }
    });
    TestServer { port, state }
}

impl TestServer {
    pub fn places(&self) -> super::Places {
        let url = |p: &str| Url::parse(&format!("http://127.0.0.1:{}{p}", self.port)).unwrap();
        super::Places { app: App { client_id: "the-app".into(), client_secret: "not-secret".into(), authorize: url("/authorize"), token: url("/token"), ..super::places().app }, api: url("") }
    }
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
    /// Fails if there are several.
    pub fn data(&self, path: &str) -> Option<Vec<u8>> {
        let st = self.state();
        let v = st.all(path);
        assert!(v.len() < 2, "{} items at {path}", v.len());
        v.first().map(|n| n.data.clone())
    }
    pub fn count(&self, path: &str) -> usize {
        self.state().all(path).len()
    }
}

struct Reply {
    status: u16,
    headers: String,
    body: Vec<u8>,
}
fn yes(v: Value) -> Reply {
    Reply { status: 200, headers: String::new(), body: v.to_string().into_bytes() }
}
fn no(status: u16, reason: &str) -> Reply {
    Reply { status, ..yes(json!({ "error": { "code": status, "errors": [{ "reason": reason, "message": "words" }] } })) }
}

fn serve(r: &mut BufReader<TcpStream>, state: &Mutex<State>, port: u16) -> Option<()> {
    let mut line = String::new();
    if r.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut words = line.split(' ');
    let (method, target) = (words.next()?.to_string(), words.next()?.to_string());
    let mut headers = HashMap::new();
    loop {
        let mut l = String::new();
        r.read_line(&mut l).ok()?;
        match l.trim_end().split_once(": ") {
            Some((k, v)) => headers.insert(k.to_ascii_lowercase(), v.to_string()),
            None => break,
        };
    }
    let length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let url = Url::parse(&format!("http://127.0.0.1:{port}{target}")).unwrap();
    let sends = length > 0 && (method == "PUT" || target.contains("uploadType=multipart"));
    let cut = if sends { state.lock().unwrap().cut_upload.take() } else { None };
    let mut body = vec![0; cut.unwrap_or(length).min(length)];
    r.read_exact(&mut body).ok()?;
    let mut st = state.lock().unwrap();
    let a = answer(&mut st, &method, &url, &headers, body);
    let limit = if target.ends_with("alt=media") && st.cut_download > 0 { st.cut_download } else { usize::MAX };
    if cut.is_some() || (sends && std::mem::take(&mut st.lose_answer)) {
        let _ = r.get_ref().shutdown(Shutdown::Both);
        return None;
    }
    drop(st);
    let mut out = r.get_ref().try_clone().ok()?;
    out.write_all(format!("HTTP/1.1 {} X\r\n{}Content-Length: {}\r\n\r\n", a.status, a.headers, a.body.len()).as_bytes()).ok()?;
    if a.body.len() > limit {
        let _ = out.write_all(&a.body[..limit]);
        let _ = out.shutdown(Shutdown::Both);
        return None;
    }
    out.write_all(&a.body).ok()
}

/// `'x\'y'` and what follows.
fn unquote(s: &str) -> (String, &str) {
    let mut out = String::new();
    let mut it = s.strip_prefix('\'').unwrap().char_indices();
    while let Some((i, c)) = it.next() {
        match c {
            '\\' => out.push(it.next().unwrap().1),
            '\'' => return (out, &s[i + 2..]),
            _ => out.push(c),
        }
    }
    panic!("no closing quote: {s}")
}

fn answer(st: &mut State, method: &str, url: &Url, headers: &HashMap<String, String>, body: Vec<u8>) -> Reply {
    let get = |k: &str| headers.get(k).map(String::as_str);
    let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
    if url.path() == "/token" {
        let f: HashMap<String, String> = Url::parse(&format!("http://x/?{}", String::from_utf8(body).unwrap())).unwrap().query_pairs().into_owned().collect();
        assert_eq!((f["client_id"].as_str(), f["client_secret"].as_str()), ("the-app", "not-secret"));
        let renew = f["grant_type"] == "refresh_token";
        let ok = if renew { f["refresh_token"] == st.refresh } else { f["code"] == "4/abc" && base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(&f["code_verifier"])) == st.challenge };
        if !ok {
            return Reply { status: 400, ..yes(json!({ "error": "invalid_grant", "error_description": "words" })) };
        }
        st.access = format!("ya29.{}", st.next());
        let mut v = json!({ "token_type": "Bearer", "expires_in": 3599, "access_token": st.access });
        if !renew {
            v["refresh_token"] = json!(st.refresh);
        }
        return yes(v);
    }
    if method == "PUT" {
        // The address is the permission; the token isn't sent along.
        assert!(get("authorization").is_none());
        return part(st, &q["upload_id"], get("content-range").unwrap(), body);
    }
    if get("authorization") != Some(&format!("Bearer {}", st.access)) {
        return no(401, "authError");
    }
    if st.busy > 0 {
        st.busy -= 1;
        return no(403, "userRateLimitExceeded");
    }
    let upload = url.path().strip_prefix("/upload");
    let path = upload.unwrap_or(url.path()).strip_prefix("/drive/v3/").unwrap();
    if let Some(id) = path.strip_prefix("files/").and_then(|p| p.strip_suffix("/export")) {
        if st.nodes[id].data.is_empty() {
            return no(403, "exportSizeLimitExceeded");
        }
        st.converted.push(q["mimeType"].clone());
        // Never the same twice.
        let body = [&st.nodes[id].data[..], &vec![b'.'; st.converted.len()]].concat();
        return Reply { status: 200, headers: String::new(), body };
    }
    let id = path.strip_prefix("files/").map(|i| if i == "root" { "0ROOT".to_string() } else { i.to_string() });
    if id.as_ref().is_some_and(|i| i != "0ROOT" && !st.nodes.contains_key(i)) {
        return no(404, "notFound");
    }
    if let Some(i) = id.as_ref().filter(|i| method != "GET" && st.others.contains(i)) {
        assert!(!i.is_empty());
        return no(403, "insufficientFilePermissions");
    }
    if upload.is_some() {
        assert_eq!(method, if id.is_some() { "PATCH" } else { "POST" });
        if q["uploadType"] == "multipart" {
            let text = String::from_utf8(body).unwrap();
            let about = text.split("\r\n\r\n").nth(1).unwrap().split("\r\n--nexus").next().unwrap();
            assert!(get("content-type").unwrap().starts_with("multipart/related") && text.ends_with("octet-stream\r\n\r\n\r\n--nexus--"));
            return st.store(id, &serde_json::from_str(about).unwrap(), vec![]);
        }
        let key = format!("u{}", st.next());
        let size = get("x-upload-content-length").unwrap().parse().unwrap();
        st.uploads.insert(key.clone(), Upload { id, about: serde_json::from_slice(&body).unwrap(), size, got: vec![], made: None });
        let host = get("host").unwrap();
        return Reply { status: 200, headers: format!("Location: http://{host}/upload/drive/v3/files?uploadType=resumable&upload_id={key}\r\n"), body: vec![] };
    }
    match (method, path, id) {
        ("GET", "about", _) => yes(json!({ "user": { "emailAddress": "me@example.com", "displayName": "Me", "permissionId": "77" }, "storageQuota": { "limit": "1000", "usage": "750" } })),
        ("GET", "files", _) => {
            let (parent, rest) = unquote(&q["q"]);
            let rest = rest.strip_prefix(" in parents and trashed = false").unwrap();
            let name = rest.strip_prefix(" and name = ").map(|r| unquote(r).0.to_lowercase());
            let hits: Vec<_> = st.nodes.iter().filter(|(_, n)| n.parent == parent && !n.trashed && name.as_ref().is_none_or(|x| *x == n.name.to_lowercase())).map(|n| n.0.clone()).collect();
            let from: usize = q.get("pageToken").map_or(0, |t| t.trim_start_matches("~!").parse().unwrap());
            let mut v = json!({ "files": hits.iter().skip(from).take(st.page).map(|i| st.show(i)).collect::<Vec<_>>() });
            if hits.len() > from + st.page {
                v["nextPageToken"] = json!(format!("~!{}", from + st.page));
            }
            yes(v)
        }
        ("GET", _, Some(id)) if q.get("alt").is_some_and(|a| a == "media") => {
            let data = st.nodes[&id].data.clone();
            match get("range").and_then(|r| r.strip_prefix("bytes=")?.strip_suffix('-')?.parse::<usize>().ok()) {
                Some(at) => Reply { status: 206, headers: format!("Content-Range: bytes {at}-{}/{}\r\n", data.len() - 1, data.len()), body: data[at..].into() },
                None => Reply { status: 200, headers: String::new(), body: data },
            }
        }
        ("GET", _, Some(id)) => yes(st.show(&id)),
        ("POST", "files", _) => {
            let v: Value = serde_json::from_slice(&body).unwrap();
            let id = st.add(v["parents"][0].as_str().unwrap(), v["name"].as_str().unwrap(), v["mimeType"].as_str().unwrap(), b"");
            yes(json!({ "id": id }))
        }
        ("PATCH", _, Some(id)) => {
            let v: Value = serde_json::from_slice(&body).unwrap();
            let n = st.nodes.get_mut(&id).unwrap();
            if let Some(name) = v["name"].as_str() {
                n.name = name.into();
            }
            if v["trashed"] == json!(true) {
                n.trashed = true;
            }
            if let Some(to) = q.get("addParents") {
                assert_eq!(q["removeParents"], n.parent);
                n.parent = to.clone();
            }
            yes(json!({ "id": id }))
        }
        _ => panic!("unknown request {method} {path}"),
    }
}

fn part(st: &mut State, key: &str, range: &str, mut body: Vec<u8>) -> Reply {
    let less = if body.is_empty() { None } else { st.keep_less.take() };
    let Some(u) = st.uploads.get_mut(key) else { return no(404, "notFound") };
    let (range, size) = range.strip_prefix("bytes ").unwrap().split_once('/').unwrap();
    assert_eq!(size.parse::<usize>().unwrap(), u.size);
    if let Some(v) = &u.made {
        return yes(v.clone());
    }
    if range != "*" {
        assert_eq!(range.split('-').next().unwrap().parse::<usize>().unwrap(), u.got.len());
        body.truncate(less.unwrap_or(usize::MAX));
        u.got.extend(body);
    }
    if u.got.len() < u.size {
        let headers = if u.got.is_empty() { String::new() } else { format!("Range: bytes=0-{}\r\n", u.got.len() - 1) };
        return Reply { status: 308, headers, body: vec![] };
    }
    let (id, about, data) = (u.id.clone(), u.about.clone(), std::mem::take(&mut u.got));
    let r = st.store(id, &about, data);
    if r.status == 200 {
        st.uploads.get_mut(key).unwrap().made = serde_json::from_slice(&r.body).ok();
    }
    r
}
