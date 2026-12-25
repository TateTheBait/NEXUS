use super::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn mgr() -> TransferManager {
    TransferManager::new(
        Arc::new(|_| {}),
        2,
        Arc::new(|id: &str| {
            if id == "local" {
                Ok(Arc::new(vfs::LocalFs) as Arc<dyn vfs::Vfs>)
            } else {
                Err(NexusError::new(ErrorKind::UnknownProvider, format!("No provider {id}")))
            }
        }),
    )
}

async fn wait(m: &TransferManager, id: u64) -> JobSnapshot {
    for _ in 0..500 {
        let s = m.get(id).unwrap();
        if s.status.is_finished() {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("transfer {id} did not finish: {:?}", m.get(id));
}

async fn wait_conflict(m: &TransferManager, id: u64) -> Conflict {
    for _ in 0..500 {
        if let Some(c) = m.get(id).unwrap().conflict {
            return c;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no conflict raised");
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn copies_a_tree_and_verifies() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    fs::create_dir_all(src.join("a/b")).unwrap();
    fs::write(src.join("a/b/deep.bin"), vec![7u8; 3_000_000]).unwrap();
    fs::write(src.join("top.txt"), "hello").unwrap();
    fs::create_dir(src.join("empty")).unwrap();
    let dst = d.path().join("dst");
    fs::create_dir(&dst).unwrap();

    let m = mgr();
    let id = m.start(TransferKind::Copy, "local", vec![s(&src)], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    let r = wait(&m, id).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert_eq!(r.total_files, 2);
    assert_eq!(r.verified_files, 2);
    assert_eq!(r.done_bytes, 3_000_005);
    assert_eq!(fs::read(dst.join("src/a/b/deep.bin")).unwrap().len(), 3_000_000);
    assert!(dst.join("src/empty").is_dir(), "empty folders are copied");
    assert!(src.join("top.txt").exists(), "copy keeps the source");
    let leftovers: Vec<_> = walk(&dst).into_iter().filter(|p| s(p).ends_with(".nexus-partial")).collect();
    assert!(leftovers.is_empty(), "no temp files left: {leftovers:?}");
}

fn walk(p: &Path) -> Vec<PathBuf> {
    let mut v = vec![];
    for e in fs::read_dir(p).unwrap().flatten() {
        v.push(e.path());
        if e.path().is_dir() {
            v.extend(walk(&e.path()));
        }
    }
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn never_overwrites_without_a_decision() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("f.txt"), "new").unwrap();
    let dst = d.path().join("dst");
    fs::create_dir(&dst).unwrap();
    fs::write(dst.join("f.txt"), "old").unwrap();
    let m = mgr();

    // Ask -> Skip
    let id = m.start(TransferKind::Copy, "local", vec![s(&d.path().join("f.txt"))], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    let c = wait_conflict(&m, id).await;
    assert_eq!(c.destination_size, Some(3));
    assert_eq!(m.get(id).unwrap().status, JobStatus::AwaitingConflict);
    m.resolve_conflict(id, ConflictAction::Skip, false).unwrap();
    let r = wait(&m, id).await;
    assert_eq!(r.skipped_files, 1);
    assert_eq!(fs::read_to_string(dst.join("f.txt")).unwrap(), "old");

    // Keep both
    let id = m.start(TransferKind::Copy, "local", vec![s(&d.path().join("f.txt"))], "local", &s(&dst), ConflictPolicy::KeepBoth).unwrap();
    wait(&m, id).await;
    assert_eq!(fs::read_to_string(dst.join("f.txt")).unwrap(), "old");
    assert_eq!(fs::read_to_string(dst.join("f (2).txt")).unwrap(), "new");

    // Replace
    let id = m.start(TransferKind::Copy, "local", vec![s(&d.path().join("f.txt"))], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    wait_conflict(&m, id).await;
    m.resolve_conflict(id, ConflictAction::Replace, false).unwrap();
    assert_eq!(wait(&m, id).await.status, JobStatus::Completed);
    assert_eq!(fs::read_to_string(dst.join("f.txt")).unwrap(), "new");
}

#[tokio::test(flavor = "multi_thread")]
async fn apply_to_remaining_conflicts() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    let dst = d.path().join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(dst.join("src")).unwrap();
    for i in 0..3 {
        fs::write(src.join(format!("{i}.txt")), "new").unwrap();
        fs::write(dst.join("src").join(format!("{i}.txt")), "old").unwrap();
    }
    let m = mgr();
    let id = m.start(TransferKind::Copy, "local", vec![s(&src)], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    wait_conflict(&m, id).await;
    m.resolve_conflict(id, ConflictAction::Skip, true).unwrap();
    let r = wait(&m, id).await;
    assert_eq!(r.skipped_files, 3, "one answer applied to all three");
}

#[tokio::test(flavor = "multi_thread")]
async fn copy_into_same_folder_makes_a_copy() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("doc.txt"), "x").unwrap();
    let m = mgr();
    let id = m.start(TransferKind::Copy, "local", vec![s(&d.path().join("doc.txt"))], "local", &s(d.path()), ConflictPolicy::Replace).unwrap();
    assert_eq!(wait(&m, id).await.status, JobStatus::Completed);
    assert!(d.path().join("doc (2).txt").exists());
    assert_eq!(fs::read_to_string(d.path().join("doc.txt")).unwrap(), "x");
}

#[tokio::test(flavor = "multi_thread")]
async fn move_same_volume_renames() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("folder");
    fs::create_dir_all(src.join("inner")).unwrap();
    fs::write(src.join("inner/f.txt"), "abc").unwrap();
    let dst = d.path().join("dst");
    fs::create_dir(&dst).unwrap();
    let m = mgr();
    let id = m.start(TransferKind::Move, "local", vec![s(&src)], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    let r = wait(&m, id).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert_eq!(r.done_files, 1);
    assert!(!src.exists());
    assert_eq!(fs::read_to_string(dst.join("folder/inner/f.txt")).unwrap(), "abc");
}

#[tokio::test(flavor = "multi_thread")]
async fn move_merging_into_existing_folder_keeps_skipped_sources() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("data");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("a.txt"), "a").unwrap();
    fs::write(src.join("b.txt"), "b-new").unwrap();
    let dst = d.path().join("dst");
    fs::create_dir_all(dst.join("data")).unwrap();
    fs::write(dst.join("data/b.txt"), "b-old").unwrap();
    let m = mgr();
    let id = m.start(TransferKind::Move, "local", vec![s(&src)], "local", &s(&dst), ConflictPolicy::Skip).unwrap();
    let r = wait(&m, id).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert!(!src.join("a.txt").exists());
    assert_eq!(fs::read_to_string(src.join("b.txt")).unwrap(), "b-new", "skipped source kept");
    assert!(src.exists(), "non-empty source folder is not removed");
    assert_eq!(fs::read_to_string(dst.join("data/b.txt")).unwrap(), "b-old");
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_copy_into_itself_and_other_providers() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("x");
    fs::create_dir_all(src.join("y")).unwrap();
    let m = mgr();
    let e = m.start(TransferKind::Copy, "local", vec![s(&src)], "local", &s(&src.join("y")), ConflictPolicy::Ask).unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidPath);
    let e = m.start(TransferKind::Copy, "local", vec![s(&src)], "local", &s(&src), ConflictPolicy::Ask).unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidPath);
    // Sibling with a shared prefix is fine: x -> x2
    fs::create_dir(d.path().join("x2")).unwrap();
    let id = m.start(TransferKind::Copy, "local", vec![s(&src)], "local", &s(&d.path().join("x2")), ConflictPolicy::Ask).unwrap();
    assert_eq!(wait(&m, id).await.status, JobStatus::Completed);
    let e = m.start(TransferKind::Copy, "sftp:999", vec![s(&src)], "local", &s(d.path()), ConflictPolicy::Ask).unwrap_err();
    assert_eq!(e.kind, ErrorKind::UnknownProvider);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_while_waiting_for_conflict_and_retry() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("f.txt"), "new").unwrap();
    let dst = d.path().join("dst");
    fs::create_dir(&dst).unwrap();
    fs::write(dst.join("f.txt"), "old").unwrap();
    let m = mgr();
    let id = m.start(TransferKind::Move, "local", vec![s(&d.path().join("f.txt"))], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    wait_conflict(&m, id).await;
    m.cancel(id).unwrap();
    let r = wait(&m, id).await;
    assert_eq!(r.status, JobStatus::Cancelled);
    assert!(d.path().join("f.txt").exists(), "source untouched after cancel");
    assert_eq!(fs::read_to_string(dst.join("f.txt")).unwrap(), "old");
    let again = m.retry(id).unwrap();
    wait_conflict(&m, again).await;
    m.resolve_conflict(again, ConflictAction::KeepBoth, false).unwrap();
    assert_eq!(wait(&m, again).await.status, JobStatus::Completed);
    assert!(dst.join("f (2).txt").exists());
    m.clear_finished();
    assert!(m.list().is_empty());
}

