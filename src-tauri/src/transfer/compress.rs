//! "Compress" as a transfer job: ZIP, 7z, TAR, TAR.GZ, TAR.BZ2, TAR.XZ, TAR.ZST
//! (chosen by the archive's name).
//!
//! Same guarantees as copies: the archive is written to `<name>.nexus-partial`,
//! then verified by reading it back (every entry's name and size, and every
//! file's CRC-32 against the one computed while writing), and only then renamed
//! into place. An existing archive is never replaced unless the
//! user chose Replace. A source that can't be read fails the whole job rather than
//! producing an archive that silently misses files. Links and special files are
//! skipped and reported, as in copies.

use super::*;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use crate::archive::Format;
use std::collections::HashMap;
use zip::write::SimpleFileOptions;

pub(crate) const FORMATS_MSG: &str = "The archive name must end in .zip, .7z, .tar, .tar.gz, .tar.bz2, .tar.xz or .tar.zst.";

/// The archive format NEXUS can create for this file name.
pub(crate) fn out_format(name: &str) -> Option<Format> {
    let leaf = name.rsplit(['\\', '/']).next().unwrap_or(name);
    Format::detect(leaf).filter(|f| matches!(f, Format::Zip | Format::SevenZ | Format::Tar | Format::TarGz | Format::TarBz2 | Format::TarXz | Format::TarZst))
}

/// What was written for each file: size and CRC-32, compared when reading back.
type Written = HashMap<String, (u64, u32)>;

/// A source file as it is fed to an archive writer: counts, checksums, and
/// fails if the file changes size; `tick` handles pause, cancel and progress.
struct Feed<'a> {
    inner: Box<dyn Read + Send>,
    crc: crc32fast::Hasher,
    read: u64,
    size: u64,
    src: &'a str,
    tick: &'a mut dyn FnMut(usize) -> io::Result<()>,
}

impl Read for Feed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = loop {
            match self.inner.read(buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                r => break r?,
            }
        };
        self.read += n as u64;
        if self.read > self.size || (n == 0 && self.read != self.size) {
            return Err(io::Error::other(format!("\"{}\" changed size while it was being compressed ({} bytes listed, {} read).", self.src, self.size, self.read)));
        }
        self.crc.update(&buf[..n]);
        (self.tick)(n)?;
        Ok(n)
    }
}

/// Marks the error a Feed returns when the user cancels.
pub(super) const CANCEL_MARK: &str = "nexus: cancelled";

/// TAR compressors, each finished explicitly so a failed final write is never ignored.
enum Enc {
    Plain(BufWriter<File>),
    Gz(flate2::write::GzEncoder<BufWriter<File>>),
    Bz(bzip2::write::BzEncoder<BufWriter<File>>),
    Xz(lzma_rust2::XzWriter<BufWriter<File>>),
    Zst(zstd::stream::write::Encoder<'static, BufWriter<File>>),
}

impl Enc {
    fn new(format: Format, f: BufWriter<File>) -> io::Result<Enc> {
        Ok(match format {
            Format::TarGz => Enc::Gz(flate2::write::GzEncoder::new(f, flate2::Compression::default())),
            Format::TarBz2 => Enc::Bz(bzip2::write::BzEncoder::new(f, bzip2::Compression::default())),
            Format::TarXz => Enc::Xz(lzma_rust2::XzWriter::new(f, lzma_rust2::XzOptions::with_preset(6))?),
            Format::TarZst => Enc::Zst(zstd::stream::write::Encoder::new(f, 3)?),
            _ => Enc::Plain(f),
        })
    }
    fn w(&mut self) -> &mut dyn Write {
        match self {
            Enc::Plain(w) => w,
            Enc::Gz(w) => w,
            Enc::Bz(w) => w,
            Enc::Xz(w) => w,
            Enc::Zst(w) => w,
        }
    }
    fn finish(self) -> io::Result<BufWriter<File>> {
        match self {
            Enc::Plain(w) => Ok(w),
            Enc::Gz(w) => w.finish(),
            Enc::Bz(w) => w.finish(),
            Enc::Xz(w) => w.finish(),
            Enc::Zst(w) => w.finish(),
        }
    }
}

impl Write for Enc {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.w().write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.w().flush()
    }
}

