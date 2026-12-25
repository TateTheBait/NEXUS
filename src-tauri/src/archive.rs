//! Archives (ZIP, RAR, 7z, TAR and compressed TARs, single .gz/.bz2/.xz/.zst
//! files), browsed as folders and extracted through the transfer queue. ZIP archives can
//! also be changed (see `rewrite.rs`); the others are read-only.
//!
//! Safety rules, for every format:
//! - Every entry name is checked when the archive is opened. Absolute paths,
//!   drive letters, `..`, characters Windows forbids and reserved device names
//!   are never exposed, so nothing can be extracted outside its destination.
//!   Rejected entries are counted and listed, not silently dropped.
//! - Link and special entries (devices, FIFOs) are listed as skipped and never created.
//! - Every extracted file must come out at exactly the size the archive
//!   declares: a corrupt entry or an "archive bomb" that expands beyond it fails
//!   instead of filling the disk. ZIP entries are also checked against their
//!   CRC-32; RAR, 7z and gzip check their own CRCs while decoding.
//! - If the archive file changes after it was opened, reads are refused.
//! - Password-protected entries: ZIP (classic and WinZip AES), RAR and 7z
//!   (AES-256, including encrypted file lists) are decrypted once the user
//!   enters the password. The password is kept in memory for the open archive
//!   only (wiped when it closes) and never stored or logged. Multi-volume parts
//!   and unsupported methods are reported as unsupported.
//!
//! ZIP entries are read directly (the format allows random access). The other
//! formats can only be decoded from the start, so the first read unpacks the
//! whole archive once into a NEXUS temporary folder (after checking free space);
//! later reads come from there. The folder is removed when the archive is
//! reopened or replaced, and on the next start of NEXUS.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::path_safety::validate_entry_name;
use crate::providers::capabilities::{Capability, CapabilitySet, Support};
use crate::providers::local::normalize_local_path;
use crate::providers::{Entry, EntryKind, Listing, ProviderInfo, ProviderKind, ProviderRegistry, StorageProvider};
use crate::sftp::provider::{base_name, join, normalize, parent};
use crate::transfer::vfs::{VKind, VStat, VWrite, Vfs};
use async_trait::async_trait;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use zeroize::Zeroizing;

const MAX_ENTRIES: usize = 2_000_000;
const MAX_REPORTED: usize = 50;
/// Kept free on the drive when unpacking to the temporary folder.
const FREE_SPACE_MARGIN: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Zip,
    Rar,
    SevenZ,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
    Gz,
    Bz2,
    Xz,
    Zst,
}

impl Format {
    /// Detect the format from the file name.
    pub fn detect(name: &str) -> Option<Format> {
        let n = name.to_ascii_lowercase();
        let ends = |s: &[&str]| s.iter().any(|x| n.ends_with(x));
        Some(if ends(&[".tar.gz", ".tgz"]) {
            Format::TarGz
        } else if ends(&[".tar.bz2", ".tbz2", ".tbz"]) {
            Format::TarBz2
        } else if ends(&[".tar.xz", ".txz"]) {
            Format::TarXz
        } else if ends(&[".tar.zst", ".tzst"]) {
            Format::TarZst
        } else if ends(&[".tar"]) {
            Format::Tar
        } else if ends(&[".zip"]) {
            Format::Zip
        } else if ends(&[".rar"]) {
            Format::Rar
        } else if ends(&[".7z"]) {
            Format::SevenZ
        } else if ends(&[".gz"]) {
            Format::Gz
        } else if ends(&[".bz2"]) {
            Format::Bz2
        } else if ends(&[".xz"]) {
            Format::Xz
        } else if ends(&[".zst"]) {
            Format::Zst
        } else {
            return None;
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Zip => "ZIP",
            Format::Rar => "RAR",
            Format::SevenZ => "7z",
            Format::Tar => "TAR",
            Format::TarGz => "TAR.GZ",
            Format::TarBz2 => "TAR.BZ2",
            Format::TarXz => "TAR.XZ",
            Format::TarZst => "TAR.ZST",
            Format::Gz => "GZ",
            Format::Bz2 => "BZ2",
            Format::Xz => "XZ",
            Format::Zst => "ZST",
        }
    }

    fn is_single_file(self) -> bool {
        matches!(self, Format::Gz | Format::Bz2 | Format::Xz | Format::Zst)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Stored,
    Deflated,
    Other,
}

#[derive(Debug, Clone)]
struct ZNode {
    is_dir: bool,
    size: u64,
    compressed: u64,
    modified: Option<i64>,
    /// Why this file can't be read, if it can't (unsupported encryption or method).
    unreadable: Option<String>,
    /// Needs the archive's password (classic ZIP encryption or RAR).
    encrypted: bool,
    /// ZIP only: the two values the last byte of a decrypted encryption header may equal.
    check: (u8, u8),
    /// ZIP only: WinZip AES encryption instead of the classic kind.
    aes: Option<winzip_aes::AesField>,
    // ZIP only: where the data is and how to check it.
    data_start: u64,
    crc: u32,
    method: Method,
}

/// One entry as a format reports it, before the safety checks.
struct RawEntry {
    name: String,
    is_dir: bool,
    size: u64,
    compressed: u64,
    modified: Option<i64>,
    /// `Some(reason)`: never exposed (links, special files, split parts).
    skip: Option<String>,
    unreadable: Option<String>,
    encrypted: bool,
    check: (u8, u8),
    aes: Option<winzip_aes::AesField>,
    data_start: u64,
    crc: u32,
    method: Method,
}

impl RawEntry {
    fn new(name: String, is_dir: bool, size: u64, modified: Option<i64>) -> Self {
        RawEntry { name, is_dir, size, compressed: 0, modified, skip: None, unreadable: None, encrypted: false, check: (0, 0), aes: None, data_start: 0, crc: 0, method: Method::Other }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveInfo {
    pub provider_id: String,
    pub name: String,
    pub format: String,
    pub container_provider_id: String,
    pub archive_path: String,
    pub files: u64,
    pub total_size: u64,
    /// `None` when the format doesn't report per-file compressed sizes.
    pub compressed_size: Option<u64>,
    /// Whether the first extraction unpacks the archive to a temporary folder.
    pub unpacks_to_temp: bool,
    /// Entries NEXUS refused to expose (unsafe names, links, duplicates).
    pub skipped_count: u64,
    pub skipped: Vec<String>,
    /// Files that need the password (and can be read once it's entered).
    pub encrypted_files: u64,
    /// Whether a password has been entered for this archive (it is never sent back).
    pub password_set: bool,
    /// Why the archive can't be changed; `None` if it can.
    pub read_only_reason: Option<String>,
}

pub struct ArchiveIndex {
    pid: String,
    format: Format,
    archive: PathBuf,
    /// File size and modified time when opened: reads are refused if it changes.
    stamp: (u64, Option<std::time::SystemTime>),
    nodes: BTreeMap<String, ZNode>,
    children: HashMap<String, Vec<String>>,
    /// Original entry name → exposed path, for the files that are exposed.
    by_raw: HashMap<String, String>,
    info: ArchiveInfo,
    cache_root: PathBuf,
    /// Set once the archive has been unpacked to `cache_root` (non-ZIP formats).
    unpacked: Mutex<bool>,
    /// The password the user entered, in memory only; wiped on drop.
    password: Mutex<Option<Zeroizing<String>>>,
}

fn dos_time_ms(date: u16, time: u16) -> Option<i64> {
    let (y, m, d) = (1980 + (date >> 9) as i64, ((date >> 5) & 0xF) as i64, (date & 0x1F) as i64);
    let (h, mi, s) = ((time >> 11) as i64, ((time >> 5) & 0x3F) as i64, ((time & 0x1F) * 2) as i64);
    civil_ms(y, m, d, h, mi, s)
}

/// Milliseconds since the Unix epoch for a calendar time (archives store local
/// times without a zone; they are shown as recorded).
pub(crate) fn civil_ms(y: i64, m: i64, d: i64, h: i64, mi: i64, s: i64) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some((days * 86400 + h * 3600 + mi * 60 + s) * 1000)
}

fn system_ms(t: std::time::SystemTime) -> Option<i64> {
    t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as i64)
}

/// Split an entry name into safe components, or `None` if it must not be exposed.
pub fn safe_components(raw: &str) -> Option<Vec<String>> {
    let s = raw.replace('\\', "/");
    if s.starts_with('/') || s.is_empty() {
        return None;
    }
    let mut out = vec![];
    for part in s.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if validate_entry_name(part).is_err() {
            return None;
        }
        out.push(part.to_string());
    }
    (!out.is_empty()).then_some(out)
}

fn stamp(p: &Path) -> io::Result<(u64, Option<std::time::SystemTime>)> {
    let md = fs::metadata(p)?;
    Ok((md.len(), md.modified().ok()))
}

fn bad_archive(format: Format, name: &str, e: impl std::fmt::Display) -> NexusError {
    NexusError::new(ErrorKind::Unsupported, format!("\"{name}\" is not a {} archive NEXUS can read.", format.label()))
        .with_detail(e.to_string())
        .op("open_archive")
        .hint("The file may be damaged, incomplete, password-protected, or a different format than its name says.")
}

fn cache_base() -> PathBuf {
    std::env::temp_dir().join("NEXUS-archives")
}

/// This process's own temporary folder (several NEXUS windows/instances never share one).
fn process_cache() -> PathBuf {
    cache_base().join(std::process::id().to_string())
}

/// Archive provider ids are unique for the life of the process.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        ok && code == STILL_ACTIVE as u32
    }
}

