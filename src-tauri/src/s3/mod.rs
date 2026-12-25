//! S3-compatible storage: Amazon S3, Cloudflare R2, Backblaze B2, MinIO and others.
//!
//! Paths are `/bucket/key`. There are no real folders: a "folder" is what the keys in front
//! of a slash have in common, so it exists while something is in it. An empty one is kept by
//! an object named `folder/`, as the providers' own websites do it.
//!
//! An upload is held open under its real name and finished only when the transfer engine
//! renames the temporary file into place. No temporary objects are ever stored: buckets that
//! keep old versions would keep, and charge for, every one of them.

mod api;
pub use api::hex;
#[cfg(test)]
mod test_server;
#[cfg(test)]
mod tests;

use crate::db::{AuthMethod, ConnectionProfile};
use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::ops::{DeleteFailure, DeleteReport};
use crate::providers::capabilities::{Capability, CapabilitySet, Support};
use crate::providers::{Entry, EntryKind, Listing, ProviderInfo, ProviderKind, StorageProvider};
use crate::server::{OpenError, Server};
use crate::sftp::provider::{base_name, join, normalize, parent, validate_name};
use crate::sftp::session::TestStep;
use crate::transfer::vfs::{VKind, VStat, VWrite, Vfs};
use crate::web::{is_certificate, Failure, Http};
use api::{encode, escape_xml, target, Client, Keys, Node, Refusal, Request};
use async_trait::async_trait;
use std::collections::HashMap;
use std::io::{self, ErrorKind as K, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tauri::Url;
use zeroize::Zeroizing;

/// Files up to this size go up in one request, larger ones in parts of at least this size.
const PART: u64 = 8 << 20;
/// The most parts S3 allows is 10,000.
const MOST_PARTS: u64 = 9_000;
/// Objects above this are copied within the server in pieces of this size.
const COPY_PART: u64 = if cfg!(test) { 6 << 20 } else { 512 << 20 };
const MOST_ITEMS: usize = 500_000;

pub struct S3Conn {
    /// `s3:<id>`
    pub pid: String,
    pub name: String,
    api: Client,
    start: String,
    /// The bucket the connection was set up for. Some keys can't list buckets.
    bucket: Option<String>,
    /// Uploads that arrived but don't have their name yet, by temporary path.
    held: Mutex<HashMap<String, Held>>,
}

pub fn provider_id(id: i64) -> String {
    format!("s3:{id}")
}

// ---- Address ----------------------------------------------------------------------

/// The server's address, and the bucket and folder if they were typed into it.
pub fn address(typed: &str) -> NexusResult<(Url, Option<String>)> {
    let bad = |m: &str| NexusError::new(ErrorKind::InvalidPath, m.to_string()).op("save_connection");
    let t = typed.trim();
    if t.is_empty() {
        return Err(bad("Enter the storage's endpoint address."));
    }
    let full = match t.split_once("://") {
        None => format!("https://{t}"),
        Some((s, _)) if s.eq_ignore_ascii_case("https") || s.eq_ignore_ascii_case("http") => t.to_string(),
        Some(_) => return Err(bad("An endpoint address starts with https://.")),
    };
    // The parser's own message is not shown: the address might contain a key.
    let mut url = Url::parse(&full).map_err(|_| bad("This is not a valid address. It looks like https://s3.eu-central-1.amazonaws.com."))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(bad("Enter the access key in its own boxes, not in the address."));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(bad("This is the address of a web page. Use the endpoint address, without a ? or #."));
    }
    if url.host_str().unwrap_or("").is_empty() {
        return Err(bad("The address has no server name."));
    }
    let path = crate::webdav::decode(url.path()).and_then(|p| normalize(&p).ok()).ok_or_else(|| bad("The bucket in the address can't be read."))?;
    url.set_path("/");
    Ok((url, (path != "/").then_some(path)))
}

/// What was typed as the bucket, as a path.
pub fn bucket_path(typed: &str) -> NexusResult<Option<String>> {
    let p = normalize(&format!("/{}", typed.trim().trim_start_matches('/')))?;
    Ok((p != "/").then_some(p))
}

pub fn validate(p: &ConnectionProfile) -> NexusResult<()> {
    let bad = |m: &str| Err(NexusError::new(ErrorKind::InvalidPath, m.to_string()).op("save_connection"));
    address(&p.host)?;
    if p.auth != AuthMethod::Password {
        return bad("S3 signs in with an access key.");
    }
    let id = p.username.trim();
    if id.is_empty() {
        return bad("Enter the access key ID.");
    }
    if !id.chars().all(|c| c.is_ascii_graphic() && c != '/' && c != ',') {
        return bad("The access key ID contains a character that keys don't have. Check that it was copied completely, and that it isn't the secret key.");
    }
    Ok(())
}

/// Bucket and key of a path. The key is empty for a bucket, both are for "/".
fn split(path: &str) -> (&str, &str) {
    let p = path.trim_matches('/');
    p.split_once('/').unwrap_or((p, ""))
}

fn is_failure(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|x| x.is::<Failure>())
}
fn missing() -> io::Error {
    io::Error::new(K::NotFound, "It no longer exists on the server")
}
fn taken() -> io::Error {
    io::Error::new(K::AlreadyExists, "An item with this name already exists")
}
fn no_bucket_changes() -> io::Error {
    io::Error::new(K::Unsupported, "Buckets are created, renamed and deleted on the provider's website, where their region, access and costs are set")
}

// ---- Objects ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Item {
    dir: bool,
    size: u64,
    modified: Option<i64>,
}
const FOLDER: Item = Item { dir: true, size: 0, modified: None };

/// `2009-10-12T17:50:30.000Z`
fn iso(s: &str) -> Option<i64> {
    let digits: String = s.split('.').next()?.chars().filter(char::is_ascii_digit).collect();
    crate::ftp::listing::from_stamp(&digits)
}

struct Page {
    /// Whole keys.
    objects: Vec<(String, Item)>,
    /// Whole prefixes, with the slash.
    folders: Vec<String>,
    next: Option<String>,
}

