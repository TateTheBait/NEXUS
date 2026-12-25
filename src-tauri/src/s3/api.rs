//! The S3 protocol: signed requests (AWS Signature Version 4) and the XML answers.
//!
//! The secret key never leaves this PC; it only signs. Every request's contents are part of
//! its signature, so a server refuses anything that was damaged on the way.

use crate::web::{Answer, Http};
use sha2::{Digest, Sha256};
use std::io::{self, ErrorKind as K, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zeroize::Zeroizing;

/// Longest XML answer read.
const ANSWER_LIMIT: u64 = 32 << 20;

// ---- Signing --------------------------------------------------------------------

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hmac(key: &[u8], data: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut block = Zeroizing::new([0u8; 64]);
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let pad = |x: u8| Zeroizing::new(block.map(|b| b ^ x));
    let inner = Sha256::new().chain_update(pad(0x36).as_slice()).chain_update(data).finalize();
    Zeroizing::new(Sha256::new().chain_update(pad(0x5c).as_slice()).chain_update(inner).finalize().into())
}

pub struct Keys {
    pub id: String,
    pub secret: Zeroizing<String>,
}

/// The Authorization header. `headers` must include `host` and every `x-amz-` header, and
/// `query` is in the form it is sent. `date` is `YYYYMMDDTHHMMSSZ`.
#[allow(clippy::too_many_arguments)] // They are the parts of the signature.
pub fn sign(keys: &Keys, region: &str, method: &str, path: &str, query: &str, headers: &[(&str, &str)], body_hash: &str, date: &str) -> String {
    let mut h: Vec<(String, String)> = headers.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.split_whitespace().collect::<Vec<_>>().join(" "))).collect();
    h.sort();
    let names = h.iter().map(|x| x.0.as_str()).collect::<Vec<_>>().join(";");
    let lines: String = h.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let request = format!("{method}\n{path}\n{query}\n{lines}\n{names}\n{body_hash}");
    let day = &date[..8];
    let scope = format!("{day}/{region}/s3/aws4_request");
    let text = format!("AWS4-HMAC-SHA256\n{date}\n{scope}\n{}", hex(&Sha256::digest(request)));
    let first = Zeroizing::new(format!("AWS4{}", keys.secret.as_str()));
    let mut k = hmac(first.as_bytes(), day.as_bytes());
    for part in [region, "s3", "aws4_request"] {
        k = hmac(k.as_slice(), part.as_bytes());
    }
    format!("AWS4-HMAC-SHA256 Credential={}/{scope},SignedHeaders={names},Signature={}", keys.id, hex(hmac(k.as_slice(), text.as_bytes()).as_slice()))
}

fn now() -> String {
    let s = crate::ftp::listing::stamp(crate::transfer::vfs::ms(std::time::SystemTime::now()).unwrap_or(0));
    format!("{}T{}Z", &s[..8], &s[8..])
}

/// The region in a server's name, as the providers write them. A wrong guess is corrected
/// by the server's first answer.
pub fn region_of(host: &str) -> String {
    let h = host.to_ascii_lowercase();
    if h.ends_with(".r2.cloudflarestorage.com") {
        return "auto".into();
    }
    if let Some(r) = h.strip_suffix(".digitaloceanspaces.com") {
        return r.rsplit('.').next().unwrap_or(r).into();
    }
    let mut p = h.split('.').skip_while(|x| *x != "s3" && !x.starts_with("s3-fips"));
    p.next();
    match p.find(|x| *x != "dualstack") {
        Some(r) if r.contains('-') && r.parse::<std::net::Ipv4Addr>().is_err() => r.into(),
        _ => "us-east-1".into(),
    }
}

// ---- XML --------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct Node {
    pub name: String,
    pub text: String,
    pub kids: Vec<Node>,
}

impl Node {
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.kids.iter().filter(move |k| k.name == name)
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.kids.iter().find(|k| k.name == name).map(|k| k.text.as_str())
    }
}