#[cfg(not(windows))]
fn process_alive(_: u32) -> bool {
    true
}

// ---- Listing per format ------------------------------------------------------------

fn list_zip(path: &Path) -> Result<Vec<RawEntry>, String> {
    let mut zip = zip::ZipArchive::new(BufReader::new(File::open(path).map_err(|e| e.to_string())?)).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(zip.len());
    for i in 0..zip.len().min(MAX_ENTRIES + 1) {
        let f = match zip.by_index_raw(i) {
            Ok(f) => f,
            Err(e) => {
                let mut r = RawEntry::new(format!("entry {i}"), false, 0, None);
                r.skip = Some(format!("unreadable ({e})"));
                out.push(r);
                continue;
            }
        };
        let mut r = RawEntry::new(f.name().to_string(), f.is_dir(), if f.is_dir() { 0 } else { f.size() }, None);
        r.modified = f.last_modified().and_then(|t| civil_ms(t.year() as i64, t.month() as i64, t.day() as i64, t.hour() as i64, t.minute() as i64, t.second() as i64));
        r.compressed = if f.is_dir() { 0 } else { f.compressed_size() };
        r.data_start = f.data_start();
        r.crc = f.crc32();
        let dos_time = f.last_modified().map(|t| t.timepart()).unwrap_or(0);
        r.check = ((r.crc >> 24) as u8, (dos_time >> 8) as u8);
        r.method = match f.compression() {
            zip::CompressionMethod::Stored => Method::Stored,
            zip::CompressionMethod::Deflated => Method::Deflated,
            _ => Method::Other,
        };
        let aes = if f.encrypted() { f.extra_data().and_then(winzip_aes::AesField::parse) } else { None };
        if let Some(a) = aes {
            // The real method is in the AES field; the entry itself says 99.
            r.method = match a.method {
                0 => Method::Stored,
                8 => Method::Deflated,
                _ => Method::Other,
            };
        }
        if f.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            r.skip = Some("symbolic link (not extracted)".into());
        } else if let Some(a) = aes.filter(|_| !r.is_dir) {
            if a.key_len().is_none() {
                r.unreadable = Some("uses an AES key length NEXUS doesn't recognise.".into());
            } else if r.method == Method::Other {
                r.unreadable = Some("uses a ZIP compression method NEXUS doesn't support yet (only Stored and Deflate).".into());
            } else {
                r.encrypted = true;
                r.aes = Some(a);
            }
        } else if r.method == Method::Other && !r.is_dir {
            r.unreadable = Some("uses a ZIP compression method NEXUS doesn't support yet (only Stored and Deflate).".into());
        } else if f.encrypted() && !r.is_dir {
            r.encrypted = true;
        }
        out.push(r);
    }
    Ok(out)
}

fn list_rar(path: &Path, password: Option<&str>) -> Result<Vec<RawEntry>, ListError> {
    let arc = match password {
        Some(pw) => unrar::Archive::with_password(path, pw).open_for_listing(),
        None => unrar::Archive::new(path).open_for_listing(),
    }
    .map_err(rar_list_error)?;
    if arc.has_encrypted_headers() && password.is_none() {
        return Err(ListError::Password(LIST_PASSWORD));
    }
    let mut out = vec![];
    for h in arc {
        let h = h.map_err(rar_list_error)?;
        let mut r = RawEntry::new(h.filename.to_string_lossy().into_owned(), h.is_directory(), h.unpacked_size, dos_time_ms((h.file_time >> 16) as u16, (h.file_time & 0xFFFF) as u16));
        if h.is_split() {
            r.skip = Some("split across several volumes (multi-part RAR archives are not supported yet)".into());
        } else if h.file_attr & 0x400 != 0 {
            r.skip = Some("link or junction (not extracted)".into());
        } else if h.is_encrypted() {
            r.encrypted = true;
        }
        out.push(r);
        if out.len() > MAX_ENTRIES {
            break;
        }
    }
    Ok(out)
}

fn seven_password(password: Option<&str>) -> sevenz_rust2::Password {
    password.map(sevenz_rust2::Password::from).unwrap_or_else(sevenz_rust2::Password::empty)
}

fn list_7z(path: &Path, password: Option<&str>) -> Result<Vec<RawEntry>, ListError> {
    let mut file = File::open(path).map_err(|e| ListError::Other(e.to_string()))?;
    let a = sevenz_rust2::Archive::read(&mut file, &seven_password(password)).map_err(|e| match e {
        sevenz_rust2::Error::PasswordRequired => ListError::Password(LIST_PASSWORD),
        // With an encrypted file list, a wrong password decrypts to garbage, which fails to parse.
        _ if password.is_some() => ListError::Password("The password is wrong."),
        e => ListError::Other(format!("{e}")),
    })?;
    let aes_block: Vec<bool> = a.blocks.iter().map(|b| b.coders.iter().any(|c| c.encoder_method_id() == sevenz_rust2::EncoderMethod::ID_AES256_SHA256)).collect();
    Ok(a
        .files
        .iter()
        .enumerate()
        .take(MAX_ENTRIES + 1)
        .map(|(i, f)| {
            let modified = f.has_last_modified_date.then(|| system_ms(f.last_modified_date.into())).flatten();
            let mut r = RawEntry::new(f.name.clone(), f.is_directory, if f.is_directory { 0 } else { f.size }, modified);
            r.compressed = f.compressed_size;
            if f.is_anti_item {
                r.skip = Some("deletion marker from an update archive".into());
            } else if f.has_windows_attributes && f.windows_attributes & 0x400 != 0 {
                r.skip = Some("link or junction (not extracted)".into());
            } else if a.stream_map.file_block_index.get(i).copied().flatten().and_then(|b| aes_block.get(b)).copied().unwrap_or(false) {
                r.encrypted = true;
            }
            r
        })
        .collect())
}

