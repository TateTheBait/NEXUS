use super::test_server::{start, TestServer};
use super::*;
use crate::cloud::{CloudFs, CloudProvider};
use crate::db::AuthMethod;
use crate::oauth::Refused;
use crate::providers::StorageProvider;
use crate::server::Server;
use crate::transfer::vfs::{LocalFs, Vfs};
use crate::transfer::{ConflictPolicy, JobSnapshot, JobStatus, TransferKind, TransferManager};
use std::collections::HashMap;
use std::fs;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

fn profile() -> ConnectionProfile {
    ConnectionProfile {
        id: 0,
        protocol: "dropbox".into(),
        name: "Box".into(),
        host: "Dropbox".into(),
        port: 443,
        username: String::new(),
        auth: AuthMethod::Password,
        key_path: None,
        start_path: None,
        remember_secret: false,
        last_connected_at: None,
    }
}

fn connect(s: &TestServer) -> Arc<Dropbox> {
    match open_at(&s.places(), &profile(), Some("first"), None) {
        Ok(c) => Arc::new(c),
        Err(OpenError::Failed(e)) => panic!("{e:?}"),
        Err(OpenError::NeedsSecret { .. }) => panic!("sign-in refused"),
    }
}

fn names(c: &Dropbox, path: &str) -> Vec<String> {
    let mut v: Vec<_> = c.items(path).unwrap().0.into_iter().map(|i| i.name).collect();
    v.sort();
    v
}

fn bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i / 7) as u8).collect()
}

#[test]
fn signs_in_on_a_registered_address() {
    let s = start();
    let state = s.state.clone();
    let open = move |page: &str| {
        let q: HashMap<String, String> = Url::parse(page).unwrap().query_pairs().into_owned().collect();
        let back = q["redirect_uri"].clone();
        assert!(["http://localhost:47811", "http://localhost:47812", "http://localhost:47813"].contains(&back.as_str()));
        assert_eq!((q["token_access_type"].as_str(), q["code_challenge_method"].as_str()), ("offline", "S256"));
        state.lock().unwrap().challenge = q["code_challenge"].clone();
        std::thread::spawn(move || {
            let u = Url::parse(&back).unwrap();
            let mut c = std::net::TcpStream::connect(("127.0.0.1", u.port().unwrap())).unwrap();
            c.write_all(format!("GET /?state={}&code=abc HTTP/1.1\r\n\r\n", q["state"]).as_bytes()).unwrap();
            let _ = c.read_to_end(&mut vec![]);
        });
        Ok(())
    };
    // Another program has the first address.
    let _other = std::net::TcpListener::bind("127.0.0.1:47811");
    let t = s.places().app.sign_in(&open, &AtomicBool::new(false), Duration::from_secs(20)).unwrap();
    assert_eq!(*t.refresh, "first");
}

#[test]
fn stays_signed_in_and_notices_when_it_is_not() {
    let s = start();
    assert!(matches!(open_at(&s.places(), &profile(), Some("old"), None), Err(OpenError::NeedsSecret { rejected: true })));
    let c = connect(&s);
    assert_eq!((c.account(), c.base.id.as_str()), (Some("me@example.com"), "dbid:1"));
    s.state().put("/a", Some(b"1"));
    s.state().expire(false);
    assert_eq!(names(&c, "/"), ["a"]);
    s.state().busy = 2;
    assert_eq!(names(&c, "/"), ["a"]);
    s.state().expire(true);
    assert!(c.items("/").unwrap_err().to_string().contains("signed out"));
}

