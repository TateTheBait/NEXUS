//! A stand-in for Dropbox on localhost, in memory.

use super::hash::ContentHash;
use crate::oauth::App;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use tauri::Url;

#[derive(Clone)]
pub struct Node {
    pub id: String,
    /// The whole path, as written.
    pub path: String,
    /// `None` for folders.
    pub data: Option<Vec<u8>>,
    pub date: String,
    rev: String,
    /// More to say about it.
    pub more: Value,
}

#[derive(Default)]
pub struct State {
    /// By path in lower case.
    pub nodes: BTreeMap<String, Node>,
    pub bin: Vec<Node>,
    pub sessions: HashMap<String, Vec<u8>>,
    pub challenge: String,
    access: String,
    refresh: String,
    count: u64,
    /// Refuse this many requests, as too many, or as too many changes.
    pub busy: u32,
    pub too_many_writes: u32,
    /// Take this many bytes of the next upload request, then break the connection.
    pub cut_upload: Option<usize>,
    /// Do the next upload request, then break the connection instead of answering.
    pub lose_answer: bool,
    pub cut_download: usize,
    pub damage: bool,
    pub full: bool,
    pub page: usize,
    pub log: Vec<String>,
}

impl State {
    fn next(&mut self) -> u64 {
        self.count += 1;
        self.count
    }
    pub fn put(&mut self, path: &str, data: Option<&[u8]>) -> &mut Node {
        self.parents(path);
        self.store(path, data.map(Into::into), "2028-02-29T10:20:30Z".into())
    }
    fn parents(&mut self, path: &str) {
        let dir = path.rsplit_once('/').unwrap().0;
        if !dir.is_empty() && !self.nodes.contains_key(&dir.to_lowercase()) {
            self.put(dir, None);
        }
    }
    fn store(&mut self, path: &str, data: Option<Vec<u8>>, date: String) -> &mut Node {
        let key = path.to_lowercase();
        let id = self.nodes.get(&key).map(|n| n.id.clone()).unwrap_or(format!("id:ü{}", self.next()));
        let rev = format!("{:09x}", self.next());
        self.nodes.insert(key.clone(), Node { id, path: path.into(), data, date, rev, more: json!({}) });
        self.nodes.get_mut(&key).unwrap()
    }
    pub fn data(&self, path: &str) -> Option<Vec<u8>> {
        self.nodes.get(&path.to_lowercase())?.data.clone()
    }
    pub fn expire(&mut self, all: bool) {
        self.access = "none".into();
        if all {
            self.refresh = "none".into();
        }
    }
    /// A path or an id, as the key.
    fn key(&self, p: &str) -> Option<String> {
        if p.starts_with("id:") {
            return self.nodes.iter().find(|n| n.1.id == p).map(|n| n.0.clone());
        }
        assert!(p.starts_with('/') && !p.ends_with('/'), "not a path: {p}");
        Some(p.to_lowercase()).filter(|k| self.nodes.contains_key(k))
    }
    fn show(&self, key: &str, tag: bool) -> Value {
        let n = &self.nodes[key];
        let mut v = json!({ "id": n.id, "name": n.path.rsplit('/').next(), "path_lower": key, "path_display": n.path });
        if let Some(d) = &n.data {
            v["size"] = json!(d.len());
            v["client_modified"] = json!(n.date);
            v["server_modified"] = json!("2030-01-01T00:00:00Z");
            v["rev"] = json!(n.rev);
            v["content_hash"] = json!(ContentHash::of(d));
        }
        if tag {
            v[".tag"] = json!(if n.data.is_some() { "file" } else { "folder" });
        }
        for (k, x) in n.more.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }
    fn commit(&mut self, c: &Value, mut data: Vec<u8>) -> Reply {
        let path = c["path"].as_str().unwrap();
        assert!(c["autorename"] == json!(false) && c["strict_conflict"] == json!(true));
        if self.full {
            return no("path/insufficient_space");
        }
        let there = self.nodes.get(&path.to_lowercase());
        let ok = match (there, &c["mode"]) {
            (None, m) => m == "add",
            (Some(n), m) => n.data.is_some() && m[".tag"] == "update" && m["update"] == json!(n.rev),
        };
        if !ok {
            return no("path/conflict/file");
        }
        if self.damage {
            data[0] ^= 1;
        }
        self.parents(path);
        self.store(path, Some(data), c["client_modified"].as_str().unwrap_or("2030-01-01T00:00:00Z").into());
        yes(self.show(&path.to_lowercase(), false))
    }
}

pub struct TestServer {
    pub port: u16,
    pub state: Arc<Mutex<State>>,
}

pub fn start() -> TestServer {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(State { refresh: "first".into(), page: 2000, ..State::default() }));
    let st = state.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let st = st.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s);
                while serve(&mut r, &st).is_some() {}
            });
        }
    });
    TestServer { port, state }
}

