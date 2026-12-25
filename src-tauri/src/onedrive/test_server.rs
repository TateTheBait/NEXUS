//! A stand-in for Microsoft's sign-in server and OneDrive on localhost, in memory.

use super::hash::QuickXor;
use crate::cloud::Hash;
use crate::oauth::App;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use tauri::Url;

#[derive(Clone, Debug)]
pub struct Node {
    pub parent: String,
    pub name: String,
    /// `None` for folders.
    pub data: Option<Vec<u8>>,
    pub date: String,
    pub shared: bool,
}

struct Upload {
    parent: String,
    name: String,
    replace: bool,
    size: usize,
    got: Vec<u8>,
    date: String,
}

#[derive(Default)]
pub struct State {
    pub nodes: BTreeMap<String, Node>,
    pub bin: Vec<Node>,
    uploads: HashMap<String, Upload>,
    pub challenge: String,
    /// The tokens that work right now.
    access: String,
    pub refresh: String,
    count: u64,
    /// Answer this many requests with 429 first.
    pub busy: u32,
    /// Take this many bytes of the next part, then break the connection.
    pub cut_upload: Option<usize>,
    /// Store the file, then break the connection instead of answering.
    pub lose_answer: bool,
    pub cut_download: usize,
    pub damage: bool,
    pub full: bool,
    pub page: usize,
    /// Where the next page is, instead of here.
    pub next_link: Option<String>,
    pub download_link: Option<String>,
    pub log: Vec<String>,
}

impl State {
    fn id(&mut self) -> String {
        self.count += 1;
        format!("ID!{}", self.count)
    }
    fn child(&self, parent: &str, name: &str) -> Option<String> {
        self.nodes.iter().find(|(_, n)| n.parent == parent && n.name.to_lowercase() == name.to_lowercase()).map(|x| x.0.clone())
    }
    pub fn find(&self, path: &str) -> Option<String> {
        path.split('/').filter(|p| !p.is_empty()).try_fold("root".to_string(), |at, n| self.child(&at, n))
    }
    pub fn put(&mut self, path: &str, data: Option<&[u8]>) -> String {
        let (dir, name) = path.rsplit_once('/').unwrap();
        let parent = match self.find(dir) {
            Some(p) => p,
            None => self.put(dir, None),
        };
        let id = self.id();
        self.nodes.insert(id.clone(), Node { parent, name: name.into(), data: data.map(Into::into), date: "2028-02-29T10:20:30.5Z".into(), shared: false });
        id
    }
    pub fn data(&self, path: &str) -> Option<Vec<u8>> {
        self.nodes[&self.find(path)?].data.clone()
    }
    pub fn uploads(&self) -> usize {
        self.uploads.len()
    }
    /// As after an hour, or signing out everywhere.
    pub fn expire(&mut self, all: bool) {
        self.access = "none".into();
        if all {
            self.refresh = "none".into();
        }
    }
    fn show(&self, id: &str) -> Value {
        if id == "root" {
            return json!({ "id": "root", "name": "root", "size": 9, "folder": { "childCount": self.nodes.values().filter(|n| n.parent == "root").count() } });
        }
        let n = &self.nodes[id];
        let mut v = json!({ "id": id, "name": n.name, "lastModifiedDateTime": "2030-01-01T00:00:00Z", "fileSystemInfo": { "lastModifiedDateTime": n.date } });
        match &n.data {
            _ if n.shared => v["remoteItem"] = json!({ "folder": {} }),
            None => {
                v["folder"] = json!({ "childCount": self.nodes.values().filter(|c| c.parent == id).count() });
                v["size"] = json!(12345);
            }
            Some(d) => {
                let mut h = QuickXor::new();
                h.update(d);
                v["size"] = json!(d.len());
                v["file"] = json!({ "hashes": { "quickXorHash": h.text() } });
            }
        }
        v
    }
    fn delete(&mut self, id: &str) {
        let kids: Vec<_> = self.nodes.iter().filter(|(_, n)| n.parent == id).map(|x| x.0.clone()).collect();
        kids.iter().for_each(|k| self.delete(k));
        self.bin.extend(self.nodes.remove(id));
    }
    fn store(&mut self, parent: &str, name: &str, replace: bool, mut data: Vec<u8>, date: String) -> Result<Value, Reply> {
        if self.damage && !data.is_empty() {
            data[0] ^= 1;
        }
        let id = match self.child(parent, name) {
            Some(_) if !replace => return Err(no(409, "nameAlreadyExists")),
            Some(id) => id,
            None => self.id(),
        };
        self.nodes.insert(id.clone(), Node { parent: parent.into(), name: name.into(), data: Some(data), date, shared: false });
        Ok(self.show(&id))
    }
}