/// Open a (possibly compressed) stream of the archive file.
pub(crate) fn decoder(format: Format, path: &Path) -> io::Result<Box<dyn Read>> {
    let f = BufReader::new(File::open(path)?);
    Ok(match format {
        Format::Tar => Box::new(f),
        Format::TarGz | Format::Gz => Box::new(flate2::read::MultiGzDecoder::new(f)),
        Format::TarBz2 | Format::Bz2 => Box::new(bzip2::read::MultiBzDecoder::new(f)),
        Format::TarXz | Format::Xz => Box::new(lzma_rust2::XzReader::new(f, true)),
        Format::TarZst | Format::Zst => Box::new(zstd::stream::read::Decoder::new(f)?),
        _ => return Err(io::Error::other("not a stream format")),
    })
}

fn tar_entry(e: &tar::Entry<'_, Box<dyn Read>>) -> RawEntry {
    let h = e.header();
    let name = String::from_utf8_lossy(&e.path_bytes()).into_owned();
    let t = h.entry_type();
    let is_dir = t.is_dir();
    let size = if t.is_file() { e.size() } else { 0 };
    let mut r = RawEntry::new(name, is_dir, size, h.mtime().ok().map(|s| s as i64 * 1000));
    if t.is_symlink() || t.is_hard_link() {
        r.skip = Some("link (not extracted)".into());
    } else if !(t.is_file() || is_dir) {
        r.skip = Some("special file such as a device or pipe (not extracted)".into());
    }
    r
}

fn list_tar(format: Format, path: &Path) -> Result<Vec<RawEntry>, String> {
    let mut ar = tar::Archive::new(decoder(format, path).map_err(|e| e.to_string())?);
    let mut out = vec![];
    for e in ar.entries().map_err(|e| e.to_string())? {
        let e = e.map_err(|e| e.to_string())?;
        // GNU/PAX metadata headers are consumed by the tar reader; anything left is an entry.
        out.push(tar_entry(&e));
        if out.len() > MAX_ENTRIES {
            break;
        }
    }
    Ok(out)
}

/// The one file inside a .gz/.bz2/.xz/.zst: its size is found by decoding it.
fn list_single(format: Format, path: &Path) -> Result<Vec<RawEntry>, String> {
    let fname = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = fname.rsplit_once('.').map(|(s, _)| s.to_string()).unwrap_or_else(|| fname.clone());
    let name = if safe_components(&stem).is_some_and(|c| c.len() == 1) { stem } else { "contents".to_string() };
    let size = io::copy(&mut decoder(format, path).map_err(|e| e.to_string())?, &mut io::sink()).map_err(|e| e.to_string())?;
    let modified = fs::metadata(path).ok().and_then(|m| m.modified().ok()).and_then(system_ms);
    Ok(vec![RawEntry::new(name, false, size, modified)])
}

// ---- Index -----------------------------------------------------------------------

impl ArchiveIndex {
    fn build(pid: String, container: String, archive: PathBuf, format: Format, password: Option<Zeroizing<String>>) -> NexusResult<ArchiveIndex> {
        let shown = archive.to_string_lossy().into_owned();
        let fname = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| shown.clone());
        let st = stamp(&archive).map_err(|e| NexusError::from_io(&e, &shown).op("open_archive"))?;
        let raw = match format {
            Format::Zip => list_zip(&archive).map_err(ListError::Other),
            Format::Rar => list_rar(&archive, password.as_deref().map(|s| s.as_str())),
            Format::SevenZ => list_7z(&archive, password.as_deref().map(|s| s.as_str())),
            f if f.is_single_file() => list_single(f, &archive).map_err(ListError::Other),
            f => list_tar(f, &archive).map_err(ListError::Other),
        }
        .map_err(|e| match e {
            ListError::Password(msg) => NexusError::new(ErrorKind::PasswordRequired, msg).op("open_archive"),
            ListError::Other(e) => bad_archive(format, &fname, e),
        })?;
        if raw.len() > MAX_ENTRIES {
            return Err(NexusError::new(ErrorKind::Unsupported, format!("This archive has more than {MAX_ENTRIES} entries, more than NEXUS opens.")).op("open_archive"));
        }

