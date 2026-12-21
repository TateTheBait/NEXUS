//! "Compress to ZIP" as a transfer job.
//!
//! Same guarantees as copies: the archive is written to `<name>.nexus-partial`,
//! then verified by reading it back (every entry's name, size and CRC-32), and
//! only then renamed into place. An existing archive is never replaced unless the
//! user chose Replace. A source that can't be read fails the whole job rather than
//! producing an archive that silently misses files. Links and special files are
//! skipped and reported, as in copies.

use super::*;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use zip::write::SimpleFileOptions;

const LARGE_FILE: u64 = 0xFFFF_FFFF;

struct Item {
    src: String,
    /// Name inside the archive, `/`-separated.
    name: String,
    is_dir: bool,
    size: u64,
    modified: Option<i64>,
}

/// ZIP stores local wall-clock time.
#[cfg(windows)]
fn zip_time(ms: Option<i64>) -> Option<zip::DateTime> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
    use windows_sys::Win32::System::Time::FileTimeToSystemTime;
    let t = (u64::try_from(ms?).ok()? + 11_644_473_600_000) * 10_000;
    let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let mut local = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    if unsafe { FileTimeToLocalFileTime(&ft, &mut local) } == 0 || unsafe { FileTimeToSystemTime(&local, &mut st) } == 0 {
        return None;
    }
    // ZIP can't store dates before 1980; those entries get the default time.
    zip::DateTime::from_date_and_time(st.wYear, st.wMonth as u8, st.wDay as u8, st.wHour as u8, st.wMinute as u8, st.wSecond as u8).ok()
}

#[cfg(not(windows))]
fn zip_time(_: Option<i64>) -> Option<zip::DateTime> {
    None
}

/// Compression writes only to Windows paths (this PC or an SMB share), already
/// normalized by the destination provider.
fn local_path(dest: &str) -> io::Result<std::path::PathBuf> {
    Ok(std::path::PathBuf::from(dest))
}

impl Runner {
    fn collect(&mut self, src: &str, name: &str, out: &mut Vec<Item>) {
        let items = match self.src_fs.list(src) {
            Ok(r) => r,
            Err(e) => {
                self.issue(false, src, io_msg(&e, src));
                return;
            }
        };
        for (child, st) in items {
            if self.cancelled() {
                return;
            }
            let p = self.src_fs.join(src, &child);
            let n = format!("{name}/{child}");
            match st.kind {
                VKind::Link => {
                    self.issue(true, &p, "Skipped: links are not followed or added to archives.".into());
                    self.mgr.update(self.id, false, |s| s.skipped_files += 1);
                }
                VKind::Other => {
                    self.issue(true, &p, "Skipped: not a regular file (device, socket or pipe).".into());
                    self.mgr.update(self.id, false, |s| s.skipped_files += 1);
                }
                VKind::Dir => {
                    out.push(Item { src: p.clone(), name: n.clone(), is_dir: true, size: 0, modified: st.modified });
                    self.collect(&p, &n, out);
                }
                VKind::File => out.push(Item { src: p, name: n, is_dir: false, size: st.size, modified: st.modified }),
            }
        }
    }

    pub(super) fn run_compress(mut self) {
        self.mgr.update(self.id, true, |s| s.status = JobStatus::Planning);
        let mut items = vec![];
        for src in self.sources.clone() {
            let Some(name) = self.src_fs.file_name(&src) else { continue };
            match self.src_fs.lstat(&src) {
                Ok(Some(st)) if st.kind == VKind::Dir => {
                    items.push(Item { src: src.clone(), name: name.clone(), is_dir: true, size: 0, modified: st.modified });
                    self.collect(&src, &name, &mut items);
                }
                Ok(Some(st)) if st.kind == VKind::File => items.push(Item { src, name, is_dir: false, size: st.size, modified: st.modified }),
                Ok(Some(_)) => {
                    self.issue(true, &src, "Skipped: links and special files are not added to archives.".into());
                    self.mgr.update(self.id, false, |s| s.skipped_files += 1);
                }
                Ok(None) => self.issue(false, &src, "It no longer exists.".into()),
                Err(e) => self.issue(false, &src, io_msg(&e, &src)),
            }
        }
        if self.cancelled() {
            return self.mgr.finish(self.id, JobStatus::Cancelled, None);
        }
        let errors_before = self.mgr.get(self.id).map(|s| s.errors.len()).unwrap_or(0);
        if errors_before > 0 {
            return self.mgr.finish(self.id, JobStatus::Failed, Some("Some selected items couldn't be read, so no archive was made.".into()));
        }
        let (tb, tf) = items.iter().filter(|i| !i.is_dir).fold((0, 0), |(b, f), i| (b + i.size, f + 1));
        self.mgr.update(self.id, true, |s| {
            s.total_bytes = tb * 2; // written once, read back once to verify
            s.total_files = tf;
            s.status = JobStatus::Running;
        });

        // The archive file itself is the one destination that can conflict.
        let label = self.sources.first().cloned().unwrap_or_default();
        let dest = self.dest.clone();
        let (target, replace) = match self.resolve(&label, &dest) {
            Resolution::Write { dst, replace } => (dst, replace),
            Resolution::Skip => {
                return self.mgr.finish(self.id, JobStatus::Completed, Some("Skipped: an archive with that name already exists.".into()));
            }
            Resolution::Cancel => return self.mgr.finish(self.id, JobStatus::Cancelled, Some(CANCELLED_MSG.into())),
        };
        let (final_path, tmp) = match local_path(&target) {
            Ok(p) => {
                let mut t = p.clone().into_os_string();
                t.push(".nexus-partial");
                (p, std::path::PathBuf::from(t))
            }
            Err(e) => return self.mgr.finish(self.id, JobStatus::Failed, Some(io_msg(&e, &target))),
        };
        self.mgr.update(self.id, true, |s| s.destination = target.clone());

        match self.write_zip(&items, &tmp) {
            Ok(true) => {}
            Ok(false) => {
                let _ = fs::remove_file(&tmp);
                return self.mgr.finish(self.id, JobStatus::Cancelled, Some("Cancelled. No archive was made.".into()));
            }
            Err(msg) => {
                let _ = fs::remove_file(&tmp);
                return self.mgr.finish(self.id, JobStatus::Failed, Some(format!("{msg} No archive was made.")));
            }
        }
        match self.verify_zip(&items, &tmp) {
            Ok(true) => {}
            Ok(false) => {
                let _ = fs::remove_file(&tmp);
                return self.mgr.finish(self.id, JobStatus::Cancelled, Some("Cancelled. No archive was made.".into()));
            }
            Err(msg) => {
                let _ = fs::remove_file(&tmp);
                return self.mgr.finish(self.id, JobStatus::Failed, Some(format!("Verification failed: {msg} No archive was made.")));
            }
        }
        if !replace && final_path.exists() {
            let _ = fs::remove_file(&tmp);
            return self.mgr.finish(self.id, JobStatus::Failed, Some(format!("\"{target}\" appeared while compressing; it was not overwritten.")));
        }
        if let Err(e) = self.dst_fs.rename(&tmp.to_string_lossy(), &target, replace) {
            let _ = fs::remove_file(&tmp);
            return self.mgr.finish(self.id, JobStatus::Failed, Some(io_msg(&e, &target)));
        }
        let warnings = self.mgr.get(self.id).map(|s| s.warnings.len()).unwrap_or(0);
        self.mgr.finish(self.id, if warnings == 0 { JobStatus::Completed } else { JobStatus::CompletedWithErrors }, None);
    }