pub struct TestServer {
    pub port: u16,
    pub state: Arc<Mutex<State>>,
}

pub fn start() -> TestServer {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(State { refresh: "first".into(), page: 200, ..State::default() }));
    let st = state.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let st = st.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s);
                while serve(&mut r, port, &st).is_some() {}
            });
        }
    });
    TestServer { port, state }
}

impl TestServer {
    pub fn places(&self) -> super::Places {
        let url = |p: &str| Url::parse(&format!("http://127.0.0.1:{}{p}", self.port)).unwrap();
        super::Places { app: App { service: "Microsoft", client_id: "the-app".into(), client_secret: String::new(), local: "localhost", authorize: url("/authorize"), token: url("/token"), scope: "Files.ReadWrite offline_access", extra: &[("prompt", "select_account")], ports: &[0] }, drive: url("/v1.0/me/drive") }
    }
    pub fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
    // These let go of the state at once, so several fit in one statement.
    pub fn find(&self, path: &str) -> Option<String> {
        self.state().find(path)
    }
    pub fn data(&self, path: &str) -> Option<Vec<u8>> {
        self.state().data(path)
    }
}

struct Reply {
    status: u16,
    headers: String,
    body: Vec<u8>,
}
fn yes(status: u16, v: Value) -> Reply {
    Reply { status, headers: "Content-Type: application/json\r\n".into(), body: v.to_string().into_bytes() }
}
fn no(status: u16, code: &str) -> Reply {
    yes(status, json!({ "error": { "code": code, "message": "words from the server" } }))
}

fn serve(r: &mut BufReader<TcpStream>, port: u16, state: &Mutex<State>) -> Option<()> {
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
    let length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let cut = if target.starts_with("/up/") && method == "PUT" { state.lock().unwrap().cut_upload.take() } else { None };
    let mut body = vec![0; cut.unwrap_or(length).min(length)];
    r.read_exact(&mut body).ok()?;
    let mut st = state.lock().unwrap();
    st.log.push(format!("{method} {target}"));
    let a = answer(&mut st, &method, &target, &headers, body, port);
    if cut.is_some() || (st.lose_answer && a.status == 201) {
        st.lose_answer = false;
        let _ = r.get_ref().shutdown(std::net::Shutdown::Both);
        return None;
    }
    let limit = if target.starts_with("/dl/") && st.cut_download > 0 { st.cut_download } else { usize::MAX };
    drop(st);
    let mut out = r.get_ref().try_clone().ok()?;
    out.write_all(format!("HTTP/1.1 {} X\r\n{}Content-Length: {}\r\n\r\n", a.status, a.headers, a.body.len()).as_bytes()).ok()?;
    if a.body.len() > limit {
        let _ = out.write_all(&a.body[..limit]);
        let _ = out.shutdown(std::net::Shutdown::Both);
        return None;
    }
    out.write_all(&a.body).ok()
}

