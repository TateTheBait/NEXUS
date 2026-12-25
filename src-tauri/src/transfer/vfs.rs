//! The small, blocking filesystem interface the transfer engine runs on.
//!
//! The engine's safety rules (temp file → verify → rename, never overwrite
//! without a decision, verify before deleting a move's source) live in one
//! place and work for any pair of providers: local→local, local→SFTP,
//! SFTP→local, SFTP→SFTP. Implementations map their errors to `io::Error`
//! so the engine reports them uniformly.
//!
//! Methods are blocking; the engine runs on a `spawn_blocking` thread.

use crate::providers::local::normalize_local_path;
use crate::volumes::volume_root;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VKind {
    File,
    Dir,
    Link,
    Other,
}

#[derive(Debug, Clone, Copy)]
pub struct VStat {
    pub kind: VKind,
    pub size: u64,
    /// Milliseconds since the Unix epoch.
    pub modified: Option<i64>,
}

/// An output file being written. `finish` flushes and closes it.
pub trait VWrite: Write + Send {
    fn finish(self: Box<Self>, modified: Option<i64>) -> io::Result<()>;
}

pub trait Vfs: Send + Sync {
    fn provider_id(&self) -> &str;

    // Path handling (each provider has its own dialect).
    fn join(&self, dir: &str, name: &str) -> String;
    fn file_name(&self, path: &str) -> Option<String>;
    fn parent(&self, path: &str) -> Option<String>;
    fn same_path(&self, a: &str, b: &str) -> bool;
    /// True if `path` is `ancestor` or inside it.
    fn is_within(&self, path: &str, ancestor: &str) -> bool;
    /// Validate and normalize a path supplied by the frontend.
    fn normalize(&self, path: &str) -> io::Result<String>;
    /// Whether `from` can be moved to `to` by a rename (same volume / same server).
    fn can_rename(&self, from: &str, to: &str) -> bool;

    /// Stat without following links. `Ok(None)` = does not exist.
    fn lstat(&self, path: &str) -> io::Result<Option<VStat>>;
    fn list(&self, path: &str) -> io::Result<Vec<(String, VStat)>>;
    fn mkdir_all(&self, path: &str) -> io::Result<()>;
    /// Rename. With `replace` an existing file at `to` is replaced; without it, an
    /// existing item at `to` makes this fail with `AlreadyExists`, checked by the
    /// system in the same step where possible (never a silent overwrite).
    /// An archive opened as a folder: it is changed as a whole, not file by file.
    fn archive(&self) -> Option<std::sync::Arc<crate::archive::OpenArchive>> {
        None
    }
    fn rename(&self, from: &str, to: &str, replace: bool) -> io::Result<()>;
    fn remove_file(&self, path: &str) -> io::Result<()>;
    fn remove_dir(&self, path: &str) -> io::Result<()>;
    fn open_read(&self, path: &str) -> io::Result<Box<dyn Read + Send>>;
    /// An item without contents of its own that can still be saved as a file, such as a Google
    /// document: a path under which that file can be read, and the file's name.
    fn exported(&self, _path: &str) -> io::Result<Option<(String, String)>> {
        Ok(None)
    }
    /// Read from byte `offset` on. Providers that can seek override this;
    /// the fallback reads and discards the first `offset` bytes.
    fn open_read_at(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let mut r = self.open_read(path)?;
        let skipped = io::copy(&mut (&mut r).take(offset), &mut io::sink())?;
        if skipped != offset {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the file is shorter than expected"));
        }
        Ok(r)
    }
    /// Make sure a finished file is on the disk itself, not only in a write cache.
    /// Called before the engine gives up the only other copy (a move's source, a replaced file).
    fn sync_file(&self, _path: &str) -> io::Result<()> {
        Ok(())
    }
    /// `new` is about to replace `existing`: give it the attributes that belong to the
    /// place rather than the contents (Unix permissions). Best effort.
    fn keep_attributes(&self, _existing: &str, _new: &str) {}
    /// Windows' "came from the internet" mark (the Zone.Identifier stream), if the file has one.
    fn origin_mark(&self, _path: &str) -> Option<Vec<u8>> {
        None
    }
    /// Carry that mark to a copy, so Windows keeps warning before running it. Best effort:
    /// FAT and exFAT drives and servers can't store it.
    fn set_origin_mark(&self, _path: &str, _mark: &[u8]) {}
    /// Create or truncate.
    fn create(&self, path: &str) -> io::Result<Box<dyn VWrite>>;
    /// Create or truncate, for a file of `size` bytes last changed at `modified`. Uploads
    /// over HTTP must announce the size, and set the date, before the contents.
    fn create_sized(&self, path: &str, _size: u64, _modified: Option<i64>) -> io::Result<Box<dyn VWrite>> {
        self.create(path)
    }
    /// Create `tmp`, which will be renamed to `dst`. See `holds_uploads`.
    fn create_for(&self, tmp: &str, _dst: &str, size: u64, modified: Option<i64>) -> io::Result<Box<dyn VWrite>> {
        self.create_sized(tmp, size, modified)
    }
    /// The server holds an upload back until it is renamed to its place, and has checked its
    /// contents against a checksum on arrival. It can't be read before that.
    fn holds_uploads(&self) -> bool {
        false
    }
    /// A name for the item itself, whichever connection it is reached through, if there is one.
    fn identity(&self, _path: &str) -> Option<String> {
        None
    }
    /// Whether a partial file can be continued, so it is worth keeping after a failure.
    fn can_append(&self) -> bool {
        true
    }
    /// Open an existing file to continue writing at `offset` (its current size), for resuming.
    /// Providers that can't do this keep the default, and copies start over.
    fn append(&self, _path: &str, _offset: u64) -> io::Result<Box<dyn VWrite>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "resuming is not supported here"))
    }
}

