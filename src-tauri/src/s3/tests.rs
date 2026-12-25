use super::test_server::{start, TestServer, KEY, SECRET};
use super::*;
use crate::db::Store;
use crate::providers::local::LocalProvider;
use crate::providers::ProviderRegistry;
use crate::sftp::{ConnectOutcome, SftpManager};
use crate::transfer::vfs::LocalFs;
use crate::transfer::{ConflictPolicy, JobSnapshot, JobStatus, TransferKind, TransferManager};
use std::fs;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

fn profile(host: String) -> ConnectionProfile {
    ConnectionProfile {
        id: 0,
        protocol: "s3".into(),
        name: "Bucket".into(),
        host,
        port: 443,
        username: KEY.into(),
        auth: AuthMethod::Password,
        key_path: None,
        start_path: None,
        remember_secret: false,
        last_connected_at: None,
    }
}

fn at(s: &TestServer) -> ConnectionProfile {
    profile(format!("http://127.0.0.1:{}", s.port))
}

fn connect(s: &TestServer) -> Arc<S3Conn> {
    match open(&at(s), Some(SECRET), None) {
        Ok(c) => Arc::new(c),
        Err(OpenError::Failed(e)) => panic!("{e:?}"),
        Err(OpenError::NeedsSecret { .. }) => panic!("key refused"),
    }
}

fn failure(p: &ConnectionProfile) -> NexusError {
    match open(p, Some(SECRET), None) {
        Err(OpenError::Failed(e)) => e,
        Err(OpenError::NeedsSecret { rejected }) => panic!("needs a key, rejected: {rejected}"),
        Ok(_) => panic!("connected"),
    }
}

fn names(c: &S3Conn, path: &str) -> Vec<String> {
    c.items(path).unwrap().0.into_iter().map(|(n, i)| if i.dir { n + "/" } else { n }).collect()
}

fn bytes(n: u32) -> Vec<u8> {
    (0..n).map(|i| (i / 7) as u8).collect()
}

#[test]
fn addresses_and_keys() {
    let a = |t: &str| address(t).map(|(u, b)| (u.to_string(), b));
    assert_eq!(a("s3.eu-central-1.amazonaws.com").unwrap(), ("https://s3.eu-central-1.amazonaws.com/".into(), None));
    assert_eq!(a(" https://x.r2.cloudflarestorage.com/my-bucket/ ").unwrap(), ("https://x.r2.cloudflarestorage.com/".into(), Some("/my-bucket".into())));
    assert_eq!(a("http://nas:9000/b/a%20b").unwrap().1.as_deref(), Some("/b/a b"));
    for bad in ["", "ftp://x", "https://", "https://x/?prefix=a", "https://x/#b", "s3://bucket"] {
        assert!(address(bad).is_err(), "{bad}");
    }
    let e = address("https://id:geheim@x/").unwrap_err();
    assert!(!format!("{e:?}").contains("geheim"));
    let mut p = profile("https://x/".into());
    assert!(validate(&p).is_ok());
    for bad in ["", "a b", "a/b", "wJalrXUtnFEMI/K7MDENG"] {
        p.username = bad.into();
        assert!(validate(&p).is_err(), "{bad}");
    }
}

#[test]
fn signs_in_and_finds_the_region() {
    let s = start();
    assert!(matches!(open(&at(&s), None, None), Err(OpenError::NeedsSecret { rejected: false })));
    assert!(matches!(open(&at(&s), Some("wrong"), None), Err(OpenError::NeedsSecret { rejected: true })));
    let mut p = at(&s);
    p.username = "SOMEONE".into();
    assert!(matches!(open(&p, Some(SECRET), None), Err(OpenError::NeedsSecret { rejected: true })));

    *s.how.region.lock().unwrap() = "eu-west-9".into();
    let c = connect(&s);
    assert_eq!(*c.api.region.lock().unwrap(), "eu-west-9");
    assert_eq!(names(&c, "/"), ["files/"]);
    // A busy server is asked again.
    s.how.busy.store(2, SeqCst);
    assert_eq!(names(&c, "/"), ["files/"]);
}

