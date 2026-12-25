use super::test_server::{start, TestServer, PASSWORD, USER};
use super::*;
use crate::db::Store;
use crate::providers::local::LocalProvider;
use crate::providers::ProviderRegistry;
use crate::sftp::{ConnectOutcome, SftpManager};
use crate::transfer::vfs::LocalFs;
use crate::transfer::{ConflictPolicy, JobSnapshot, JobStatus, TransferKind, TransferManager};
use std::fs;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn profile(host: String) -> ConnectionProfile {
    ConnectionProfile {
        id: 0,
        protocol: "webdav".into(),
        name: "Cloud".into(),
        host,
        port: 443,
        username: USER.into(),
        auth: AuthMethod::Password,
        key_path: None,
        start_path: None,
        remember_secret: false,
        last_connected_at: None,
    }
}

fn at(s: &TestServer) -> ConnectionProfile {
    profile(format!("http://127.0.0.1:{}/dav/", s.port))
}

fn connect(s: &TestServer) -> Arc<DavConn> {
    match open(&at(s), Some(PASSWORD), None) {
        Ok(c) => Arc::new(c),
        Err(DavOpenError::Failed(e)) => panic!("{e:?}"),
        Err(DavOpenError::NeedsSecret { .. }) => panic!("password refused"),
    }
}

fn failure(p: &ConnectionProfile, secret: Option<&str>) -> NexusError {
    match open(p, secret, None) {
        Err(DavOpenError::Failed(e)) => e,
        Err(DavOpenError::NeedsSecret { rejected }) => panic!("needs a password, rejected: {rejected}"),
        Ok(_) => panic!("connected"),
    }
}

#[test]
fn addresses() {
    assert_eq!(address("cloud.example.com/dav").unwrap().as_str(), "https://cloud.example.com/dav");
    assert_eq!(address(" davs://nas:5006/home ").unwrap().as_str(), "https://nas:5006/home");
    assert_eq!(address("http://nas/").unwrap().scheme(), "http");
    for bad in ["", "ftp://x/", "https://", "https://x/?a=1", "https://x/#files", "file:///C:/"] {
        assert!(address(bad).is_err(), "{bad}");
    }
    let e = address("https://me:geheim@x/").unwrap_err();
    assert!(!format!("{e:?}").contains("geheim"));
    let mut p = profile("https://x/".into());
    assert!(validate(&p).is_ok());
    p.username.clear();
    assert!(validate(&p).is_err());
}

#[test]
fn reads_answers() {
    assert_eq!(encode("a b/ü%.txt"), "a%20b%2F%C3%BC%25.txt");
    assert_eq!(decode("a%20b%2F%C3%BC%25.txt").as_deref(), Some("a b/ü%.txt"));
    assert_eq!(decode("50%"), None);
    assert_eq!(http_date("Mon, 12 Jan 1998 09:25:56 GMT"), Some(884_597_156_000));
    assert_eq!(http_date("yesterday"), None);
    let (items, skipped) = parse_multistatus(
        "<?xml version=\"1.0\"?><multistatus xmlns=\"DAV:\"><response><href>https://h/d/A%20&amp;%20B/</href><propstat><prop><resourcetype><collection/></resourcetype></prop><status>HTTP/1.1 200 OK</status></propstat></response>\
         <response><href>/d/gone</href><status>HTTP/1.1 404 Not Found</status></response><response><href>/d/%FF</href></response></multistatus>",
    )
    .unwrap();
    assert_eq!((items.len(), skipped), (1, 1));
    assert_eq!(items[0], Item { path: vec!["d".into(), "A & B".into()], dir: true, ..Item::default() });
    assert!(parse_multistatus("<html><body>Welcome</body></html>").is_err());
    assert!(parse_multistatus("<multistatus xmlns=\"DAV:\"><response>").is_err(), "cut off");
}