pub fn ms(t: std::time::SystemTime) -> Option<i64> {
    t.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as i64)
}

// ---------------------------------------------------------------------------

const ZONE_STREAM: &str = "Zone.Identifier";

/// The "came from the internet" mark Windows and browsers put on downloads.
pub fn zone_mark(path: &Path) -> Option<Vec<u8>> {
    let mut stream = path.as_os_str().to_owned();
    stream.push(format!(":{ZONE_STREAM}"));
    let mut v = Vec::new();
    File::open(stream).ok()?.take(64 * 1024).read_to_end(&mut v).ok()?;
    (!v.is_empty()).then_some(v)
}

/// Rename that fails with `AlreadyExists` instead of replacing. `std::fs::rename`
/// replaces an existing file, and checking first leaves a gap another program can use.
#[cfg(windows)]
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    // std adds the long-path prefix by itself; a direct call has to.
    let wide = |p: &Path| -> io::Result<Vec<u16>> {
        let s: Vec<u16> = std::path::absolute(p)?.as_os_str().encode_wide().collect();
        let starts = |x: &str| s.starts_with(&x.encode_utf16().collect::<Vec<_>>());
        let (prefix, skip) = if s.len() < 240 || starts(r"\\?\") || starts(r"\\.\") {
            ("", 0)
        } else if starts(r"\\") {
            (r"\\?\UNC\", 2)
        } else {
            (r"\\?\", 0)
        };
        Ok(prefix.encode_utf16().chain(s[skip..].iter().copied()).chain(Some(0)).collect())
    };
    let (f, t) = (wide(from)?, wide(to)?);
    // No flags: neither REPLACE_EXISTING nor COPY_ALLOWED.
    if unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(from, to)
}

pub struct LocalFs;

/// Make sure a file is on the disk itself, where the place it is on can do that.
pub fn sync_to_disk(f: &File) -> io::Result<()> {
    match f.sync_all() {
        // ERROR_INVALID_FUNCTION / ERROR_NOT_SUPPORTED: some network servers have no flush.
        Err(e) if matches!(e.raw_os_error(), Some(1 | 50)) => Ok(()),
        r => r,
    }
}

fn local_stat(md: &fs::Metadata) -> VStat {
    let ft = md.file_type();
    VStat {
        kind: if ft.is_symlink() {
            VKind::Link
        } else if ft.is_dir() {
            VKind::Dir
        } else if ft.is_file() {
            VKind::File
        } else {
            VKind::Other
        },
        size: if ft.is_file() { md.len() } else { 0 },
        modified: md.modified().ok().and_then(ms),
    }
}

struct LocalWriter(File);

impl Write for LocalWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl VWrite for LocalWriter {
    fn finish(mut self: Box<Self>, modified: Option<i64>) -> io::Result<()> {
        self.0.flush()?;
        if let Some(m) = modified.filter(|m| *m >= 0) {
            let _ = self.0.set_modified(UNIX_EPOCH + Duration::from_millis(m as u64));
        }
        Ok(())
    }
}

impl Vfs for LocalFs {
    fn provider_id(&self) -> &str {
        crate::providers::local::LOCAL_PROVIDER_ID
    }

    fn join(&self, dir: &str, name: &str) -> String {
        Path::new(dir).join(name).to_string_lossy().into_owned()
    }

    fn file_name(&self, path: &str) -> Option<String> {
        Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned())
    }

    fn parent(&self, path: &str) -> Option<String> {
        Path::new(path).parent().map(|p| p.to_string_lossy().into_owned())
    }

    fn same_path(&self, a: &str, b: &str) -> bool {
        // Windows ignores case for every alphabet, not only A–Z.
        a.trim_end_matches('\\').to_lowercase() == b.trim_end_matches('\\').to_lowercase()
    }

    fn is_within(&self, path: &str, ancestor: &str) -> bool {
        let p = path.to_lowercase();
        let a = ancestor.trim_end_matches('\\').to_lowercase();
        p == a || p.starts_with(&format!("{a}\\"))
    }

    fn normalize(&self, path: &str) -> io::Result<String> {
        normalize_local_path(path)
            .map(|p| p.to_string_lossy().into_owned())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.message))
    }

    fn can_rename(&self, from: &str, to: &str) -> bool {
        match (volume_root(Path::new(from)), volume_root(Path::new(to))) {
            (Some(x), Some(y)) => self.same_path(&x.to_string_lossy(), &y.to_string_lossy()),
            _ => false,
        }
    }

    fn lstat(&self, path: &str) -> io::Result<Option<VStat>> {
        match fs::symlink_metadata(path) {
            Ok(md) => Ok(Some(local_stat(&md))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn list(&self, path: &str) -> io::Result<Vec<(String, VStat)>> {
        let mut out = Vec::new();
        for item in fs::read_dir(path)? {
            let item = item?;
            // DirEntry::metadata does not follow links on Windows.
            let md = item.metadata()?;
            out.push((item.file_name().to_string_lossy().into_owned(), local_stat(&md)));
        }
        Ok(out)
    }

    fn mkdir_all(&self, path: &str) -> io::Result<()> {
        fs::create_dir_all(path)
    }

    fn rename(&self, from: &str, to: &str, replace: bool) -> io::Result<()> {
        if replace {
            fs::rename(from, to) // atomic replace on the same volume
        } else {
            rename_new(Path::new(from), Path::new(to))
        }
    }

    fn sync_file(&self, path: &str) -> io::Result<()> {
        sync_to_disk(&fs::OpenOptions::new().write(true).open(path)?)
    }

    fn origin_mark(&self, path: &str) -> Option<Vec<u8>> {
        zone_mark(Path::new(path))
    }

    fn set_origin_mark(&self, path: &str, mark: &[u8]) {
        let _ = fs::write(format!("{path}:{ZONE_STREAM}"), mark);
    }

    fn remove_file(&self, path: &str) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn remove_dir(&self, path: &str) -> io::Result<()> {
        fs::remove_dir(path)
    }

    fn open_read(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(File::open(path)?))
    }

    fn open_read_at(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let mut f = File::open(path)?;
        f.seek(SeekFrom::Start(offset))?;
        Ok(Box::new(f))
    }

    fn create(&self, path: &str) -> io::Result<Box<dyn VWrite>> {
        Ok(Box::new(LocalWriter(File::create(path)?)))
    }

    fn append(&self, path: &str, offset: u64) -> io::Result<Box<dyn VWrite>> {
        let mut f = fs::OpenOptions::new().write(true).open(path)?;
        if f.metadata()?.len() != offset {
            return Err(io::Error::other("the partial file changed size"));
        }
        f.seek(SeekFrom::Start(offset))?;
        Ok(Box::new(LocalWriter(f)))
    }
}