pub fn parse_xml(xml: &str) -> io::Result<Node> {
    use quick_xml::events::Event;
    let bad = || io::Error::new(K::InvalidData, "The server's answer could not be read");
    let mut r = quick_xml::Reader::from_str(xml);
    let mut open = vec![Node::default()];
    loop {
        match r.read_event().map_err(|_| bad())? {
            Event::Start(e) => {
                if open.len() > 32 {
                    return Err(bad());
                }
                open.push(Node { name: e.local_name().into_inner().to_string(), ..Node::default() });
            }
            Event::Empty(e) => {
                let name = e.local_name().into_inner().to_string();
                open.last_mut().ok_or_else(bad)?.kids.push(Node { name, ..Node::default() });
            }
            Event::Text(t) => open.last_mut().ok_or_else(bad)?.text.push_str(&t.xml10_content()),
            Event::CData(t) => open.last_mut().ok_or_else(bad)?.text.push_str(&t.into_inner()),
            Event::GeneralRef(g) => {
                let c = if g.is_char_ref() { g.resolve_char_ref().ok().flatten() } else { crate::office::entity(&g.xml10_content()) };
                open.last_mut().ok_or_else(bad)?.text.extend(c);
            }
            Event::End(_) => {
                let n = open.pop().ok_or_else(bad)?;
                open.last_mut().ok_or_else(bad)?.kids.push(n);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    // Not cut off, and exactly one document.
    if open.len() != 1 {
        return Err(bad());
    }
    open.pop().and_then(|mut n| n.kids.pop()).ok_or_else(bad)
}

pub fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

// ---- Refusals -----------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct Refusal {
    pub status: u16,
    pub code: String,
    pub region: Option<String>,
}

impl Refusal {
    fn read(a: Answer) -> Self {
        let status = a.status;
        let header = a.named("x-amz-bucket-region");
        // A HEAD request's refusal has no body.
        let x = a.text(1 << 20).ok().and_then(|t| parse_xml(&t).ok()).unwrap_or_default();
        let clean = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(60).collect::<String>();
        Self { status, code: clean(x.get("Code").unwrap_or("")), region: x.get("Region").map(clean).or(header).filter(|r| !r.is_empty()) }
    }

    /// The key itself was not accepted.
    pub fn bad_key(&self) -> bool {
        matches!(self.code.as_str(), "InvalidAccessKeyId" | "SignatureDoesNotMatch" | "InvalidAccessKey" | "Unauthorized" | "TokenRefreshRequired") || self.status == 401
    }

    pub fn error(&self) -> io::Error {
        let more = if self.code.is_empty() { format!("status {}", self.status) } else { self.code.clone() };
        let (kind, text) = match (self.code.as_str(), self.status) {
            _ if self.bad_key() => (K::PermissionDenied, "The server no longer accepts this access key. Disconnect and connect again".into()),
            ("RequestTimeTooSkewed", _) => (K::Other, "The server refused this because this PC's clock is wrong. Set the time in Windows and try again".into()),
            ("InvalidObjectState", _) => (K::PermissionDenied, "This object is archived. Restore it on the provider's website first".into()),
            ("NoSuchBucket", _) => (K::NotFound, "The bucket doesn't exist".into()),
            ("EntityTooLarge", _) => (K::FileTooLarge, "The file is larger than the server accepts".into()),
            ("QuotaExceeded" | "StorageQuotaExceeded", _) | (_, 507) => (K::StorageFull, "There is not enough space on the server".into()),
            ("PermanentRedirect", _) | (_, 301 | 307) => (
                K::Unsupported,
                match &self.region {
                    Some(r) => format!("The bucket is in another region ({r}); connect to that region's address"),
                    None => "The bucket belongs to another address of this provider".into(),
                },
            ),
            (_, 404) => (K::NotFound, "It no longer exists on the server".into()),
            (_, 403) => (K::PermissionDenied, format!("This access key may not do this ({more})")),
            (_, 409 | 412) => (K::AlreadyExists, "An item with this name already exists".into()),
            (_, 405 | 501) => (K::Unsupported, format!("The server doesn't offer this ({more})")),
            (_, 429 | 500 | 502 | 503 | 504) => (K::Other, format!("The server is busy or not available right now ({more})")),
            _ => (K::Other, format!("The server reported a problem ({more})")),
        };
        io::Error::new(kind, text)
    }
}

// ---- Requests -------------------------------------------------------------------------

/// Percent-encode everything except unreserved characters.
pub fn encode(s: &str) -> String {
    crate::webdav::encode(s)
}

/// `bucket` and `key` as a request's path.
pub fn target(bucket: &str, key: &str) -> String {
    let key = key.split('/').map(encode).collect::<Vec<_>>().join("/");
    match (bucket, key.as_str()) {
        ("", _) => "/".into(),
        (b, "") => format!("/{}", encode(b)),
        (b, k) => format!("/{}/{k}", encode(b)),
    }
}

pub struct Client {
    pub http: Arc<Http>,
    /// As the Host header has it.
    pub host: String,
    pub keys: Keys,
    pub region: Mutex<String>,
}

pub struct Request<'a> {
    pub method: &'a str,
    pub target: String,
    pub query: &'a [(&'a str, &'a str)],
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a [u8],
}

impl Client {
    fn once(&self, r: &Request, query: &str) -> io::Result<Answer> {
        let date = now();
        let hash = hex(&Sha256::digest(r.body));
        let mut headers = vec![("x-amz-content-sha256", hash.as_str()), ("x-amz-date", date.as_str())];
        headers.extend_from_slice(r.headers);
        let mut signed = headers.clone();
        signed.push(("host", &self.host));
        let auth = sign(&self.keys, &self.region.lock().unwrap(), r.method, &r.target, query, &signed, &hash, &date);
        headers.push(("Authorization", &auth));
        let wire = if query.is_empty() { r.target.clone() } else { format!("{}?{query}", r.target) };
        if r.method != "PUT" || r.body.is_empty() {
            return self.http.call(r.method, &wire, &headers, r.body);
        }
        // In pieces, so a slow line isn't mistaken for a dead one.
        let mut up = self.http.upload(&wire, r.body.len() as u64, &headers)?;
        for piece in r.body.chunks(64 << 10) {
            if let Err(e) = up.write_all(piece) {
                // The server may have broken off with a reason.
                return up.refused().filter(|a| a.status >= 300).ok_or(e);
            }
        }
        up.answer()
    }

    /// Send a request, again if the server is busy or a connection broke, and once more if it
    /// names another region. `Ok(Err(..))` is the server's refusal.
    pub fn send(&self, r: &Request) -> io::Result<Result<Answer, Refusal>> {
        let mut q: Vec<(String, String)> = r.query.iter().map(|(k, v)| (encode(k), encode(v))).collect();
        q.sort();
        let query = q.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
        // Asking again could answer "already exists" about our own first attempt.
        let repeatable = r.method != "POST" && !r.headers.iter().any(|h| h.0 == "If-None-Match");
        let mut region_fixed = false;
        let mut tries = 0;
        loop {
            tries += 1;
            let wait = Duration::from_millis(400 * tries * tries);
            let refusal = match self.once(r, &query) {
                Ok(a) if (200..300).contains(&a.status) => return Ok(Ok(a)),
                Ok(a) => Refusal::read(a),
                Err(e) if repeatable && tries < 3 && e.kind() == K::ConnectionAborted && !crate::web::is_certificate(&e) => {
                    std::thread::sleep(wait);
                    continue;
                }
                Err(e) => return Err(e),
            };
            if let (false, Some(right), 400 | 403) = (region_fixed, &refusal.region, refusal.status) {
                let mut mine = self.region.lock().unwrap();
                if *mine != *right {
                    *mine = right.clone();
                    region_fixed = true;
                    continue;
                }
            }
            if tries < 3 && matches!(refusal.status, 429 | 500 | 502 | 503 | 504) {
                std::thread::sleep(wait);
                continue;
            }
            return Ok(Err(refusal));
        }
    }

    pub fn ask(&self, r: &Request) -> io::Result<Answer> {
        self.send(r)?.map_err(|x| x.error())
    }

    /// A request answered with XML. Some of them report failure with status 200.
    pub fn ask_xml(&self, r: &Request) -> io::Result<Node> {
        let x = parse_xml(&self.ask(r)?.text(ANSWER_LIMIT)?)?;
        if x.name == "Error" {
            return Err(Refusal { status: 500, code: x.get("Code").unwrap_or("").chars().take(60).collect(), region: None }.error());
        }
        Ok(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The examples in Amazon's documentation of Signature Version 4.
    #[test]
    fn signs_like_the_documentation() {
        let keys = Keys { id: "AKIAIOSFODNN7EXAMPLE".into(), secret: Zeroizing::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into()) };
        let empty = hex(&Sha256::digest(b""));
        let date = "20130524T000000Z";
        let base = [("Host", "examplebucket.s3.amazonaws.com"), ("x-amz-content-sha256", empty.as_str()), ("x-amz-date", date)];
        let mut with_range = base.to_vec();
        with_range.push(("Range", "bytes=0-9"));
        let get = sign(&keys, "us-east-1", "GET", "/test.txt", "", &with_range, &empty, date);
        assert!(get.ends_with("SignedHeaders=host;range;x-amz-content-sha256;x-amz-date,Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"), "{get}");
        let list = sign(&keys, "us-east-1", "GET", "/", "max-keys=2&prefix=J", &base, &empty, date);
        assert!(list.ends_with("Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"), "{list}");
    }

    #[test]
    fn regions_are_read_from_the_address() {
        for (host, region) in [
            ("s3.eu-central-1.amazonaws.com", "eu-central-1"),
            ("s3.amazonaws.com", "us-east-1"),
            ("s3.dualstack.us-west-2.amazonaws.com", "us-west-2"),
            ("s3.us-east-005.backblazeb2.com", "us-east-005"),
            ("abc123.r2.cloudflarestorage.com", "auto"),
            ("abc123.eu.r2.cloudflarestorage.com", "auto"),
            ("nyc3.digitaloceanspaces.com", "nyc3"),
            ("s3.example.com", "us-east-1"),
            ("192.168.1.20", "us-east-1"),
            ("nas", "us-east-1"),
        ] {
            assert_eq!(region_of(host), region, "{host}");
        }
    }

    #[test]
    fn xml() {
        let n = parse_xml("<?xml version=\"1.0\"?><A xmlns=\"x\"><B>1 &lt; 2 &#x41;</B><B/><C><D>x</D></C></A>").unwrap();
        assert_eq!((n.name.as_str(), n.get("B"), n.all("B").count()), ("A", Some("1 < 2 A"), 2));
        assert!(parse_xml("<A><B>").is_err());
        assert!(parse_xml("").is_err());
        assert!(parse_xml(&"<a>".repeat(1000)).is_err());
    }
}