    /// Ok(false) = cancelled.
    fn write_zip(&mut self, items: &[Item], tmp: &std::path::Path) -> Result<bool, String> {
        let file = File::create(tmp).map_err(|e| io_msg(&e, &tmp.to_string_lossy()))?;
        let mut zip = zip::ZipWriter::new(BufWriter::new(file));
        let mut buf = vec![0u8; 1 << 20];
        for it in items {
            self.wait_if_paused();
            if self.cancelled() {
                return Ok(false);
            }
            let mut opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(it.size >= LARGE_FILE);
            if let Some(t) = zip_time(it.modified) {
                opts = opts.last_modified_time(t);
            }
            if it.is_dir {
                zip.add_directory(format!("{}/", it.name), opts).map_err(|e| format!("Could not add \"{}\": {e}.", it.name))?;
                continue;
            }
            self.mgr.update(self.id, true, |s| s.current = Some(it.src.clone()));
            zip.start_file(it.name.clone(), opts).map_err(|e| format!("Could not add \"{}\": {e}.", it.name))?;
            let mut input = self.src_fs.open_read(&it.src).map_err(|e| format!("Could not read \"{}\": {}.", it.src, io_msg(&e, &it.src)))?;
            let mut read = 0u64;
            loop {
                self.wait_if_paused();
                if self.cancelled() {
                    return Ok(false);
                }
                let n = match input.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(format!("Could not read \"{}\": {}.", it.src, io_msg(&e, &it.src))),
                };
                zip.write_all(&buf[..n]).map_err(|e| io_msg(&e, &tmp.to_string_lossy()))?;
                read += n as u64;
                self.progress(n as u64, false);
            }
            if read != it.size {
                return Err(format!("\"{}\" changed size while it was being compressed ({} bytes listed, {read} read).", it.src, it.size));
            }
            self.mgr.update(self.id, false, |s| s.done_files += 1);
        }
        let mut w = zip.finish().map_err(|e| format!("Could not finish the archive: {e}."))?;
        w.flush().map_err(|e| io_msg(&e, &tmp.to_string_lossy()))?;
        w.into_inner().map_err(|e| e.to_string())?.sync_all().map_err(|e| io_msg(&e, &tmp.to_string_lossy()))?;
        Ok(true)
    }

    /// Read the written archive back: every item present with its size, every CRC-32 correct.
    fn verify_zip(&mut self, items: &[Item], tmp: &std::path::Path) -> Result<bool, String> {
        let mut zip = zip::ZipArchive::new(BufReader::new(File::open(tmp).map_err(|e| e.to_string())?)).map_err(|e| format!("the archive can't be read back ({e})."))?;
        let mut buf = vec![0u8; 1 << 20];
        for it in items {
            let name = if it.is_dir { format!("{}/", it.name) } else { it.name.clone() };
            let mut f = zip.by_name(&name).map_err(|_| format!("\"{}\" is missing from the archive.", it.name))?;
            if it.is_dir {
                continue;
            }
            if f.size() != it.size {
                return Err(format!("\"{}\" has the wrong size in the archive.", it.name));
            }
            loop {
                if self.cancelled() {
                    return Ok(false);
                }
                // Reading to the end makes the zip reader check the CRC-32.
                let n = f.read(&mut buf).map_err(|e| format!("\"{}\" failed its check ({e}).", it.name))?;
                if n == 0 {
                    break;
                }
                self.progress(n as u64, false);
            }
            self.mgr.update(self.id, false, |s| s.verified_files += 1);
        }
        Ok(true)
    }
}
