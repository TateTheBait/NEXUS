//! Changing a ZIP archive: add, delete, rename and move entries, new folders.
//!
//! An archive is never changed in place. A new one is written next to it, read back and
//! compared, and only then put in its place, so a crash, a full disk or a cancel leaves the
//! original as it was. Entries that stay are copied byte for byte (compressed data, extra
//! fields, comments, encryption), not unpacked and packed again; NEXUS therefore works on
//! the ZIP records itself (PKWARE APPNOTE §4.3).

use super::{free_bytes, safe_components, stamp, ArchiveIndex, FREE_SPACE_MARGIN};
use crate::error::{ErrorKind, NexusError, NexusResult};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const LOCAL: u32 = 0x0403_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const DESCRIPTOR: u32 = 0x0807_4b50;
const END: u32 = 0x0605_4b50;
const END64: u32 = 0x0606_4b50;
const LOCATOR64: u32 = 0x0706_4b50;
const MAX32: u64 = 0xFFFF_FFFF;
const EXTRA_ZIP64: u16 = 0x0001;
/// Info-ZIP's second copy of the name, which would contradict a new one.
const EXTRA_UNICODE_NAME: u16 = 0x7075;
const FLAG_DESCRIPTOR: u16 = 1 << 3;
const FLAG_UTF8: u16 = 1 << 11;
const FLAG_HIDDEN_LIST: u16 = 1 << 13;
/// 1 January 1980, the earliest date ZIP can store.
const NO_DATE: (u16, u16) = (0x21, 0);

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}
fn put16(b: &mut [u8], i: usize, v: u16) {
    b[i..i + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], i: usize, v: u32) {
    b[i..i + 4].copy_from_slice(&v.to_le_bytes());
}
fn damaged(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("The archive's structure is damaged ({what})."))
}

/// The extra fields without those with the given ids. Bytes that aren't valid fields are kept.
fn without(extra: &[u8], ids: &[u16]) -> Vec<u8> {
    let (mut out, mut i) = (vec![], 0);
    while i + 4 <= extra.len() {
        let end = i + 4 + u16_at(extra, i + 2) as usize;
        if end > extra.len() {
            break;
        }
        if !ids.contains(&u16_at(extra, i)) {
            out.extend_from_slice(&extra[i..end]);
        }
        i = end;
    }
    out.extend_from_slice(&extra[i..]);
    out
}

fn field(extra: &[u8], id: u16) -> Option<&[u8]> {
    let mut i = 0;
    while i + 4 <= extra.len() {
        let end = i + 4 + u16_at(extra, i + 2) as usize;
        if end > extra.len() {
            return None;
        }
        if u16_at(extra, i) == id {
            return Some(&extra[i + 4..end]);
        }
        i = end;
    }
    None
}

/// One entry of the archive's file list, with its real sizes and position.
#[derive(Clone)]
struct Record {
    /// The fixed part as stored.
    fixed: [u8; 46],
    name: Vec<u8>,
    /// Extra fields, without the ZIP64 one (made again as needed).
    extra: Vec<u8>,
    comment: Vec<u8>,
    size: u64,
    compressed: u64,
    offset: u64,
    /// Where this record is in the file: how the ZIP reader identifies an entry.
    at: u64,
}

impl Record {
    fn flags(&self) -> u16 {
        u16_at(&self.fixed, 8)
    }
    fn crc(&self) -> u32 {
        u32_at(&self.fixed, 16)
    }

    fn bytes(&self) -> io::Result<Vec<u8>> {
        let mut fixed = self.fixed;
        let mut big = vec![];
        for (at, v) in [(24, self.size), (20, self.compressed), (42, self.offset)] {
            put32(&mut fixed, at, v.min(MAX32) as u32);
            if v >= MAX32 {
                big.extend_from_slice(&v.to_le_bytes());
            }
        }
        let mut extra = vec![];
        if !big.is_empty() {
            extra.extend_from_slice(&EXTRA_ZIP64.to_le_bytes());
            extra.extend_from_slice(&(big.len() as u16).to_le_bytes());
            extra.extend_from_slice(&big);
            let needed = u16_at(&fixed, 6).max(45);
            put16(&mut fixed, 6, needed);
        }
        extra.extend_from_slice(&self.extra);
        let len = |b: &[u8]| u16::try_from(b.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "A name or its extra data is too long for a ZIP archive."));
        put16(&mut fixed, 28, len(&self.name)?);
        put16(&mut fixed, 30, len(&extra)?);
        put16(&mut fixed, 32, len(&self.comment)?);
        Ok([&fixed[..], &self.name, &extra, &self.comment].concat())
    }
}