#[test]
fn unique_names() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("a.tar.gz"), "").unwrap();
    fs::write(d.path().join("a.tar (2).gz"), "").unwrap();
    let lfs = vfs::LocalFs;
    assert_eq!(unique_destination(&lfs, &s(&d.path().join("a.tar.gz"))), s(&d.path().join("a.tar (3).gz")));
    fs::create_dir(d.path().join("dir.v1")).unwrap();
    assert_eq!(unique_destination(&lfs, &s(&d.path().join("dir.v1"))), s(&d.path().join("dir.v1 (2)")));
}

/// Regression: Tauri runs synchronous commands on the main thread, outside any
/// Tokio runtime. Starting a transfer there must not panic.
#[test]
fn start_works_outside_a_tokio_runtime() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("f.txt"), "x").unwrap();
    let dst = d.path().join("dst");
    fs::create_dir(&dst).unwrap();
    let m = mgr();
    let id = m.start(TransferKind::Copy, "local", vec![s(&d.path().join("f.txt"))], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    for _ in 0..500 {
        if m.get(id).unwrap().status.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(m.get(id).unwrap().status, JobStatus::Completed);
    assert!(dst.join("f.txt").exists());
}

// ---- Compress to ZIP ---------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn compresses_verifies_and_never_overwrites() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("project");
    fs::create_dir_all(src.join("sub/empty")).unwrap();
    let data: Vec<u8> = (0..400_000u32).map(|i| (i % 251) as u8).collect();
    fs::write(src.join("sub/data.bin"), &data).unwrap();
    fs::write(src.join("readme.txt"), b"hi").unwrap();
    fs::write(d.path().join("loose.txt"), b"loose").unwrap();
    let m = mgr();
    let zip_path = d.path().join("out.zip");
    let id = m.start(TransferKind::Compress, "local", vec![s(&src), s(&d.path().join("loose.txt"))], "local", &s(&zip_path), ConflictPolicy::Ask).unwrap();
    let snap = wait(&m, id).await;
    assert_eq!(snap.status, JobStatus::Completed, "{snap:?}");
    assert_eq!((snap.total_files, snap.done_files, snap.verified_files), (3, 3, 3));
    assert!(!d.path().join("out.zip.nexus-partial").exists());
    let mut z = zip::ZipArchive::new(fs::File::open(&zip_path).unwrap()).unwrap();
    let mut got = vec![];
    std::io::Read::read_to_end(&mut z.by_name("project/sub/data.bin").unwrap(), &mut got).unwrap();
    assert_eq!(got, data);
    assert!(z.by_name("project/sub/empty/").unwrap().is_dir());
    assert!(z.by_name("loose.txt").is_ok());

    // Same name again: Ask raises a conflict on the archive; Skip leaves it untouched.
    let before = fs::read(&zip_path).unwrap();
    let id = m.start(TransferKind::Compress, "local", vec![s(&d.path().join("loose.txt"))], "local", &s(&zip_path), ConflictPolicy::Ask).unwrap();
    let c = wait_conflict(&m, id).await;
    assert_eq!(c.destination, s(&zip_path));
    m.resolve_conflict(id, ConflictAction::Skip, false).unwrap();
    wait(&m, id).await;
    assert_eq!(fs::read(&zip_path).unwrap(), before);

    // Keep both makes "out (2).zip".
    let id = m.start(TransferKind::Compress, "local", vec![s(&d.path().join("loose.txt"))], "local", &s(&zip_path), ConflictPolicy::KeepBoth).unwrap();
    assert_eq!(wait(&m, id).await.status, JobStatus::Completed);
    assert!(d.path().join("out (2).zip").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn compresses_to_7z_and_tar_formats_and_reads_them_back() {
    use crate::archive::ArchiveManager;
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("project");
    fs::create_dir_all(src.join("sub/empty")).unwrap();
    let data: Vec<u8> = (0..400_000u32).map(|i| (i % 251) as u8).collect();
    fs::write(src.join("sub/data.bin"), &data).unwrap();
    fs::write(src.join("readme.txt"), b"hi").unwrap();
    fs::write(src.join("zero.txt"), b"").unwrap();
    let long = "a-rather-long-folder-name-that-goes-on-and-on-for-quite-a-while-indeed/and-a-file-name-that-is-also-quite-long-to-pass-100-bytes.txt";
    fs::create_dir_all(src.join(long).parent().unwrap()).unwrap();
    fs::write(src.join(long), b"long").unwrap();
    let m = mgr();
    let reg = Arc::new(crate::providers::ProviderRegistry::default());
    reg.register(Arc::new(crate::providers::local::LocalProvider));
    let archives = ArchiveManager::new(reg);
    for ext in ["7z", "tar", "tar.gz", "tar.bz2", "tar.xz", "tar.zst"] {
        let out = d.path().join(format!("out.{ext}"));
        let id = m.start(TransferKind::Compress, "local", vec![s(&src)], "local", &s(&out), ConflictPolicy::Ask).unwrap();
        let snap = wait(&m, id).await;
        assert_eq!(snap.status, JobStatus::Completed, "{ext}: {snap:?}");
        assert_eq!((snap.total_files, snap.done_files, snap.verified_files), (4, 4, 4), "{ext}");
        assert!(!d.path().join(format!("out.{ext}.nexus-partial")).exists());
        // For checking with other tools by hand: NEXUS_KEEP_ARCHIVES=<folder>.
        if let Ok(keep) = std::env::var("NEXUS_KEEP_ARCHIVES") {
            fs::copy(&out, Path::new(&keep).join(format!("out.{ext}"))).unwrap();
        }
        // NEXUS's own archive reader opens what it wrote, with the same contents.
        let info = archives.open("local", &s(&out), None).await.unwrap();
        assert_eq!((info.files, info.total_size, info.skipped_count), (4, 400_000 + 2 + 4, 0), "{ext}: {:?}", info.skipped);
        let mut got = vec![];
        archives.vfs(&info.provider_id).unwrap().open_read("/project/sub/data.bin").unwrap().read_to_end(&mut got).unwrap();
        assert_eq!(got, data, "{ext}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn compress_refuses_bad_targets() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("a.txt"), b"a").unwrap();
    let m = mgr();
    let a = s(&d.path().join("a.txt"));
    assert!(m.start(TransferKind::Compress, "local", vec![a.clone()], "local", &s(&d.path().join("a.rar")), ConflictPolicy::Ask).is_err());
    assert!(m.start(TransferKind::Compress, "local", vec![a.clone()], "local", &s(&d.path().join("a.gz")), ConflictPolicy::Ask).is_err());
    assert!(m.start(TransferKind::Compress, "local", vec![a.clone()], "sftp:1", "/x.zip", ConflictPolicy::Ask).is_err());
    // A folder can't be compressed into an archive inside itself.
    assert!(m.start(TransferKind::Compress, "local", vec![s(d.path())], "local", &s(&d.path().join("self.zip")), ConflictPolicy::Ask).is_err());
    // An unreadable source fails the job and leaves no archive.
    let id = m.start(TransferKind::Compress, "local", vec![s(&d.path().join("missing.txt"))], "local", &s(&d.path().join("m.zip")), ConflictPolicy::Ask).unwrap();
    assert_eq!(wait(&m, id).await.status, JobStatus::Failed);
    assert!(!d.path().join("m.zip").exists() && !d.path().join("m.zip.nexus-partial").exists());
}

/// This PC, except that reading a source fails after `FAIL_AFTER` bytes while `ARMED`.
struct FlakyFs;
static ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TOUCH: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
const FAIL_AFTER: u64 = 1_500_000;
/// Tests using FlakyFs take turns: `ARMED` is shared.
static FLAKY_TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct FlakyReader(Box<dyn std::io::Read + Send>, u64);
impl std::io::Read for FlakyReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // Same length, new contents: another program saves the source while it is being read.
        if let Some(p) = TOUCH.lock().unwrap().take() {
            fs::write(p, "newer").unwrap();
        }
        if ARMED.load(Ordering::SeqCst) && self.1 >= FAIL_AFTER {
            return Err(std::io::Error::new(std::io::ErrorKind::ConnectionReset, "connection lost"));
        }
        let room = if ARMED.load(Ordering::SeqCst) { (FAIL_AFTER - self.1) as usize } else { buf.len() };
        let end = buf.len().min(room);
        let n = self.0.read(&mut buf[..end])?;
        self.1 += n as u64;
        Ok(n)
    }
}

impl vfs::Vfs for FlakyFs {
    fn provider_id(&self) -> &str {
        "flaky"
    }
    fn join(&self, d: &str, n: &str) -> String {
        vfs::LocalFs.join(d, n)
    }
    fn file_name(&self, p: &str) -> Option<String> {
        vfs::LocalFs.file_name(p)
    }
    fn parent(&self, p: &str) -> Option<String> {
        vfs::LocalFs.parent(p)
    }
    fn same_path(&self, a: &str, b: &str) -> bool {
        vfs::LocalFs.same_path(a, b)
    }
    fn is_within(&self, p: &str, a: &str) -> bool {
        vfs::LocalFs.is_within(p, a)
    }
    fn normalize(&self, p: &str) -> std::io::Result<String> {
        vfs::LocalFs.normalize(p)
    }
    fn can_rename(&self, _: &str, _: &str) -> bool {
        false
    }
    fn lstat(&self, p: &str) -> std::io::Result<Option<VStat>> {
        vfs::LocalFs.lstat(p)
    }
    fn list(&self, p: &str) -> std::io::Result<Vec<(String, VStat)>> {
        vfs::LocalFs.list(p)
    }
    fn mkdir_all(&self, p: &str) -> std::io::Result<()> {
        vfs::LocalFs.mkdir_all(p)
    }
    fn rename(&self, f: &str, t: &str, r: bool) -> std::io::Result<()> {
        vfs::LocalFs.rename(f, t, r)
    }
    fn remove_file(&self, p: &str) -> std::io::Result<()> {
        vfs::LocalFs.remove_file(p)
    }
    fn remove_dir(&self, p: &str) -> std::io::Result<()> {
        vfs::LocalFs.remove_dir(p)
    }
    // No seeking: resuming must also work through the read-and-skip fallback.
    fn open_read(&self, p: &str) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        Ok(Box::new(FlakyReader(vfs::LocalFs.open_read(p)?, 0)))
    }
    fn create(&self, p: &str) -> std::io::Result<Box<dyn vfs::VWrite>> {
        vfs::LocalFs.create(p)
    }
}

fn flaky_mgr() -> TransferManager {
    TransferManager::new(
        Arc::new(|_| {}),
        2,
        Arc::new(|id: &str| match id {
            "local" => Ok(Arc::new(vfs::LocalFs) as Arc<dyn vfs::Vfs>),
            "flaky" => Ok(Arc::new(FlakyFs) as Arc<dyn vfs::Vfs>),
            _ => Err(NexusError::new(ErrorKind::UnknownProvider, format!("No provider {id}"))),
        }),
    )
}

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 31 % 251) as u8).collect()
}