fn read_page(x: &Node) -> io::Result<Page> {
    let bad = || io::Error::new(K::InvalidData, "The server's list of objects made no sense");
    if x.name != "ListBucketResult" {
        return Err(bad());
    }
    let encoded = x.get("EncodingType").is_some_and(|e| e.eq_ignore_ascii_case("url"));
    let key = |s: &str| if encoded { crate::webdav::decode(&s.replace('+', "%20")) } else { Some(s.to_string()) };
    let mut p = Page { objects: vec![], folders: vec![], next: None };
    for o in x.all("Contents") {
        // A key that can't be read must not go missing silently: a folder could look empty.
        let k = o.get("Key").and_then(key).ok_or_else(bad)?;
        let size = o.get("Size").and_then(|s| s.trim().parse().ok()).ok_or_else(bad)?;
        p.objects.push((k, Item { dir: false, size, modified: o.get("LastModified").and_then(iso) }));
    }
    for c in x.all("CommonPrefixes") {
        p.folders.push(c.get("Prefix").and_then(key).ok_or_else(bad)?);
    }
    if x.get("IsTruncated") == Some("true") {
        p.next = Some(x.get("NextContinuationToken").filter(|t| !t.is_empty()).ok_or_else(bad)?.to_string());
    }
    Ok(p)
}