/// Every record of the file list, including ones a reader would hide as duplicates.
fn records(f: &mut (impl Read + Seek), start: u64) -> io::Result<Vec<Record>> {
    f.seek(SeekFrom::Start(start))?;
    let (mut out, mut at) = (vec![], start);
    loop {
        let mut sig = [0u8; 4];
        f.read_exact(&mut sig)?;
        if u32::from_le_bytes(sig) != CENTRAL {
            return Ok(out);
        }
        let mut fixed = [0u8; 46];
        fixed[..4].copy_from_slice(&sig);
        f.read_exact(&mut fixed[4..])?;
        let mut part = |n: u16| -> io::Result<Vec<u8>> {
            let mut b = vec![0; n as usize];
            f.read_exact(&mut b)?;
            Ok(b)
        };
        let (name, extra, comment) = (part(u16_at(&fixed, 28))?, part(u16_at(&fixed, 30))?, part(u16_at(&fixed, 32))?);
        let mut big = field(&extra, EXTRA_ZIP64).unwrap_or_default();
        let mut wide = |i: usize| -> io::Result<u64> {
            let v = u32_at(&fixed, i) as u64;
            if v != MAX32 {
                return Ok(v);
            }
            let (head, rest) = big.split_first_chunk::<8>().ok_or_else(|| damaged("a ZIP64 size is missing"))?;
            big = rest;
            Ok(u64::from_le_bytes(*head))
        };
        let (size, compressed, offset) = (wide(24)?, wide(20)?, wide(42)?);
        let len = 46 + name.len() + extra.len() + comment.len();
        out.push(Record { fixed, name, extra: without(&extra, &[EXTRA_ZIP64]), comment, size, compressed, offset, at });
        at += len as u64;
    }
}

type Reader = zip::ZipArchive<BufReader<File>>;

fn open(path: &Path) -> io::Result<(Reader, Vec<Record>)> {
    let zip = zip::ZipArchive::new(BufReader::new(File::open(path)?)).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let records = records(&mut BufReader::new(File::open(path)?), zip.central_directory_start())?;
    Ok((zip, records))
}

/// Why NEXUS won't change this ZIP archive, if so.
pub(super) fn refusal(path: &Path) -> Option<String> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Some("It was opened through a link. Open the archive itself to change it.".into());
    }
    if fs::metadata(path).is_ok_and(|m| m.permissions().readonly()) {
        return Some("The archive file is marked read-only.".into());
    }
    let (zip, records) = match open(path) {
        Ok(r) => r,
        Err(e) => return Some(format!("NEXUS can't read its structure well enough to change it safely. {e}")),
    };
    if zip.offset() != 0 {
        return Some("There is other data in front of the archive (it may be a self-extracting program).".into());
    }
    if zip.len() != records.len() {
        return Some("Several entries in it have the same name.".into());
    }
    if records.iter().any(|r| r.flags() & FLAG_HIDDEN_LIST != 0 || u16_at(&r.fixed, 34) != 0) {
        return Some("It has several parts or an encrypted file list.".into());
    }
    None
}

pub struct NewFile {
    /// Path inside the archive (`/folder/name`).
    pub path: String,
    pub size: u64,
    pub modified: Option<i64>,
}

/// What to change, all at once. Paths are as shown before any of it.
#[derive(Default)]
pub struct Changes {
    pub delete: Vec<String>,
    /// From → to; a folder takes its contents along.
    pub moves: Vec<(String, String)>,
    pub folders: Vec<(String, Option<i64>)>,
    /// Files to add. One already at that path must be in `delete`.
    pub files: Vec<NewFile>,
}

/// Opens the contents of the nth new file.
pub type Source<'a> = &'a mut dyn FnMut(usize) -> io::Result<Box<dyn Read + Send>>;
/// Called with the number of bytes handled; an error stops the work.
pub type Tick<'a> = &'a mut dyn FnMut(u64) -> io::Result<()>;

/// `/a/b/c` → `/a/b`, `/a`.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.char_indices().skip(1).filter(|(_, c)| *c == '/').map(|(i, _)| &path[..i])
}

/// `/a/b/c`, `/a/b`, `/a`.
fn up(path: &str) -> impl Iterator<Item = &str> {
    std::iter::once(path).chain(ancestors(path).collect::<Vec<_>>().into_iter().rev())
}

