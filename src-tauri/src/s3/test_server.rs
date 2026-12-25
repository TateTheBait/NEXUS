//! A small S3 server on localhost, in memory, for the tests. Every request's signature and
//! contents are checked as a real server would.

use super::api::{hex, parse_xml, sign, Keys};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

pub const KEY: &str = "TESTKEYID";
pub const SECRET: &str = "test/secret+key";

type Parts = BTreeMap<u32, Vec<u8>>;

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Object {
    pub data: Vec<u8>,
    pub kind: String,
    pub mtime: Option<String>,
}

pub struct Behaviour {
    pub buckets: Mutex<BTreeMap<String, BTreeMap<String, Object>>>,
    /// Uploads in parts that are neither finished nor given up.
    pub open: Mutex<HashMap<String, (Object, Parts)>>,
    next: AtomicU64,
    pub region: Mutex<String>,
    /// Refuse to list the buckets, as keys for one bucket do.
    pub one_bucket: AtomicBool,
    /// Don't know If-None-Match.
    pub simple: AtomicBool,
    /// Answer this many requests with 503 first.
    pub busy: AtomicU64,
    /// Refuse to store parts after this one, if not 0.
    pub parts_until: AtomicU64,
    /// Fail to put parts together, with status 200.
    pub cannot_finish: AtomicBool,
    /// Refuse copies after this many, if not 0.
    pub copies_until: AtomicU64,
    copies: AtomicU64,
    pub cut_download: AtomicU64,
    pub page: AtomicU64,
    pub web_page: AtomicBool,
    /// The slash at the end of a name is lost, as with rclone.
    pub no_folders: AtomicBool,
    /// A folder's own object isn't in its listing, can't be copied, and stays when it is deleted
    /// together with others although the answer says otherwise, as with SeaweedFS.
    pub shy_folders: AtomicBool,
    /// Keys that may not be deleted.
    pub locked: Mutex<BTreeSet<String>>,
    /// "METHOD target" of every request.
    pub log: Mutex<Vec<String>>,
}

pub struct TestServer {
    pub port: u16,
    pub how: Arc<Behaviour>,
}

impl TestServer {
    pub fn put(&self, bucket: &str, key: &str, data: &[u8]) {
        self.how.buckets.lock().unwrap().entry(bucket.into()).or_default().insert(key.into(), Object { data: data.into(), ..Object::default() });
    }
    pub fn get(&self, bucket: &str, key: &str) -> Option<Object> {
        self.how.buckets.lock().unwrap()[bucket].get(key).cloned()
    }
    pub fn keys(&self, bucket: &str) -> Vec<String> {
        self.how.buckets.lock().unwrap()[bucket].keys().cloned().collect()
    }
}

pub fn start() -> TestServer {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let how = Arc::new(Behaviour {
        buckets: Mutex::new(BTreeMap::from([("files".into(), BTreeMap::new())])),
        open: Default::default(),
        next: AtomicU64::new(1),
        region: Mutex::new("us-east-1".into()),
        one_bucket: Default::default(),
        simple: Default::default(),
        busy: Default::default(),
        parts_until: Default::default(),
        cannot_finish: Default::default(),
        copies_until: Default::default(),
        copies: Default::default(),
        cut_download: Default::default(),
        page: AtomicU64::new(1000),
        web_page: Default::default(),
        no_folders: Default::default(),
        shy_folders: Default::default(),
        locked: Default::default(),
        log: Default::default(),
    });
    let h = how.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let h = h.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s);
                while serve(&mut r, &h).is_some() {}
            });
        }
    });
    TestServer { port, how }
}

fn dec(s: &str) -> String {
    crate::webdav::decode(s).unwrap()
}
fn enc(s: &str) -> String {
    super::encode(s).replace("%2F", "/").replace("%20", "+")
}

struct Reply {
    status: u16,
    headers: String,
    body: Vec<u8>,
}
fn ok(body: String) -> Reply {
    Reply { status: 200, headers: String::new(), body: body.into_bytes() }
}
fn no(status: u16, code: &str) -> Reply {
    Reply { status, headers: String::new(), body: format!("<?xml version=\"1.0\"?><Error><Code>{code}</Code><Message>words from the server</Message></Error>").into_bytes() }
}

