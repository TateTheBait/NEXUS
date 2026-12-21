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
async fn compress_refuses_bad_targets() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("a.txt"), b"a").unwrap();
    let m = mgr();
    let a = s(&d.path().join("a.txt"));
    assert!(m.start(TransferKind::Compress, "local", vec![a.clone()], "local", &s(&d.path().join("a.7z")), ConflictPolicy::Ask).is_err());
    assert!(m.start(TransferKind::Compress, "local", vec![a.clone()], "sftp:1", "/x.zip", ConflictPolicy::Ask).is_err());
    // A folder can't be compressed into an archive inside itself.
    assert!(m.start(TransferKind::Compress, "local", vec![s(d.path())], "local", &s(&d.path().join("self.zip")), ConflictPolicy::Ask).is_err());
    // An unreadable source fails the job and leaves no archive.
    let id = m.start(TransferKind::Compress, "local", vec![s(&d.path().join("missing.txt"))], "local", &s(&d.path().join("m.zip")), ConflictPolicy::Ask).unwrap();
    assert_eq!(wait(&m, id).await.status, JobStatus::Failed);
    assert!(!d.path().join("m.zip").exists() && !d.path().join("m.zip.nexus-partial").exists());
}