        let mut nodes: BTreeMap<String, ZNode> = BTreeMap::new();
        let dir_node = |m: Option<i64>| ZNode { is_dir: true, size: 0, compressed: 0, modified: m, unreadable: None, encrypted: false, check: (0, 0), aes: None, data_start: 0, crc: 0, method: Method::Stored };
        nodes.insert("/".into(), dir_node(None));
        let mut by_raw = HashMap::new();
        let mut skipped = vec![];
        let mut skipped_count = 0u64;
        let mut skip = |name: &str, why: &str| {
            skipped_count += 1;
            if skipped.len() < MAX_REPORTED {
                skipped.push(format!("{name} — {why}"));
            }
        };
        for r in raw {
            if let Some(why) = &r.skip {
                skip(&r.name, why);
                continue;
            }
            let Some(parts) = safe_components(&r.name) else {
                skip(&r.name, "unsafe name (absolute path, \"..\", or characters Windows doesn't allow)");
                continue;
            };
            let path = format!("/{}", parts.join("/"));
            // Create missing parent folders; a file in the way means the archive is inconsistent.
            let mut cur = String::new();
            let mut blocked = false;
            for p in &parts[..parts.len() - 1] {
                cur = format!("{cur}/{p}");
                match nodes.get(&cur) {
                    Some(n) if !n.is_dir => blocked = true,
                    Some(_) => {}
                    None => {
                        nodes.insert(cur.clone(), dir_node(None));
                    }
                }
            }
            if blocked {
                skip(&r.name, "a file in the archive has the same name as one of its folders");
                continue;
            }
            let node = ZNode { is_dir: r.is_dir, size: r.size, compressed: r.compressed, modified: r.modified, unreadable: r.unreadable, encrypted: r.encrypted, check: r.check, aes: r.aes, data_start: r.data_start, crc: r.crc, method: r.method };
            match nodes.get_mut(&path) {
                Some(existing) if existing.is_dir && r.is_dir => existing.modified = node.modified,
                Some(_) => skip(&r.name, "duplicate name (only the first is shown)"),
                None => {
                    if !r.is_dir {
                        by_raw.insert(r.name.clone(), path.clone());
                    }
                    nodes.insert(path, node);
                }
            }
        }
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        for k in nodes.keys().filter(|k| k.as_str() != "/") {
            children.entry(parent(k).unwrap_or_else(|| "/".into())).or_default().push(k.clone());
        }
        let files = nodes.values().filter(|n| !n.is_dir);
        let has_compressed = matches!(format, Format::Zip | Format::SevenZ);
        let info = ArchiveInfo {
            provider_id: pid.clone(),
            name: fname,
            format: format.label().to_string(),
            container_provider_id: container,
            archive_path: shown,
            files: files.clone().count() as u64,
            total_size: files.clone().map(|n| n.size).sum(),
            compressed_size: has_compressed.then(|| files.map(|n| n.compressed).sum()),
            unpacks_to_temp: format != Format::Zip,
            skipped_count,
            skipped,
            encrypted_files: nodes.values().filter(|n| n.encrypted && n.unreadable.is_none()).count() as u64,
            password_set: false,
            read_only_reason: if format == Format::Zip { rewrite::refusal(&archive) } else { Some(format!("NEXUS can change ZIP archives, but not {} archives.", format.label())) },
        };
        let cache_root = process_cache().join(pid.replace(':', "-"));
        // A password that opened an encrypted file list is the archive's password.
        Ok(ArchiveIndex { pid, format, archive, stamp: st, nodes, children, by_raw, info, cache_root, unpacked: Mutex::new(false), password: Mutex::new(password) })
    }

    pub fn info(&self) -> ArchiveInfo {
        ArchiveInfo { password_set: self.password.lock().unwrap().is_some(), ..self.info.clone() }
    }

    /// Check a password against the archive and keep it (in memory) if it's right.
    /// ZIP: the smallest encrypted file is decrypted in full (header byte and CRC-32).
    /// RAR: that file is test-extracted by the RAR library.
    /// 7z: the block holding that file is decoded up to its end (CRC-32 checked).
    fn unlock(&self, password: Zeroizing<String>) -> NexusResult<()> {
        let err = |e: io::Error| io_to_nexus(e, "unlock_archive", &self.pid);
        if password.is_empty() {
            return Err(NexusError::new(ErrorKind::PasswordRequired, "Type the archive's password.").op("unlock_archive"));
        }
        let Some((path, _)) = self.nodes.iter().filter(|(_, n)| n.encrypted && n.unreadable.is_none()).min_by_key(|(_, n)| n.size) else {
            return Err(NexusError::new(ErrorKind::Unsupported, "Nothing in this archive needs a password.").op("unlock_archive"));
        };
        self.check_unchanged().map_err(err)?;
        match self.format {
            Format::Zip => {
                let previous = self.password.lock().unwrap().replace(password);
                let ok = self.open_entry(path).and_then(|mut r| io::copy(&mut r, &mut io::sink()));
                if let Err(e) = ok {
                    *self.password.lock().unwrap() = previous;
                    // A CRC failure on an encrypted entry almost always means a wrong password.
                    let e = if e.get_ref().is_some_and(|i| i.is::<PasswordNeeded>()) || e.kind() == io::ErrorKind::InvalidData { wrong_password() } else { e };
                    return Err(err(e));
                }
            }
            Format::Rar => {
                let raw = self.by_raw.iter().find(|(_, p)| *p == path).map(|(r, _)| r.clone()).ok_or_else(|| err(io::Error::other("The archive's index is inconsistent.")))?;
                let bad = |e: unrar::error::UnrarError| match e.code {
                    unrar::error::Code::MissingPassword | unrar::error::Code::BadPassword | unrar::error::Code::BadData => wrong_password(),
                    _ => io::Error::other(format!("{e}")),
                };
                let mut arc = unrar::Archive::with_password(&self.archive, password.as_str()).open_for_processing().map_err(|e| err(bad(e)))?;
                loop {
                    let Some(h) = arc.read_header().map_err(|e| err(bad(e)))? else {
                        return Err(err(io::Error::other("The file to check was not found in the archive.")));
                    };
                    if h.entry().filename.to_string_lossy() == raw {
                        h.test().map_err(|e| err(bad(e)))?;
                        break;
                    }
                    // Solid archives must be decoded in order: test the files before it too.
                    arc = if h.entry().is_file() { h.test() } else { h.skip() }.map_err(|e| err(bad(e)))?;
                }
                *self.password.lock().unwrap() = Some(password);
            }
            Format::SevenZ => {
                let raw = self.by_raw.iter().find(|(_, p)| *p == path).map(|(r, _)| r.clone()).ok_or_else(|| err(io::Error::other("The archive's index is inconsistent.")))?;
                let pw = seven_password(Some(password.as_str()));
                let mut file = File::open(&self.archive).map_err(err)?;
                let a = sevenz_rust2::Archive::read(&mut file, &pw).map_err(|_| err(wrong_password()))?;
                let index = a.files.iter().position(|f| f.name == raw).ok_or_else(|| err(io::Error::other("The file to check was not found in the archive.")))?;
                let block = a.stream_map.file_block_index.get(index).copied().flatten().ok_or_else(|| err(io::Error::other("The file to check has no data in the archive.")))?;
                let mut found = false;
                let res = sevenz_rust2::BlockDecoder::new(1, block, &a, &pw, &mut file).for_each_entries(&mut |entry, r| {
                    io::copy(r, &mut io::sink())?;
                    found = entry.name == raw;
                    Ok(!found)
                });
                // A wrong password decrypts to data that fails to decode or fails its CRC.
                if res.is_err() || !found {
                    return Err(err(wrong_password()));
                }
                *self.password.lock().unwrap() = Some(password);
            }
            _ => return Err(NexusError::new(ErrorKind::Unsupported, "NEXUS can't decrypt this kind of archive yet.").op("unlock_archive")),
        }
        Ok(())
    }

    /// Forget the password (and anything already unpacked with it).
    fn lock(&self) {
        *self.password.lock().unwrap() = None;
        let mut done = self.unpacked.lock().unwrap_or_else(|e| e.into_inner());
        if *done && self.info.encrypted_files > 0 {
            let _ = fs::remove_dir_all(&self.cache_root);
            *done = false;
        }
    }

    fn node(&self, path: &str) -> io::Result<(&ZNode, String)> {
        let p = normalize(path).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.message))?;
        self.nodes.get(&p).map(|n| (n, p.clone())).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("\"{p}\" is not in this archive.")))
    }

    fn entry(&self, path: &str, n: &ZNode) -> Entry {
        let name = base_name(path).unwrap_or_else(|| self.info.name.clone());
        Entry {
            extension: if n.is_dir { None } else { name.rsplit_once('.').filter(|(s, _)| !s.is_empty()).map(|(_, e)| e.to_ascii_lowercase()) },
            name,
            path: path.to_string(),
            kind: if n.is_dir { EntryKind::Directory } else { EntryKind::File },
            link_target_kind: None,
            size: (!n.is_dir).then_some(n.size),
            modified: n.modified,
            created: None,
            hidden: false,
            system: false,
            readonly: self.info.read_only_reason.is_some(),
            online_only: false,
        }
    }

    /// The item at this path, whatever the case of its letters: extracted to Windows, two names
    /// that differ only in that would be one file.
    fn actual(&self, path: &str) -> Option<String> {
        if self.nodes.contains_key(path) {
            return Some(path.to_string());
        }
        let dir = parent(path).map(|p| if p == "/" { Some(p) } else { self.actual(&p) })??;
        let name = base_name(path)?.to_lowercase();
        self.children.get(&dir)?.iter().find(|c| base_name(c).is_some_and(|n| n.to_lowercase() == name)).cloned()
    }

    fn check_unchanged(&self) -> io::Result<()> {
        if stamp(&self.archive)? != self.stamp {
            return Err(io::Error::other("The archive file changed after NEXUS opened it. Open it again to see its current contents."));
        }
        Ok(())
    }

    fn open_entry(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        let (n, p) = self.node(path)?;
        if n.is_dir {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("\"{p}\" is a folder.")));
        }
        if let Some(why) = &n.unreadable {
            return Err(io::Error::new(io::ErrorKind::Unsupported, format!("\"{p}\" {why}")));
        }
        self.check_unchanged()?;
        if self.format == Format::Zip {
            let mut f = File::open(&self.archive)?;
            f.seek(SeekFrom::Start(n.data_start))?;
            let raw = BufReader::new(f).take(n.compressed);
            let raw: Box<dyn Read + Send> = if n.encrypted {
                let pw = self.password.lock().unwrap().clone().ok_or_else(|| password_needed(&p))?;
                match n.aes {
                    Some(field) => Box::new(winzip_aes::AesReader::open(raw, n.compressed, field, pw.as_bytes(), &p)?),
                    None => Box::new(ZipCryptoReader::open(raw, pw.as_bytes(), n.check, &p)?),
                }
            } else {
                Box::new(raw)
            };
            let inner: Box<dyn Read + Send> = match n.method {
                Method::Stored => raw,
                _ => Box::new(flate2::read::DeflateDecoder::new(raw)),
            };
            // AE-2 stores no CRC-32 (its MAC checks the data instead).
            let crc = (n.aes.map(|a| a.vendor_version) != Some(2)).then_some(n.crc);
            return Ok(Box::new(Checked { inner, expected: n.size, crc, read: 0, hasher: crc32fast::Hasher::new(), name: p }));
        }
        let root = self.ensure_unpacked()?;
        let file = root.join(p.trim_start_matches('/').replace('/', "\\"));
        let f = File::open(&file)?;
        if f.metadata()?.len() != n.size {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("\"{p}\" in the temporary folder doesn't match the archive. Open the archive again.")));
        }
        Ok(Box::new(BufReader::new(f)))
    }

    /// Unpack the whole archive once into the temporary folder.
    fn ensure_unpacked(&self) -> io::Result<PathBuf> {
        let mut done = self.unpacked.lock().unwrap_or_else(|e| e.into_inner());
        if *done {
            return Ok(self.cache_root.clone());
        }
        if self.info.encrypted_files > 0 && self.password.lock().unwrap().is_none() {
            return Err(password_needed("This archive"));
        }
        let _ = fs::remove_dir_all(&self.cache_root);
        fs::create_dir_all(&self.cache_root)?;
        let needed = self.info.total_size;
        if let Some(free) = free_bytes(&self.cache_root) {
            if free < needed.saturating_add(FREE_SPACE_MARGIN) {
                let _ = fs::remove_dir_all(&self.cache_root);
                return Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    format!(
                        "Extracting from this {} archive first unpacks it to a temporary folder, which needs {} MB free on the system drive; only {} MB are free.",
                        self.format.label(),
                        needed / 1_048_576 + 1,
                        free / 1_048_576
                    ),
                ));
            }
        }
        match self.unpack_all() {
            Ok(()) => {
                *done = true;
                Ok(self.cache_root.clone())
            }
            Err(e) => {
                let _ = fs::remove_dir_all(&self.cache_root);
                Err(e)
            }
        }
    }

    /// Where an exposed file goes in the temporary folder, if `raw` is one
    /// (and it hasn't been written yet: only the first of duplicates counts).
    fn target(&self, raw: &str, written: &mut HashSet<String>) -> Option<(PathBuf, u64)> {
        let p = self.by_raw.get(raw)?;
        let n = self.nodes.get(p)?;
        if n.unreadable.is_some() || !written.insert(p.clone()) {
            return None;
        }
        // Exposed paths are made of validated names only, so this stays inside the root.
        Some((self.cache_root.join(p.trim_start_matches('/').replace('/', "\\")), n.size))
    }

    fn write_exact(dest: &Path, size: u64, r: &mut dyn Read, name: &str) -> io::Result<()> {
        if let Some(d) = dest.parent() {
            fs::create_dir_all(d)?;
        }
        let mut out = File::create(dest)?;
        let n = io::copy(&mut r.take(size + 1), &mut out)?;
        if n != size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                if n > size { format!("\"{name}\" expands beyond the size the archive declares. NEXUS stopped extracting it.") } else { format!("\"{name}\" is shorter than the archive declares; the archive is damaged.") },
            ));
        }
        Ok(())
    }

    fn unpack_all(&self) -> io::Result<()> {
        let mut written = HashSet::new();
        let to_io = |e: String| io::Error::new(io::ErrorKind::InvalidData, e);
        match self.format {
            Format::Zip => Ok(()),
            Format::Rar => {
                let pw = self.password.lock().unwrap().clone();
                let rar_err = |e: unrar::error::UnrarError| match e.code {
                    unrar::error::Code::MissingPassword => password_needed("This archive"),
                    unrar::error::Code::BadPassword => wrong_password(),
                    _ => to_io(format!("{e}")),
                };
                let mut arc = match pw.as_deref() {
                    Some(pw) => unrar::Archive::with_password(&self.archive, pw.as_str()).open_for_processing(),
                    None => unrar::Archive::new(&self.archive).open_for_processing(),
                }
                .map_err(rar_err)?;
                while let Some(h) = arc.read_header().map_err(rar_err)? {
                    let raw = h.entry().filename.to_string_lossy().into_owned();
                    arc = match (h.entry().is_file(), self.target(&raw, &mut written)) {
                        (true, Some((dest, size))) => {
                            if let Some(d) = dest.parent() {
                                fs::create_dir_all(d)?;
                            }
                            let next = h.extract_to(&dest).map_err(|e| match e.code {
                                unrar::error::Code::MissingPassword => password_needed("This archive"),
                                unrar::error::Code::BadPassword => wrong_password(),
                                unrar::error::Code::BadData if self.info.encrypted_files > 0 => io::Error::new(io::ErrorKind::InvalidData, PasswordNeeded(format!("\"{raw}\" could not be decrypted: the password is wrong, or the archive is damaged."))),
                                _ => to_io(format!("\"{raw}\": {e}")),
                            })?;
                            if fs::metadata(&dest)?.len() != size {
                                return Err(to_io(format!("\"{raw}\" did not extract to the size the archive declares; the archive is damaged.")));
                            }
                            next
                        }
                        _ => h.skip().map_err(rar_err)?,
                    };
                }
                Ok(())
            }
            Format::SevenZ => {
                let pw = self.password.lock().unwrap().clone();
                let mut reader = sevenz_rust2::ArchiveReader::new(File::open(&self.archive)?, seven_password(pw.as_deref().map(|s| s.as_str()))).map_err(|e| to_io(format!("{e}")))?;
                let mut failure: Option<io::Error> = None;
                let res = reader.for_each_entries(|entry, r| {
                    if let Some((dest, size)) = (!entry.is_directory).then(|| self.target(&entry.name, &mut written)).flatten() {
                        if let Err(e) = Self::write_exact(&dest, size, r, &entry.name) {
                            failure = Some(e);
                            return Ok(false);
                        }
                    } else {
                        io::copy(r, &mut io::sink())?;
                    }
                    Ok(true)
                });
                if let Some(e) = failure {
                    return Err(e);
                }
                res.map_err(|e| match e {
                    sevenz_rust2::Error::PasswordRequired => password_needed("This archive"),
                    sevenz_rust2::Error::MaybeBadPassword(_) => io::Error::new(io::ErrorKind::InvalidData, PasswordNeeded("The archive could not be decrypted: the password is wrong, or the archive is damaged.".into())),
                    e => to_io(format!("{e}")),
                })
            }
            f if f.is_single_file() => {
                let (p, n) = self.nodes.iter().find(|(_, n)| !n.is_dir).ok_or_else(|| to_io("The archive is empty.".into()))?;
                let dest = self.cache_root.join(p.trim_start_matches('/'));
                Self::write_exact(&dest, n.size, &mut decoder(f, &self.archive)?, p)
            }
            f => {
                let mut ar = tar::Archive::new(decoder(f, &self.archive)?);
                for e in ar.entries()? {
                    let mut e = e?;
                    let raw = tar_entry(&e);
                    if raw.skip.is_some() || raw.is_dir {
                        continue;
                    }
                    if let Some((dest, size)) = self.target(&raw.name, &mut written) {
                        Self::write_exact(&dest, size, &mut e, &raw.name)?;
                    }
                }
                Ok(())
            }
        }
    }

    fn list(&self, path: &str) -> io::Result<Vec<(String, &ZNode)>> {
        let (n, p) = self.node(path)?;
        if !n.is_dir {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("\"{p}\" is not a folder.")));
        }
        Ok(self.children.get(&p).map(|v| v.iter().map(|k| (k.clone(), &self.nodes[k])).collect()).unwrap_or_default())
    }
}