#[tokio::test(flavor = "multi_thread")]
async fn browses_and_changes_a_folder() {
    let s = start();
    let c = connect(&s);
    let p = CloudProvider(c.clone());
    s.state().put("/Docs/ü \u{1F600}%#1.txt", Some(b"hello"));
    s.state().put("/top.txt", Some(b"x"));
    let e = &p.list_dir("/docs").await.unwrap().entries[0];
    assert_eq!((e.name.as_str(), e.size, e.modified), ("ü \u{1F600}%#1.txt", Some(5), Some(1_835_432_430_000)));
    assert_eq!(p.list_dir("/nope").await.unwrap_err().kind, ErrorKind::NotFound);
    assert!(p.list_dir("/top.txt").await.is_err());
    assert_eq!(p.space("/").await.unwrap(), Some(Space { total_bytes: 1000, free_bytes: 250 }));
    s.state().page = 3;
    for i in 0..7 {
        s.state().put(&format!("/many/{i}"), Some(b"1"));
    }
    assert_eq!(names(&c, "/many").len(), 7);

    p.create_dir("/", "New").await.unwrap();
    assert_eq!(p.create_dir("/", "new").await.unwrap_err().kind, ErrorKind::AlreadyExists);
    assert_eq!(p.rename("/top.txt", "docs").await.unwrap_err().kind, ErrorKind::AlreadyExists);
    // Dropbox itself can't change only the case.
    s.state().too_many_writes = 2;
    assert_eq!(p.rename("/top.txt", "TOP.txt").await.unwrap().name, "TOP.txt");
    p.rename("/Docs", "Texts").await.unwrap();
    assert_eq!(names(&c, "/"), ["New", "TOP.txt", "Texts", "many"]);

    assert_eq!(p.delete(vec!["/Texts".into()], true).await.unwrap_err().kind, ErrorKind::Unsupported);
    let r = p.delete(vec!["/Texts".into(), "/".into(), "/gone".into()], false).await.unwrap();
    assert_eq!((r.deleted.len(), r.failed.len(), r.recycled), (1, 2, true));
    assert_eq!(s.state().bin.len(), 2);
    // Deleting a shared folder can affect other people.
    s.state().put("/Team", None).more = json!({ "sharing_info": { "shared_folder_id": "8452" } });
    let r = p.delete(vec!["/Team".into()], false).await.unwrap();
    assert!(r.failed[0].message.contains("shared folder") && s.has("/Team"));
}

#[test]
fn tells_files_from_things_that_are_not() {
    let s = start();
    let c = connect(&s);
    s.state().put("/Notes.paper", Some(b"")).more = json!({ "is_downloadable": false });
    s.state().put("/link", Some(b"")).more = json!({ "symlink_info": { "target": "/etc" } });
    assert_eq!((c.item("/Notes.paper").unwrap().unwrap().kind, c.item("/link").unwrap().unwrap().kind), (VKind::Other, VKind::Link));
    let f = CloudFs(c);
    f.mkdir_all("/a/b/c").unwrap();
    s.state().put("/a/b/x", Some(b"1"));
    assert_eq!(f.remove_dir("/a/b").unwrap_err().kind(), K::DirectoryNotEmpty);
    assert!(f.remove_file("/a/b").is_err() && f.remove_dir("/a/b/x").is_err() && f.mkdir_all("/a/b/x/y").is_err());
    f.remove_file("/a/b/x").unwrap();
    f.remove_dir("/a/b/c").unwrap();
    f.remove_dir("/A/B").unwrap();
    assert!(s.has("/a") && !s.has("/a/b"));
}

#[test]
fn reads_from_the_middle_and_notices_a_broken_download() {
    let s = start();
    let f = CloudFs(connect(&s));
    let data = bytes(300_000);
    s.state().put("/ü", Some(&data));
    let rest = |at: u64| -> io::Result<Vec<u8>> {
        let mut v = vec![];
        f.open_read_at("/ü", at)?.read_to_end(&mut v)?;
        Ok(v)
    };
    assert!(rest(0).unwrap() == data && rest(299_990).unwrap() == data[299_990..]);
    assert!(rest(300_000).unwrap().is_empty() && rest(300_001).is_err());
    s.state().cut_download = 100_000;
    assert!(rest(0).is_err());
}