fn serve(r: &mut BufReader<TcpStream>, how: &Behaviour) -> Option<()> {
    let mut line = String::new();
    if r.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut w = line.split_whitespace();
    let (method, wire) = (w.next()?.to_string(), w.next()?.to_string());
    let mut headers = HashMap::new();
    loop {
        let mut l = String::new();
        r.read_line(&mut l).ok()?;
        match l.trim_end().split_once(": ") {
            Some((k, v)) => headers.insert(k.to_ascii_lowercase(), v.to_string()),
            None => break,
        };
    }
    let mut body = vec![0; headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0)];
    r.read_exact(&mut body).ok()?;
    how.log.lock().unwrap().push(format!("{method} {wire}"));

    let a = answer(&method, &wire, &headers, &body, how);
    let mut out = r.get_ref().try_clone().ok()?;
    let _ = out.write_all(format!("HTTP/1.1 {} X\r\n{}Content-Length: {}\r\n\r\n", a.status, a.headers, a.body.len()).as_bytes());
    if method == "HEAD" {
        return Some(());
    }
    let cut = how.cut_download.load(Ordering::SeqCst) as usize;
    if cut > 0 && a.body.len() > cut {
        let _ = out.write_all(&a.body[..cut]);
        let _ = out.shutdown(std::net::Shutdown::Both);
        return None;
    }
    out.write_all(&a.body).ok()
}