impl Drop for ArchiveIndex {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.cache_root);
    }
}

#[cfg(windows)]
fn free_bytes(p: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let w: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    (unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) } != 0).then_some(avail)
}

#[cfg(not(windows))]
fn free_bytes(_: &Path) -> Option<u64> {
    None
}

/// Verifies size (and CRC-32 when known) while an entry is read.
struct Checked {
    inner: Box<dyn Read + Send>,
    expected: u64,
    crc: Option<u32>,
    read: u64,
    hasher: crc32fast::Hasher,
    name: String,
}

impl Read for Checked {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        if self.read > self.expected {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("\"{}\" expands beyond the size the archive declares. NEXUS stopped extracting it.", self.name)));
        }
        if n == 0 {
            if self.read != self.expected {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("\"{}\" is shorter than the archive declares; the archive is damaged.", self.name)));
            }
            if self.crc.is_some_and(|c| self.hasher.clone().finalize() != c) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("\"{}\" failed its CRC-32 check; the archive is damaged.", self.name)));
            }
        }
        self.hasher.update(&buf[..n]);
        Ok(n)
    }
}

// ---- Passwords --------------------------------------------------------------

/// An io::Error payload meaning "ask the user for the archive's password".
/// Messages never contain the password.
#[derive(Debug)]
pub struct PasswordNeeded(pub String);