impl TestServer {
    pub fn places(&self) -> super::Places {
        let url = |p: &str| Url::parse(&format!("http://127.0.0.1:{}{p}", self.port)).unwrap();
        super::Places { app: App { client_id: "the-app".into(), authorize: url("/authorize"), token: url("/oauth2/token"), ..super::places().app }, api: url(""), content: url("") }
    }
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
    pub fn data(&self, path: &str) -> Option<Vec<u8>> {
        self.state().data(path)
    }
    pub fn has(&self, path: &str) -> bool {
        self.state().nodes.contains_key(&path.to_lowercase())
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
fn no(code: &str) -> Reply {
    say(409, code, json!({}))
}
fn say(status: u16, code: &str, error: Value) -> Reply {
    Reply { status, headers: String::new(), body: json!({ "error_summary": format!("{code}/..."), "error": error }).to_string().into_bytes() }
}

fn serve(r: &mut BufReader<TcpStream>, state: &Mutex<State>) -> Option<()> {
    let mut line = String::new();
    if r.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let target = line.strip_prefix("POST ").expect("only POST").split(' ').next()?.to_string();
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
    let sends = target.starts_with("/2/files/upload") && length > 0;
    let cut = if sends { state.lock().unwrap().cut_upload.take() } else { None };
    let mut body = vec![0; cut.unwrap_or(length).min(length)];
    r.read_exact(&mut body).ok()?;
    let mut st = state.lock().unwrap();
    let a = answer(&mut st, &target, &headers, body, cut.is_some());
    let limit = if target.ends_with("/download") && st.cut_download > 0 { st.cut_download } else { usize::MAX };
    if cut.is_some() || (sends && std::mem::take(&mut st.lose_answer)) {
        let _ = r.get_ref().shutdown(std::net::Shutdown::Both);
        return None;
    }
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

fn answer(st: &mut State, target: &str, headers: &HashMap<String, String>, body: Vec<u8>, cut: bool) -> Reply {
    let get = |k: &str| headers.get(k).map(String::as_str);
    if target == "/oauth2/token" {
        let f: HashMap<String, String> = Url::parse(&format!("http://x/?{}", String::from_utf8(body).unwrap())).unwrap().query_pairs().into_owned().collect();
        assert_eq!(f["client_id"], "the-app");
        let renew = f["grant_type"] == "refresh_token";
        let ok = if renew { f["refresh_token"] == st.refresh } else { f["code"] == "abc" && base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(&f["code_verifier"])) == st.challenge };
        if !ok {
            return Reply { status: 400, ..yes(json!({ "error": "invalid_grant", "error_description": "words" })) };
        }
        st.access = format!("sl.{}", st.next());
        // Dropbox gives a refresh token once and doesn't replace it.
        let mut v = json!({ "token_type": "bearer", "expires_in": 14400, "access_token": st.access });
        if !renew {
            v["refresh_token"] = json!(st.refresh);
        }
        return yes(v);
    }
    let route = target.strip_prefix("/2/").unwrap();
    st.log.push(route.into());
    if get("authorization") != Some(&format!("Bearer {}", st.access)) {
        return say(401, "expired_access_token", json!({}));
    }
    if st.busy > 0 {
        st.busy -= 1;
        return Reply { headers: "Retry-After: 1\r\n".into(), ..say(429, "too_many_requests", json!({})) };
    }
    let content = route.starts_with("files/upload") || route == "files/download";
    let arg: Value = if content {
        assert_eq!(get("content-type"), (route != "files/download").then_some("application/octet-stream"));
        let a = get("dropbox-api-arg").unwrap();
        assert!(a.is_ascii());
        serde_json::from_str(a).unwrap()
    } else {
        assert_eq!(get("content-type"), Some("application/json"));
        serde_json::from_slice(&body).unwrap()
    };
    if let (Some(h), false) = (arg["content_hash"].as_str(), cut) {
        assert_eq!(h, ContentHash::of(&body));
    }
    let writes = ["files/create_folder_v2", "files/move_v2", "files/delete_v2", "files/upload", "files/upload_session/finish"].contains(&route);
    if writes && st.too_many_writes > 0 {
        st.too_many_writes -= 1;
        return Reply { status: 429, ..no("too_many_write_operations") };
    }
    let path = arg["path"].as_str().unwrap_or("").to_string();
    match route {
        "users/get_current_account" => yes(json!({ "account_id": "dbid:1", "email": "me@example.com", "name": { "display_name": "Me" } })),
        "users/get_space_usage" => yes(json!({ "used": 750, "allocation": { ".tag": "individual", "allocated": 1000 } })),
        "files/get_metadata" => {
            assert!(!path.is_empty(), "the top has no metadata");
            st.key(&path).map_or(no("path/not_found"), |k| yes(st.show(&k, true)))
        }
        "files/list_folder" | "files/list_folder/continue" => {
            let (dir, from) = match arg["cursor"].as_str() {
                Some(c) => c.split_once('|').map(|(d, n)| (d.to_string(), n.parse().unwrap())).unwrap(),
                None if path.is_empty() => (String::new(), 0),
                None => match st.key(&path) {
                    None => return no("path/not_found"),
                    Some(k) if st.nodes[&k].data.is_some() => return no("path/not_folder"),
                    Some(k) => (k, 0),
                },
            };
            let kids: Vec<_> = st.nodes.keys().filter(|k| k.rsplit_once('/').unwrap().0 == dir).collect();
            let page: Vec<_> = kids.iter().skip(from).take(st.page).map(|k| st.show(k, true)).collect();
            yes(json!({ "entries": page, "has_more": kids.len() > from + st.page, "cursor": format!("{dir}|{}", from + st.page) }))
        }
        "files/create_folder_v2" => {
            if let Some(k) = st.key(&path) {
                return no(if st.nodes[&k].data.is_some() { "path/conflict/file" } else { "path/conflict/folder" });
            }
            st.put(&path, None);
            yes(json!({ "metadata": st.show(&path.to_lowercase(), false) }))
        }
        "files/move_v2" => {
            let to = arg["to_path"].as_str().unwrap();
            let Some(from) = st.key(arg["from_path"].as_str().unwrap()) else { return no("from_lookup/not_found") };
            if st.key(to).is_some() {
                // Also for only another case.
                return no("to/conflict/file");
            }
            if to.to_lowercase().starts_with(&format!("{from}/")) {
                return no("cant_move_folder_into_itself");
            }
            let moved: Vec<_> = st.nodes.keys().filter(|k| **k == from || k.starts_with(&format!("{from}/"))).cloned().collect();
            for k in moved {
                let mut n = st.nodes.remove(&k).unwrap();
                n.path = format!("{to}{}", &n.path[from.len()..]);
                st.nodes.insert(n.path.to_lowercase(), n);
            }
            yes(json!({ "metadata": st.show(&to.to_lowercase(), false) }))
        }
        "files/delete_v2" => {
            let Some(key) = st.key(&path) else { return no("path_lookup/not_found") };
            if arg["parent_rev"].as_str().is_some_and(|r| r != st.nodes[&key].rev) {
                return no("path_write/conflict/file");
            }
            let gone: Vec<_> = st.nodes.keys().filter(|k| **k == key || k.starts_with(&format!("{key}/"))).cloned().collect();
            for k in gone {
                let n = st.nodes.remove(&k).unwrap();
                st.bin.push(n);
            }
            yes(json!({ "metadata": {} }))
        }
        "files/download" => {
            let Some(key) = st.key(&path) else { return no("path/not_found") };
            let data = st.nodes[&key].data.clone().unwrap();
            match get("range").and_then(|r| r.strip_prefix("bytes=")?.strip_suffix('-')?.parse::<usize>().ok()) {
                Some(at) if at >= data.len() => Reply { status: 416, headers: String::new(), body: vec![] },
                Some(at) => Reply { status: 206, headers: format!("Content-Range: bytes {at}-{}/{}\r\n", data.len() - 1, data.len()), body: data[at..].into() },
                None => Reply { status: 200, headers: String::new(), body: data },
            }
        }
        // A request that breaks off changes nothing here.
        "files/upload" if cut => no("cut"),
        "files/upload" => st.commit(&arg, body),
        "files/upload_session/start" => {
            let id = format!("s{}", st.next());
            st.sessions.insert(id.clone(), body);
            yes(json!({ "session_id": id }))
        }
        "files/upload_session/append_v2" | "files/upload_session/finish" => {
            let finish = route.ends_with("finish");
            let id = arg["cursor"]["session_id"].as_str().unwrap().to_string();
            let Some(got) = st.sessions.get_mut(&id) else { return no(if finish { "lookup_failed/not_found" } else { "not_found" }) };
            if arg["cursor"]["offset"].as_u64() != Some(got.len() as u64) {
                let e = json!({ ".tag": "incorrect_offset", "correct_offset": got.len() });
                return if finish { say(409, "lookup_failed/incorrect_offset", json!({ ".tag": "lookup_failed", "lookup_failed": e })) } else { say(409, "incorrect_offset", e) };
            }
            got.extend(body);
            if !finish || cut {
                return yes(Value::Null);
            }
            let data = got.clone();
            let r = st.commit(&arg["commit"], data);
            if r.status == 200 {
                st.sessions.remove(&id);
            }
            r
        }
        _ => panic!("unknown route {route}"),
    }
}