fn partials(dir: &Path) -> Vec<PathBuf> {
    walk(dir).into_iter().filter(|p| s(p).ends_with(".nexus-partial")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_move_keeps_the_part_and_retry_resumes_it() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("big.bin");
    let data = pattern(4_000_000);
    fs::write(&src, &data).unwrap();
    let dst = d.path().join("out");
    fs::create_dir(&dst).unwrap();
    let _turn = FLAKY_TURN.lock().await;
    let m = flaky_mgr();

    ARMED.store(true, Ordering::SeqCst);
    let id = m.start(TransferKind::Move, "flaky", vec![s(&src)], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    let r = wait(&m, id).await;
    ARMED.store(false, Ordering::SeqCst);
    assert_ne!(r.status, JobStatus::Completed, "{r:?}");
    assert!(r.errors[0].message.contains("Retry continues"), "{:?}", r.errors);
    assert!(src.exists(), "a failed move keeps the source");
    assert!(!dst.join("big.bin").exists());
    let left = partials(&dst);
    assert_eq!(left.len(), 1, "the part is kept");
    assert_eq!(fs::metadata(&left[0]).unwrap().len(), FAIL_AFTER);

    let id2 = m.retry(id).unwrap();
    let r2 = wait(&m, id2).await;
    assert_eq!(r2.status, JobStatus::Completed, "{r2:?}");
    assert_eq!(r2.resumed_files, 1);
    assert_eq!(r2.done_bytes, data.len() as u64);
    assert_eq!(fs::read(dst.join("big.bin")).unwrap(), data, "resumed copy is identical");
    assert!(!src.exists(), "moved after the verified copy");
    assert!(partials(&dst).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_partial_that_does_not_match_is_not_continued() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("f.bin");
    let data = pattern(600_000);
    fs::write(&src, &data).unwrap();
    let dst = d.path().join("out");
    fs::create_dir(&dst).unwrap();
    let st = vfs::LocalFs.lstat(&s(&src)).unwrap().unwrap();
    let part = partial_path(&vfs::LocalFs, &s(&dst.join("f.bin")), &st);
    // Right name, wrong bytes (e.g. the disk lost the end of it).
    let mut bad = data[..300_000].to_vec();
    bad[299_000] ^= 0xff;
    fs::write(&part, &bad).unwrap();
    // A leftover from another version of the file is never picked up either.
    let other = dst.join("f.bin.1-0.nexus-partial");
    fs::write(&other, &data[..100]).unwrap();

    let m = mgr();
    let id = m.start(TransferKind::Copy, "local", vec![s(&src)], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    let r = wait(&m, id).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert_eq!(r.resumed_files, 0, "started over");
    assert_eq!(fs::read(dst.join("f.bin")).unwrap(), data);
    assert!(other.exists(), "other versions' partial files are left alone");

    // A good partial of the same version is continued.
    fs::remove_file(dst.join("f.bin")).unwrap();
    fs::write(&part, &data[..400_000]).unwrap();
    let id = m.start(TransferKind::Copy, "local", vec![s(&src)], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    let r = wait(&m, id).await;
    assert_eq!((r.status, r.resumed_files), (JobStatus::Completed, 1), "{r:?}");
    assert_eq!(fs::read(dst.join("f.bin")).unwrap(), data);
    assert!(!Path::new(&part).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn moving_two_items_with_the_same_name_never_loses_one() {
    let d = tempfile::tempdir().unwrap();
    for (dir, text) in [("a", "first"), ("b", "second")] {
        fs::create_dir_all(d.path().join(dir).join("set")).unwrap();
        fs::write(d.path().join(dir).join("report.txt"), text).unwrap();
        fs::write(d.path().join(dir).join("set/page.txt"), text).unwrap();
        fs::write(d.path().join(dir).join(format!("set/only-{dir}.txt")), text).unwrap();
    }
    let dst = d.path().join("out");
    fs::create_dir(&dst).unwrap();
    let m = mgr();
    let sources = ["a/report.txt", "b/report.txt", "a/set", "b/set"].iter().map(|p| s(&d.path().join(p.replace('/', "\\")))).collect();
    let id = m.start(TransferKind::Move, "local", sources, "local", &s(&dst), ConflictPolicy::KeepBoth).unwrap();
    let r = wait(&m, id).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert_eq!(fs::read_to_string(dst.join("report.txt")).unwrap(), "first");
    assert_eq!(fs::read_to_string(dst.join("report (2).txt")).unwrap(), "second");
    // Folders with the same name merge, and their files follow the same rule.
    assert_eq!(fs::read_to_string(dst.join("set/page.txt")).unwrap(), "first");
    assert_eq!(fs::read_to_string(dst.join("set/page (2).txt")).unwrap(), "second");
    assert!(dst.join("set/only-a.txt").exists() && dst.join("set/only-b.txt").exists());
    assert!(!d.path().join("b/set").exists(), "the merged source folder is gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn moving_a_file_onto_itself_through_another_route_keeps_it() {
    // "flaky" reaches the same folder under another provider, as a share of this PC does.
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("only-copy.txt");
    fs::write(&f, "precious").unwrap();
    let _turn = FLAKY_TURN.lock().await;
    let m = flaky_mgr();
    for kind in [TransferKind::Move, TransferKind::Copy] {
        let id = m.start(kind, "flaky", vec![s(&f)], "local", &s(d.path()), ConflictPolicy::Replace).unwrap();
        let r = wait(&m, id).await;
        assert_eq!(fs::read_to_string(&f).ok().as_deref(), Some("precious"), "{kind:?} {r:?}");
        assert!(r.errors[0].message.contains("same file"), "{r:?}");
        assert!(partials(d.path()).is_empty());
    }
}

#[test]
fn a_rename_without_replace_never_replaces() {
    use vfs::Vfs;
    let d = tempfile::tempdir().unwrap();
    let (a, b) = (d.path().join("a.txt"), d.path().join("b.txt"));
    fs::write(&a, "a").unwrap();
    fs::write(&b, "b").unwrap();
    let e = vfs::LocalFs.rename(&s(&a), &s(&b), false).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(&b).unwrap(), "b");
    vfs::LocalFs.rename(&s(&a), &s(&b), true).unwrap();
    assert_eq!(fs::read_to_string(&b).unwrap(), "a");
    // Paths over the classic 260-character limit work too.
    let deep = d.path().join("x".repeat(120)).join("y".repeat(120));
    fs::create_dir_all(&deep).unwrap();
    vfs::LocalFs.rename(&s(&b), &s(&deep.join("moved.txt")), false).unwrap();
    assert_eq!(fs::read_to_string(deep.join("moved.txt")).unwrap(), "a");
}

#[tokio::test(flavor = "multi_thread")]
async fn moves_are_read_back_and_copies_when_asked() {
    let d = tempfile::tempdir().unwrap();
    let dst = d.path().join("out");
    fs::create_dir(&dst).unwrap();
    let _turn = FLAKY_TURN.lock().await;
    let m = flaky_mgr();
    let run = |kind, name: &str| {
        let f = d.path().join(name);
        fs::write(&f, pattern(2_500_000)).unwrap();
        m.start(kind, "flaky", vec![s(&f)], "local", &s(&dst), ConflictPolicy::Ask).unwrap()
    };
    let r = wait(&m, run(TransferKind::Copy, "a.bin")).await;
    assert_eq!((r.status, r.verified_files, r.read_back_files), (JobStatus::Completed, 1, 0), "{r:?}");
    let r = wait(&m, run(TransferKind::Move, "b.bin")).await;
    assert_eq!((r.status, r.verified_files, r.read_back_files), (JobStatus::Completed, 1, 1), "{r:?}");
    assert!(!d.path().join("b.bin").exists());
    m.set_verify_mode(VerifyMode::Always);
    let r = wait(&m, run(TransferKind::Copy, "c.bin")).await;
    assert_eq!((r.status, r.read_back_files), (JobStatus::Completed, 1), "{r:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_that_differs_early_on_is_caught_before_the_source_is_deleted() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("f.bin");
    let data = pattern(1_500_000);
    fs::write(&src, &data).unwrap();
    let dst = d.path().join("out");
    fs::create_dir(&dst).unwrap();
    let st = vfs::LocalFs.lstat(&s(&src)).unwrap().unwrap();
    // The end of the part matches (all that is compared to continue it), its beginning doesn't.
    let mut bad = data[..1_000_000].to_vec();
    bad[10] ^= 0xff;
    let part = partial_path(&vfs::LocalFs, &s(&dst.join("f.bin")), &st);
    fs::write(&part, &bad).unwrap();
    let _turn = FLAKY_TURN.lock().await;
    let m = flaky_mgr();
    let id = m.start(TransferKind::Move, "flaky", vec![s(&src)], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    let r = wait(&m, id).await;
    assert_eq!(r.status, JobStatus::Failed, "{r:?}");
    assert!(r.errors[0].message.contains("different contents"), "{r:?}");
    assert_eq!(fs::read(&src).unwrap(), data, "the source is untouched");
    assert!(!dst.join("f.bin").exists() && !Path::new(&part).exists());
    // With the bad part gone, Retry starts over and succeeds.
    let id = m.retry(id).unwrap();
    assert_eq!(wait(&m, id).await.status, JobStatus::Completed);
    assert_eq!(fs::read(dst.join("f.bin")).unwrap(), data);
}

#[tokio::test(flavor = "multi_thread")]
async fn copies_keep_the_came_from_the_internet_mark() {
    use vfs::Vfs;
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("setup.exe");
    fs::write(&f, "MZ").unwrap();
    let mark = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    vfs::LocalFs.set_origin_mark(&s(&f), mark);
    if vfs::LocalFs.origin_mark(&s(&f)).is_none() {
        return; // the temp folder is on a drive without streams
    }
    let dst = d.path().join("out");
    fs::create_dir(&dst).unwrap();
    let before = fs::metadata(&f).unwrap().modified().unwrap();
    let m = mgr();
    let id = m.start(TransferKind::Copy, "local", vec![s(&f)], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    assert_eq!(wait(&m, id).await.status, JobStatus::Completed);
    let copy = dst.join("setup.exe");
    assert_eq!(vfs::LocalFs.origin_mark(&s(&copy)).as_deref(), Some(&mark[..]));
    let after = fs::metadata(&copy).unwrap().modified().unwrap();
    assert!(before.duration_since(after).unwrap_or_default().as_millis() < 2, "the date is kept too");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_that_changes_while_it_is_moved_is_kept() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("log.txt");
    fs::write(&src, "older").unwrap();
    fs::File::options().write(true).open(&src).unwrap().set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
    let dst = d.path().join("out");
    fs::create_dir(&dst).unwrap();
    let _turn = FLAKY_TURN.lock().await;
    let m = flaky_mgr();
    *TOUCH.lock().unwrap() = Some(src.clone());
    let id = m.start(TransferKind::Move, "flaky", vec![s(&src)], "local", &s(&dst), ConflictPolicy::Ask).unwrap();
    let r = wait(&m, id).await;
    assert_eq!(r.status, JobStatus::Failed, "{r:?}");
    assert!(r.errors[0].message.contains("changed while"), "{r:?}");
    assert_eq!(fs::read_to_string(&src).unwrap(), "newer");
    assert!(walk(&dst).is_empty(), "no copy or partial file is left");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_can_be_reordered_paused_and_cancelled() {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("out");
    fs::create_dir(&out).unwrap();
    let log = Arc::new(Mutex::new(vec![]));
    let seen = log.clone();
    let emit = move |s: &JobSnapshot| {
        if s.status == JobStatus::Completed {
            seen.lock().unwrap().push(s.id);
        }
    };
    let m = TransferManager::new(Arc::new(emit), 1, Arc::new(|_: &str| Ok(Arc::new(vfs::LocalFs) as Arc<dyn vfs::Vfs>)));
    let start = |n: &str| {
        fs::write(d.path().join(n), n).unwrap();
        m.start(TransferKind::Copy, "local", vec![s(&d.path().join(n))], "local", &s(&out), ConflictPolicy::Ask).unwrap()
    };
    fs::write(out.join("first"), "in the way").unwrap();
    let first = start("first");
    wait_conflict(&m, first).await; // holds the only place
    let [a, b, c, e] = ["a", "b", "c", "e"].map(start);
    let places = || [a, b, c, e].map(|id| m.get(id).unwrap().queue_place);
    assert_eq!(places(), [Some(1), Some(2), Some(3), Some(4)]);
    m.reorder(c, -1).unwrap();
    m.reorder(a, 99).unwrap();
    assert_eq!(places(), [Some(4), Some(2), Some(1), Some(3)]);
    assert!(m.reorder(first, 1).is_err(), "it has started");

    m.cancel(b).unwrap();
    assert_eq!(m.get(b).unwrap().status, JobStatus::Cancelled, "at once, not when its turn comes");
    m.set_paused(c, true).unwrap();
    assert_eq!(places(), [Some(3), None, Some(1), Some(2)]);

    m.resolve_conflict(first, ConflictAction::Replace, false).unwrap();
    wait(&m, e).await;
    wait(&m, a).await;
    assert_eq!(m.get(c).unwrap().status, JobStatus::Paused, "a paused one doesn't hold up the others");
    m.set_paused(c, false).unwrap();
    wait(&m, c).await;
    assert_eq!(*log.lock().unwrap(), [first, e, a, c]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_speed_limit_holds_and_can_be_lifted() {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("out");
    fs::create_dir(&out).unwrap();
    for n in ["a", "b", "big"] {
        fs::write(d.path().join(n), vec![1u8; if n == "big" { 50_000_000 } else { 100_000 }]).unwrap();
    }
    let m = mgr();
    let start = |n: &str| m.start(TransferKind::Copy, "local", vec![s(&d.path().join(n))], "local", &s(&out), ConflictPolicy::Ask).unwrap();
    m.set_speed_limit(200_000);
    let t = Instant::now();
    let (a, b) = (start("a"), start("b"));
    wait(&m, a).await;
    wait(&m, b).await;
    let took = t.elapsed().as_secs_f64();
    assert!((0.9..3.0).contains(&took), "both together: {took}");
    let big = start("big");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(m.get(big).unwrap().done_bytes < 1_000_000);
    m.set_speed_limit(0);
    assert_eq!(wait(&m, big).await.status, JobStatus::Completed);
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn retry_does_only_what_failed() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("out");
    fs::create_dir(&out).unwrap();
    // Merging with an existing folder, so the move goes file by file.
    for kind in [TransferKind::Copy, TransferKind::Move] {
        let tree = d.path().join("tree");
        fs::create_dir_all(tree.join("sub")).unwrap();
        fs::create_dir_all(out.join("tree")).unwrap();
        for n in ["a", "sub/held", "sub/z"] {
            fs::write(tree.join(n), n).unwrap();
        }
        let m = mgr();
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(tree.join("sub/held")).unwrap();
        let id = m.start_by_user(kind, "local", vec![s(&tree)], "local", &s(&out), ConflictPolicy::Ask).unwrap();
        let r = wait(&m, id).await;
        assert_eq!((r.status, r.done_files, r.retry_items), (JobStatus::CompletedWithErrors, 2, 1), "{r:?}");
        let r = wait(&m, m.retry(id).unwrap()).await;
        assert_eq!((r.status, r.total_files, r.retry_items), (JobStatus::Failed, 1, 1), "{r:?}");
        drop(held);
        // Without asking about the files that arrived.
        let r = wait(&m, m.retry(r.id).unwrap()).await;
        assert_eq!((r.status, r.total_files, r.done_files), (JobStatus::Completed, 1, 1), "{r:?}");
        assert_eq!(fs::read_to_string(out.join("tree/sub/held")).unwrap(), "sub/held");
        assert_eq!(tree.exists(), kind == TransferKind::Copy, "a move leaves no empty folders");
        assert_eq!(m.undo_log().state().undo.unwrap().label, format!("{} of \"held\"", if kind == TransferKind::Copy { "copy" } else { "move" }));
        fs::remove_dir_all(out.join("tree")).unwrap();
    }
}