#[test]
fn signs_in_only_when_asked_and_never_elsewhere() {
    let s = start();
    assert!(matches!(open(&at(&s), None, None), Err(DavOpenError::NeedsSecret { rejected: false })));
    assert!(matches!(open(&at(&s), Some("wrong"), None), Err(DavOpenError::NeedsSecret { rejected: true })));
    s.how.log.lock().unwrap().clear();
    let mut steps = vec![];
    assert!(open(&at(&s), Some(PASSWORD), Some(&mut steps)).is_ok());
    assert!(steps.iter().all(|x| x.ok) && steps.len() == 3 && !format!("{steps:?}").contains(PASSWORD));
    assert_eq!(*s.how.log.lock().unwrap(), ["PROPFIND /dav/ false", "PROPFIND /dav/ true"]);

    // No password for a server that wants another kind of sign-in, or that points elsewhere.
    s.how.log.lock().unwrap().clear();
    *s.how.sign_in.lock().unwrap() = Some("Digest realm=\"x\", nonce=\"1\"");
    let e = failure(&at(&s), Some(PASSWORD));
    assert!(e.message.contains("digest"), "{e:?}");
    let other = start();
    *s.how.redirect.lock().unwrap() = Some(format!("http://127.0.0.1:{}/dav/?token=geheim", other.port));
    let e = failure(&at(&s), Some(PASSWORD));
    assert!(e.message.contains(&other.port.to_string()) && !format!("{e:?}").contains("geheim"), "{e:?}");
    assert!(s.how.log.lock().unwrap().iter().all(|l| l.ends_with("false")));
    assert!(other.how.log.lock().unwrap().is_empty());
}

#[test]
fn explains_what_is_wrong_with_the_address() {
    let s = start();
    assert_eq!(failure(&profile(format!("http://127.0.0.1:{}/other/", s.port)), Some(PASSWORD)).kind, ErrorKind::NotFound);
    fs::write(s.root.path().join("f.txt"), "x").unwrap();
    assert_eq!(failure(&profile(format!("http://127.0.0.1:{}/dav/f.txt", s.port)), Some(PASSWORD)).kind, ErrorKind::InvalidPath);
    s.how.log.lock().unwrap().clear();
    // Encryption is never dropped by itself.
    let e = failure(&profile(format!("https://127.0.0.1:{}/dav/", s.port)), Some(PASSWORD));
    assert_eq!(e.kind, ErrorKind::ConnectionFailed, "{e:?}");
    assert!(s.how.log.lock().unwrap().is_empty());
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    assert_eq!(failure(&profile(format!("http://127.0.0.1:{free}/")), Some(PASSWORD)).kind, ErrorKind::ConnectionFailed);
}

#[tokio::test(flavor = "multi_thread")]
async fn browses_and_changes_a_folder() {
    let s = start();
    let root = s.root.path();
    fs::create_dir_all(root.join("Büro & Co #1/100% neu")).unwrap();
    fs::write(root.join("Büro & Co #1/a+b.TXT"), "hello").unwrap();
    let p = DavProvider(connect(&s));
    let l = p.list_dir("/").await.unwrap();
    assert_eq!((l.entries.len(), l.parent.clone(), l.skipped), (1, None, 0));
    let l = p.list_dir(&l.entries[0].path).await.unwrap();
    let f = l.entries.iter().find(|e| e.kind == EntryKind::File).unwrap();
    assert_eq!((f.name.as_str(), f.size, f.extension.as_deref(), f.modified), ("a+b.TXT", Some(5), Some("txt"), Some(1_835_432_430_000)));
    assert!(l.entries.iter().any(|e| e.name == "100% neu" && e.kind == EntryKind::Directory));
    assert_eq!(p.space("/").await.unwrap(), Some(Space { total_bytes: 1000, free_bytes: 750 }));
    assert_eq!(p.list_dir("/nope").await.unwrap_err().kind, ErrorKind::NotFound);
    assert!(p.list_dir(&f.path).await.is_err(), "a file is not a folder");

    let made = p.create_dir("/", "Neu ü").await.unwrap();
    assert_eq!((made.path.as_str(), made.kind), ("/Neu ü", EntryKind::Directory));
    assert_eq!(p.create_dir("/", "Neu ü").await.unwrap_err().kind, ErrorKind::AlreadyExists);
    assert!(p.create_dir("/", "../x").await.is_err());
    fs::write(root.join("one"), "1").unwrap();
    fs::write(root.join("two"), "2").unwrap();
    assert_eq!(p.rename("/one", "two").await.unwrap_err().kind, ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(root.join("two")).unwrap(), "2");
    assert_eq!(p.rename("/one", "three").await.unwrap().path, "/three");
    assert_eq!(p.rename("/Neu ü", "Alt").await.unwrap().kind, EntryKind::Directory);
    assert!(p.rename("/", "x").await.is_err());

    assert_eq!(p.delete(vec!["/two".into()], false).await.unwrap_err().kind, ErrorKind::Unsupported);
    let r = p.delete(vec!["/two".into(), "/Büro & Co #1".into(), "/".into(), "/x/..".into(), "/gone".into()], true).await.unwrap();
    assert_eq!((r.deleted.len(), r.failed.len()), (2, 3));
    assert!(root.exists() && root.join("three").exists() && !root.join("Büro & Co #1").exists());
}