fn io_err(e: io::Error) -> NexusError {
    let kind = match e.kind() {
        io::ErrorKind::PermissionDenied => ErrorKind::PermissionDenied,
        io::ErrorKind::NotFound => ErrorKind::NotFound,
        _ => ErrorKind::Io,
    };
    NexusError::new(kind, format!("{e} The archive was not changed.")).op("change_archive")
}

/// Counts bytes, so positions are known without asking the file.
struct Out {
    w: BufWriter<File>,
    pos: u64,
}
impl Write for Out {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.w.write(b)?;
        self.pos += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

/// The unfinished archive; removed unless it took the original's place.
struct Partial(Option<PathBuf>);
impl Drop for Partial {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}

fn partial(archive: &Path) -> io::Result<(File, Partial, PathBuf)> {
    for n in 1..100 {
        let mut p = archive.as_os_str().to_owned();
        p.push(if n == 1 { ".nexus-partial".to_string() } else { format!(".{n}.nexus-partial") });
        let p = PathBuf::from(p);
        match fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(f) => return Ok((f, Partial(Some(p.clone())), p)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("Too many unfinished archives (.nexus-partial) are in the archive's folder."))
}

/// Pass exactly `len` bytes on; returns their CRC-32.
fn pass(r: &mut dyn Read, w: &mut dyn Write, len: u64, tick: Tick) -> io::Result<u32> {
    let mut buf = vec![0u8; 1 << 18];
    let (mut left, mut h) = (len, crc32fast::Hasher::new());
    while left > 0 {
        let want = left.min(buf.len() as u64) as usize;
        let n = match r.read(&mut buf[..want]) {
            Ok(0) => return Err(damaged("an entry's data is incomplete")),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        h.update(&buf[..n]);
        w.write_all(&buf[..n])?;
        left -= n as u64;
        tick(n as u64)?;
    }
    Ok(h.finalize())
}

/// How a written entry is checked when it is read back.
enum Check {
    /// Copied: CRC-32 of the stored bytes.
    Stored(u32),
    /// New: its contents must unpack to the CRC-32 in its record.
    Unpacked,
}

enum Todo {
    /// The entry, and its new path if that changes.
    Keep(Box<Record>, Option<String>),
    Folder(String, Option<i64>),
    File(usize),
}

fn new_record(path: &str, dir: bool, modified: Option<i64>) -> Record {
    let mut fixed = [0u8; 46];
    put32(&mut fixed, 0, CENTRAL);
    put16(&mut fixed, 4, 20);
    put16(&mut fixed, 6, 20);
    let name = format!("{}{}", path.trim_start_matches('/'), if dir { "/" } else { "" });
    put16(&mut fixed, 8, if name.is_ascii() { 0 } else { FLAG_UTF8 });
    put16(&mut fixed, 10, if dir { 0 } else { 8 });
    let (date, time) = crate::transfer::compress::zip_time(modified).map(|t| (t.datepart(), t.timepart())).unwrap_or(NO_DATE);
    put16(&mut fixed, 12, time);
    put16(&mut fixed, 14, date);
    put32(&mut fixed, 38, if dir { 0x10 } else { 0x20 });
    Record { fixed, name: name.into_bytes(), extra: vec![], comment: vec![], size: 0, compressed: 0, offset: 0, at: 0 }
}

/// The local header of a new entry; `big` leaves room for 64-bit sizes.
fn local_header(r: &Record, big: bool) -> Vec<u8> {
    let mut h = vec![0u8; 30];
    put32(&mut h, 0, LOCAL);
    h[4..14].copy_from_slice(&r.fixed[6..16]);
    put32(&mut h, 14, r.crc());
    put32(&mut h, 18, if big { MAX32 as u32 } else { r.compressed as u32 });
    put32(&mut h, 22, if big { MAX32 as u32 } else { r.size as u32 });
    put16(&mut h, 26, r.name.len() as u16);
    put16(&mut h, 28, if big { 20 } else { 0 });
    h.extend_from_slice(&r.name);
    if big {
        h.extend_from_slice(&EXTRA_ZIP64.to_le_bytes());
        h.extend_from_slice(&16u16.to_le_bytes());
        h.extend_from_slice(&r.size.to_le_bytes());
        h.extend_from_slice(&r.compressed.to_le_bytes());
    }
    h
}

fn keep(src: &mut File, out: &mut Out, mut r: Record, path: Option<&str>, tick: Tick) -> io::Result<(Record, Check)> {
    src.seek(SeekFrom::Start(r.offset))?;
    let mut h = [0u8; 30];
    src.read_exact(&mut h)?;
    if u32_at(&h, 0) != LOCAL {
        return Err(damaged("an entry isn't where the file list says"));
    }
    let mut name = vec![0; u16_at(&h, 26) as usize];
    src.read_exact(&mut name)?;
    let mut extra = vec![0; u16_at(&h, 28) as usize];
    src.read_exact(&mut extra)?;
    let wide = field(&extra, EXTRA_ZIP64).is_some() || r.size >= MAX32 || r.compressed >= MAX32;
    if let Some(path) = path {
        let dir = r.name.ends_with(b"/") || r.name.ends_with(b"\\");
        name = format!("{}{}", path.trim_start_matches('/'), if dir { "/" } else { "" }).into_bytes();
        let len = u16::try_from(name.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "The new name is too long for a ZIP archive."))?;
        extra = without(&extra, &[EXTRA_UNICODE_NAME]);
        r.extra = without(&r.extra, &[EXTRA_UNICODE_NAME]);
        r.name = name.clone();
        let utf8 = |flags: u16| if name.is_ascii() { flags } else { flags | FLAG_UTF8 };
        let (local, central) = (utf8(u16_at(&h, 6)), utf8(r.flags()));
        put16(&mut h, 6, local);
        put16(&mut r.fixed, 8, central);
        put16(&mut h, 26, len);
        put16(&mut h, 28, extra.len() as u16);
    }
    r.offset = out.pos;
    out.write_all(&h)?;
    out.write_all(&name)?;
    out.write_all(&extra)?;
    let crc = pass(src, out, r.compressed, tick)?;
    // Which byte proves a ZipCrypto password depends on this flag, so it stays, and so does
    // the block it announces.
    if u16_at(&h, 6) & FLAG_DESCRIPTOR != 0 {
        out.write_all(&DESCRIPTOR.to_le_bytes())?;
        out.write_all(&r.crc().to_le_bytes())?;
        for v in [r.compressed, r.size] {
            if wide {
                out.write_all(&v.to_le_bytes())?;
            } else {
                out.write_all(&(v as u32).to_le_bytes())?;
            }
        }
    }
    Ok((r, Check::Stored(crc)))
}

fn add_file(out: &mut Out, f: &NewFile, mut input: Box<dyn Read + Send>, tick: Tick) -> io::Result<(Record, Check)> {
    let mut r = new_record(&f.path, false, f.modified);
    r.size = f.size;
    r.offset = out.pos;
    // Data that doesn't compress grows a little.
    let big = f.size >= MAX32 - (MAX32 >> 8);
    if big {
        put16(&mut r.fixed, 6, 45);
    }
    if r.name.len() > u16::MAX as usize {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "The name is too long for a ZIP archive."));
    }
    out.write_all(&local_header(&r, big))?;
    let start = out.pos;
    let mut z = flate2::write::DeflateEncoder::new(&mut *out, flate2::Compression::default());
    let changed = || io::Error::other(format!("\"{}\" changed size while it was being added.", f.path));
    let crc = pass(&mut input, &mut z, f.size, tick).map_err(|e| if e.kind() == io::ErrorKind::InvalidData { changed() } else { e })?;
    z.finish()?;
    if input.read(&mut [0u8; 1])? != 0 {
        return Err(changed());
    }
    r.compressed = out.pos - start;
    put32(&mut r.fixed, 16, crc);
    let end = out.pos;
    out.w.seek(SeekFrom::Start(r.offset))?;
    out.w.write_all(&local_header(&r, big))?;
    out.w.seek(SeekFrom::Start(end))?;
    Ok((r, Check::Unpacked))
}