impl std::fmt::Display for PasswordNeeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PasswordNeeded {}

const LIST_PASSWORD: &str = "This archive's file list is password-protected. Enter the password to open it.";

fn password_needed(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, PasswordNeeded(format!("{what} is password-protected. Use “Enter password” in the archive bar above the files, then try again.")))
}

fn wrong_password() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, PasswordNeeded("The password is wrong.".into()))
}

enum ListError {
    Password(&'static str),
    Other(String),
}

fn rar_list_error(e: unrar::error::UnrarError) -> ListError {
    match e.code {
        unrar::error::Code::MissingPassword => ListError::Password(LIST_PASSWORD),
        unrar::error::Code::BadPassword => ListError::Password("The password is wrong."),
        // A wrong password on an encrypted file list reads as damaged data.
        unrar::error::Code::BadData | unrar::error::Code::BadArchive => ListError::Other(format!("{e} (if the file list is password-protected, the password may be wrong)")),
        _ => ListError::Other(format!("{e}")),
    }
}

// Classic ZIP encryption ("ZipCrypto"), PKWARE APPNOTE §6.1. Weak by today's
// standards, but common, so NEXUS can read it; it never writes it.
const fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}
static CRC_TABLE: [u32; 256] = crc_table();

struct ZipKeys([u32; 3]);

impl ZipKeys {
    fn new(password: &[u8]) -> Self {
        let mut k = ZipKeys([0x1234_5678, 0x2345_6789, 0x3456_7890]);
        for &b in password {
            k.update(b);
        }
        k
    }
    fn crc(c: u32, b: u8) -> u32 {
        (c >> 8) ^ CRC_TABLE[((c ^ b as u32) & 0xff) as usize]
    }
    fn update(&mut self, b: u8) {
        self.0[0] = Self::crc(self.0[0], b);
        self.0[1] = self.0[1].wrapping_add(self.0[0] & 0xff).wrapping_mul(134_775_813).wrapping_add(1);
        self.0[2] = Self::crc(self.0[2], (self.0[1] >> 24) as u8);
    }
    fn decrypt(&mut self, c: u8) -> u8 {
        let t = (self.0[2] | 2) & 0xffff;
        let p = c ^ (t.wrapping_mul(t ^ 1) >> 8) as u8;
        self.update(p);
        p
    }
}

impl Drop for ZipKeys {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

struct ZipCryptoReader<R> {
    inner: R,
    keys: ZipKeys,
}

impl<R: Read> ZipCryptoReader<R> {
    /// Decrypt the 12-byte header and check its last byte, which catches nearly all wrong passwords
    /// (the CRC-32 check at the end catches the rest).
    fn open(mut inner: R, password: &[u8], check: (u8, u8), name: &str) -> io::Result<Self> {
        let mut header = [0u8; 12];
        inner.read_exact(&mut header).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("\"{name}\" is damaged (its encryption header is incomplete).")))?;
        let mut keys = ZipKeys::new(password);
        let mut last = 0;
        for b in header {
            last = keys.decrypt(b);
        }
        if last != check.0 && last != check.1 {
            return Err(wrong_password());
        }
        Ok(Self { inner, keys })
    }
}

impl<R: Read> Read for ZipCryptoReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        for b in &mut buf[..n] {
            *b = self.keys.decrypt(*b);
        }
        Ok(n)
    }
}

fn read_only() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "Nothing can be moved out of an archive or edited inside it. Copy the files out instead.")
}

fn io_to_nexus(e: io::Error, op: &str, pid: &str) -> NexusError {
    if e.get_ref().is_some_and(|i| i.is::<PasswordNeeded>()) {
        return NexusError::new(ErrorKind::PasswordRequired, e.to_string()).op(op).provider(pid);
    }
    let kind = match e.kind() {
        io::ErrorKind::NotFound => ErrorKind::NotFound,
        io::ErrorKind::Unsupported => ErrorKind::Unsupported,
        io::ErrorKind::PermissionDenied => ErrorKind::PermissionDenied,
        io::ErrorKind::InvalidInput => ErrorKind::InvalidPath,
        _ => ErrorKind::Io,
    };
    NexusError::new(kind, e.to_string()).op(op).provider(pid)
}

// ---- Provider ------------------------------------------------------------------

/// An archive opened as a folder. Changing it replaces the index; the id stays.
pub struct OpenArchive {
    pid: String,
    index: RwLock<Arc<ArchiveIndex>>,
    /// Held while the archive is being changed.
    changing: Mutex<()>,
}

impl OpenArchive {
    fn new(index: ArchiveIndex) -> Self {
        Self { pid: index.pid.clone(), index: RwLock::new(Arc::new(index)), changing: Mutex::new(()) }
    }