#[test]
fn a_server_cannot_smuggle_in_paths() {
    let s = start();
    fs::write(s.root.path().join("ok"), "x").unwrap();
    let r = |href: &str| format!("<D:response><D:href>{href}</D:href></D:response>");
    *s.how.extra.lock().unwrap() = ["/dav/..%2F..%2Fevil", "/dav/%2E%2E", "/dav/a/b", "/elsewhere/x", "/dav/bad%0Aname"].map(r).concat();
    let (items, skipped) = connect(&s).items("/").unwrap();
    assert_eq!(items.iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), ["ok"]);
    assert_eq!(skipped, 5);
}

#[test]
fn works_behind_a_proxy_that_changes_the_path() {
    let s = start();
    fs::create_dir(s.root.path().join("sub")).unwrap();
    fs::write(s.root.path().join("sub/f"), "x").unwrap();
    *s.how.prefix.lock().unwrap() = Some("/inner/files");
    let c = connect(&s);
    assert_eq!(c.items("/").unwrap().0[0].0, "sub");
    assert_eq!(c.items("/sub").unwrap().0[0].0, "f");
}

#[test]
fn only_empty_folders_and_real_files_are_removed_one_by_one() {
    let s = start();
    fs::create_dir(s.root.path().join("d")).unwrap();
    fs::write(s.root.path().join("d/f"), "x").unwrap();
    let v = DavFs(connect(&s));
    assert!(v.remove_dir("/d").is_err());
    assert!(v.remove_file("/d").is_err());
    assert!(s.root.path().join("d/f").exists());
    v.remove_file("/d/f").unwrap();
    v.remove_dir("/d").unwrap();
    assert!(!s.root.path().join("d").exists());
}

#[test]
fn reads_from_the_middle_and_notices_a_broken_download() {
    let s = start();
    let data: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
    fs::write(s.root.path().join("f"), &data).unwrap();
    let v = DavFs(connect(&s));
    let rest = |at: u64| -> io::Result<Vec<u8>> {
        let mut b = vec![];
        v.open_read_at("/f", at)?.read_to_end(&mut b).map(|_| b)
    };
    for whole in [false, true] {
        s.how.whole_files_only.store(whole, Ordering::SeqCst);
        assert_eq!(rest(0).unwrap(), data);
        assert_eq!(rest(299_990).unwrap(), &data[299_990..]);
        assert!(rest(300_000).unwrap().is_empty());
        assert!(rest(300_001).is_err());
    }
    s.how.cut_download.store(100_000, Ordering::SeqCst);
    assert!(rest(0).is_err(), "a short file must not look complete");
}

fn transfers(c: &Arc<DavConn>) -> TransferManager {
    let c = c.clone();
    TransferManager::new(
        Arc::new(|_| {}),
        2,
        Arc::new(move |id: &str| Ok(if id == "local" { Arc::new(LocalFs) as Arc<dyn Vfs> } else { Arc::new(DavFs(c.clone())) })),
    )
}