fn finish(out: &mut Out, records: &[Record], comment: &[u8]) -> io::Result<()> {
    let start = out.pos;
    for r in records {
        out.write_all(&r.bytes()?)?;
    }
    let (n, size) = (records.len() as u64, out.pos - start);
    if n >= 0xFFFF || size >= MAX32 || start >= MAX32 {
        let at = out.pos;
        out.write_all(&END64.to_le_bytes())?;
        out.write_all(&44u64.to_le_bytes())?;
        out.write_all(&[45, 0, 45, 0])?;
        out.write_all(&[0; 8])?;
        for v in [n, n, size, start] {
            out.write_all(&v.to_le_bytes())?;
        }
        out.write_all(&LOCATOR64.to_le_bytes())?;
        out.write_all(&[0; 4])?;
        out.write_all(&at.to_le_bytes())?;
        out.write_all(&1u32.to_le_bytes())?;
    }
    let mut e = [0u8; 22];
    put32(&mut e, 0, END);
    put16(&mut e, 8, n.min(0xFFFF) as u16);
    put16(&mut e, 10, n.min(0xFFFF) as u16);
    put32(&mut e, 12, size.min(MAX32) as u32);
    put32(&mut e, 16, start.min(MAX32) as u32);
    put16(&mut e, 20, comment.len() as u16);
    out.write_all(&e)?;
    out.write_all(comment)?;
    out.flush()?;
    crate::transfer::vfs::sync_to_disk(out.w.get_ref())
}