    fn now(&self) -> Arc<ArchiveIndex> {
        self.index.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn info(&self) -> ArchiveInfo {
        self.now().info()
    }

    /// The path of the item already there under this name, if any.
    pub fn existing(&self, path: &str) -> Option<String> {
        self.now().actual(path)
    }

    /// Refuses if the archive can't be changed, or can't take new files.
    pub fn check_writable(&self, adding: bool) -> NexusResult<()> {
        let info = self.info();
        let err = |m: String, hint: &str| Err(NexusError::new(ErrorKind::Unsupported, m).op("change_archive").provider(&self.pid).hint(hint));
        if let Some(why) = info.read_only_reason {
            return err(format!("This archive can't be changed. {why}"), "Extract the files, change them, then make a new archive.");
        }
        if adding && info.encrypted_files > 0 {
            return err("Files in this archive are password-protected, but NEXUS can't encrypt files it adds: anyone could read them without the password.".into(), "Put them in an archive of their own.");
        }
        Ok(())
    }

    /// Change the archive (blocking, and as long as writing all of it takes).
    pub fn change(&self, c: &Changes, source: rewrite::Source, total: &mut dyn FnMut(u64), tick: rewrite::Tick) -> NexusResult<()> {
        self.check_writable(!c.files.is_empty())?;
        let _one = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        let old = self.now();
        rewrite::apply(&old, c, source, total, tick).map_err(|e| e.provider(&self.pid))?;
        let password = old.password.lock().unwrap().clone();
        let new = ArchiveIndex::build(old.pid.clone(), old.info.container_provider_id.clone(), old.archive.clone(), old.format, password)?;
        *self.index.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(new);
        Ok(())
    }

    /// A change that adds no file contents.
    pub fn change_names(&self, c: &Changes) -> NexusResult<()> {
        self.change(c, &mut |_| Err(io::ErrorKind::Unsupported.into()), &mut |_| {}, &mut |_| Ok(()))
    }

    /// Where `path` ends up with the new name; refuses one that is taken.
    fn renamed(&self, path: &str, new_name: &str) -> NexusResult<(String, String)> {
        let z = self.now();
        let (_, from) = z.node(path).map_err(|e| io_to_nexus(e, "rename", &self.pid))?;
        let name = new_name.trim();
        validate_entry_name(name).map_err(|e| e.op("rename"))?;
        let dir = parent(&from).ok_or_else(|| NexusError::new(ErrorKind::InvalidPath, "The archive itself can't be renamed from inside it.").op("rename"))?;
        let to = join(&dir, name);
        if z.actual(&to).is_some_and(|there| there != from) {
            return Err(NexusError::new(ErrorKind::AlreadyExists, format!("An item named \"{name}\" already exists in this folder.")).op("rename"));
        }
        Ok((from, to))
    }
}

pub struct ArchiveProvider(pub Arc<OpenArchive>);

pub fn capabilities(format: Format, read_only: Option<&str>) -> CapabilitySet {
    let ro = format!("{} Extract the files, change them, then make a new archive.", read_only.unwrap_or_default());
    let change = |what: &str| if read_only.is_some() { Support::unsupported(ro.clone()) } else { Support::managed(format!("{what} NEXUS writes a new archive next to this one, checks it, then puts it in its place.")) };
    let copy = match format {
        Format::Zip => "Extract by copying out through the transfer queue. Each file is checked against the archive's CRC-32 and declared size.".to_string(),
        f => format!(
            "Extract by copying out through the transfer queue. {} archives can only be decoded from the start, so the first extraction unpacks the archive once to a temporary folder (free space is checked first) and checks every file's size{}.",
            f.label(),
            if matches!(f, Format::Rar | Format::SevenZ | Format::TarGz | Format::Gz | Format::TarXz | Format::Xz | Format::TarZst | Format::Zst | Format::TarBz2 | Format::Bz2) { "; the format's own checksums are verified while decoding" } else { "" }
        ),
    };
    CapabilitySet::from_fn(|c| match c {
        Capability::ListDirectory | Capability::MetadataRetrieval => Support::Native,
        Capability::Copy | Capability::Download => Support::managed(copy.clone()),
        Capability::Checksums if format == Format::Zip => Support::managed("Every file is verified against the CRC-32 stored in the archive while it is extracted."),
        Capability::Checksums => Support::managed("The archive format's own checksums are verified while it is decoded."),
        Capability::CreateDirectory => change("New folders and added files."),
        Capability::Rename => change("Files and folders can be renamed."),
        Capability::Delete => change("Deleted files are gone for good; archives have no Recycle Bin."),
        Capability::Upload => change("Copy files in through the transfer queue."),
        Capability::Move => Support::unsupported("Files can be dragged to another folder of the same ZIP archive, but not moved out of one. Copy them out, then delete them here."),
        Capability::WriteFile | Capability::MetadataModification => Support::unsupported("Extract the file, change it, then copy it back into the archive."),
        Capability::SymbolicLinks => Support::unsupported("Link entries are never extracted."),
        Capability::ReadFile | Capability::FilePreview => Support::managed("Previews of text and images inside the archive (non-ZIP archives are unpacked to the temporary folder first)."),
        Capability::Search => Support::managed("Search by name or by text inside the archive's files (F3); files are decoded as they are searched."),
        Capability::RecursiveScan => Support::managed("Analyze storage works inside the archive from its file list (uncompressed sizes); finding duplicates decodes the candidate files."),
        _ => Support::unsupported("Not applicable to archives."),
    })
}

#[async_trait]
impl StorageProvider for ArchiveProvider {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: self.0.pid.clone(), kind: ProviderKind::Archive, display_name: self.0.now().info.name.clone() }
    }

    async fn capabilities(&self, _path: &str) -> NexusResult<CapabilitySet> {
        let z = self.0.now();
        Ok(capabilities(z.format, z.info.read_only_reason.as_deref()))
    }

    async fn list_dir(&self, path: &str) -> NexusResult<Listing> {
        let z = self.0.now();
        let (_, p) = z.node(path).map_err(|e| io_to_nexus(e, "list_directory", &z.pid))?;
        let items = z.list(&p).map_err(|e| io_to_nexus(e, "list_directory", &z.pid))?;
        Ok(Listing { provider_id: z.pid.clone(), parent: parent(&p), entries: items.into_iter().map(|(k, n)| z.entry(&k, n)).collect(), path: p, skipped: 0 })
    }

    async fn stat(&self, path: &str) -> NexusResult<Entry> {
        let z = self.0.now();
        let (n, p) = z.node(path).map_err(|e| io_to_nexus(e, "stat", &z.pid))?;
        Ok(z.entry(&p, n))
    }

    async fn create_dir(&self, parent: &str, name: &str) -> NexusResult<Entry> {
        let (a, dir, name) = (self.0.clone(), parent.to_string(), name.trim().to_string());
        let path = crate::providers::local::run_blocking(move || {
            validate_entry_name(&name).map_err(|e| e.op("create_folder"))?;
            let z = a.now();
            let (n, dir) = z.node(&dir).map_err(|e| io_to_nexus(e, "create_folder", &a.pid))?;
            let path = join(&dir, &name);
            if !n.is_dir || z.actual(&path).is_some() {
                return Err(NexusError::new(ErrorKind::AlreadyExists, format!("An item named \"{name}\" already exists in this folder.")).op("create_folder"));
            }
            a.change_names(&Changes { folders: vec![(path.clone(), Some(crate::undo::now_ms()))], ..Default::default() })?;
            Ok(path)
        })
        .await?;
        self.stat(&path).await
    }

    async fn rename(&self, path: &str, new_name: &str) -> NexusResult<Entry> {
        let (a, path, name) = (self.0.clone(), path.to_string(), new_name.to_string());
        let to = crate::providers::local::run_blocking(move || {
            let (from, to) = a.renamed(&path, &name)?;
            if from != to {
                a.change_names(&Changes { moves: vec![(from, to.clone())], ..Default::default() })?;
            }
            Ok(to)
        })
        .await?;
        self.stat(&to).await
    }

    async fn delete(&self, paths: Vec<String>, permanent: bool) -> NexusResult<crate::ops::DeleteReport> {
        if !permanent {
            return Err(NexusError::new(ErrorKind::Unsupported, "Archives have no Recycle Bin.").op("delete").provider(&self.0.pid));
        }
        let a = self.0.clone();
        crate::providers::local::run_blocking(move || {
            let z = a.now();
            let mut delete = vec![];
            for p in paths {
                let (_, p) = z.node(&p).map_err(|e| io_to_nexus(e, "delete", &a.pid))?;
                if p == "/" {
                    return Err(NexusError::new(ErrorKind::InvalidPath, "The archive itself can't be deleted from inside it.").op("delete"));
                }
                delete.push(p);
            }
            a.change_names(&Changes { delete: delete.clone(), ..Default::default() })?;
            Ok(crate::ops::DeleteReport { deleted: delete, failed: vec![], recycled: false })
        })
        .await
    }
}