#[test]
fn uploads_survive_interruptions_and_are_checked() {
    let s = start();
    let f = CloudFs(connect(&s));
    let data = bytes(PART * 2 + 1000);
    let send = |dst: &str, data: &[u8]| -> io::Result<()> {
        let mut w = f.create_for("/tmp", dst, data.len() as u64, Some(1_600_000_000_000))?;
        w.write_all(data)?;
        w.finish(None)
    };
    // Broken off in the first part, and the answer to the last part lost.
    s.state().cut_upload = Some(400_000);
    send("/ü big", &data).unwrap();
    assert!(!s.has("/ü big") && f.lstat("/tmp").unwrap().unwrap().size == data.len() as u64);
    s.state().lose_answer = true;
    f.rename("/tmp", "/ü big", false).unwrap();
    assert!(s.data("/ü big").unwrap() == data);
    assert_eq!(f.lstat("/ü big").unwrap().unwrap().modified, Some(1_600_000_000_000));
    // The same for a part in the middle, and in the last request; busy in between.
    s.state().lose_answer = true;
    send("/second", &data).unwrap();
    s.state().cut_upload = Some(10);
    s.state().too_many_writes = 1;
    f.rename("/tmp", "/second", false).unwrap();
    assert!(s.data("/second").unwrap() == data);
    // A small file, stored but not confirmed.
    send("/small", b"abc").unwrap();
    s.state().lose_answer = true;
    f.rename("/tmp", "/small", false).unwrap();
    assert_eq!(s.data("/small").unwrap(), b"abc");

    // Something appeared or changed meanwhile: not replaced, whether or not we notice first.
    send("/x", b"mine").unwrap();
    s.state().put("/x", Some(b"theirs"));
    assert_eq!(f.rename("/tmp", "/x", true).unwrap_err().kind(), K::AlreadyExists);
    send("/x", b"mine").unwrap();
    s.state().put("/x", Some(b"newer"));
    assert_eq!(f.rename("/tmp", "/x", true).unwrap_err().kind(), K::AlreadyExists);
    assert_eq!(s.data("/x").unwrap(), b"newer");
    send("/x", b"new").unwrap();
    f.rename("/tmp", "/x", true).unwrap();
    assert_eq!(s.data("/x").unwrap(), b"new");
    // The upload was given up on Dropbox's side.
    send("/lost", &data).unwrap();
    s.state().sessions.clear();
    assert!(f.rename("/tmp", "/lost", false).unwrap_err().to_string().contains("given up"));
    // Moving onto another file.
    s.state().put("/z", Some(b"z"));
    assert!(f.rename("/z", "/x", false).is_err());
    f.rename("/z", "/x", true).unwrap();
    assert_eq!(s.data("/x").unwrap(), b"z");
    assert_eq!(names(&f.0, "/"), ["second", "small", "x", "ü big"]);

    s.state().damage = true;
    send("/broken", b"data").unwrap();
    assert!(f.rename("/tmp", "/broken", false).unwrap_err().to_string().contains("removed again"));
    assert!(!s.has("/broken"));
}

fn transfers(c: &Arc<Dropbox>) -> TransferManager {
    let c = c.clone();
    TransferManager::new(Arc::new(|_| {}), 2, Arc::new(move |id: &str| Ok(if id == "local" { Arc::new(LocalFs) as Arc<dyn Vfs> } else { Arc::new(CloudFs(c.clone())) })))
}

async fn wait_for(m: &TransferManager, id: u64) -> JobSnapshot {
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
    let big = bytes(PART + 5);
    fs::write(tree.join("big #1.png"), &big).unwrap();
    fs::write(tree.join("empty"), "").unwrap();
    let text = |p: &std::path::Path| p.to_string_lossy().into_owned();
    let pid = c.base.pid.clone();
    let r = wait_for(&m, m.start(TransferKind::Copy, "local", vec![text(&tree)], &pid, "/", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((r.status, r.done_files), (JobStatus::Completed, 2), "{r:?}");
    assert!(s.data("/Fotos ü/big #1.png").unwrap() == big && s.data("/Fotos ü/empty").unwrap().is_empty() && s.has("/Fotos ü/leer"));

    s.state().put("/B", None);
    let r = wait_for(&m, m.start(TransferKind::Move, &pid, vec!["/Fotos ü".into()], &pid, "/B", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    fs::remove_dir_all(&tree).unwrap();
    let r = wait_for(&m, m.start(TransferKind::Move, &pid, vec!["/B/Fotos ü".into()], "local", &text(pc.path()), ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((r.status, r.read_back_files), (JobStatus::Completed, 2), "{r:?}");
    assert!(fs::read(tree.join("big #1.png")).unwrap() == big && !s.has("/B/Fotos ü"));

    s.state().full = true;
    let r = wait_for(&m, m.start(TransferKind::Move, "local", vec![text(&tree.join("big #1.png"))], &pid, "/B", ConflictPolicy::Ask).unwrap()).await;
    assert!(r.status == JobStatus::Failed && r.errors[0].message.contains("space"), "{r:?}");
    assert!(tree.join("big #1.png").exists() && names(&c, "/B").is_empty());
}

/// Needs the internet: the real servers' certificates, and their answers to a made-up app.
#[test]
#[ignore]
fn the_real_servers_answer() {
    let mut at = places();
    at.app.client_id = "madeupmadeupxyz".into();
    match at.app.renew("made-up") {
        Err(Refused::Failed(e)) => assert!(e.message.starts_with("Dropbox refused the sign-in ("), "{e:?}"),
        Err(Refused::SignInAgain) => {}
        Ok(_) => panic!(),
    }
    for url in [&at.api, &at.content] {
        let http = Arc::new(oauth::http(url).unwrap());
        let route = if *url == at.api { "/2/users/get_current_account" } else { "/2/files/download" };
        let a = http.call("POST", route, &[("Authorization", "Bearer made-up"), ("Dropbox-API-Arg", "{\"path\":\"/x\"}")], &[]).unwrap();
        assert!([400, 401].contains(&a.status), "{}", a.status);
    }
}