/// Read the new archive back and compare it with what was meant to be written.
fn verify(path: &Path, written: &[(Record, Check)], tick: Tick) -> io::Result<()> {
    let wrong = |m: String| io::Error::new(io::ErrorKind::InvalidData, format!("Checking the new archive failed: {m}."));
    let (zip, now) = open(path)?;
    if now.len() != written.len() || zip.len() != written.len() {
        return Err(wrong(format!("{} entries were expected, {} are there", written.len(), now.len().min(zip.len()))));
    }
    let mut f = File::open(path)?;
    for (r, (want, check)) in now.iter().zip(written) {
        let name = String::from_utf8_lossy(&want.name);
        if r.bytes()? != want.bytes()? {
            return Err(wrong(format!("\"{name}\" is listed differently")));
        }
        f.seek(SeekFrom::Start(r.offset))?;
        let mut h = [0u8; 30];
        f.read_exact(&mut h)?;
        let mut local = vec![0; u16_at(&h, 26) as usize];
        f.read_exact(&mut local)?;
        if u32_at(&h, 0) != LOCAL {
            return Err(wrong(format!("\"{name}\" isn't where it should be")));
        }
        f.seek(SeekFrom::Current(u16_at(&h, 28) as i64))?;
        let same = match check {
            Check::Stored(crc) => pass(&mut f, &mut io::sink(), r.compressed, tick)? == *crc,
            Check::Unpacked => {
                let mut z = flate2::read::DeflateDecoder::new(BufReader::new((&f).take(r.compressed)));
                local == r.name && pass(&mut z, &mut io::sink(), r.size, tick)? == r.crc() && z.read(&mut [0u8; 1])? == 0
            }
        };
        if !same {
            return Err(wrong(format!("the data of \"{name}\" doesn't match")));
        }
    }
    Ok(())
}

/// Bytes `apply` will report through its tick: everything is written once and read back once.
fn work(todo: &[Todo], c: &Changes) -> u64 {
    todo.iter()
        .map(|t| match t {
            Todo::Keep(r, _) => r.compressed * 2,
            Todo::Folder(..) => 0,
            Todo::File(i) => c.files[*i].size * 2,
        })
        .sum()
}

