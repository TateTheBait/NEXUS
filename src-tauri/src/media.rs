//! Streams PDF, video and audio files to the view for previews, from any
//! provider, through a private `nexus://` scheme (seen by the webview as
//! `http://nexus.localhost/...`).
//!
//! - Every URL carries a random token made at start-up; requests without it are refused.
//! - Only PDF, video and audio types are served, with their own content type
//!   (never HTML or scripts), and `nosniff`.
//! - Byte ranges are supported so players can seek; at most 8 MB is sent per response.
//! - Online-only cloud files are refused, so previews never download them.

use crate::transfer::vfs::{VKind, Vfs};
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Seek, SeekFrom};
use tauri::http::{Request, Response, StatusCode};

pub const SCHEME: &str = "nexus";
const CHUNK: u64 = 8 * 1024 * 1024;
/// Without a Range header, files up to this size are sent whole.
const WHOLE_LIMIT: u64 = 64 * 1024 * 1024;

/// The per-run secret every media URL must carry.
pub struct MediaToken(pub String);

impl MediaToken {
    pub fn new() -> Self {
        let a = RandomState::new().build_hasher().finish();
        let mut h = RandomState::new().build_hasher();
        h.write_u64(std::process::id() as u64);
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        Self(format!("{a:016x}{:016x}", h.finish()))
    }
}

impl Default for MediaToken {
    fn default() -> Self {
        Self::new()
    }
}

/// ("pdf" | "video" | "audio", content type) for previewable media.
pub fn media_kind(ext: &str) -> Option<(&'static str, &'static str)> {
    Some(match ext {
        "pdf" => ("pdf", "application/pdf"),
        "mp4" | "m4v" => ("video", "video/mp4"),
        "webm" => ("video", "video/webm"),
        "mov" => ("video", "video/quicktime"),
        "mkv" => ("video", "video/x-matroska"),
        "ogv" => ("video", "video/ogg"),
        "mp3" => ("audio", "audio/mpeg"),
        "wav" => ("audio", "audio/wav"),
        "flac" => ("audio", "audio/flac"),
        "ogg" | "oga" | "opus" => ("audio", "audio/ogg"),
        "m4a" => ("audio", "audio/mp4"),
        "aac" => ("audio", "audio/aac"),
        _ => return None,
    })
}

