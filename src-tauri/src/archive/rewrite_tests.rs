//! Changing ZIP archives. Results are also read by Windows' own `tar`, so NEXUS doesn't only
//! agree with itself.

use super::tests::{fixture, make_zip, manager, pw, read_all};
use super::*;
use crate::rename::{rename_many, NewName};
use crate::transfer::vfs::LocalFs;
use crate::transfer::{ConflictAction, ConflictPolicy, JobSnapshot, JobStatus, TransferKind, TransferManager};
use std::time::Duration;

struct Bench {
    dir: tempfile::TempDir,
    archives: Arc<ArchiveManager>,
    reg: Arc<ProviderRegistry>,
    jobs: TransferManager,
}

fn bench() -> Bench {
    let (m, reg) = manager();
    let archives = Arc::new(m);
    let m2 = archives.clone();
    let jobs = TransferManager::new(Arc::new(|_| {}), 2, Arc::new(move |id: &str| if id == "local" { Ok(Arc::new(LocalFs) as Arc<dyn Vfs>) } else { m2.vfs(id) }));
    Bench { dir: tempfile::tempdir().unwrap(), archives, reg, jobs }
}

impl Bench {
    fn path(&self, n: &str) -> String {
        self.dir.path().join(n).to_string_lossy().into_owned()
    }
    async fn open(&self, zip: &str) -> (Arc<dyn StorageProvider>, String) {
        let id = self.archives.open("local", zip, None).await.unwrap().provider_id;
        (self.reg.get(&id).unwrap(), id)
    }
    async fn finished(&self, job: u64) -> JobSnapshot {
        self.finished_within(job, 10).await
    }
    async fn finished_within(&self, job: u64, seconds: u32) -> JobSnapshot {
        for _ in 0..seconds * 100 {
            let s = self.jobs.get(job).unwrap();
            if s.status.is_finished() {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the job never finished");
    }
    async fn copy_in(&self, id: &str, what: &[&str], to: &str, policy: ConflictPolicy) -> JobSnapshot {
        let what = what.iter().map(|n| self.path(n)).collect();
        self.finished(self.jobs.start_by_user(TransferKind::Copy, "local", what, id, to, policy).unwrap()).await
    }
    /// No unfinished archive is left behind.
    fn tidy(&self) {
        let left: Vec<_> = fs::read_dir(self.dir.path()).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().contains("nexus-partial")).collect();
        assert!(left.is_empty(), "{left:?}");
    }
}

/// Names in the order of the archive's list, read by the zip library.
fn names(zip: &str) -> Vec<String> {
    let mut z = zip::ZipArchive::new(File::open(zip).unwrap()).unwrap();
    (0..z.len()).map(|i| z.by_index_raw(i).unwrap().name().to_string()).collect()
}

/// Extract everything with Windows' own tar, which checks each CRC-32.
#[cfg(windows)]
fn windows_reads(zip: &str) -> tempfile::TempDir {
    let out = tempfile::tempdir().unwrap();
    let r = std::process::Command::new(r"C:\Windows\System32\tar.exe").arg("-xf").arg(zip).arg("-C").arg(out.path()).output().unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    out
}

#[tokio::test]
async fn names_change_and_everything_else_stays_byte_for_byte() {
    // tests/fixtures/streamed.zip: sizes stored after the data, a ZIP64 entry, an unknown
    // extra field, comments, Unix permissions; no folder is listed.
    let b = bench();
    let z = fixture(b.dir.path(), "streamed.zip");
    let (p, id) = b.open(&z).await;
    assert_eq!(b.archives.list()[0].read_only_reason, None);
    let big = read_all(&b.archives, &id, "/docs/sub/big.bin").unwrap();

    let e = p.rename("/docs", "Dokumente ü").await.unwrap();
    assert_eq!((e.path.as_str(), e.kind, e.readonly), ("/Dokumente ü", EntryKind::Directory, false));
    assert_eq!(p.rename("/Dokumente ü/a.txt", "b.txt").await.unwrap().path, "/Dokumente ü/b.txt");
    let e = p.create_dir("/Dokumente ü", "new").await.unwrap();
    assert!(e.modified.is_some());
    p.delete(vec!["/alone/only.txt".into()], true).await.unwrap();
    assert_eq!(names(&z), ["Dokumente ü/b.txt", "Dokumente ü/sub/big.bin", "café/menü.txt", "Dokumente ü/new/", "alone/"], "the emptied folder is still there");

    assert_eq!(read_all(&b.archives, &id, "/Dokumente ü/sub/big.bin").unwrap(), big);
    assert_eq!(read_all(&b.archives, &id, "/Dokumente ü/b.txt").unwrap(), b"alpha\n".repeat(50));
    let mut zip = zip::ZipArchive::new(File::open(&z).unwrap()).unwrap();
    assert_eq!(zip.comment(), b"archive comment");
    let f = zip.by_index(0).unwrap();
    assert_eq!((f.comment(), f.unix_mode().map(|m| m & 0o777), f.last_modified().unwrap().year()), ("first file", Some(0o640), 2021));
    assert!(f.extra_data().unwrap().windows(4).any(|w| w == 0xDEAD_BEEFu32.to_le_bytes()));
    drop(f);
    #[cfg(windows)]
    {
        let out = windows_reads(&z);
        assert_eq!(fs::read(out.path().join("Dokumente ü/sub/big.bin")).unwrap(), big);
        assert!(out.path().join("alone").is_dir() && out.path().join("Dokumente ü/new").is_dir());
    }
    b.tidy();
}

#[tokio::test]
async fn refused_changes_leave_the_archive_alone() {
    let b = bench();
    let z = b.path("a.zip");
    make_zip(Path::new(&z), &[("a.txt", b"a", false), ("B.txt", b"b", false), ("d/x", b"x", false), ("../evil", b"e", false)]);
    let before = fs::read(&z).unwrap();
    let (p, id) = b.open(&z).await;
    let taken = ErrorKind::AlreadyExists;
    assert_eq!(p.rename("/a.txt", "b.TXT").await.unwrap_err().kind, taken, "one file on Windows");
    assert_eq!(p.rename("/a.txt", "d").await.unwrap_err().kind, taken);
    assert_eq!(p.create_dir("/", "D").await.unwrap_err().kind, taken);
    assert!(p.create_dir("/", "..").await.is_err());
    assert!(p.rename("/a.txt", "x/y").await.is_err());
    assert!(p.rename("/", "x").await.is_err());
    assert!(p.delete(vec!["/".into()], true).await.is_err());
    assert_eq!(p.delete(vec!["/a.txt".into()], false).await.unwrap_err().kind, ErrorKind::Unsupported, "never silently for good");
    assert!(p.delete(vec!["/a.txt".into(), "/nope".into()], true).await.is_err());
    // Two changes that would give the same name, past every earlier check.
    let c = Changes { moves: vec![("/a.txt".into(), "/n".into()), ("/B.txt".into(), "/N".into())], ..Default::default() };
    let a = b.archives.get(&id).unwrap();
    assert_eq!(a.change_names(&c).unwrap_err().kind, taken);
    assert!(fs::read(&z).unwrap() == before);

    // Only the case changes; entries with unsafe names are neither shown nor lost.
    p.rename("/a.txt", "A.TXT").await.unwrap();
    assert_eq!(names(&z), ["A.TXT", "B.txt", "d/x", "../evil"]);

    // Changed by another program meanwhile.
    make_zip(Path::new(&z), &[("other.txt", b"from elsewhere", false)]);
    let before = fs::read(&z).unwrap();
    assert!(p.delete(vec!["/A.TXT".into()], true).await.is_err());
    assert!(fs::read(&z).unwrap() == before);
    b.tidy();
}

#[tokio::test]
async fn archives_that_are_not_changed() {
    let b = bench();
    for (name, why) in [("read-only.zip", "read-only"), ("front.zip", "in front"), ("cut.7z", "7z")] {
        let z = b.path(name);
        if name.ends_with("7z") {
            fs::copy(fixture(b.dir.path(), "encrypted-files.7z"), &z).unwrap();
        } else {
            make_zip(Path::new(&z), &[("a", b"a", false)]);
        }
        if name == "front.zip" {
            let all = [b"MZ a program".to_vec(), fs::read(&z).unwrap()].concat();
            fs::write(&z, all).unwrap();
        }
        let ro = |on: bool| {
            let mut p = fs::metadata(&z).unwrap().permissions();
            p.set_readonly(on);
            fs::set_permissions(&z, p).unwrap();
        };
        ro(name == "read-only.zip");
        let (p, id) = b.open(&z).await;
        let info = b.archives.list().into_iter().find(|a| a.provider_id == id).unwrap();
        assert!(info.read_only_reason.as_deref().is_some_and(|r| r.contains(why)), "{name}: {info:?}");
        assert_eq!(p.create_dir("/", "x").await.unwrap_err().kind, ErrorKind::Unsupported);
        assert!(b.jobs.start(TransferKind::Copy, "local", vec![z.clone()], &id, "/", ConflictPolicy::Ask).is_err());
        assert!(matches!(p.capabilities("/").await.unwrap().get(Capability::Delete), Support::Unsupported { .. }));
        assert!(p.stat("/a").await.map(|e| e.readonly).unwrap_or(true));
        ro(false);
    }
}

#[tokio::test]
async fn old_names_and_encrypted_files_survive() {
    let b = bench();
    let z = fixture(b.dir.path(), "dos-names.zip");
    let (p, id) = b.open(&z).await;
    p.create_dir("/", "x").await.unwrap();
    assert_eq!(names(&z), ["café/menü.txt", "x/"], "not renamed: still in the old encoding");
    p.rename("/café/menü.txt", "é.txt").await.unwrap();
    assert_eq!(read_all(&b.archives, &id, "/café/é.txt").unwrap(), b"dos");
    assert_eq!(names(&z), ["café/é.txt", "x/"]);

    for (file, item) in [("zipcrypto.zip", "/big.txt"), ("aes-mixed.zip", "/big.txt")] {
        let z = fixture(b.dir.path(), file);
        let (p, id) = b.open(&z).await;
        b.archives.unlock(&id, pw("nexus pw")).unwrap();
        let before = read_all(&b.archives, &id, item).unwrap();
        p.rename(item, "renamed.txt").await.unwrap();
        assert!(b.archives.get(&id).unwrap().info().password_set, "the password stays entered");
        assert_eq!(read_all(&b.archives, &id, "/renamed.txt").unwrap(), before);
        // NEXUS can't encrypt, so it doesn't add readable files to a protected archive.
        fs::write(b.path("plain.txt"), "x").unwrap();
        let e = b.jobs.start(TransferKind::Copy, "local", vec![b.path("plain.txt")], &id, "/", ConflictPolicy::Ask).unwrap_err();
        assert!(e.message.contains("password"), "{}", e.message);
    }
    b.tidy();
}

#[tokio::test]
async fn many_names_are_swapped_in_one_go() {
    let b = bench();
    let z = b.path("a.zip");
    make_zip(Path::new(&z), &[("1", b"one", false), ("2", b"two", true), ("3", b"three", false)]);
    let (p, id) = b.open(&z).await;
    let list = [("/1", "2"), ("/2", "1"), ("/3", "4")].map(|(p, n)| NewName { path: p.into(), name: n.into() });
    let r = rename_many(p, b.archives.vfs(&id).unwrap(), list.to_vec()).await.unwrap();
    assert_eq!((r.renamed.len(), r.failed.len()), (3, 0));
    assert_eq!(["/1", "/2", "/4"].map(|n| read_all(&b.archives, &id, n).unwrap()), [b"two".to_vec(), b"one".to_vec(), b"three".to_vec()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn files_and_folders_are_copied_in() {
    let b = bench();
    let z = b.path("a.zip");
    make_zip(Path::new(&z), &[("Docs/old.txt", b"old", false), ("Docs/keep.txt", b"keep", true)]);
    let big: Vec<u8> = (0..700_000u32).flat_map(|i| i.wrapping_mul(2_654_435_761).to_le_bytes()).collect();
    fs::create_dir_all(b.path("docs/deep/empty")).unwrap();
    fs::write(b.path("docs/OLD.txt"), "newer").unwrap();
    fs::write(b.path("docs/deep/big ü.bin"), &big).unwrap();
    fs::write(b.path("docs/none"), "").unwrap();
    let (_, id) = b.open(&z).await;

    // Asked first; a cancel changes nothing.
    let before = fs::read(&z).unwrap();
    let job = b.jobs.start_by_user(TransferKind::Copy, "local", vec![b.path("docs")], &id, "/", ConflictPolicy::Ask).unwrap();
    while b.jobs.get(job).unwrap().status != JobStatus::AwaitingConflict {
        assert!(!b.jobs.get(job).unwrap().status.is_finished());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(b.jobs.get(job).unwrap().conflict.unwrap().destination, "/Docs/old.txt");
    b.jobs.resolve_conflict(job, ConflictAction::Cancel, false).unwrap();
    assert_eq!(b.finished(job).await.status, JobStatus::Cancelled);
    assert!(fs::read(&z).unwrap() == before);

    let s = b.copy_in(&id, &["docs"], "/", ConflictPolicy::Replace).await;
    assert_eq!((s.status, s.done_files, s.verified_files), (JobStatus::Completed, 3, 3), "{s:?}");
    assert_eq!(s.done_bytes, s.total_bytes);
    let read = |p: &str| read_all(&b.archives, &id, p).unwrap();
    assert_eq!((read("/Docs/old.txt"), read("/Docs/keep.txt"), read("/docs/none")), (b"newer".to_vec(), b"keep".to_vec(), vec![]));
    b.tidy();
    #[cfg(windows)]
    {
        let out = windows_reads(&z);
        assert!(fs::read(out.path().join("docs/deep/big ü.bin")).unwrap() == big);
        assert!(out.path().join("docs/deep/empty").is_dir());
    }

    // Keep both, skip, and nothing to undo that couldn't be undone.
    let s = b.copy_in(&id, &["docs/OLD.txt"], "/Docs", ConflictPolicy::KeepBoth).await;
    assert_eq!(s.status, JobStatus::Completed, "{s:?}");
    assert!(names(&z).iter().any(|n| n.starts_with("Docs/old (") || n.starts_with("Docs/old -")), "{:?}", names(&z));
    let before = fs::read(&z).unwrap();
    let s = b.copy_in(&id, &["docs/OLD.txt"], "/Docs", ConflictPolicy::Skip).await;
    assert_eq!((s.status, s.skipped_files), (JobStatus::Completed, 1));
    assert!(fs::read(&z).unwrap() == before);
    assert!(b.jobs.undo_log().state().undo.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn moving_works_inside_but_not_in_or_out() {
    let b = bench();
    let z = b.path("a.zip");
    make_zip(Path::new(&z), &[("a/x.txt", b"x", false), ("b/y.txt", b"y", false), ("y.txt", b"other", false)]);
    fs::write(b.path("mine.txt"), "mine").unwrap();
    let (p, id) = b.open(&z).await;
    assert!(b.jobs.start(TransferKind::Move, "local", vec![b.path("mine.txt")], &id, "/", ConflictPolicy::Ask).is_err());
    assert!(Path::new(&b.path("mine.txt")).exists());
    assert!(b.jobs.start(TransferKind::Move, &id, vec!["/a".into()], &id, "/a", ConflictPolicy::Ask).is_err(), "into itself");

    let s = b.finished(b.jobs.start(TransferKind::Move, &id, vec!["/a".into(), "/y.txt".into()], &id, "/b", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((s.status, s.errors.len()), (JobStatus::CompletedWithErrors, 1), "{s:?}");
    assert_eq!(read_all(&b.archives, &id, "/b/a/x.txt").unwrap(), b"x");
    assert_eq!(read_all(&b.archives, &id, "/y.txt").unwrap(), b"other");
    assert_eq!(p.stat("/a").await.unwrap_err().kind, ErrorKind::NotFound);

    // Copies made inside the archive are read from it.
    let s = b.finished(b.jobs.start(TransferKind::Copy, &id, vec!["/b".into()], &id, "/", ConflictPolicy::KeepBoth).unwrap()).await;
    assert!(s.status.is_finished());
    b.tidy();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mark_of_downloaded_archives_stays() {
    let b = bench();
    let z = b.path("a.zip");
    make_zip(Path::new(&z), &[("a", b"a", false)]);
    let mark = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    LocalFs.set_origin_mark(&z, mark);
    let had = LocalFs.origin_mark(&z);
    let (p, _) = b.open(&z).await;
    p.rename("/a", "b").await.unwrap();
    assert_eq!(LocalFs.origin_mark(&z), had);
}

#[tokio::test]
async fn more_entries_than_a_plain_zip_can_count() {
    let b = bench();
    let z = b.path("many.zip");
    let mut w = zip::ZipWriter::new(io::BufWriter::new(File::create(&z).unwrap()));
    for i in 0..66_000 {
        w.start_file(format!("d{}/{i}", i % 50), zip::write::SimpleFileOptions::default()).unwrap();
    }
    w.finish().unwrap();
    let (p, id) = b.open(&z).await;
    p.rename("/d49", "last").await.unwrap();
    assert_eq!(b.archives.get(&id).unwrap().info().files, 66_000);
    p.delete((0..20).map(|i| format!("/d{i}")).collect(), true).await.unwrap();
    assert_eq!(b.archives.get(&id).unwrap().info().files, 66_000 / 50 * 30);
    assert_eq!(p.list_dir("/last").await.unwrap().entries.len(), 66_000 / 50);
}

/// Writes about 9 GB; run on GitHub's machines.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "writes about 9 GB"]
async fn past_four_gigabytes() {
    use io::Write;
    let b = bench();
    let z = b.path("huge.zip");
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut w = zip::ZipWriter::new(File::create(&z).unwrap());
    w.start_file("huge.bin", opts.large_file(true)).unwrap();
    let block = vec![7u8; 1 << 24];
    for _ in 0..260 {
        w.write_all(&block).unwrap();
    }
    w.start_file("after.txt", opts).unwrap();
    w.write_all(b"behind it").unwrap();
    w.finish().unwrap();
    fs::write(b.path("new.txt"), "new").unwrap();
    let (p, id) = b.open(&z).await;
    let s = b.finished_within(b.jobs.start(TransferKind::Copy, "local", vec![b.path("new.txt")], &id, "/", ConflictPolicy::Ask).unwrap(), 600).await;
    assert_eq!(s.status, JobStatus::Completed, "{s:?}");
    assert_eq!(p.stat("/huge.bin").await.unwrap().size, Some(260 << 24));
    assert_eq!(read_all(&b.archives, &id, "/after.txt").unwrap(), b"behind it");
    assert_eq!(read_all(&b.archives, &id, "/new.txt").unwrap(), b"new");
    b.tidy();
}