/// Decide what the new archive holds. Fails if two items would have the same name.
fn plan(zip: &mut Reader, records: Vec<Record>, c: &Changes) -> NexusResult<Vec<Todo>> {
    let taken = |p: &str| NexusError::new(ErrorKind::AlreadyExists, format!("\"{}\" already exists in the archive.", p.trim_start_matches('/'))).op("change_archive");
    // Where the reader shows each record (it knows the old name encodings).
    let mut shown: HashMap<u64, String> = HashMap::new();
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(|e| io_err(io::Error::other(format!("{e}."))))?;
        if let Some(parts) = safe_components(f.name()) {
            shown.insert(f.central_header_start(), format!("/{}", parts.join("/")));
        }
    }
    // Looked up by a path and the folders above it: both lists can be long.
    let delete: HashSet<&str> = c.delete.iter().map(String::as_str).collect();
    let moves: HashMap<&str, &str> = c.moves.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let deleted = |p: &str| up(p).any(|a| delete.contains(a));
    let mut todo = vec![];
    // Path, is a folder, is new here.
    let mut after: Vec<(String, bool, bool)> = vec![];
    for r in records {
        let Some(path) = shown.get(&r.at) else {
            // Not shown (unsafe name): stays as it is.
            todo.push(Todo::Keep(Box::new(r), None));
            continue;
        };
        if deleted(path) {
            continue;
        }
        let dir = r.name.ends_with(b"/") || r.name.ends_with(b"\\");
        let to = up(path).find_map(|a| moves.get(a).map(|to| format!("{to}{}", &path[a.len()..])));
        after.push((to.clone().unwrap_or_else(|| path.clone()), dir, to.is_some()));
        todo.push(Todo::Keep(Box::new(r), to));
    }
    for (p, m) in &c.folders {
        after.push((p.clone(), true, true));
        todo.push(Todo::Folder(p.clone(), *m));
    }
    for (i, f) in c.files.iter().enumerate() {
        after.push((f.path.clone(), false, true));
        todo.push(Todo::File(i));
    }

    let mut folders: HashSet<String> = HashSet::new();
    let mut files: HashMap<String, u32> = HashMap::new();
    for (p, dir, _) in &after {
        let p = p.to_lowercase();
        folders.extend(ancestors(&p).map(String::from));
        if *dir {
            folders.insert(p);
        } else {
            *files.entry(p).or_default() += 1;
        }
    }
    for (p, dir, _) in after.iter().filter(|a| a.2) {
        let low = p.to_lowercase();
        if ancestors(&low).any(|a| files.contains_key(a)) || if *dir { files.contains_key(&low) } else { files[&low] > 1 || folders.contains(&low) } {
            return Err(taken(p));
        }
    }

    // Many archives don't list folders, only the files in them. One that lost its last item
    // to a delete or a move still exists for the user, so it is listed from now on.
    let mut emptied: Vec<String> = vec![];
    let mut seen = HashSet::new();
    for p in c.delete.iter().chain(c.moves.iter().map(|m| &m.0)) {
        let Some(folder) = ancestors(p).last() else { continue };
        let gone = deleted(folder) || up(folder).any(|a| moves.contains_key(a));
        if !gone && !folders.contains(&folder.to_lowercase()) && seen.insert(folder) {
            emptied.push(folder.to_string());
        }
    }
    todo.extend(emptied.into_iter().map(|p| Todo::Folder(p, None)));
    Ok(todo)
}

/// Write the changed archive and put it in the original's place. `total` learns how many
/// bytes there are to handle before the first tick. On any error the original is untouched.
pub(super) fn apply(index: &ArchiveIndex, c: &Changes, source: Source, total: &mut dyn FnMut(u64), tick: Tick) -> NexusResult<()> {
    let archive = &index.archive;
    index.check_unchanged().map_err(io_err)?;
    let (mut zip, records) = open(archive).map_err(io_err)?;
    let comment = zip.comment().to_vec();
    let todo = plan(&mut zip, records, c)?;
    drop(zip);
    total(work(&todo, c));

    let needed = index.stamp.0 + c.files.iter().map(|f| f.size).sum::<u64>();
    if let Some(free) = archive.parent().and_then(free_bytes).filter(|free| *free < needed.saturating_add(FREE_SPACE_MARGIN)) {
        return Err(NexusError::new(
            ErrorKind::Io,
            format!("Changing an archive writes a new one next to it first, which needs up to {} MB free; only {} MB are free. The archive was not changed.", needed / 1_048_576 + 1, free / 1_048_576),
        )
        .op("change_archive"));
    }

    let mut src = File::open(archive).map_err(io_err)?;
    let (file, mut unfinished, tmp) = partial(archive).map_err(io_err)?;
    let write = || -> io::Result<Vec<(Record, Check)>> {
        let mut out = Out { w: BufWriter::with_capacity(1 << 18, file), pos: 0 };
        let mut written = Vec::with_capacity(todo.len());
        for t in todo {
            written.push(match t {
                Todo::Keep(r, to) => keep(&mut src, &mut out, *r, to.as_deref(), tick)?,
                Todo::Folder(p, modified) => {
                    let mut r = new_record(&p, true, modified);
                    r.offset = out.pos;
                    out.write_all(&local_header(&r, false))?;
                    (r, Check::Stored(0))
                }
                Todo::File(i) => add_file(&mut out, &c.files[i], source(i)?, tick)?,
            });
        }
        let list: Vec<Record> = written.iter().map(|w| w.0.clone()).collect();
        finish(&mut out, &list, &comment)?;
        Ok(written)
    };
    let written = write().map_err(io_err)?;
    verify(&tmp, &written, tick).map_err(io_err)?;
    if let Some(mark) = crate::transfer::vfs::zone_mark(archive) {
        use crate::transfer::vfs::Vfs;
        crate::transfer::vfs::LocalFs.set_origin_mark(&tmp.to_string_lossy(), &mark);
    }
    drop(src);
    index.check_unchanged().map_err(io_err)?;
    fs::rename(&tmp, archive).map_err(io_err)?;
    unfinished.0 = None;
    debug_assert!(stamp(archive).is_ok());
    Ok(())
}