async fn wait(m: &TransferManager, id: u64) -> JobSnapshot {
    for _ in 0..1000 {
        let s = m.get(id).unwrap();
        if s.status.is_finished() {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("did not finish: {:?}", m.get(id));
}

#[tokio::test(flavor = "multi_thread")]
async fn transfers_both_ways_and_within_the_server() {
    let s = start();
    let c = connect(&s);
    let m = transfers(&c);
    let pc = tempfile::tempdir().unwrap();
    let tree = pc.path().join("Fotos ü");
    fs::create_dir_all(tree.join("leer")).unwrap();
    let big: Vec<u8> = (0..5_000_000u32).map(|i| (i / 7) as u8).collect();
    fs::write(tree.join("big #1.bin"), &big).unwrap();
    fs::write(tree.join("empty"), "").unwrap();
    let src = tree.to_string_lossy().into_owned();
    let pc_dir = pc.path().to_string_lossy().into_owned();

    let r = wait(&m, m.start(TransferKind::Copy, "local", vec![src.clone()], &c.pid, "/", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((r.status, r.done_files), (JobStatus::Completed, 2), "{r:?}");
    let up = s.root.path().join("Fotos ü");
    assert_eq!(fs::read(up.join("big #1.bin")).unwrap(), big);
    assert!(up.join("empty").exists() && up.join("leer").is_dir());
    assert_eq!(fs::read_dir(&up).unwrap().count(), 3, "no temporary files left");

    // Replace, then move within the server and back to the PC; moves are read back.
    fs::write(tree.join("empty"), "now more").unwrap();
    let r = wait(&m, m.start(TransferKind::Copy, "local", vec![tree.join("empty").to_string_lossy().into_owned()], &c.pid, "/Fotos ü", ConflictPolicy::Replace).unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert_eq!(fs::read_to_string(up.join("empty")).unwrap(), "now more");
    fs::create_dir(s.root.path().join("B")).unwrap();
    let r = wait(&m, m.start(TransferKind::Move, &c.pid, vec!["/Fotos ü".into()], &c.pid, "/B", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    fs::remove_dir_all(&tree).unwrap();
    let r = wait(&m, m.start(TransferKind::Move, &c.pid, vec!["/B/Fotos ü".into()], "local", &pc_dir, ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((r.status, r.read_back_files), (JobStatus::Completed, 2), "{r:?}");
    assert_eq!(fs::read(tree.join("big #1.bin")).unwrap(), big);
    assert!(!s.root.path().join("B/Fotos ü").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_transfers_say_why_and_downloads_continue() {
    let s = start();
    let c = connect(&s);
    let m = transfers(&c);
    let pc = tempfile::tempdir().unwrap();
    let data: Vec<u8> = (0..4_000_000u32).map(|i| (i / 3) as u8).collect();
    let file = pc.path().join("f.bin");
    fs::write(&file, &data).unwrap();

    s.how.full.store(true, Ordering::SeqCst);
    let r = wait(&m, m.start(TransferKind::Move, "local", vec![file.to_string_lossy().into_owned()], &c.pid, "/", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Failed);
    assert!(!r.errors[0].message.contains("Retry continues"), "{r:?}");
    assert!(file.exists() && fs::read_dir(s.root.path()).unwrap().count() == 0);
    s.how.full.store(false, Ordering::SeqCst);
    let r = wait(&m, m.retry(r.id).unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert!(!file.exists());

    s.how.cut_download.store(2_500_000, Ordering::SeqCst);
    let r = wait(&m, m.start(TransferKind::Copy, &c.pid, vec!["/f.bin".into()], "local", &pc.path().to_string_lossy(), ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Failed, "{r:?}");
    s.how.cut_download.store(0, Ordering::SeqCst);
    let r = wait(&m, m.retry(r.id).unwrap()).await;
    assert_eq!((r.status, r.resumed_files), (JobStatus::Completed, 1), "{r:?}");
    assert_eq!(fs::read(&file).unwrap(), data);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_connection_connects_and_disconnects() {
    let s = start();
    let registry = Arc::new(ProviderRegistry::default());
    registry.register(Arc::new(LocalProvider));
    let m = SftpManager::new(Arc::new(Store::in_memory()), registry.clone());
    let mut p = at(&s);
    p.name.clear();
    let mut leaky = p.clone();
    leaky.host = "https://me:geheim@x/".into();
    assert!(m.save(leaky, None).is_err());
    let saved = m.save(p, None).unwrap();
    assert_eq!((saved.name.as_str(), saved.port), ("127.0.0.1", s.port));
    assert!(matches!(m.connect(saved.id, None, false).await.unwrap(), ConnectOutcome::NeedsSecret { rejected: false, .. }));
    let ConnectOutcome::Connected { provider_id, start_path, .. } = m.connect(saved.id, Some(PASSWORD.into()), false).await.unwrap() else { panic!() };
    assert_eq!((provider_id.as_str(), start_path.as_str()), ("webdav:1", "/"));
    assert!(m.list().unwrap()[0].connected);
    assert!(registry.get(&provider_id).unwrap().list_dir("/").await.is_ok());
    assert!(m.vfs(&provider_id).unwrap().lstat("/").unwrap().is_some());
    assert!(m.test(at(&s), Some(PASSWORD.into())).await.ok);
    m.disconnect(saved.id);
    assert_eq!(registry.get(&provider_id).err().unwrap().kind, ErrorKind::NotConnected);
    assert_eq!(m.vfs(&provider_id).err().unwrap().kind, ErrorKind::NotConnected);
}

/// Needs the internet: public sites made for testing certificate checks. The connection
/// must end at the certificate, before any request is sent.
#[test]
#[ignore]
fn bad_certificates_are_refused() {
    for (host, why) in [("expired", "expired"), ("wrong.host", "different address"), ("self-signed", "authority"), ("untrusted-root", "authority")] {
        let e = failure(&profile(format!("https://{host}.badssl.com/")), Some("unused"));
        assert!(e.kind == ErrorKind::ConnectionFailed && e.message.contains(why), "{host}: {e:?}");
    }
}