pub fn ext_of(path: &str) -> String {
    let n = path.rsplit(['\\', '/']).next().unwrap_or(path);
    n.rsplit_once('.').filter(|(s, _)| !s.is_empty()).map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn dec(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(h, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// The URL the view uses for a media file. The file name is last, for players that show it.
pub fn url(token: &str, provider_id: &str, path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or("file");
    format!("http://{SCHEME}.localhost/{}?t={}&p={}&f={}", enc(name), token, enc(provider_id), enc(path))
}

fn query(uri: &str) -> std::collections::HashMap<String, String> {
    uri.split_once('?')
        .map(|(_, q)| q.split('&').filter_map(|kv| kv.split_once('=')).filter_map(|(k, v)| Some((k.to_string(), dec(v)?))).collect())
        .unwrap_or_default()
}

/// Parse `bytes=a-b`, `bytes=a-` or `bytes=-n` against a file size.
pub fn parse_range(h: &str, size: u64) -> Option<(u64, u64)> {
    let spec = h.trim().strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = spec.split_once('-')?;
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        (size.saturating_sub(n), size.checked_sub(1)?)
    } else {
        let s: u64 = a.parse().ok()?;
        let e = if b.is_empty() { size.checked_sub(1)? } else { b.parse::<u64>().ok()?.min(size.checked_sub(1)?) };
        (s, e)
    };
    (start <= end && end < size).then_some((start, end))
}

fn plain(status: StatusCode, msg: &str) -> Response<Vec<u8>> {
    Response::builder().status(status).header("Content-Type", "text/plain; charset=utf-8").header("X-Content-Type-Options", "nosniff").body(msg.as_bytes().to_vec()).unwrap()
}

/// Read `len` bytes at `start`. Local and share paths seek; other providers skip forward.
fn read_at(fs: &dyn Vfs, real_path: bool, path: &str, start: u64, len: u64) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(len as usize);
    if real_path {
        let mut f = std::fs::File::open(path)?;
        f.seek(SeekFrom::Start(start))?;
        f.take(len).read_to_end(&mut buf)?;
    } else {
        let mut r = fs.open_read(path)?;
        std::io::copy(&mut (&mut r).take(start), &mut std::io::sink())?;
        r.take(len).read_to_end(&mut buf)?;
    }
    Ok(buf)
}

/// Answer one request. `resolve` gives the provider's filesystem.
pub fn handle(token: &str, req: &Request<Vec<u8>>, resolve: impl Fn(&str) -> Option<std::sync::Arc<dyn Vfs>>) -> Response<Vec<u8>> {
    let q = query(&req.uri().to_string());
    if q.get("t").map(String::as_str) != Some(token) {
        return plain(StatusCode::FORBIDDEN, "Not allowed.");
    }
    let (Some(pid), Some(path)) = (q.get("p"), q.get("f")) else {
        return plain(StatusCode::BAD_REQUEST, "Missing file.");
    };
    let Some((_, mime)) = media_kind(&ext_of(path)) else {
        return plain(StatusCode::FORBIDDEN, "Only PDF, video and audio files are served.");
    };
    let Some(fs) = resolve(pid) else {
        return plain(StatusCode::NOT_FOUND, "This location is not connected.");
    };
    let Ok(path) = fs.normalize(path) else {
        return plain(StatusCode::BAD_REQUEST, "Invalid path.");
    };
    let real_path = pid == "local" || pid.starts_with("smb:");
    if real_path && std::fs::symlink_metadata(&path).map(|m| crate::providers::local::online_only(&m)).unwrap_or(false) {
        return plain(StatusCode::FORBIDDEN, "Stored online only; not previewed so it isn't downloaded.");
    }
    let size = match fs.lstat(&path) {
        Ok(Some(st)) if st.kind == VKind::File => st.size,
        _ => return plain(StatusCode::NOT_FOUND, "This file no longer exists."),
    };
    let range = req.headers().get("range").and_then(|v| v.to_str().ok());
    let (start, end, partial) = match range {
        Some(h) => match parse_range(h, size) {
            Some((s, e)) => (s, e.min(s + CHUNK - 1), true),
            None => {
                return Response::builder().status(StatusCode::RANGE_NOT_SATISFIABLE).header("Content-Range", format!("bytes */{size}")).body(vec![]).unwrap();
            }
        },
        None if size <= WHOLE_LIMIT => (0, size.saturating_sub(1), false),
        None => (0, CHUNK - 1, true),
    };
    let body = if size == 0 { vec![] } else {
        match read_at(fs.as_ref(), real_path, &path, start, end - start + 1) {
            Ok(b) => b,
            Err(_) => return plain(StatusCode::INTERNAL_SERVER_ERROR, "The file couldn't be read."),
        }
    };
    let mut b = Response::builder()
        .header("Content-Type", mime)
        .header("Accept-Ranges", "bytes")
        .header("Cache-Control", "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .header("Content-Length", body.len().to_string());
    b = if partial {
        b.status(StatusCode::PARTIAL_CONTENT).header("Content-Range", format!("bytes {start}-{}/{size}", start + body.len() as u64 - 1))
    } else {
        b.status(StatusCode::OK)
    };
    b.body(body).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::vfs::LocalFs;
    use std::sync::Arc;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=900-", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=990-5000", 1000), Some((990, 999)));
        assert_eq!(parse_range("bytes=1000-", 1000), None);
        assert_eq!(parse_range("items=0-1", 1000), None);
    }

    #[test]
    fn serves_media_with_token_and_ranges_only() {
        let d = tempfile::tempdir().unwrap();
        let data: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
        std::fs::write(d.path().join("clip.mp4"), &data).unwrap();
        std::fs::write(d.path().join("page.html"), b"<script>").unwrap();
        let tok = MediaToken::new().0;
        let resolve = |_: &str| Some(Arc::new(LocalFs) as Arc<dyn Vfs>);
        let get = |url: &str, range: Option<&str>| {
            let mut r = Request::builder().uri(url);
            if let Some(h) = range {
                r = r.header("Range", h);
            }
            handle(&tok, &r.body(vec![]).unwrap(), resolve)
        };
        let clip = d.path().join("clip.mp4").to_string_lossy().into_owned();
        let u = url(&tok, "local", &clip);
        assert!(u.starts_with("http://nexus.localhost/clip.mp4?t="));

        let whole = get(&u, None);
        assert_eq!(whole.status(), StatusCode::OK);
        assert_eq!(whole.headers()["content-type"], "video/mp4");
        assert_eq!(whole.body(), &data);

        let part = get(&u, Some("bytes=100-199"));
        assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(part.headers()["content-range"], "bytes 100-199/5000");
        assert_eq!(part.body(), &data[100..200]);

        assert_eq!(get(&u, Some("bytes=6000-")).status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(get(&u.replace(&tok, "wrong"), None).status(), StatusCode::FORBIDDEN);
        let html = url(&tok, "local", &d.path().join("page.html").to_string_lossy());
        assert_eq!(get(&html, None).status(), StatusCode::FORBIDDEN, "never serves HTML");
        let gone = url(&tok, "local", &d.path().join("gone.mp4").to_string_lossy());
        assert_eq!(get(&gone, None).status(), StatusCode::NOT_FOUND);
    }
}