/// What web browsers need to show a file that is served straight from a bucket.
fn content_type(key: &str) -> &'static str {
    match key.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()).as_deref() {
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("js" | "mjs") => "text/javascript",
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("txt" | "log") => "text/plain",
        Some("csv") => "text/csv",
        Some("md") => "text/markdown",
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("woff2") => "font/woff2",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

impl S3Conn {
    fn page(&self, bucket: &str, prefix: &str, flat: bool, most: usize, next: Option<&str>) -> io::Result<Page> {
        let most = most.to_string();
        let mut q = vec![("list-type", "2"), ("encoding-type", "url"), ("prefix", prefix), ("max-keys", most.as_str())];
        if !flat {
            q.push(("delimiter", "/"));
        }
        if let Some(n) = next {
            q.push(("continuation-token", n));
        }
        read_page(&self.api.ask_xml(&Request { method: "GET", target: target(bucket, ""), query: &q, headers: &[], body: &[] })?)
    }

    /// Every object whose key starts with `prefix`.
    fn everything(&self, bucket: &str, prefix: &str) -> io::Result<Vec<(String, Item)>> {
        let mut all = vec![];
        let mut next = None;
        loop {
            let p = self.page(bucket, prefix, true, 1000, next.as_deref())?;
            if p.objects.iter().any(|o| !o.0.starts_with(prefix)) {
                return Err(io::Error::new(K::InvalidData, "The server listed objects that weren't asked for"));
            }
            all.extend(p.objects);
            if all.len() > MOST_ITEMS {
                return Err(io::Error::new(K::FileTooLarge, "The folder has too many items for this"));
            }
            next = p.next;
            if next.is_none() {
                if !all.iter().any(|o| o.0 == prefix) {
                    all.extend(self.own_object(bucket, prefix)?.map(|i| (prefix.to_string(), i)));
                }
                return Ok(all);
            }
        }
    }

    fn buckets(&self) -> io::Result<Vec<(String, Item)>> {
        let r = self.api.send(&Request { method: "GET", target: "/".into(), query: &[], headers: &[], body: &[] })?;
        let a = match (r, &self.bucket) {
            (Ok(a), _) => a,
            // The key works only for its bucket: that is all there is to show.
            (Err(e), Some(b)) if !e.bad_key() => return Ok(vec![(b.clone(), FOLDER)]),
            (Err(e), _) => return Err(e.error()),
        };
        let x = api::parse_xml(&a.text(8 << 20)?)?;
        let mut v: Vec<_> = x.all("Buckets").flat_map(|b| b.all("Bucket")).filter_map(|b| Some((b.get("Name")?.to_string(), Item { modified: b.get("CreationDate").and_then(iso), ..FOLDER }))).collect();
        if let Some(b) = self.bucket.as_ref().filter(|b| !v.iter().any(|x| x.0 == **b)) {
            v.push((b.clone(), FOLDER));
        }
        Ok(v)
    }

    /// Everything directly in a folder, with names that are safe to use in a path. The second
    /// value counts the others: keys may contain empty names, `..` and line breaks.
    fn items(&self, path: &str) -> io::Result<(Vec<(String, Item)>, u32)> {
        let safe = |n: &str| validate_name(n).is_ok() && n.trim() == n && !n.contains(char::is_control);
        let (bucket, key) = split(path);
        if bucket.is_empty() {
            let all = self.buckets()?;
            let n = all.len();
            let good: Vec<_> = all.into_iter().filter(|b| safe(&b.0)).collect();
            let odd = (n - good.len()) as u32;
            return Ok((good, odd));
        }
        let prefix = if key.is_empty() { String::new() } else { format!("{key}/") };
        let (mut found, mut skipped, mut any) = (HashMap::<String, Item>::new(), 0, false);
        let mut next = None;
        loop {
            let p = self.page(bucket, &prefix, false, 1000, next.as_deref())?;
            any |= !p.objects.is_empty() || !p.folders.is_empty();
            for (k, i) in p.objects {
                match k.strip_prefix(&prefix) {
                    // The object that keeps the folder itself.
                    Some("") => {}
                    // A folder and an object can have the same name. Only one can have the path:
                    // the object, so that nobody deletes a whole folder thinking it is a file.
                    Some(n) if safe(n) => skipped += found.insert(n.into(), i).is_some() as u32,
                    _ => skipped += 1,
                }
            }
            for f in p.folders {
                match f.strip_prefix(&prefix).and_then(|n| n.strip_suffix('/')) {
                    Some(n) if safe(n) && !found.contains_key(n) => {
                        found.insert(n.into(), FOLDER);
                    }
                    _ => skipped += 1,
                }
            }
            if found.len() > MOST_ITEMS {
                return Err(io::Error::new(K::FileTooLarge, "The folder has too many items to list"));
            }
            next = p.next;
            if next.is_none() {
                break;
            }
        }
        if !any && !key.is_empty() && self.own_object(bucket, &prefix)?.is_none() {
            return Err(match self.head(bucket, key)? {
                Some(_) => io::Error::new(K::NotADirectory, "It is not a folder"),
                None => missing(),
            });
        }
        let mut v: Vec<_> = found.into_iter().collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        Ok((v, skipped))
    }

    fn head(&self, bucket: &str, key: &str) -> io::Result<Option<Item>> {
        match self.api.send(&Request { method: "HEAD", target: target(bucket, key), query: &[], headers: &[], body: &[] })? {
            Ok(a) => {
                let size = a.length().ok_or_else(|| io::Error::new(K::InvalidData, "The server didn't say how large an object is"))?;
                Ok(Some(Item { dir: false, size, modified: a.named("Last-Modified").as_deref().and_then(crate::webdav::http_date) }))
            }
            Err(r) if r.status == 404 => Ok(None),
            Err(r) => Err(r.error()),
        }
    }

    fn item(&self, path: &str) -> io::Result<Option<Item>> {
        let (bucket, key) = split(path);
        if bucket.is_empty() {
            return Ok(Some(FOLDER));
        }
        if key.is_empty() {
            return match self.page(bucket, "", true, 1, None) {
                Ok(_) => Ok(Some(FOLDER)),
                Err(e) if e.kind() == K::NotFound => Ok(None),
                Err(e) => Err(e),
            };
        }
        if let Some(i) = self.head(bucket, key)? {
            return Ok(Some(i));
        }
        Ok(self.folder_there(bucket, &format!("{key}/"))?.then_some(FOLDER))
    }

    fn folder_there(&self, bucket: &str, prefix: &str) -> io::Result<bool> {
        Ok(!self.page(bucket, prefix, true, 1, None)?.objects.is_empty() || self.own_object(bucket, prefix)?.is_some())
    }

    /// The object that keeps a folder itself. Some servers (SeaweedFS) leave it out when the
    /// folder is listed, so an empty folder has to be asked about by name.
    fn own_object(&self, bucket: &str, prefix: &str) -> io::Result<Option<Item>> {
        if prefix.ends_with('/') { self.head(bucket, prefix) } else { Ok(None) }
    }

    // ---- Changes ----

    /// Store an object. The server checks the contents against the signature and accepts all
    /// or nothing.
    fn put(&self, bucket: &str, key: &str, body: &[u8], mtime: Option<i64>, replace: bool) -> io::Result<()> {
        let date = mtime.map(|m| (m / 1000).to_string());
        let mut h = vec![("Content-Type", content_type(key))];
        if let Some(d) = &date {
            h.push(("x-amz-meta-mtime", d));
        }
        self.unless_taken(replace, h, |h| self.api.send(&Request { method: "PUT", target: target(bucket, key), query: &[], headers: h, body })).map(drop)
    }

    /// An empty folder is an empty object whose name ends in a slash. Servers that keep objects
    /// as files on a disk (rclone, for one) can drop the slash and store a file instead.
    fn put_folder(&self, bucket: &str, key: &str) -> io::Result<()> {
        self.put(bucket, &format!("{key}/"), &[], None, true)?;
        // The caller has seen that nothing had this name.
        if self.head(bucket, key)?.is_some_and(|i| i.size == 0) {
            self.delete_one(bucket, key)?;
            return Err(io::Error::new(K::Unsupported, "This server can't keep empty folders. Copy files into it instead: their folders appear with them"));
        }
        Ok(())
    }

    /// Run a request that stores an object. Without `replace` the server is asked to refuse if
    /// the name is taken; servers that don't know how to are asked without it (the caller has
    /// looked before).
    fn unless_taken<T>(&self, replace: bool, mut headers: Vec<(&'static str, &str)>, f: impl Fn(&[(&str, &str)]) -> io::Result<Result<T, Refusal>>) -> io::Result<T> {
        if !replace {
            headers.push(("If-None-Match", "*"));
            match f(&headers)? {
                Err(r) if r.status == 501 || matches!(r.code.as_str(), "NotImplemented" | "InvalidArgument" | "InvalidRequest") => {
                    headers.pop();
                }
                r => return r.map_err(|r| r.error()),
            }
        }
        f(&headers)?.map_err(|r| r.error())
    }

    fn begin_parts(&self, bucket: &str, key: &str, kind: &str, mtime: Option<&str>) -> io::Result<String> {
        let mut h = vec![("Content-Type", kind)];
        h.extend(mtime.map(|m| ("x-amz-meta-mtime", m)));
        let x = self.api.ask_xml(&Request { method: "POST", target: target(bucket, key), query: &[("uploads", "")], headers: &h, body: &[] })?;
        x.get("UploadId").filter(|u| !u.is_empty()).map(str::to_string).ok_or_else(|| io::Error::new(K::InvalidData, "The server didn't start the upload"))
    }

    fn finish_parts(&self, bucket: &str, key: &str, upload: &str, tags: &[String], replace: bool) -> io::Result<()> {
        let list: String = tags.iter().enumerate().map(|(i, t)| format!("<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>", i + 1, escape_xml(t))).collect();
        let body = format!("<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{list}</CompleteMultipartUpload>");
        let q = [("uploadId", upload)];
        let a = self.unless_taken(replace, vec![("Content-Type", "application/xml")], |h| self.api.send(&Request { method: "POST", target: target(bucket, key), query: &q, headers: h, body: body.as_bytes() }))?;
        // The answer starts before the work is done, so a failure can come with status 200.
        let x = api::parse_xml(&a.text(1 << 20)?)?;
        if x.name == "CompleteMultipartUploadResult" {
            Ok(())
        } else {
            Err(io::Error::other("The server could not put the uploaded parts together"))
        }
    }

    /// Give up an upload in parts, so its parts aren't stored and charged for.
    fn drop_parts(&self, bucket: &str, key: &str, upload: &str) {
        let _ = self.api.send(&Request { method: "DELETE", target: target(bucket, key), query: &[("uploadId", upload)], headers: &[], body: &[] });
    }

    /// Copy one object within the server.
    fn copy(&self, from: (&str, &str), to: (&str, &str), size: u64) -> io::Result<()> {
        if size == 0 && from.1.ends_with('/') && to.1.ends_with('/') {
            // An empty folder. Not every server copies those, and there is nothing in it to copy.
            return self.put(to.0, to.1, &[], None, true);
        }
        let source = target(from.0, from.1);
        let done = |x: &Node| x.get("ETag").map(str::to_string).ok_or_else(|| io::Error::other("The server could not copy an object"));
        if size <= COPY_PART {
            // Keeps the type, the date and other properties.
            let x = self.api.ask_xml(&Request { method: "PUT", target: target(to.0, to.1), query: &[], headers: &[("x-amz-copy-source", &source)], body: &[] })?;
            return done(&x).map(drop);
        }
        let old = self.api.ask(&Request { method: "HEAD", target: source.clone(), query: &[], headers: &[], body: &[] })?;
        let kind = old.named("Content-Type").unwrap_or_else(|| content_type(to.1).into());
        let upload = self.begin_parts(to.0, to.1, &kind, old.named("x-amz-meta-mtime").as_deref())?;
        let run = || -> io::Result<()> {
            let mut tags = vec![];
            for (n, at) in (0..size).step_by(COPY_PART as usize).enumerate() {
                let range = format!("bytes={at}-{}", (at + COPY_PART).min(size) - 1);
                let n = (n + 1).to_string();
                let x = self.api.ask_xml(&Request { method: "PUT", target: target(to.0, to.1), query: &[("partNumber", &n), ("uploadId", &upload)], headers: &[("x-amz-copy-source", &source), ("x-amz-copy-source-range", &range)], body: &[] })?;
                tags.push(done(&x)?);
            }
            self.finish_parts(to.0, to.1, &upload, &tags, true)
        };
        run().inspect_err(|_| self.drop_parts(to.0, to.1, &upload))
    }

    fn delete_one(&self, bucket: &str, key: &str) -> io::Result<()> {
        // An empty key would address the bucket itself.
        if key.is_empty() {
            return Err(no_bucket_changes());
        }
        self.api.ask(&Request { method: "DELETE", target: target(bucket, key), query: &[], headers: &[], body: &[] }).map(drop)
    }

    fn delete_many(&self, bucket: &str, keys: &[String]) -> io::Result<()> {
        use base64::Engine;
        let (odd, mut plain): (Vec<_>, Vec<_>) = keys.iter().partition(|k| k.contains(char::is_control));
        // What is in a folder goes before the folder: servers that store real folders need that.
        plain.sort_by(|a, b| b.cmp(a));
        // XML can't carry control characters.
        for k in odd {
            self.delete_one(bucket, k)?;
        }
        for some in plain.chunks(1000) {
            let list: String = some.iter().map(|k| format!("<Object><Key>{}</Key></Object>", escape_xml(k))).collect();
            let body = format!("<Delete xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Quiet>true</Quiet>{list}</Delete>");
            let sum = base64::engine::general_purpose::STANDARD.encode(md5::compute(body.as_bytes()).0);
            let x = self.api.ask_xml(&Request { method: "POST", target: target(bucket, ""), query: &[("delete", "")], headers: &[("Content-Type", "application/xml"), ("Content-MD5", &sum)], body: body.as_bytes() })?;
            let failed: Vec<_> = x.all("Error").collect();
            if let Some(first) = failed.first() {
                let why = Refusal { status: 403, code: first.get("Code").unwrap_or("").into(), region: None }.error();
                return Err(io::Error::new(why.kind(), format!("{} of the objects could not be deleted. {why}", failed.len())));
            }
        }
        Ok(())
    }

    /// Rename by copying and deleting, which is all S3 offers. Nothing is deleted before every
    /// copy is there with the right size.
    fn relocate(&self, from: &str, to: &str, replace: bool) -> io::Result<()> {
        let ((fb, fk), (tb, tk)) = (split(from), split(to));
        if fk.is_empty() || tk.is_empty() {
            return Err(no_bucket_changes());
        }
        if (fb, fk) == (tb, tk) {
            return Ok(());
        }
        let it = self.item(from)?.ok_or_else(missing)?;
        let there = self.item(to)?;
        if there.as_ref().is_some_and(|t| !replace || t.dir || it.dir) {
            return Err(taken());
        }
        if !it.dir {
            self.copy((fb, fk), (tb, tk), it.size)?;
            if self.head(tb, tk)?.map(|c| c.size) != Some(it.size) {
                return Err(io::Error::other("The server's copy doesn't match, so the original was kept"));
            }
            return self.delete_one(fb, fk);
        }
        let (old, new) = (format!("{fk}/"), format!("{tk}/"));
        if fb == tb && new.starts_with(&old) {
            return Err(io::Error::new(K::InvalidInput, "A folder can't be moved into itself"));
        }
        let all = self.everything(fb, &old)?;
        let mut made = vec![];
        let copied = all.iter().try_for_each(|(k, i)| {
            let to = format!("{new}{}", &k[old.len()..]);
            made.push(to.clone());
            self.copy((fb, k), (tb, &to), i.size)
        });
        let checked = copied.and_then(|()| {
            let there: HashMap<_, _> = self.everything(tb, &new)?.into_iter().collect();
            let good = all.iter().all(|(k, i)| there.get(&format!("{new}{}", &k[old.len()..])).is_some_and(|c| c.size == i.size));
            good.then_some(()).ok_or_else(|| io::Error::other("The server's copies don't match, so the originals were kept"))
        });
        if let Err(e) = checked {
            // Nothing was there before, so these are all ours.
            let _ = self.delete_many(tb, &made);
            return Err(e);
        }
        self.delete_many(fb, &all.into_iter().map(|x| x.0).collect::<Vec<_>>())?;
        self.finish_delete(fb, &old, "Everything was copied, but the server still lists the old folder")
    }

    /// Servers that store real folders (SeaweedFS) say "deleted" about folders they kept because
    /// another one was still inside, so look, and remove what is left from the inside out.
    /// Only folders' own objects are deleted here, never files.
    fn finish_delete(&self, bucket: &str, prefix: &str, kept: &str) -> io::Result<()> {
        if !self.folder_there(bucket, prefix)? {
            return Ok(());
        }
        // Parents come before what is in them.
        let mut folders = vec![prefix.to_string()];
        let mut at = 0;
        while at < folders.len() {
            let (within, mut next) = (folders[at].clone(), None);
            loop {
                let p = self.page(bucket, &within, false, 1000, next.as_deref())?;
                folders.extend(p.folders.into_iter().filter(|f| f.len() > within.len() && f.starts_with(&within) && f.ends_with('/')));
                if folders.len() > MOST_ITEMS {
                    return Err(io::Error::other(kept.to_string()));
                }
                next = p.next;
                if next.is_none() {
                    break;
                }
            }
            at += 1;
        }
        for f in folders.iter().rev() {
            self.delete_one(bucket, f)?;
        }
        if self.folder_there(bucket, prefix)? { Err(io::Error::other(kept.to_string())) } else { Ok(()) }
    }

    /// Delete an object, or a folder with everything in it.
    fn erase(&self, path: &str) -> io::Result<()> {
        let (bucket, key) = split(path);
        if key.is_empty() {
            return Err(no_bucket_changes());
        }
        if !self.item(path)?.ok_or_else(missing)?.dir {
            return self.delete_one(bucket, key);
        }
        let all = self.everything(bucket, &format!("{key}/"))?;
        self.delete_many(bucket, &all.into_iter().map(|x| x.0).collect::<Vec<_>>())?;
        self.finish_delete(bucket, &format!("{key}/"), "The server still lists the folder after deleting it. Refresh to see what is left")
    }

    fn make_dir(&self, path: &str) -> io::Result<()> {
        let (bucket, key) = split(path);
        if key.is_empty() {
            return Err(no_bucket_changes());
        }
        if self.item(path)?.is_some() {
            return Err(taken());
        }
        self.put_folder(bucket, key)
    }
}

// ---- Uploads ----------------------------------------------------------------------------

/// An upload that has fully arrived, or is small enough to send in one go.
struct Held {
    dst: String,
    size: u64,
    mtime: Option<i64>,
    what: HeldAs,
}
enum HeldAs {
    Here(Vec<u8>),
    Parts { upload: String, tags: Vec<String> },
}

struct Sending {
    conn: Arc<S3Conn>,
    /// `None`: finish it at once instead of holding it.
    tmp: Option<String>,
    dst: String,
    size: u64,
    part: usize,
    mtime: Option<i64>,
    buf: Vec<u8>,
    sent: u64,
    upload: Option<String>,
    tags: Vec<String>,
}

impl Sending {
    fn send_part(&mut self) -> io::Result<()> {
        let (bucket, key) = split(&self.dst);
        if self.upload.is_none() {
            let date = self.mtime.map(|m| (m / 1000).to_string());
            self.upload = Some(self.conn.begin_parts(bucket, key, content_type(key), date.as_deref())?);
        }
        let upload = self.upload.as_deref().unwrap_or_default();
        let n = (self.tags.len() + 1).to_string();
        let a = self.conn.api.ask(&Request { method: "PUT", target: target(bucket, key), query: &[("partNumber", &n), ("uploadId", upload)], headers: &[], body: &self.buf })?;
        self.tags.push(a.named("ETag").ok_or_else(|| io::Error::new(K::InvalidData, "The server didn't confirm a part of the file"))?);
        self.sent += self.buf.len() as u64;
        self.buf.clear();
        Ok(())
    }
}

impl Write for Sending {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.sent + (self.buf.len() + data.len()) as u64 > self.size {
            return Err(io::Error::new(K::InvalidData, "The file became longer while it was being sent"));
        }
        // Sent when more follows, so the last part is never empty.
        if self.buf.len() == self.part && !data.is_empty() {
            self.send_part()?;
        }
        let n = data.len().min(self.part - self.buf.len());
        self.buf.extend_from_slice(&data[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl VWrite for Sending {
    fn finish(mut self: Box<Self>, _modified: Option<i64>) -> io::Result<()> {
        if self.sent + self.buf.len() as u64 != self.size {
            return Err(io::Error::new(K::UnexpectedEof, "The file became shorter while it was being sent"));
        }
        if self.upload.is_some() {
            self.send_part()?;
        }
        let what = match self.upload.take() {
            Some(upload) => HeldAs::Parts { upload, tags: std::mem::take(&mut self.tags) },
            None => HeldAs::Here(std::mem::take(&mut self.buf)),
        };
        let held = Held { dst: self.dst.clone(), size: self.size, mtime: self.mtime, what };
        match self.tmp.take() {
            Some(t) => {
                let old = self.conn.held.lock().unwrap().insert(t, held);
                old.into_iter().for_each(|h| self.conn.give_up(h));
                Ok(())
            }
            None => self.conn.settle(held, true),
        }
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        if let Some(u) = self.upload.take() {
            let (bucket, key) = split(&self.dst);
            self.conn.drop_parts(bucket, key, &u);
        }
    }
}

impl S3Conn {
    /// Give a held upload its name.
    fn settle(&self, h: Held, replace: bool) -> io::Result<()> {
        let (bucket, key) = split(&h.dst);
        let look = || if !replace && self.item(&h.dst)?.is_some() { Err(taken()) } else { Ok(()) };
        let r = look().and_then(|()| match &h.what {
            HeldAs::Here(body) => self.put(bucket, key, body, h.mtime, replace),
            HeldAs::Parts { upload, tags } => self.finish_parts(bucket, key, upload, tags, replace),
        });
        if r.is_err() {
            self.give_up(h);
        }
        r
    }

    fn give_up(&self, h: Held) {
        if let HeldAs::Parts { upload, .. } = &h.what {
            let (bucket, key) = split(&h.dst);
            self.drop_parts(bucket, key, upload);
        }
    }

    fn sending(self: &Arc<Self>, tmp: Option<&str>, dst: &str, size: u64, mtime: Option<i64>) -> io::Result<Box<dyn VWrite>> {
        if split(dst).1.is_empty() {
            return Err(io::Error::new(K::Unsupported, "Files can only be stored inside a bucket"));
        }
        let part = PART.max(size.div_ceil(MOST_PARTS)) as usize;
        Ok(Box::new(Sending { conn: self.clone(), tmp: tmp.map(Into::into), dst: dst.into(), size, part, mtime: mtime.filter(|m| *m > 0), buf: vec![], sent: 0, upload: None, tags: vec![] }))
    }
}

// ---- Connecting ---------------------------------------------------------------------------

fn connect_error(e: io::Error, host: &str) -> NexusError {
    let (kind, hint) = if is_certificate(&e) {
        (ErrorKind::ConnectionFailed, "NEXUS did not connect. Use the exact address the certificate was issued for. If this is your own server with its own certificate, install that certificate in Windows as a trusted root.")
    } else {
        match e.kind() {
            K::TimedOut => (ErrorKind::Timeout, "Check that the address is right and that the server is on."),
            _ => (ErrorKind::ConnectionFailed, "Check the endpoint address and your network connection. If your own server only answers on http://, its address must start with that."),
        }
    };
    NexusError::new(kind, format!("Could not connect to {host}: {e}.")).op("connect").provider("s3").hint(hint)
}

/// Reach the server, try the key, open the first folder. Blocking.
pub fn open(p: &ConnectionProfile, secret: Option<&str>, mut steps: Option<&mut Vec<TestStep>>) -> Result<S3Conn, OpenError> {
    use OpenError::Failed;
    validate(p).map_err(Failed)?;
    let (url, typed) = address(&p.host).map_err(Failed)?;
    let start = match p.start_path.as_deref() {
        Some(b) => bucket_path(b).map_err(Failed)?.or(typed),
        None => typed,
    };
    let host = url.host_str().unwrap_or_default().to_string();
    let secure = url.scheme() == "https";
    let mut t = Instant::now();
    let mut record = |name: &str, ok: bool, detail: String| {
        if let Some(v) = steps.as_deref_mut() {
            v.push(TestStep { name: name.into(), ok, detail, millis: t.elapsed().as_millis() as u64 });
        }
        t = Instant::now();
    };
    let fail = |kind, m: String, hint: &str| Failed(NexusError::new(kind, m).op("connect").provider("s3").hint(hint));

    // 1. Any answer will do; without a key it is usually a refusal.
    let http = Arc::new(Http::new(&host, url.port_or_known_default().unwrap_or(443), secure).map_err(|e| Failed(connect_error(e, &host)))?);
    if let Err(e) = http.call("GET", "/", &[], &[]) {
        record("Connect", false, e.to_string());
        return Err(Failed(connect_error(e, &host)));
    }
    record("Connect", true, if secure { format!("Reached {host}; its certificate is valid") } else { format!("Reached {host}, without encryption") });

    // 2. The key.
    let Some(secret) = secret else { return Err(OpenError::NeedsSecret { rejected: false }) };
    let conn = S3Conn {
        pid: provider_id(p.id),
        name: p.name.clone(),
        api: Client {
            http,
            host: url.port().map_or(host.clone(), |n| format!("{host}:{n}")),
            keys: Keys { id: p.username.trim().into(), secret: Zeroizing::new(secret.trim().into()) },
            region: Mutex::new(api::region_of(&host)),
        },
        bucket: start.as_deref().map(|s| split(s).0.to_string()),
        start: start.unwrap_or_else(|| "/".into()),
        held: Mutex::new(HashMap::new()),
    };
    let q = [("list-type", "2"), ("max-keys", "1")];
    let r = conn.api.send(&match &conn.bucket {
        Some(b) => Request { method: "GET", target: target(b, ""), query: &q, headers: &[], body: &[] },
        None => Request { method: "GET", target: "/".into(), query: &[], headers: &[], body: &[] },
    });
    let refused = match r {
        Err(e) => {
            record("Sign in", false, e.to_string());
            return Err(Failed(connect_error(e, &host)));
        }
        Ok(Ok(a)) => {
            // A web server can answer anything with a page and "OK".
            let ok = a.text(8 << 20).ok().and_then(|t| api::parse_xml(&t).ok()).is_some_and(|x| matches!(x.name.as_str(), "ListBucketResult" | "ListAllMyBucketsResult"));
            if !ok {
                record("Sign in", false, "Not an S3 answer".into());
                return Err(fail(ErrorKind::Unsupported, format!("{host} answers, but not as S3 storage."), "Use the endpoint address from your provider's settings, not the address of its website."));
            }
            None
        }
        Ok(Err(r)) => Some(r),
    };
    let Some(r) = refused else {
        record("Sign in", true, "The access key was accepted".into());
        record("Open folder", true, format!("Opened {}", conn.start));
        return Ok(conn);
    };
    if r.bad_key() {
        record("Sign in", false, "The access key was not accepted".into());
        return Err(OpenError::NeedsSecret { rejected: true });
    }
    let e = r.error();
    let step = if r.code == "RequestTimeTooSkewed" { "Sign in" } else { "Open folder" };
    record(step, false, e.to_string());
    Err(match (&conn.bucket, r.status) {
        (None, 403) => fail(
            ErrorKind::PermissionDenied,
            format!("This access key may not list the buckets on {host}."),
            "Many keys are limited to one bucket. Enter the bucket's name in the connection. If the key should be able to do more, change its permissions on the provider's website.",
        ),
        (Some(b), 403) if r.code != "RequestTimeTooSkewed" => fail(ErrorKind::PermissionDenied, format!("This access key may not open the bucket \"{b}\"."), "Check the bucket's name, and that the key has permission to list, read and write it."),
        (Some(b), 404) => fail(ErrorKind::NotFound, format!("There is no bucket \"{b}\" on {host}."), "Check the bucket's name and the region in the address."),
        (Some(b), 301 | 307 | 400) if r.region.is_some() => {
            fail(ErrorKind::ConnectionFailed, format!("The bucket \"{b}\" is in the region {}.", r.region.as_deref().unwrap_or("")), "Use the endpoint address of that region. For Amazon S3 it looks like https://s3.eu-central-1.amazonaws.com.")
        }
        _ => fail(ErrorKind::ConnectionFailed, format!("{host}: {e}."), "Check the endpoint address and the access key."),
    })
}

impl Server for S3Conn {
    fn pid(&self) -> &str {
        &self.pid
    }
    fn folders(&self) -> (String, String) {
        ("/".into(), self.start.clone())
    }
    fn provider(self: Arc<Self>) -> Arc<dyn StorageProvider> {
        Arc::new(S3Provider(self))
    }
    fn vfs(self: Arc<Self>) -> Arc<dyn Vfs> {
        Arc::new(S3Fs(self))
    }
}

// ---- StorageProvider ------------------------------------------------------------------------

fn capabilities() -> CapabilitySet {
    CapabilitySet::from_fn(|c| match c {
        Capability::ListDirectory => Support::managed("Buckets hold objects, not folders. NEXUS shows the parts of a name between slashes as folders; a folder disappears with the last object in it."),
        Capability::MetadataRetrieval => Support::Native,
        Capability::CreateDirectory => Support::managed("Stores an empty object named like the folder, as the providers' websites do. Buckets are created on the provider's website."),
        Capability::Rename => Support::managed("S3 can't rename. The server copies every object under its new name; NEXUS checks the copies, then deletes the originals. Large folders take a while."),
        Capability::Delete => Support::managed("Permanent for NEXUS, which asks first. A bucket that keeps versions still has the old ones, and charges for them."),
        Capability::Copy => Support::managed("Through the NEXUS transfer queue. An object appears only once all of it has arrived."),
        Capability::Move => Support::managed("Within the storage the server copies, then NEXUS checks and deletes. To other storage NEXUS copies, verifies, then deletes the source."),
        Capability::Upload | Capability::Download => Support::managed("Copy or move between this storage and other storage through the transfer queue."),
        Capability::AtomicOperations => Support::managed("An object is replaced in one step. Where the server supports it, it also refuses by itself to replace an object that appeared meanwhile."),
        Capability::ServerSideCopy => Support::managed("Used for renaming and moving. Copies made with Copy pass through this PC."),
        Capability::FileWatching => Support::managed("S3 has no change notifications for apps, so NEXUS re-reads an open folder every 30 seconds. Providers may charge a small amount per request."),
        Capability::VersionHistory => Support::planned("Buckets can keep old versions, but NEXUS doesn't show them yet."),
        Capability::ReadFile | Capability::FilePreview => Support::managed("Previews read up to 256 KB of text, or an image of up to 20 MB, from the server."),
        Capability::WriteFile => Support::managed("Edit with an editor of your choice: NEXUS downloads the file, watches it, and uploads every save, with a warning if the server copy changed meanwhile."),
        Capability::Permissions => Support::unsupported("Access is set for buckets and keys on the provider's website."),
        Capability::SymbolicLinks => Support::unsupported("S3 has no links."),
        Capability::Checksums => Support::managed("SHA-256, SHA-512, SHA-1 and MD5 in Properties, computed by reading the object from the server."),
        Capability::QuotaInformation => Support::unsupported("S3 doesn't report free space; most providers have no limit."),
        Capability::Search => Support::managed("Search by name or by text inside files, in a folder and every folder inside it; every file searched for text is read over the connection."),
        Capability::RecursiveScan => Support::managed("Analyze storage lists every folder over the connection (large trees take a while); finding duplicates reads the candidate files from the server."),
        Capability::MetadataModification => Support::unsupported("The date of an object is the time it was stored. NEXUS keeps a file's own date in the object's metadata, where other tools can read it."),
        Capability::ResumableTransfers => Support::managed("Downloads continue where they stopped. Large uploads go in parts and each is retried, but an upload that fails starts that file again."),
    })
}

fn entry(path: &str, name: &str, i: &Item) -> Entry {
    Entry {
        name: name.to_string(),
        path: path.to_string(),
        kind: if i.dir { EntryKind::Directory } else { EntryKind::File },
        link_target_kind: None,
        size: (!i.dir).then_some(i.size),
        modified: i.modified,
        created: None,
        extension: (!i.dir).then(|| name.rfind('.').filter(|at| *at > 0).map(|at| name[at + 1..].to_lowercase())).flatten(),
        hidden: name.starts_with('.'),
        system: false,
        readonly: false,
        online_only: false,
    }
}

pub struct S3Provider(pub Arc<S3Conn>);

impl S3Provider {
    /// Run blocking requests off the async runtime.
    async fn run<T: Send + 'static>(&self, op: &str, path: &str, f: impl FnOnce(&S3Conn) -> io::Result<T> + Send + 'static) -> NexusResult<T> {
        let c = self.0.clone();
        let r = tokio::task::spawn_blocking(move || f(&c)).await.map_err(|e| NexusError::new(ErrorKind::Internal, "The request failed unexpectedly.").with_detail(e.to_string()).op(op))?;
        r.map_err(|e| {
            let n = if is_failure(&e) {
                let kind = if e.kind() == K::TimedOut { ErrorKind::Timeout } else { ErrorKind::Unavailable };
                NexusError::new(kind, format!("{}: {e}.", self.0.name)).hint("Check your network, then try again.")
            } else if e.to_string().contains("no longer accepts") {
                NexusError::new(ErrorKind::AuthenticationFailed, format!("{e}."))
            } else if e.kind() == K::Unsupported {
                NexusError::new(ErrorKind::Unsupported, format!("{e}."))
            } else {
                NexusError::from_io(&e, path)
            };
            n.op(op).provider(&self.0.pid)
        })
    }
}

#[async_trait]
impl StorageProvider for S3Provider {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: self.0.pid.clone(), kind: ProviderKind::ObjectStorage, display_name: self.0.name.clone() }
    }

    async fn capabilities(&self, _path: &str) -> NexusResult<CapabilitySet> {
        Ok(capabilities())
    }

    async fn list_dir(&self, path: &str) -> NexusResult<Listing> {
        let path = normalize(path)?;
        let p = path.clone();
        let (items, skipped) = self.run("list_directory", &path, move |c| c.items(&p)).await?;
        let entries = items.iter().map(|(n, i)| entry(&join(&path, n), n, i)).collect();
        Ok(Listing { provider_id: self.0.pid.clone(), parent: parent(&path), path, entries, skipped })
    }

    async fn stat(&self, path: &str) -> NexusResult<Entry> {
        let path = normalize(path)?;
        let p = path.clone();
        let i = self.run("stat", &path, move |c| c.item(&p)).await?;
        let i = i.ok_or_else(|| NexusError::new(ErrorKind::NotFound, format!("\"{path}\" was not found on the server.")).op("stat"))?;
        Ok(entry(&path, &base_name(&path).unwrap_or_else(|| "/".into()), &i))
    }

    async fn create_dir(&self, parent_dir: &str, name: &str) -> NexusResult<Entry> {
        validate_name(name)?;
        let path = join(&normalize(parent_dir)?, name.trim());
        let p = path.clone();
        self.run("create_folder", name.trim(), move |c| c.make_dir(&p)).await?;
        self.stat(&path).await
    }

    async fn rename(&self, path: &str, new_name: &str) -> NexusResult<Entry> {
        validate_name(new_name)?;
        let path = normalize(path)?;
        let dir = parent(&path).ok_or_else(|| NexusError::new(ErrorKind::InvalidPath, "The list of buckets can't be renamed.").op("rename"))?;
        let to = join(&dir, new_name.trim());
        if to != path {
            let (a, b) = (path.clone(), to.clone());
            self.run("rename", new_name.trim(), move |c| c.relocate(&a, &b, false)).await?;
        }
        self.stat(&to).await
    }

    async fn delete(&self, paths: Vec<String>, permanent: bool) -> NexusResult<DeleteReport> {
        if !permanent {
            return Err(NexusError::new(ErrorKind::Unsupported, "S3 storage has no Recycle Bin, so items can only be deleted permanently.").op("delete").provider(&self.0.pid).hint("Confirm a permanent delete to continue."));
        }
        let mut report = DeleteReport { deleted: vec![], failed: vec![], recycled: false };
        for p in paths {
            let r = match normalize(&p) {
                Ok(q) => self.run("delete", &p, move |c| c.erase(&q)).await,
                Err(e) => Err(e),
            };
            match r {
                Ok(()) => report.deleted.push(p),
                Err(e) => report.failed.push(DeleteFailure { path: p, message: e.message }),
            }
        }
        Ok(report)
    }
}

// ---- Vfs (for the transfer engine) ------------------------------------------------------------

pub struct S3Fs(pub Arc<S3Conn>);

fn vstat(i: &Item) -> VStat {
    VStat { kind: if i.dir { VKind::Dir } else { VKind::File }, size: i.size, modified: i.modified }
}

impl Vfs for S3Fs {
    fn provider_id(&self) -> &str {
        &self.0.pid
    }
    fn join(&self, dir: &str, name: &str) -> String {
        join(dir, name)
    }
    fn file_name(&self, path: &str) -> Option<String> {
        base_name(path)
    }
    fn parent(&self, path: &str) -> Option<String> {
        parent(path)
    }
    fn same_path(&self, a: &str, b: &str) -> bool {
        a.trim_end_matches('/') == b.trim_end_matches('/')
    }
    fn is_within(&self, path: &str, ancestor: &str) -> bool {
        path == ancestor || path.starts_with(&format!("{}/", ancestor.trim_end_matches('/')))
    }
    fn normalize(&self, path: &str) -> io::Result<String> {
        normalize(path).map_err(|e| io::Error::new(K::InvalidInput, e.message))
    }
    fn can_rename(&self, _from: &str, _to: &str) -> bool {
        true
    }

    fn lstat(&self, path: &str) -> io::Result<Option<VStat>> {
        if let Some(h) = self.0.held.lock().unwrap().get(path) {
            return Ok(Some(VStat { kind: VKind::File, size: h.size, modified: None }));
        }
        Ok(self.0.item(path)?.as_ref().map(vstat))
    }

    fn list(&self, path: &str) -> io::Result<Vec<(String, VStat)>> {
        Ok(self.0.items(path)?.0.iter().map(|(n, i)| (n.clone(), vstat(i))).collect())
    }

    fn mkdir_all(&self, path: &str) -> io::Result<()> {
        let (bucket, key) = split(path);
        // Folders above need no objects of their own, but a file in the way would be hidden.
        let mut cur = path.to_string();
        let mut exact = false;
        while !split(&cur).1.is_empty() {
            match self.0.item(&cur)? {
                Some(i) if i.dir => {
                    exact |= cur == path;
                    break;
                }
                Some(_) => return Err(io::Error::new(K::AlreadyExists, format!("\"{cur}\" exists and is not a folder."))),
                None => cur = parent(&cur).unwrap_or_else(|| "/".into()),
            }
        }
        if exact || key.is_empty() {
            return if self.0.item(path)?.is_some() { Ok(()) } else { Err(no_bucket_changes()) };
        }
        self.0.put_folder(bucket, key)
    }

    fn rename(&self, from: &str, to: &str, replace: bool) -> io::Result<()> {
        let held = self.0.held.lock().unwrap().remove(from);
        match held {
            Some(h) if h.dst == to => self.0.settle(h, replace),
            Some(h) => {
                self.0.give_up(h);
                Err(io::Error::other("The upload was meant for another name"))
            }
            None => self.0.relocate(from, to, replace),
        }
    }

    fn remove_file(&self, path: &str) -> io::Result<()> {
        let held = self.0.held.lock().unwrap().remove(path);
        if let Some(h) = held {
            self.0.give_up(h);
            return Ok(());
        }
        let (bucket, key) = split(path);
        self.0.delete_one(bucket, key)
    }

    fn remove_dir(&self, path: &str) -> io::Result<()> {
        let (bucket, key) = split(path);
        if key.is_empty() {
            return Err(no_bucket_changes());
        }
        let own = format!("{key}/");
        let p = self.0.page(bucket, &own, true, 2, None)?;
        if p.objects.iter().any(|o| o.0 != own) {
            return Err(io::Error::new(K::DirectoryNotEmpty, "The folder is not empty"));
        }
        // Without its own object it went away with the last thing in it.
        if p.objects.is_empty() && self.0.own_object(bucket, &own)?.is_none() {
            Ok(())
        } else {
            self.0.delete_one(bucket, &own)
        }
    }

    fn open_read(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        let (bucket, key) = split(path);
        Ok(Box::new(self.0.api.ask(&Request { method: "GET", target: target(bucket, key), query: &[], headers: &[], body: &[] })?))
    }

    fn open_read_at(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        if offset == 0 {
            return self.open_read(path);
        }
        let (bucket, key) = split(path);
        let range = format!("bytes={offset}-");
        match self.0.api.send(&Request { method: "GET", target: target(bucket, key), query: &[], headers: &[("Range", &range)], body: &[] })? {
            Ok(a) if a.status == 206 && a.content_range().is_some_and(|r| r.trim().starts_with(&format!("bytes {offset}-"))) => Ok(Box::new(a)),
            Ok(a) if a.status == 206 => Err(io::Error::new(K::InvalidData, "The server sent a different part of the file than was asked for")),
            Ok(a) => crate::webdav::skip_to(Box::new(a), offset),
            // Nothing after `offset`: exactly the end, or a shorter file than expected.
            Err(r) if r.status == 416 => crate::webdav::skip_to(self.open_read(path)?, offset),
            Err(r) => Err(r.error()),
        }
    }

    fn can_append(&self) -> bool {
        false
    }
    fn holds_uploads(&self) -> bool {
        true
    }
    fn identity(&self, path: &str) -> Option<String> {
        let (bucket, key) = split(path);
        // Amazon has many addresses for the same bucket, and its bucket names are unique.
        let host = self.0.api.host.to_ascii_lowercase();
        let host = if host.ends_with(".amazonaws.com") { "amazonaws.com" } else { &host };
        Some(format!("{host}/{}/{key}", encode(bucket)))
    }

    fn create(&self, _path: &str) -> io::Result<Box<dyn VWrite>> {
        Err(io::Error::new(K::Unsupported, "an upload needs the file's size"))
    }
    fn create_sized(&self, path: &str, size: u64, modified: Option<i64>) -> io::Result<Box<dyn VWrite>> {
        self.0.sending(None, path, size, modified)
    }
    fn create_for(&self, tmp: &str, dst: &str, size: u64, modified: Option<i64>) -> io::Result<Box<dyn VWrite>> {
        self.0.sending(Some(tmp), dst, size, modified)
    }
}