/// Milliseconds since 1970 → Windows FILETIME ticks (as 7z stores times).
fn nt_time(ms: i64) -> Option<sevenz_rust2::NtTime> {
    let ticks = 116_444_736_000_000_000i64.checked_add(ms.checked_mul(10_000)?)?;
    (ticks >= 0).then(|| sevenz_rust2::NtTime::from(ticks as u64))
}

const LARGE_FILE: u64 = 0xFFFF_FFFF;

pub(super) struct Item {
    pub(super) src: String,
    /// Name inside the archive, `/`-separated.
    pub(super) name: String,
    pub(super) is_dir: bool,
    pub(super) size: u64,
    pub(super) modified: Option<i64>,
}

/// ZIP stores local wall-clock time.
#[cfg(windows)]
pub(crate) fn zip_time(ms: Option<i64>) -> Option<zip::DateTime> {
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
pub(crate) fn zip_time(_: Option<i64>) -> Option<zip::DateTime> {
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

    /// Everything selected, with names inside the archive that begin with `prefix`.
    pub(super) fn collect_all(&mut self, prefix: &str) -> Vec<Item> {
        let mut items = vec![];
        for src in self.sources.clone() {
            let Some(name) = self.src_fs.file_name(&src).map(|n| format!("{prefix}{n}")) else { continue };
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
        items
    }

    pub(super) fn run_compress(mut self) {
        self.mgr.update(self.id, true, |s| s.status = JobStatus::Planning);
        let items = self.collect_all("");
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
        let tmp = match local_path(&target) {
            Ok(p) => {
                let mut t = p.into_os_string();
                t.push(".nexus-partial");
                std::path::PathBuf::from(t)
            }
            Err(e) => return self.mgr.finish(self.id, JobStatus::Failed, Some(io_msg(&e, &target))),
        };
        self.mgr.update(self.id, true, |s| s.destination = target.clone());

        let format = out_format(&target).unwrap_or(Format::Zip);
        let written = match format {
            Format::Zip => self.write_zip(&items, &tmp).map(|ok| ok.then(Written::new)),
            Format::SevenZ => self.write_7z(&items, &tmp),
            f => self.write_tar(f, &items, &tmp),
        };
        let written = match written {
            Ok(Some(w)) => w,
            Ok(None) => {
                let _ = fs::remove_file(&tmp);
                return self.mgr.finish(self.id, JobStatus::Cancelled, Some("Cancelled. No archive was made.".into()));
            }
            Err(msg) => {
                let _ = fs::remove_file(&tmp);
                return self.mgr.finish(self.id, JobStatus::Failed, Some(format!("{msg} No archive was made.")));
            }
        };
        let verified = match format {
            Format::Zip => self.verify_zip(&items, &tmp),
            Format::SevenZ => self.verify_7z(&items, &written, &tmp),
            f => self.verify_tar(f, &items, &written, &tmp),
        };
        match verified {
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
        if let Err(e) = self.dst_fs.rename(&tmp.to_string_lossy(), &target, replace) {
            let _ = fs::remove_file(&tmp);
            if !replace && e.kind() == io::ErrorKind::AlreadyExists {
                return self.mgr.finish(self.id, JobStatus::Failed, Some(format!("\"{target}\" appeared while compressing; it was not overwritten.")));
            }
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
        vfs::sync_to_disk(&w.into_inner().map_err(|e| e.to_string())?).map_err(|e| io_msg(&e, &tmp.to_string_lossy()))?;
        Ok(true)
    }

    /// The tick a Feed calls after each read: pause, cancel, progress.
    fn feed_tick(&mut self) -> impl FnMut(usize) -> io::Result<()> + '_ {
        move |n| {
            self.wait_if_paused();
            if self.cancelled() {
                return Err(io::Error::other(CANCEL_MARK));
            }
            self.progress(n as u64, false);
            Ok(())
        }
    }

    fn open_feed_src(&self, it: &Item) -> Result<Box<dyn Read + Send>, String> {
        self.src_fs.open_read(&it.src).map_err(|e| format!("Could not read \"{}\": {}.", it.src, io_msg(&e, &it.src)))
    }

    /// Ok(None) = cancelled.
    fn write_7z(&mut self, items: &[Item], tmp: &std::path::Path) -> Result<Option<Written>, String> {
        let tmp_s = tmp.to_string_lossy().into_owned();
        let mut w = sevenz_rust2::ArchiveWriter::create(tmp).map_err(|e| format!("Could not create \"{tmp_s}\": {e}."))?;
        let mut written = Written::new();
        for it in items {
            self.wait_if_paused();
            if self.cancelled() {
                return Ok(None);
            }
            let mut e = if it.is_dir { sevenz_rust2::ArchiveEntry::new_directory(&it.name) } else { sevenz_rust2::ArchiveEntry::new_file(&it.name) };
            if let Some(t) = it.modified.and_then(nt_time) {
                e.has_last_modified_date = true;
                e.last_modified_date = t;
            }
            if it.is_dir {
                // sevenz-rust2 0.20.2 writes the "anti item" (deletion marker) bitset inverted:
                // it marks the entries that are NOT anti items, and writes the set only when
                // one exists. Flagging folders here leaves the set out, so readers (7-Zip
                // included) see ordinary folders. The version is pinned in Cargo.toml and the
                // compress tests read the result back, so a library fix can't flip this unnoticed.
                e.is_anti_item = true;
                w.push_archive_entry::<&[u8]>(e, None).map_err(|e| format!("Could not add \"{}\": {e}.", it.name))?;
                continue;
            }
            self.mgr.update(self.id, true, |s| s.current = Some(it.src.clone()));
            let input = self.open_feed_src(it)?;
            let src = it.src.clone();
            let mut tick = self.feed_tick();
            let mut feed = Feed { inner: input, crc: crc32fast::Hasher::new(), read: 0, size: it.size, src: &src, tick: &mut tick };
            let res = w.push_archive_entry(e, Some(&mut feed)).map(|_| ());
            let crc = feed.crc.clone().finalize();
            drop(feed);
            drop(tick);
            if let Err(e) = res {
                if self.cancelled() {
                    return Ok(None);
                }
                return Err(format!("Could not add \"{}\": {e}.", it.name));
            }
            written.insert(it.name.clone(), (it.size, crc));
            self.mgr.update(self.id, false, |s| s.done_files += 1);
        }
        let f = w.finish().map_err(|e| format!("Could not finish the archive: {e}."))?;
        vfs::sync_to_disk(&f).map_err(|e| io_msg(&e, &tmp_s))?;
        Ok(Some(written))
    }

    /// Ok(None) = cancelled.
    fn write_tar(&mut self, format: Format, items: &[Item], tmp: &std::path::Path) -> Result<Option<Written>, String> {
        let tmp_s = tmp.to_string_lossy().into_owned();
        let file = BufWriter::new(File::create(tmp).map_err(|e| io_msg(&e, &tmp_s))?);
        let mut tar = tar::Builder::new(Enc::new(format, file).map_err(|e| io_msg(&e, &tmp_s))?);
        let mut written = Written::new();
        for it in items {
            self.wait_if_paused();
            if self.cancelled() {
                return Ok(None);
            }
            let mut h = tar::Header::new_gnu();
            h.set_mtime(it.modified.map(|m| (m.max(0) / 1000) as u64).unwrap_or(0));
            if it.is_dir {
                h.set_entry_type(tar::EntryType::Directory);
                h.set_mode(0o755);
                h.set_size(0);
                tar.append_data(&mut h, format!("{}/", it.name), io::empty()).map_err(|e| format!("Could not add \"{}\": {e}.", it.name))?;
                continue;
            }
            h.set_entry_type(tar::EntryType::Regular);
            h.set_mode(0o644);
            h.set_size(it.size);
            self.mgr.update(self.id, true, |s| s.current = Some(it.src.clone()));
            let input = self.open_feed_src(it)?;
            let src = it.src.clone();
            let mut tick = self.feed_tick();
            let mut feed = Feed { inner: input, crc: crc32fast::Hasher::new(), read: 0, size: it.size, src: &src, tick: &mut tick };
            let res = tar.append_data(&mut h, &it.name, &mut feed);
            let crc = feed.crc.clone().finalize();
            drop(feed);
            drop(tick);
            if let Err(e) = res {
                if self.cancelled() {
                    return Ok(None);
                }
                return Err(format!("Could not add \"{}\": {e}.", it.name));
            }
            written.insert(it.name.clone(), (it.size, crc));
            self.mgr.update(self.id, false, |s| s.done_files += 1);
        }
        let enc = tar.into_inner().map_err(|e| format!("Could not finish the archive: {e}."))?;
        let mut f = enc.finish().map_err(|e| format!("Could not finish the archive: {e}."))?;
        f.flush().map_err(|e| io_msg(&e, &tmp_s))?;
        vfs::sync_to_disk(&f.into_inner().map_err(|e| e.to_string())?).map_err(|e| io_msg(&e, &tmp_s))?;
        Ok(Some(written))
    }

    /// Compare what was read back with what was written: every item present once, sizes and CRC-32s equal.
    fn check_read_back(items: &[Item], written: &Written, seen: &HashMap<String, (bool, u64, u32)>) -> Result<(), String> {
        for it in items {
            match seen.get(&it.name) {
                None => return Err(format!("\"{}\" is missing from the archive.", it.name)),
                Some((dir, _, _)) if *dir != it.is_dir => return Err(format!("\"{}\" has the wrong type in the archive.", it.name)),
                Some((false, size, crc)) => {
                    if Some(&(*size, *crc)) != written.get(&it.name) {
                        return Err(format!("\"{}\" doesn't match what was written (size or CRC-32).", it.name));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Read every file back, computing its CRC-32. Ok(None) = cancelled.
    fn read_back(&mut self, r: &mut dyn Read) -> Result<Option<(u64, u32)>, io::Error> {
        let mut buf = vec![0u8; 1 << 20];
        let (mut n_total, mut h) = (0u64, crc32fast::Hasher::new());
        loop {
            if self.cancelled() {
                return Ok(None);
            }
            let n = r.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            n_total += n as u64;
            self.progress(n as u64, false);
        }
        Ok(Some((n_total, h.finalize())))
    }

    fn verify_7z(&mut self, items: &[Item], written: &Written, tmp: &std::path::Path) -> Result<bool, String> {
        let mut reader = sevenz_rust2::ArchiveReader::new(File::open(tmp).map_err(|e| e.to_string())?, sevenz_rust2::Password::empty()).map_err(|e| format!("the archive can't be read back ({e})."))?;
        let mut seen = HashMap::new();
        let mut cancelled = false;
        let res = reader.for_each_entries(|e, r| {
            if e.is_directory {
                seen.insert(e.name.clone(), (true, 0, 0));
                return Ok(true);
            }
            // The 7z reader also checks each file's own CRC while decoding.
            match self.read_back(r)? {
                Some((n, c)) => {
                    seen.insert(e.name.clone(), (false, n, c));
                    self.mgr.update(self.id, false, |s| s.verified_files += 1);
                    Ok(true)
                }
                None => {
                    cancelled = true;
                    Ok(false)
                }
            }
        });
        if cancelled {
            return Ok(false);
        }
        res.map_err(|e| format!("the archive can't be read back ({e})."))?;
        Self::check_read_back(items, written, &seen)?;
        Ok(true)
    }

    fn verify_tar(&mut self, format: Format, items: &[Item], written: &Written, tmp: &std::path::Path) -> Result<bool, String> {
        let mut ar = tar::Archive::new(crate::archive::decoder(format, tmp).map_err(|e| e.to_string())?);
        let mut seen = HashMap::new();
        for e in ar.entries().map_err(|e| format!("the archive can't be read back ({e})."))? {
            let mut e = e.map_err(|e| format!("the archive can't be read back ({e})."))?;
            let name = String::from_utf8_lossy(&e.path_bytes()).trim_end_matches('/').to_string();
            if e.header().entry_type().is_dir() {
                seen.insert(name, (true, 0, 0));
                continue;
            }
            match self.read_back(&mut e).map_err(|err| format!("\"{name}\" failed its check ({err})."))? {
                Some((n, c)) => {
                    seen.insert(name, (false, n, c));
                    self.mgr.update(self.id, false, |s| s.verified_files += 1);
                }
                None => return Ok(false),
            }
        }
        Self::check_read_back(items, written, &seen)?;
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