pub struct ArchiveFs(pub Arc<OpenArchive>);

impl Vfs for ArchiveFs {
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
        a == b
    }
    fn is_within(&self, path: &str, ancestor: &str) -> bool {
        path == ancestor || ancestor == "/" || path.starts_with(&format!("{}/", ancestor.trim_end_matches('/')))
    }
    fn normalize(&self, path: &str) -> io::Result<String> {
        normalize(path).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.message))
    }
    fn archive(&self) -> Option<Arc<OpenArchive>> {
        Some(self.0.clone())
    }
    fn can_rename(&self, _: &str, _: &str) -> bool {
        false
    }
    fn lstat(&self, path: &str) -> io::Result<Option<VStat>> {
        let z = self.0.now();
        let found = z.node(path);
        match found {
            Ok((n, _)) => Ok(Some(VStat { kind: if n.is_dir { VKind::Dir } else { VKind::File }, size: n.size, modified: n.modified })),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn list(&self, path: &str) -> io::Result<Vec<(String, VStat)>> {
        Ok(self
            .0
            .now()
            .list(path)?
            .into_iter()
            .map(|(k, n)| (base_name(&k).unwrap_or_default(), VStat { kind: if n.is_dir { VKind::Dir } else { VKind::File }, size: n.size, modified: n.modified }))
            .collect())
    }
    fn mkdir_all(&self, _: &str) -> io::Result<()> {
        Err(read_only())
    }
    fn rename(&self, _: &str, _: &str, _: bool) -> io::Result<()> {
        Err(read_only())
    }
    fn remove_file(&self, _: &str) -> io::Result<()> {
        Err(read_only())
    }
    fn remove_dir(&self, _: &str) -> io::Result<()> {
        Err(read_only())
    }
    fn open_read(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        self.0.now().open_entry(path)
    }
    /// Files taken out of a downloaded archive are downloads too.
    fn origin_mark(&self, _: &str) -> Option<Vec<u8>> {
        crate::transfer::vfs::zone_mark(&self.0.now().archive)
    }
    fn create(&self, _: &str) -> io::Result<Box<dyn VWrite>> {
        Err(read_only())
    }
}

// ---- Manager -------------------------------------------------------------------

pub struct ArchiveManager {
    registry: Arc<ProviderRegistry>,
    open: Mutex<HashMap<String, Arc<OpenArchive>>>,
}

impl ArchiveManager {
    pub fn new(registry: Arc<ProviderRegistry>) -> Self {
        Self { registry, open: Mutex::new(HashMap::new()) }
    }

    /// Remove temporary folders left by NEXUS processes that are no longer
    /// running (a crash or forced exit skips the normal cleanup).
    pub fn clean_stale_cache() {
        let Ok(rd) = fs::read_dir(cache_base()) else { return };
        for e in rd.flatten() {
            let stale = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()).is_some_and(|pid| pid != std::process::id() && !process_alive(pid));
            if stale {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }

    /// Open (or reuse) an archive on this PC or a connected SMB share.
    pub async fn open(&self, container_provider_id: &str, path: &str, password: Option<Zeroizing<String>>) -> NexusResult<ArchiveInfo> {
        let archive = if container_provider_id == crate::providers::local::LOCAL_PROVIDER_ID {
            normalize_local_path(path)?
        } else if container_provider_id.starts_with("smb:") {
            PathBuf::from(self.registry.get(container_provider_id)?.stat(path).await?.path)
        } else {
            return Err(NexusError::new(ErrorKind::Unsupported, "Archives can be opened from this PC's drives and SMB shares. Copy it here first to open it.").op("open_archive"));
        };
        let fname = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let format = Format::detect(&fname).ok_or_else(|| {
            NexusError::new(ErrorKind::Unsupported, format!("NEXUS doesn't recognize \"{fname}\" as an archive."))
                .op("open_archive")
                .hint("Supported: .zip, .rar, .7z, .tar, .tar.gz/.tgz, .tar.bz2, .tar.xz, .tar.zst, .gz, .bz2, .xz, .zst.")
        })?;
        let key = archive.to_string_lossy().to_lowercase();
        if let Some(z) = self.open.lock().unwrap().get(&key).cloned() {
            if z.now().check_unchanged().is_ok() && self.registry.get(&z.pid).is_ok() {
                return Ok(z.info());
            }
        }
        let pid = format!("archive:{}", NEXT_ID.fetch_add(1, Ordering::Relaxed));
        let (p2, c2) = (pid.clone(), container_provider_id.to_string());
        let z = tokio::task::spawn_blocking(move || ArchiveIndex::build(p2, c2, archive, format, password))
            .await
            .map_err(|e| NexusError::new(ErrorKind::Internal, "Opening the archive failed unexpectedly.").with_detail(e.to_string()))??;
        let z = Arc::new(OpenArchive::new(z));
        if let Some(old) = self.open.lock().unwrap().insert(key, z.clone()) {
            self.registry.remove(&old.pid);
        }
        self.registry.register(Arc::new(ArchiveProvider(z.clone())));
        Ok(z.info())
    }

    pub fn list(&self) -> Vec<ArchiveInfo> {
        self.open.lock().unwrap().values().map(|z| z.info()).collect()
    }

    fn get(&self, provider_id: &str) -> NexusResult<Arc<OpenArchive>> {
        self.open
            .lock()
            .unwrap()
            .values()
            .find(|z| z.pid == provider_id)
            .cloned()
            .ok_or_else(|| NexusError::new(ErrorKind::NotConnected, "This archive is closed.").provider(provider_id).hint("Open the archive file again from its folder."))
    }

    /// Check and keep the password for an open archive (blocking: may decrypt a file).
    pub fn unlock(&self, provider_id: &str, password: Zeroizing<String>) -> NexusResult<ArchiveInfo> {
        let z = self.get(provider_id)?;
        z.now().unlock(password)?;
        Ok(z.info())
    }

    pub fn lock(&self, provider_id: &str) -> NexusResult<ArchiveInfo> {
        let z = self.get(provider_id)?;
        z.now().lock();
        Ok(z.info())
    }

    pub fn vfs(&self, provider_id: &str) -> NexusResult<Arc<dyn Vfs>> {
        self.open
            .lock()
            .unwrap()
            .values()
            .find(|z| z.pid == provider_id)
            .map(|z| Arc::new(ArchiveFs(z.clone())) as Arc<dyn Vfs>)
            .ok_or_else(|| NexusError::new(ErrorKind::NotConnected, "This archive is closed.").provider(provider_id).hint("Open the archive file again from its folder."))
    }
}

mod rewrite;
mod winzip_aes;
pub use rewrite::{Changes, NewFile};

#[cfg(test)]
mod rewrite_tests;
#[cfg(test)]
mod tests;