#[test]
fn explains_what_is_wrong() {
    let s = start();
    s.how.one_bucket.store(true, SeqCst);
    let e = failure(&at(&s));
    assert!(e.kind == ErrorKind::PermissionDenied && e.hint.as_deref().unwrap().contains("limited to one bucket"), "{e:?}");
    // With the bucket's name the same key works, and "/" shows that bucket.
    let mut p = at(&s);
    p.start_path = Some("files/sub".into());
    let c = open(&p, Some(SECRET), None).ok().unwrap();
    assert_eq!((c.start.as_str(), names(&c, "/")), ("/files/sub", vec!["files/".to_string()]));
    p.start_path = Some("other".into());
    assert!(failure(&p).message.contains("no bucket \"other\""));
    s.how.web_page.store(true, SeqCst);
    assert_eq!(failure(&at(&s)).kind, ErrorKind::Unsupported);
    let e = failure(&profile("http://127.0.0.1:1".into()));
    assert!(e.kind == ErrorKind::ConnectionFailed && !format!("{e:?}").contains(SECRET), "{e:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn browses_and_changes_a_folder() {
    let s = start();
    let p = S3Provider(connect(&s));
    s.put("files", "a & b/ü +%.txt", b"hello");
    s.put("files", "top.txt", b"x");
    let l = p.list_dir("/files").await.unwrap();
    assert_eq!(l.entries.iter().map(|e| (e.name.as_str(), e.kind == EntryKind::Directory)).collect::<Vec<_>>(), [("a & b", true), ("top.txt", false)]);
    let l = p.list_dir("/files/a & b").await.unwrap();
    let e = &l.entries[0];
    assert_eq!((e.path.as_str(), e.size, e.modified), ("/files/a & b/ü +%.txt", Some(5), Some(1_835_432_430_000)));
    assert_eq!(p.stat("/files/a & b/ü +%.txt").await.unwrap().size, Some(5));
    assert_eq!(p.list_dir("/files/nope").await.unwrap_err().kind, ErrorKind::NotFound);
    assert!(p.list_dir("/files/top.txt").await.is_err());
    assert_eq!(p.list_dir("/nope").await.unwrap_err().kind, ErrorKind::NotFound);

    p.create_dir("/files", "neu").await.unwrap();
    assert!(s.get("files", "neu/").is_some());
    assert!(p.list_dir("/files/neu").await.unwrap().entries.is_empty());
    assert_eq!(p.create_dir("/files", "neu").await.unwrap_err().kind, ErrorKind::AlreadyExists);
    assert_eq!(p.create_dir("/files", "top.txt").await.unwrap_err().kind, ErrorKind::AlreadyExists);

    // Renaming keeps contents, never replaces, and takes everything in a folder along.
    assert_eq!(p.rename("/files/top.txt", "a & b").await.unwrap_err().kind, ErrorKind::AlreadyExists);
    p.rename("/files/top.txt", "Top.txt").await.unwrap();
    p.rename("/files/a & b", "c").await.unwrap();
    assert_eq!(s.keys("files"), ["Top.txt", "c/ü +%.txt", "neu/"]);

    // Buckets are left to the provider's website.
    for e in [p.create_dir("/", "bucket").await.err(), p.rename("/files", "other").await.err()] {
        assert_eq!(e.unwrap().kind, ErrorKind::Unsupported);
    }
    let r = p.delete(vec!["/files".into(), "/".into()], true).await.unwrap();
    assert_eq!((r.deleted.len(), r.failed.len()), (0, 2));
    assert!(p.delete(vec!["/files/c".into()], false).await.is_err());
    let r = p.delete(vec!["/files/c".into(), "/files/Top.txt".into()], true).await.unwrap();
    assert_eq!(r.deleted.len(), 2, "{r:?}");
    assert_eq!(s.keys("files"), ["neu/"]);
}

#[test]
fn long_listings_come_in_pages() {
    let s = start();
    let c = connect(&s);
    s.how.page.store(3, SeqCst);
    for i in 0..10 {
        s.put("files", &format!("d/{i}.txt"), b"1");
        s.put("files", &format!("d/sub{i}/x"), b"1");
    }
    assert_eq!(names(&c, "/files/d").len(), 20);
    assert_eq!(c.everything("files", "d/").unwrap().len(), 20);
    c.erase("/files/d").unwrap();
    assert!(s.keys("files").is_empty());
}

/// Keys can be anything, paths can't.
#[test]
fn odd_keys_are_counted_not_used() {
    let s = start();
    let c = connect(&s);
    for k in ["../evil", "/abs", "a//b", "ok.txt", "both", "both/inside", "line\nbreak", " space"] {
        s.put("files", k, b"1");
    }
    let (items, skipped) = c.items("/files").unwrap();
    assert_eq!(items.iter().map(|x| (x.0.as_str(), x.1.dir)).collect::<Vec<_>>(), [("a", true), ("both", false), ("ok.txt", false)]);
    assert_eq!(skipped, 5);
    // The object is deleted, not the folder with the same name.
    c.erase("/files/both").unwrap();
    assert!(s.get("files", "both").is_none() && s.get("files", "both/inside").is_some());
    // "a" doesn't take "ab" with it.
    s.put("files", "ab", b"1");
    c.erase("/files/a").unwrap();
    assert!(s.get("files", "a//b").is_none() && s.get("files", "ab").is_some());
    assert!(!S3Fs(c.clone()).is_within("/files/ab", "/files/a"));
}

#[test]
fn a_rename_that_fails_loses_nothing() {
    let s = start();
    let c = connect(&s);
    for i in 0..5 {
        s.put("files", &format!("old/{i}"), &[i]);
    }
    s.how.copies_until.store(3, SeqCst);
    assert!(c.relocate("/files/old", "/files/new", false).is_err());
    assert_eq!(s.keys("files"), ["old/0", "old/1", "old/2", "old/3", "old/4"]);
    s.how.copies_until.store(0, SeqCst);
    assert_eq!(c.relocate("/files/old", "/files/old/in", false).unwrap_err().kind(), K::InvalidInput);

    // An object too large for one copy request keeps its type and date.
    let data = bytes(14 << 20);
    s.how.buckets.lock().unwrap().get_mut("files").unwrap().insert("big".into(), test_server::Object { data: data.clone(), kind: "image/png".into(), mtime: Some("123".into()) });
    c.relocate("/files/big", "/files/big2", false).unwrap();
    let o = s.get("files", "big2").unwrap();
    assert!(o.data == data && o.kind == "image/png" && o.mtime.as_deref() == Some("123"));
    assert!(s.get("files", "big").is_none() && s.how.open.lock().unwrap().is_empty());

    // What could not be deleted is reported.
    s.how.locked.lock().unwrap().insert("old/2".into());
    let e = c.erase("/files/old").unwrap_err();
    assert!(e.to_string().starts_with("1 of the objects") && e.kind() == K::PermissionDenied, "{e}");
    assert_eq!(s.keys("files"), ["big2", "old/2"]);
}

#[test]
fn only_empty_folders_are_removed_one_by_one() {
    let s = start();
    let f = S3Fs(connect(&s));
    f.mkdir_all("/files/a/b").unwrap();
    assert_eq!(s.keys("files"), ["a/b/"]);
    f.mkdir_all("/files/a").unwrap();
    s.put("files", "a/b/x", b"1");
    s.put("files", "file", b"1");
    assert!(f.mkdir_all("/files/file/sub").is_err());
    assert!(f.mkdir_all("/newbucket/sub").is_err());
    assert_eq!(f.remove_dir("/files/a/b").unwrap_err().kind(), K::DirectoryNotEmpty);
    f.remove_file("/files/a/b/x").unwrap();
    f.remove_dir("/files/a/b").unwrap();
    f.remove_dir("/files/a").unwrap();
    assert_eq!(s.keys("files"), ["file"]);
    assert!(f.remove_dir("/files").is_err() && f.remove_file("/files").is_err());
}

#[test]
fn reads_from_the_middle_and_notices_a_broken_download() {
    let s = start();
    let f = S3Fs(connect(&s));
    let data = bytes(300_000);
    s.put("files", "f", &data);
    let rest = |at: u64| -> io::Result<Vec<u8>> {
        let mut v = vec![];
        f.open_read_at("/files/f", at)?.read_to_end(&mut v)?;
        Ok(v)
    };
    assert!(rest(0).unwrap() == data && rest(299_990).unwrap() == data[299_990..]);
    assert!(rest(300_000).unwrap().is_empty() && rest(300_001).is_err());
    s.how.cut_download.store(100_000, SeqCst);
    assert!(rest(0).is_err(), "a short file must not look complete");
}

/// Two programs may store the same name at the same moment.
#[test]
fn an_object_that_appears_meanwhile_is_not_replaced() {
    for simple in [false, true] {
        let s = start();
        s.how.simple.store(simple, SeqCst);
        let f = S3Fs(connect(&s));
        for (name, size) in [("small", 10), ("large", 9 << 20)] {
            let (tmp, dst) = (format!("/files/{name}.tmp"), format!("/files/{name}"));
            let data = bytes(size);
            let send = || {
                let mut w = f.create_for(&tmp, &dst, size as u64, None).unwrap();
                w.write_all(&data).unwrap();
                w.finish(None).unwrap();
            };
            send();
            assert!(f.lstat(&dst).unwrap().is_none() && f.lstat(&tmp).unwrap().unwrap().size == size as u64);
            s.put("files", name, b"theirs");
            assert_eq!(f.rename(&tmp, &dst, false).unwrap_err().kind(), K::AlreadyExists);
            assert_eq!(s.get("files", name).unwrap().data, b"theirs");
            send();
            f.rename(&tmp, &dst, true).unwrap();
            assert!(s.get("files", name).unwrap().data == data);
        }
        assert!(s.how.open.lock().unwrap().is_empty(), "parts left behind");
        // The server itself refuses, even if looking first showed nothing.
        if !simple {
            let e = f.0.put("files", "small", b"x", None, false).unwrap_err();
            assert_eq!(e.kind(), K::AlreadyExists);
        }
    }
}

fn transfers(c: &Arc<S3Conn>) -> TransferManager {
    let c = c.clone();
    TransferManager::new(Arc::new(|_| {}), 2, Arc::new(move |id: &str| Ok(if id == "local" { Arc::new(LocalFs) as Arc<dyn Vfs> } else { Arc::new(S3Fs(c.clone())) })))
}

async fn wait(m: &TransferManager, id: u64) -> JobSnapshot {
    for _ in 0..3000 {
        let s = m.get(id).unwrap();
        if s.status.is_finished() {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("did not finish: {:?}", m.get(id));
}

#[tokio::test(flavor = "multi_thread")]
async fn transfers_both_ways_and_within_the_storage() {
    let s = start();
    let c = connect(&s);
    let m = transfers(&c);
    let pc = tempfile::tempdir().unwrap();
    let tree = pc.path().join("Fotos ü");
    fs::create_dir_all(tree.join("leer")).unwrap();
    let big = bytes((16 << 20) + 5);
    fs::write(tree.join("big #1.png"), &big).unwrap();
    fs::write(tree.join("empty"), "").unwrap();
    let text = |p: &std::path::Path| p.to_string_lossy().into_owned();

    let r = wait(&m, m.start(TransferKind::Copy, "local", vec![text(&tree)], &c.pid, "/files", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((r.status, r.done_files), (JobStatus::Completed, 2), "{r:?}");
    let up = s.get("files", "Fotos ü/big #1.png").unwrap();
    assert!(up.data == big && up.kind == "image/png" && up.mtime.is_some());
    // Every object ever stored has its real name.
    assert!(!s.how.log.lock().unwrap().iter().any(|l| l.contains("nexus-partial")));
    assert!(s.keys("files").contains(&"Fotos ü/leer/".to_string()));

    fs::write(tree.join("empty"), "now more").unwrap();
    let r = wait(&m, m.start(TransferKind::Copy, "local", vec![text(&tree.join("empty"))], &c.pid, "/files/Fotos ü", ConflictPolicy::Replace).unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert_eq!(s.get("files", "Fotos ü/empty").unwrap().data, b"now more");

    let r = wait(&m, m.start(TransferKind::Move, &c.pid, vec!["/files/Fotos ü".into()], &c.pid, "/files/B", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert!(s.keys("files").iter().all(|k| k.starts_with("B/")), "{:?}", s.keys("files"));
    fs::remove_dir_all(&tree).unwrap();
    let r = wait(&m, m.start(TransferKind::Move, &c.pid, vec!["/files/B/Fotos ü".into()], "local", &text(pc.path()), ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((r.status, r.read_back_files), (JobStatus::Completed, 2), "{r:?}");
    assert!(fs::read(tree.join("big #1.png")).unwrap() == big);
    assert!(!s.keys("files").iter().any(|k| k.contains("Fotos")), "{:?}", s.keys("files"));
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_transfers_say_why_and_leave_nothing() {
    let s = start();
    let c = connect(&s);
    let m = transfers(&c);
    let pc = tempfile::tempdir().unwrap();
    let data = bytes(18 << 20);
    let file = pc.path().join("f.bin");
    fs::write(&file, &data).unwrap();
    let src = file.to_string_lossy().into_owned();
    let clean = || s.keys("files").is_empty() && s.how.open.lock().unwrap().is_empty() && file.exists();

    s.how.parts_until.store(1, SeqCst);
    let r = wait(&m, m.start(TransferKind::Move, "local", vec![src.clone()], &c.pid, "/files", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Failed);
    assert!(!r.errors[0].message.contains("Retry continues") && r.errors[0].message.contains("space"), "{r:?}");
    assert!(clean());
    s.how.parts_until.store(0, SeqCst);
    // "OK", and then an error.
    s.how.cannot_finish.store(true, SeqCst);
    let r = wait(&m, m.retry(r.id).unwrap()).await;
    assert_eq!(r.status, JobStatus::Failed);
    assert!(clean());
    s.how.cannot_finish.store(false, SeqCst);
    let r = wait(&m, m.retry(r.id).unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert!(!file.exists() && s.get("files", "f.bin").unwrap().data == data);

    s.how.cut_download.store(2_500_000, SeqCst);
    let to = pc.path().to_string_lossy().into_owned();
    let r = wait(&m, m.start(TransferKind::Copy, &c.pid, vec!["/files/f.bin".into()], "local", &to, ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Failed, "{r:?}");
    s.how.cut_download.store(0, SeqCst);
    let r = wait(&m, m.retry(r.id).unwrap()).await;
    assert_eq!((r.status, r.resumed_files), (JobStatus::Completed, 1), "{r:?}");
    assert!(fs::read(&file).unwrap() == data);
}

/// Two connections to one bucket. Moving a file "onto itself" must not delete it.
#[tokio::test(flavor = "multi_thread")]
async fn the_same_object_through_two_connections_is_safe() {
    let s = start();
    let numbered = |id| Arc::new(open(&ConnectionProfile { id, ..at(&s) }, Some(SECRET), None).ok().unwrap());
    let (a, b) = (numbered(1), numbered(2));
    s.put("files", "only.txt", b"the only copy");
    let (x, y) = (a.clone(), b.clone());
    let m = TransferManager::new(Arc::new(|_| {}), 1, Arc::new(move |id: &str| Ok(Arc::new(S3Fs(if id == "s3:1" { x.clone() } else { y.clone() })) as Arc<dyn Vfs>)));
    let r = wait(&m, m.start(TransferKind::Move, "s3:1", vec!["/files/only.txt".into()], "s3:2", "/files", ConflictPolicy::Replace).unwrap()).await;
    assert!(r.status == JobStatus::Failed && r.errors[0].message.contains("same file"), "{r:?}");
    assert_eq!(s.get("files", "only.txt").unwrap().data, b"the only copy");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_connection_connects_and_disconnects() {
    let s = start();
    let registry = Arc::new(ProviderRegistry::default());
    registry.register(Arc::new(LocalProvider));
    let m = SftpManager::new(Arc::new(Store::in_memory()), registry.clone());
    let mut p = at(&s);
    p.name.clear();
    p.host += "/files";
    let saved = m.save(p, None).unwrap();
    assert_eq!((saved.name.as_str(), saved.port, saved.start_path.as_deref()), ("files", s.port, Some("/files")));
    match m.connect(saved.id, None, false).await.unwrap() {
        ConnectOutcome::NeedsSecret { what, rejected: false } => assert_eq!(what, "secret access key"),
        _ => panic!(),
    }
    let ConnectOutcome::Connected { provider_id, start_path, .. } = m.connect(saved.id, Some(SECRET.into()), false).await.unwrap() else { panic!() };
    assert_eq!((provider_id.as_str(), start_path.as_str()), ("s3:1", "/files"));
    assert!(registry.get(&provider_id).unwrap().list_dir("/files").await.is_ok());
    assert!(m.vfs(&provider_id).unwrap().lstat("/files").unwrap().is_some());
    assert!(m.test(at(&s), Some(SECRET.into())).await.ok);
    m.disconnect(saved.id);
    assert_eq!(registry.get(&provider_id).err().unwrap().kind, ErrorKind::NotConnected);
}

/// Needs the internet. Without a real key only the first steps can be tried: the certificate,
/// and that the made-up key and its signature are understood and refused.
#[test]
#[ignore]
fn real_services_understand_the_requests() {
    for host in ["s3.eu-central-1.amazonaws.com", "s3.us-east-005.backblazeb2.com"] {
        let mut p = profile(format!("https://{host}"));
        p.username = "AKIAIOSFODNN7EXAMPLE".into();
        let mut steps = vec![];
        let r = open(&p, Some("made-up"), Some(&mut steps));
        assert!(matches!(r, Err(OpenError::NeedsSecret { rejected: true })), "{host}: {steps:?} {:?}", r.err().map(|e| if let OpenError::Failed(e) = e { e.message } else { String::new() }));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_makes_files_of_folders_is_noticed() {
    let s = start();
    s.how.no_folders.store(true, SeqCst);
    let c = connect(&s);
    let e = S3Provider(c.clone()).create_dir("/files", "new").await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    assert!(S3Fs(c.clone()).mkdir_all("/files/a/b").is_err());
    assert!(s.keys("files").is_empty(), "no stray files: {:?}", s.keys("files"));
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_folders_that_are_left_out_of_listings() {
    let s = start();
    s.how.shy_folders.store(true, SeqCst);
    let c = connect(&s);
    let p = S3Provider(c.clone());
    p.create_dir("/files", "new").await.unwrap();
    assert_eq!(p.create_dir("/files", "new").await.unwrap_err().kind, ErrorKind::AlreadyExists);
    assert!(p.list_dir("/files/new").await.unwrap().entries.is_empty());
    p.create_dir("/files/new", "sub").await.unwrap();
    s.put("files", "new/a", b"1");
    p.rename("/files/new", "other").await.unwrap();
    assert_eq!(s.keys("files"), ["other/", "other/a", "other/sub/"]);
    S3Fs(c.clone()).remove_dir("/files/other/sub").unwrap();
    assert!(S3Fs(c.clone()).remove_dir("/files/other").is_err());
    let r = p.delete(vec!["/files/other".into()], true).await.unwrap();
    assert!(r.failed.is_empty() && s.keys("files").is_empty(), "{r:?} {:?}", s.keys("files"));
}
