use super::test_server::{start, TestServer};
use super::*;
use crate::cloud::{CloudFs, CloudProvider};
use crate::db::AuthMethod;
use crate::db::Store;
use crate::oauth::Refused;
use crate::providers::{ProviderRegistry, StorageProvider};
use crate::sftp::SftpManager;
use crate::server::Server;
use crate::transfer::vfs::{LocalFs, Vfs};
use crate::transfer::{ConflictPolicy, JobSnapshot, JobStatus, TransferKind, TransferManager};
use std::collections::HashMap;
use std::fs;
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

fn profile() -> ConnectionProfile {
    ConnectionProfile {
        id: 0,
        protocol: "onedrive".into(),
        name: "Drive".into(),
        host: "OneDrive".into(),
        port: 443,
        username: String::new(),
        auth: AuthMethod::Password,
        key_path: None,
        start_path: None,
        remember_secret: false,
        last_connected_at: None,
    }
}

fn connect(s: &TestServer) -> Arc<OneDrive> {
    match open_at(&s.places(), &profile(), Some("first"), None) {
        Ok(c) => Arc::new(c),
        Err(OpenError::Failed(e)) => panic!("{e:?}"),
        Err(OpenError::NeedsSecret { .. }) => panic!("sign-in refused"),
    }
}

fn names(c: &OneDrive, path: &str) -> Vec<String> {
    let mut v: Vec<_> = c.items(path).unwrap().0.into_iter().map(|i| i.name).collect();
    v.sort();
    v
}

fn bytes(n: u32) -> Vec<u8> {
    (0..n).map(|i| (i / 7) as u8).collect()
}

fn fetch(url: &str) -> String {
    let u = Url::parse(url).unwrap();
    let mut s = TcpStream::connect(("127.0.0.1", u.port().unwrap())).unwrap();
    s.write_all(format!("GET {} HTTP/1.1\r\nHost: localhost\r\n\r\n", rest(&u)).as_bytes()).unwrap();
    let mut t = String::new();
    s.read_to_string(&mut t).unwrap();
    t
}

/// What the user's browser does: reads the page's address, and comes back with `answer`.
fn browser(s: &TestServer, answer: fn(&str) -> String) -> oauth::OpenPage {
    let state = s.state.clone();
    Box::new(move |page| {
        let q: HashMap<String, String> = Url::parse(page).unwrap().query_pairs().into_owned().collect();
        assert_eq!((q["client_id"].as_str(), q["response_type"].as_str(), q["code_challenge_method"].as_str()), ("the-app", "code", "S256"));
        assert!(q["state"].len() >= 43 && q["code_challenge"].len() == 43);
        state.lock().unwrap().challenge = q["code_challenge"].clone();
        let back = q["redirect_uri"].clone();
        let to = answer(&q["state"]);
        std::thread::spawn(move || {
            // Others who find the address get nothing and end nothing.
            for wrong in ["/favicon.ico", "/?code=evil&state=guess", "/?error=access_denied", "/?error=access_denied&state=guess"] {
                assert!(fetch(&format!("{back}{wrong}")).starts_with("HTTP/1.1 404"));
            }
            fetch(&format!("{back}/?{to}"));
        });
        Ok(())
    })
}

#[test]
fn signs_in_through_the_browser() {
    let s = start();
    let app = s.places().app;
    let go = |answer| app.sign_in(&*browser(&s, answer), &AtomicBool::new(false), Duration::from_secs(20));
    let t = go(|state| format!("code=the%20code%2F%2B&state={state}")).unwrap();
    assert_eq!(*t.refresh, s.state().refresh);
    assert_eq!(go(|state| format!("error=access_denied&state={state}")).err().unwrap().kind, ErrorKind::Cancelled);
    let e = go(|state| format!("code=other&state={state}")).err().unwrap();
    assert!(e.kind == ErrorKind::AuthenticationFailed && !format!("{e:?}").contains("me@example.com"), "{e:?}");

    let quiet = |_: &str| Ok(());
    assert_eq!(app.sign_in(&quiet, &AtomicBool::new(true), Duration::from_secs(20)).err().unwrap().kind, ErrorKind::Cancelled);
    assert_eq!(app.sign_in(&quiet, &AtomicBool::new(false), Duration::ZERO).err().unwrap().kind, ErrorKind::Timeout);
}