fn answer(st: &mut State, method: &str, target: &str, headers: &HashMap<String, String>, body: Vec<u8>, port: u16) -> Reply {
    let get = |k: &str| headers.get(k).map(String::as_str);
    let url = Url::parse("http://x").unwrap().join(target).unwrap();
    let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
    let path = url.path();

    if path == "/token" {
        let f: HashMap<String, String> = Url::parse(&format!("http://x/?{}", String::from_utf8(body).unwrap())).unwrap().query_pairs().into_owned().collect();
        assert_eq!(f["client_id"], "the-app");
        let ok = match f["grant_type"].as_str() {
            "refresh_token" => f["refresh_token"] == st.refresh,
            "authorization_code" => f["code"] == "the code/+" && f["redirect_uri"].starts_with("http://localhost:") && base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(&f["code_verifier"])) == st.challenge,
            _ => false,
        };
        if !ok {
            return yes(400, json!({ "error": "invalid_grant", "error_description": "secret words about me@example.com" }));
        }
        st.count += 1;
        st.access = format!("access-{}", st.count);
        st.refresh = format!("refresh-{}", st.count);
        return yes(200, json!({ "token_type": "Bearer", "expires_in": 3600, "access_token": st.access, "refresh_token": st.refresh }));
    }
    // Addresses that are their own permission must not be sent the token.
    if path.starts_with("/dl/") || path.starts_with("/up/") {
        assert!(get("authorization").is_none(), "the token was sent to another service");
    }
    if let Some(id) = path.strip_prefix("/dl/") {
        let data = st.nodes[&crate::webdav::decode(id).unwrap()].data.clone().unwrap();
        return match get("range").and_then(|r| r.strip_prefix("bytes=")?.strip_suffix('-')?.parse::<usize>().ok()) {
            Some(at) if at >= data.len() => no(416, "invalidRange"),
            Some(at) => Reply { status: 206, headers: format!("Content-Range: bytes {at}-{}/{}\r\n", data.len() - 1, data.len()), body: data[at..].into() },
            None => Reply { status: 200, headers: String::new(), body: data },
        };
    }
    if path.starts_with("/up/") {
        let Some(u) = st.uploads.get_mut(path) else { return no(404, "itemNotFound") };
        return match method {
            "GET" => yes(200, json!({ "nextExpectedRanges": [format!("{}-", u.got.len())] })),
            "DELETE" => {
                st.uploads.remove(path);
                Reply { status: 204, headers: String::new(), body: vec![] }
            }
            _ => {
                let range = get("content-range").unwrap().strip_prefix("bytes ").unwrap().to_string();
                let (span, size) = range.split_once('/').unwrap();
                let (from, to) = span.split_once('-').unwrap();
                let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
                u.size = size.parse().unwrap();
                if from != u.got.len() {
                    return no(416, "invalidRange");
                }
                u.got.extend(body);
                assert!(to < u.size);
                if u.got.len() < u.size {
                    assert!(u.got.len() != to + 1 || (to + 1) % (320 * 1024) == 0, "a part must be a multiple of 320 KiB");
                    return yes(202, json!({ "nextExpectedRanges": [format!("{}-", u.got.len())] }));
                }
                let u = st.uploads.remove(path).unwrap();
                match st.store(&u.parent, &u.name, u.replace, u.got, u.date) {
                    Ok(v) => yes(201, v),
                    Err(e) => e,
                }
            }
        };
    }

    if get("authorization") != Some(&format!("Bearer {}", st.access)) {
        return no(401, "InvalidAuthenticationToken");
    }
    if st.busy > 0 {
        st.busy -= 1;
        let mut r = no(429, "activityLimitReached");
        r.headers += "Retry-After: 1\r\n";
        return r;
    }
    let rest = path.strip_prefix("/v1.0/me/drive").unwrap();
    if rest.is_empty() {
        return yes(200, json!({ "id": "drive1", "owner": { "user": { "displayName": "Me", "email": "me@example.com" } }, "quota": { "total": 1000, "remaining": 250 } }));
    }
    // Which item, and what about it?
    let (id, name, parent, then) = if let Some(i) = rest.strip_prefix("/items/") {
        let id = crate::webdav::decode(i).unwrap();
        (st.nodes.contains_key(&id).then_some(id), String::new(), None, "")
    } else {
        let r = rest.strip_prefix("/root").unwrap();
        let (p, then) = match r.strip_prefix(":/") {
            Some(p) => p.split_once(':').unwrap_or((p, "")),
            None => ("", r),
        };
        let p: Vec<_> = p.split('/').filter(|x| !x.is_empty()).map(|x| crate::webdav::decode(x).unwrap()).collect();
        let dir = p.split_last().map(|(n, d)| (n.clone(), st.find(&d.join("/"))));
        let (name, parent) = dir.unwrap_or((String::new(), None));
        (st.find(&p.join("/")), name, parent, then)
    };
    let v: Value = serde_json::from_slice(&body).unwrap_or_default();
    let how = |v: &Value| v["@microsoft.graph.conflictBehavior"].as_str().unwrap_or("fail") == "replace";
    match (method, then, id) {
        ("GET", "", Some(id)) => yes(200, st.show(&id)),
        ("GET", "/children", Some(id)) if id == "root" || st.nodes[&id].data.is_none() => {
            let from: usize = query.get("$skiptoken").and_then(|s| s.parse().ok()).unwrap_or(0);
            let kids: Vec<_> = st.nodes.iter().filter(|(_, n)| n.parent == id).map(|x| x.0.clone()).collect();
            let mut v = json!({ "value": kids.iter().skip(from).take(st.page).map(|k| st.show(k)).collect::<Vec<_>>() });
            if kids.len() > from + st.page {
                v["@odata.nextLink"] = json!(st.next_link.clone().unwrap_or(format!("http://127.0.0.1:{port}{path}?$skiptoken={}", from + st.page)));
            }
            yes(200, v)
        }
        ("POST", "/children", Some(dir)) => {
            let name = v["name"].as_str().unwrap();
            if st.child(&dir, name).is_some() {
                return no(409, "nameAlreadyExists");
            }
            let id = st.id();
            st.nodes.insert(id.clone(), Node { parent: dir, name: name.into(), data: None, date: "2028-01-01T00:00:00Z".into(), shared: false });
            yes(201, st.show(&id))
        }
        ("GET", "/content", Some(id)) => {
            let to = st.download_link.clone().unwrap_or(format!("http://127.0.0.1:{port}/dl/{}", crate::webdav::encode(&id)));
            Reply { status: 302, headers: format!("Location: {to}\r\n"), body: vec![] }
        }
        ("PUT", "/content", _) => match st.store(&parent.unwrap(), &name, query["@microsoft.graph.conflictBehavior"] == "replace", body, "2030-01-01T00:00:00Z".into()) {
            Ok(v) => yes(201, v),
            Err(e) => e,
        },
        ("POST", "/createUploadSession", _) => {
            if st.full {
                return no(507, "quotaLimitReached");
            }
            let Some(parent) = parent else { return no(404, "itemNotFound") };
            let key = format!("/up/{}", st.id().replace('!', ""));
            let date = v["item"]["fileSystemInfo"]["lastModifiedDateTime"].as_str().unwrap_or("2030-01-01T00:00:00Z").into();
            st.uploads.insert(key.clone(), Upload { parent, name, replace: how(&v["item"]), size: 0, got: vec![], date });
            yes(200, json!({ "uploadUrl": format!("http://127.0.0.1:{port}{key}") }))
        }
        ("PATCH", "", Some(id)) => {
            let mut n = st.nodes[&id].clone();
            n.name = v["name"].as_str().unwrap_or(&n.name).into();
            n.parent = v["parentReference"]["id"].as_str().unwrap_or(&n.parent).into();
            n.date = v["fileSystemInfo"]["lastModifiedDateTime"].as_str().unwrap_or(&n.date).into();
            if st.child(&n.parent, &n.name).is_some_and(|x| x != id) {
                return no(409, "nameAlreadyExists");
            }
            st.nodes.insert(id.clone(), n);
            yes(200, st.show(&id))
        }
        ("DELETE", "", Some(id)) => {
            st.delete(&id);
            Reply { status: 204, headers: String::new(), body: vec![] }
        }
        _ => no(404, "itemNotFound"),
    }
}
