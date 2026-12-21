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
    /// Rename; when `replace` is true an existing file at `to` is replaced.
    fn rename(&self, from: &str, to: &str, replace: bool) -> io::Result<()>;
    fn remove_file(&self, path: &str) -> io::Result<()>;
    fn remove_dir(&self, path: &str) -> io::Result<()>;
    fn open_read(&self, path: &str) -> io::Result<Box<dyn Read + Send>>;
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
    /// Create or truncate.
    fn create(&self, path: &str) -> io::Result<Box<dyn VWrite>>;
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

pub struct LocalFs;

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
        a.trim_end_matches('\\').eq_ignore_ascii_case(b.trim_end_matches('\\'))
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

    fn rename(&self, from: &str, to: &str, _replace: bool) -> io::Result<()> {
        // MoveFileEx(REPLACE_EXISTING): atomic replace on the same volume. The
        // engine checks for an existing destination itself when !replace.
        fs::rename(from, to)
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