#[test]
fn stays_signed_in_and_notices_when_it_is_not() {
    let s = start();
    assert!(matches!(open_at(&s.places(), &profile(), None, None), Err(OpenError::NeedsSecret { rejected: false })));
    assert!(matches!(open_at(&s.places(), &profile(), Some("old"), None), Err(OpenError::NeedsSecret { rejected: true })));
    let c = connect(&s);
    assert_eq!((c.account(), c.base.id.as_str()), (Some("me@example.com"), "drive1"));
    let kept = Arc::new(Mutex::new(vec![]));
    let k = kept.clone();
    c.keep_secret(Box::new(move |s| k.lock().unwrap().push(s.to_string())));
    s.state().put("/a", Some(b"1"));
    // The access token runs out; a new one is fetched, and the new refresh token is kept.
    s.state().expire(false);
    assert_eq!(names(&c, "/"), ["a"]);
    let k = kept.lock().unwrap().clone();
    assert!(k.len() == 2 && k[0] != k[1] && k[1] == s.state().refresh, "{k:?}");
    s.state().busy = 2;
    assert_eq!(names(&c, "/"), ["a"]);
    s.state().expire(true);
    let e = c.items("/").unwrap_err();
    assert!(e.to_string().contains("signed out"), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn browses_and_changes_a_folder() {
    let s = start();
    let c = connect(&s);
    let p = CloudProvider(c.clone());
    s.state().put("/Docs/ü +%#1.txt", Some(b"hello"));
    s.state().put("/top.txt", Some(b"x"));
    let e = &p.list_dir("/docs").await.unwrap().entries[0];
    assert_eq!((e.name.as_str(), e.size, e.modified), ("ü +%#1.txt", Some(5), Some(1_835_432_430_000)));
    assert_eq!(p.stat("/Docs/ü +%#1.txt").await.unwrap().size, Some(5));
    assert_eq!(p.list_dir("/nope").await.unwrap_err().kind, ErrorKind::NotFound);
    assert!(p.list_dir("/top.txt").await.is_err());
    assert_eq!(p.space("/").await.unwrap(), Some(Space { total_bytes: 1000, free_bytes: 250 }));

    p.create_dir("/", "New").await.unwrap();
    assert!(p.list_dir("/New").await.unwrap().entries.is_empty());
    assert_eq!(p.create_dir("/", "new").await.unwrap_err().kind, ErrorKind::AlreadyExists);
    assert_eq!(p.rename("/top.txt", "docs").await.unwrap_err().kind, ErrorKind::AlreadyExists);
    p.rename("/top.txt", "TOP.txt").await.unwrap();
    p.rename("/Docs", "Texts").await.unwrap();
    assert_eq!(names(&c, "/"), ["New", "TOP.txt", "Texts"]);
    assert!(p.rename("/", "x").await.is_err());

    // Into OneDrive's recycle bin, or not at all.
    assert_eq!(p.delete(vec!["/Texts".into()], true).await.unwrap_err().kind, ErrorKind::Unsupported);
    let r = p.delete(vec!["/Texts".into(), "/".into(), "/gone".into()], false).await.unwrap();
    assert_eq!((r.deleted.len(), r.failed.len(), r.recycled), (1, 2, true));
    assert_eq!((names(&c, "/").len(), s.state().bin.len()), (2, 2));
}

#[test]
fn shared_folders_are_links_and_pages_stay_on_the_server() {
    let s = start();
    let c = connect(&s);
    for i in 0..7 {
        s.state().put(&format!("/many/{i}"), Some(b"1"));
    }
    s.state().page = 3;
    assert_eq!(names(&c, "/many").len(), 7);
    let id = s.state().put("/Team", None);
    s.state().nodes.get_mut(&id).unwrap().shared = true;
    assert_eq!(c.item("/Team").unwrap().unwrap().kind, VKind::Link);
    assert!(CloudFs(c.clone()).remove_dir("/Team").is_err());
    // The token is not sent elsewhere, and files don't come without encryption.
    s.state().next_link = Some("https://evil.example/v1.0/me/drive/root/children".into());
    assert!(c.items("/many").is_err());
    s.state().put("/f", Some(b"1"));
    s.state().download_link = Some("ftp://evil.example/f".into());
    assert!(c.read("/f", 0).is_err());
}

#[test]
fn only_empty_folders_are_removed_one_by_one() {
    let s = start();
    let f = CloudFs(connect(&s));
    f.mkdir_all("/a/b/c").unwrap();
    f.mkdir_all("/A/b").unwrap();
    s.state().put("/a/b/x", Some(b"1"));
    assert!(f.mkdir_all("/a/b/x/y").is_err());
    assert_eq!(f.remove_dir("/a/b").unwrap_err().kind(), K::DirectoryNotEmpty);
    assert!(f.remove_file("/a/b").is_err() && f.remove_dir("/a/b/x").is_err() && f.remove_dir("/").is_err());
    f.remove_file("/a/b/x").unwrap();
    f.remove_dir("/a/b/c").unwrap();
    f.remove_dir("/a/b").unwrap();
    assert_eq!(names(&f.0, "/a").len(), 0);
}

#[test]
fn reads_from_the_middle_and_notices_a_broken_download() {
    let s = start();
    let f = CloudFs(connect(&s));
    let data = bytes(300_000);
    s.state().put("/f", Some(&data));
    let rest = |at: u64| -> io::Result<Vec<u8>> {
        let mut v = vec![];
        f.open_read_at("/f", at)?.read_to_end(&mut v)?;
        Ok(v)
    };
    assert!(rest(0).unwrap() == data && rest(299_990).unwrap() == data[299_990..]);
    assert!(rest(300_000).unwrap().is_empty() && rest(300_001).is_err());
    s.state().cut_download = 100_000;
    assert!(rest(0).is_err(), "a short file must not look complete");
}

#[test]
fn uploads_survive_interruptions_and_are_checked() {
    let s = start();
    let c = connect(&s);
    let f = CloudFs(c.clone());
    let data = bytes((PART * 2 + 1000) as u32);
    let send = |dst: &str, data: &[u8]| -> io::Result<()> {
        let mut w = f.create_for("/tmp", dst, data.len() as u64, Some(1_600_000_000_000))?;
        w.write_all(data)?;
        w.finish(None)
    };
    // Broken off in the first part; nothing is visible before it is complete.
    s.state().cut_upload = Some(400_000);
    send("/big", &data).unwrap();
    assert!(f.lstat("/big").unwrap().is_none() && f.lstat("/tmp").unwrap().unwrap().size == data.len() as u64);
    // Stored, but the answer got lost.
    s.state().lose_answer = true;
    f.rename("/tmp", "/big", false).unwrap();
    assert!(s.data("/big").unwrap() == data);
    assert_eq!(f.lstat("/big").unwrap().unwrap().modified, Some(1_600_000_000_000));

    // Something appeared meanwhile: not replaced, whether or not we notice first.
    send("/x", b"mine").unwrap();
    s.state().put("/x", Some(b"theirs"));
    assert_eq!(f.rename("/tmp", "/x", false).unwrap_err().kind(), K::AlreadyExists);
    send("/y", b"mine").unwrap();
    s.state().put("/y", Some(b"theirs"));
    assert_eq!(f.rename("/tmp", "/y", true).unwrap_err().kind(), K::AlreadyExists);
    assert_eq!((s.data("/x").unwrap(), s.data("/y").unwrap()), (b"theirs".to_vec(), b"theirs".to_vec()));
    // Replacing keeps the item, and so its sharing links.
    let id = s.find("/x");
    send("/x", b"new").unwrap();
    f.rename("/tmp", "/x", true).unwrap();
    assert_eq!((s.find("/x"), s.data("/x").unwrap()), (id, b"new".to_vec()));
    // Moving onto another file keeps one of the two.
    s.state().put("/z", Some(b"z"));
    assert!(f.rename("/z", "/x", false).is_err());
    f.rename("/z", "/x", true).unwrap();
    assert_eq!((s.data("/x").unwrap(), names(&c, "/")), (b"z".to_vec(), vec!["big".to_string(), "x".into(), "y".into()]));

    s.state().damage = true;
    send("/broken", b"data").unwrap();
    assert!(f.rename("/tmp", "/broken", false).unwrap_err().to_string().contains("removed again"));
    assert!(s.find("/broken").is_none() && s.state().uploads() == 0);
}

fn transfers(c: &Arc<OneDrive>) -> TransferManager {
    let c = c.clone();
    TransferManager::new(Arc::new(|_| {}), 2, Arc::new(move |id: &str| Ok(if id == "local" { Arc::new(LocalFs) as Arc<dyn Vfs> } else { Arc::new(CloudFs(c.clone())) })))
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
async fn transfers_both_ways_and_within_the_drive() {
    let s = start();
    let c = connect(&s);
    let m = transfers(&c);
    let pc = tempfile::tempdir().unwrap();
    let tree = pc.path().join("Fotos ü");
    fs::create_dir_all(tree.join("leer")).unwrap();
    let big = bytes(PART as u32 + 5);
    fs::write(tree.join("big #1.png"), &big).unwrap();
    fs::write(tree.join("empty"), "").unwrap();
    let text = |p: &std::path::Path| p.to_string_lossy().into_owned();
    let r = wait(&m, m.start(TransferKind::Copy, "local", vec![text(&tree)], &c.base.pid, "/", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((r.status, r.done_files), (JobStatus::Completed, 2), "{r:?}");
    assert!(s.data("/Fotos ü/big #1.png").unwrap() == big && s.data("/Fotos ü/empty").unwrap().is_empty());
    assert!(s.find("/Fotos ü/leer").is_some() && !s.state().log.iter().any(|l| l.contains("nexus-partial")));

    s.state().put("/B", None);
    let r = wait(&m, m.start(TransferKind::Move, &c.base.pid, vec!["/Fotos ü".into()], &c.base.pid, "/B", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    fs::remove_dir_all(&tree).unwrap();
    let r = wait(&m, m.start(TransferKind::Move, &c.base.pid, vec!["/B/Fotos ü".into()], "local", &text(pc.path()), ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((r.status, r.read_back_files), (JobStatus::Completed, 2), "{r:?}");
    assert!(fs::read(tree.join("big #1.png")).unwrap() == big && s.find("/B/Fotos ü").is_none());

    // No room: the original stays, and nothing is left behind.
    s.state().full = true;
    let r = wait(&m, m.start(TransferKind::Move, "local", vec![text(&tree.join("big #1.png"))], &c.base.pid, "/B", ConflictPolicy::Ask).unwrap()).await;
    assert!(r.status == JobStatus::Failed && r.errors[0].message.contains("space"), "{r:?}");
    assert!(tree.join("big #1.png").exists() && s.state().uploads() == 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_connection_can_be_cancelled_while_signing_in() {
    let s = start();
    let m = Arc::new(SftpManager::new(Arc::new(Store::in_memory()), Arc::new(ProviderRegistry::default())));
    let saved = m.save(ConnectionProfile { name: String::new(), host: String::new(), start_path: Some("Docs/".into()), ..profile() }, None).unwrap();
    assert_eq!((saved.name.as_str(), saved.start_path.as_deref()), ("OneDrive", Some("/Docs")));
    let shown = Arc::new(AtomicBool::new(false));
    let (m2, app, sh) = (m.clone(), s.places().app, shown.clone());
    let t = tokio::spawn(async move { m2.sign_in(1, app, Box::new(move |_| {
        sh.store(true, Ordering::SeqCst);
        Ok(())
    })).await });
    while !shown.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    m.cancel_sign_in(saved.id);
    assert_eq!(t.await.unwrap().err().unwrap().kind, ErrorKind::Cancelled);
}

/// Needs the internet: the real sign-in server's certificate and answer to a made-up app.
#[test]
#[ignore]
fn the_real_sign_in_server_answers() {
    let mut app = places().app;
    app.client_id = "00000000-0000-0000-0000-000000000000".into();
    match app.renew("made-up") {
        Err(Refused::Failed(e)) => assert!(e.message.starts_with("Microsoft refused the sign-in ("), "{e:?}"),
        Err(Refused::SignInAgain) => {}
        Ok(_) => panic!(),
    }
}