fn answer(method: &str, wire: &str, headers: &HashMap<String, String>, body: &[u8], how: &Behaviour) -> Reply {
    let get = |k: &str| headers.get(k).map(String::as_str);
    if how.web_page.load(Ordering::SeqCst) {
        return ok("<html><body>Welcome</body></html>".into());
    }
    let (path, query) = wire.split_once('?').unwrap_or((wire, ""));

    // Who is asking, and is it what they signed?
    let Some(auth) = get("authorization") else { return no(403, "AccessDenied") };
    let part = |name: &str| auth.split([' ', ',']).find_map(|p| p.strip_prefix(name)).unwrap_or("");
    let scope: Vec<_> = part("Credential=").split('/').collect();
    if scope[0] != KEY {
        return no(403, "InvalidAccessKeyId");
    }
    let region = how.region.lock().unwrap().clone();
    if scope[2] != region {
        let mut e = no(400, "AuthorizationHeaderMalformed");
        e.body = format!("<Error><Code>AuthorizationHeaderMalformed</Code><Region>{region}</Region></Error>").into_bytes();
        return e;
    }
    let names: Vec<_> = part("SignedHeaders=").split(';').collect();
    if !names.contains(&"host") || headers.keys().any(|h| h.starts_with("x-amz-") && !names.contains(&h.as_str())) {
        return no(403, "AccessDenied");
    }
    let hash = hex(&Sha256::digest(body));
    if get("x-amz-content-sha256") != Some(&hash) {
        return no(400, "XAmzContentSHA256Mismatch");
    }
    let signed: Vec<_> = names.iter().map(|n| (*n, get(n).unwrap_or(""))).collect();
    let keys = Keys { id: KEY.into(), secret: Zeroizing::new(SECRET.into()) };
    if sign(&keys, &region, method, path, query, &signed, &hash, get("x-amz-date").unwrap_or("20000101T000000Z")) != auth {
        return no(403, "SignatureDoesNotMatch");
    }
    if how.busy.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
        return no(503, "SlowDown");
    }

    let q: HashMap<String, String> = query.split('&').filter(|x| !x.is_empty()).map(|x| x.split_once('=').unwrap_or((x, ""))).map(|(k, v)| (dec(k), dec(v))).collect();
    let q = |k: &str| q.get(k).map(String::as_str);
    let full = dec(path);
    let (bucket, key) = super::split(&full);
    let key = if full.ends_with('/') && !key.is_empty() { format!("{key}/") } else { key.to_string() };
    if bucket.is_empty() {
        if how.one_bucket.load(Ordering::SeqCst) {
            return no(403, "AccessDenied");
        }
        let all: String = how.buckets.lock().unwrap().keys().map(|b| format!("<Bucket><Name>{b}</Name><CreationDate>2020-01-02T03:04:05.000Z</CreationDate></Bucket>")).collect();
        return ok(format!("<ListAllMyBucketsResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Buckets>{all}</Buckets></ListAllMyBucketsResult>"));
    }
    let mut buckets = how.buckets.lock().unwrap();
    // What to copy from, before the bucket is borrowed for changes.
    let source = get("x-amz-copy-source").map(|s| {
        let s = dec(s);
        let (b, k) = super::split(&s);
        let k = if s.ends_with('/') { format!("{k}/") } else { k.to_string() };
        buckets.get(b).and_then(|x| x.get(&k)).cloned()
    });
    let Some(objects) = buckets.get_mut(bucket) else { return no(404, "NoSuchBucket") };

    if key.is_empty() {
        if method == "POST" && q("delete").is_some() {
            use base64::Engine;
            if get("content-md5") != Some(&base64::engine::general_purpose::STANDARD.encode(md5::compute(body).0)) {
                return no(400, "BadDigest");
            }
            let mut errors = String::new();
            for o in parse_xml(std::str::from_utf8(body).unwrap()).unwrap().all("Object") {
                let k = o.get("Key").unwrap();
                if how.locked.lock().unwrap().contains(k) {
                    errors += "<Error><Code>AccessDenied</Code></Error>";
                } else if !(k.ends_with('/') && how.shy_folders.load(Ordering::SeqCst)) {
                    objects.remove(k);
                }
            }
            return ok(format!("<DeleteResult>{errors}</DeleteResult>"));
        }
        if method != "GET" {
            return no(405, "MethodNotAllowed");
        }
        let prefix = q("prefix").unwrap_or("");
        let after = q("continuation-token").unwrap_or("").to_string();
        let most = q("max-keys").and_then(|m| m.parse().ok()).unwrap_or(1000u64).min(how.page.load(Ordering::SeqCst)) as usize;
        let (mut out, mut n, mut last, mut more) = (String::new(), 0, String::new(), false);
        for (k, o) in objects.iter().filter(|(k, _)| k.starts_with(prefix) && !(*k == prefix && how.shy_folders.load(Ordering::SeqCst))) {
            let folder = q("delimiter").and_then(|d| k[prefix.len()..].find(d)).map(|at| &k[..prefix.len() + at + 1]);
            let id = folder.unwrap_or(k);
            if id <= after.as_str() || id == last {
                continue;
            }
            if n == most {
                more = true;
                break;
            }
            n += 1;
            last = id.to_string();
            out += &match folder {
                Some(f) => format!("<CommonPrefixes><Prefix>{}</Prefix></CommonPrefixes>", enc(f)),
                None => format!("<Contents><Key>{}</Key><LastModified>2028-02-29T10:20:30.000Z</LastModified><Size>{}</Size></Contents>", enc(k), o.data.len()),
            };
        }
        let next = if more { format!("<NextContinuationToken>{}</NextContinuationToken>", super::escape_xml(&last)) } else { String::new() };
        return ok(format!("<?xml version=\"1.0\"?><ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><EncodingType>url</EncodingType><IsTruncated>{more}</IsTruncated>{next}{out}</ListBucketResult>"));
    }

    let object = Object { data: vec![], kind: get("content-type").unwrap_or("").into(), mtime: get("x-amz-meta-mtime").map(Into::into) };
    if let (Some(h), true) = (get("if-none-match"), matches!(method, "PUT" | "POST")) {
        assert_eq!(h, "*");
        if how.simple.load(Ordering::SeqCst) {
            return no(501, "NotImplemented");
        }
        if objects.contains_key(&key) {
            return no(412, "PreconditionFailed");
        }
    }
    let etag = |d: &[u8]| format!("\"{:x}\"", md5::compute(d));
    match (method, q("uploadId")) {
        ("GET" | "HEAD", _) => {
            let Some(o) = objects.get(&key) else { return no(404, "NoSuchKey") };
            let mut h = format!("Last-Modified: Tue, 29 Feb 2028 10:20:30 GMT\r\nContent-Type: {}\r\n", if o.kind.is_empty() { "binary/octet-stream" } else { &o.kind });
            if let Some(m) = &o.mtime {
                h += &format!("x-amz-meta-mtime: {m}\r\n");
            }
            match get("range").and_then(|r| r.strip_prefix("bytes=")?.strip_suffix('-')?.parse::<usize>().ok()) {
                Some(at) if at >= o.data.len() => no(416, "InvalidRange"),
                Some(at) => Reply { status: 206, headers: format!("{h}Content-Range: bytes {at}-{}/{}\r\n", o.data.len() - 1, o.data.len()), body: o.data[at..].into() },
                None => Reply { status: 200, headers: h, body: o.data.clone() },
            }
        }
        ("POST", None) if q("uploads").is_some() => {
            let id = format!("up+/{}", how.next.fetch_add(1, Ordering::SeqCst));
            how.open.lock().unwrap().insert(id.clone(), (object, BTreeMap::new()));
            ok(format!("<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>"))
        }
        ("PUT", Some(u)) => {
            let mut open = how.open.lock().unwrap();
            let Some((_, parts)) = open.get_mut(u) else { return no(404, "NoSuchUpload") };
            let n: u32 = q("partNumber").unwrap().parse().unwrap();
            let until = how.parts_until.load(Ordering::SeqCst);
            if until > 0 && n as u64 > until {
                return no(507, "QuotaExceeded");
            }
            match source {
                Some(Some(o)) => {
                    let (a, b) = get("x-amz-copy-source-range").unwrap().strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                    let piece = o.data[a.parse().unwrap()..=b.parse().unwrap()].to_vec();
                    let t = etag(&piece);
                    parts.insert(n, piece);
                    ok(format!("<CopyPartResult><ETag>{}</ETag></CopyPartResult>", t.replace('"', "&quot;")))
                }
                Some(None) => no(404, "NoSuchKey"),
                None => {
                    parts.insert(n, body.into());
                    Reply { status: 200, headers: format!("ETag: {}\r\n", etag(body)), body: vec![] }
                }
            }
        }
        ("POST", Some(u)) => {
            if how.cannot_finish.load(Ordering::SeqCst) {
                return ok("<Error><Code>InternalError</Code></Error>".into());
            }
            let Some((mut o, parts)) = how.open.lock().unwrap().remove(u) else { return no(404, "NoSuchUpload") };
            let x = parse_xml(std::str::from_utf8(body).unwrap()).unwrap();
            let named: Vec<_> = x.all("Part").map(|p| (p.get("PartNumber").unwrap().parse::<u32>().unwrap(), p.get("ETag").unwrap().to_string())).collect();
            let count = parts.len();
            if named != parts.iter().map(|(n, d)| (*n, etag(d))).collect::<Vec<_>>() || parts.values().take(count - 1).any(|p| p.len() < 5 << 20) {
                return no(400, "InvalidPart");
            }
            o.data = parts.into_values().flatten().collect();
            objects.insert(key, o);
            ok("<CompleteMultipartUploadResult><ETag>x</ETag></CompleteMultipartUploadResult>".into())
        }
        ("DELETE", Some(u)) => {
            how.open.lock().unwrap().remove(u);
            Reply { status: 204, headers: String::new(), body: vec![] }
        }
        ("PUT", None) => match source {
            Some(Some(_)) if key.ends_with('/') && how.shy_folders.load(Ordering::SeqCst) => no(400, "InvalidRequest"),
            Some(Some(o)) => {
                let until = how.copies_until.load(Ordering::SeqCst);
                if until > 0 && how.copies.fetch_add(1, Ordering::SeqCst) >= until {
                    return no(403, "AccessDenied");
                }
                objects.insert(key, o);
                ok("<CopyObjectResult><ETag>\"x\"</ETag></CopyObjectResult>".into())
            }
            Some(None) => no(404, "NoSuchKey"),
            None => {
                let key = if how.no_folders.load(Ordering::SeqCst) { key.trim_end_matches('/').to_string() } else { key };
                objects.insert(key, Object { data: body.into(), ..object });
                Reply { status: 200, headers: "ETag: \"x\"\r\n".into(), body: vec![] }
            }
        },
        ("DELETE", None) => {
            if how.locked.lock().unwrap().contains(&key) {
                return no(403, "AccessDenied");
            }
            objects.remove(&key);
            Reply { status: 204, headers: String::new(), body: vec![] }
        }
        _ => no(405, "MethodNotAllowed"),
    }
}
