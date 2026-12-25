use super::test_server::{start, TestServer};
use super::*;
use crate::cloud::{CloudFs, CloudProvider};
use crate::db::AuthMethod;
use crate::oauth::Refused;
use crate::providers::StorageProvider;
use crate::server::Server;
use crate::transfer::vfs::{LocalFs, Vfs};
use crate::transfer::{ConflictPolicy, JobSnapshot, JobStatus, TransferKind, TransferManager};
use std::fs;
use std::sync::atomic::AtomicBool;

fn profile() -> ConnectionProfile {
    ConnectionProfile {
        id: 0,
        protocol: "google_drive".into(),
        name: "Mine".into(),
        host: "Google Drive".into(),
        port: 443,
        username: String::new(),
        auth: AuthMethod::Password,
        key_path: None,
        start_path: None,
        remember_secret: false,
        last_connected_at: None,
    }
}

fn connect(s: &TestServer) -> Arc<GoogleDrive> {
    match open_at(&s.places(), &profile(), Some("first"), None) {
        Ok(c) => Arc::new(c),
        Err(OpenError::Failed(e)) => panic!("{e:?}"),
        Err(OpenError::NeedsSecret { .. }) => panic!("sign-in refused"),
    }
}

fn names(c: &GoogleDrive, path: &str) -> Vec<String> {
    let mut v: Vec<_> = c.items(path).unwrap().0.into_iter().map(|i| i.name).collect();
    v.sort();
    v
}

fn bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i / 7) as u8).collect()
}

#[test]
fn signs_in_through_the_browser() {
    let s = start();
    let state = s.state.clone();
    let open = move |page: &str| {
        assert!(!page.contains("not-secret"));
        let q: HashMap<String, String> = Url::parse(page).unwrap().query_pairs().into_owned().collect();
        let back = q["redirect_uri"].clone();
        assert!(back.starts_with("http://127.0.0.1:") && q["scope"] == "https://www.googleapis.com/auth/drive");
        state.lock().unwrap().challenge = q["code_challenge"].clone();
        std::thread::spawn(move || {
            let u = Url::parse(&back).unwrap();
            let mut c = std::net::TcpStream::connect(("127.0.0.1", u.port().unwrap())).unwrap();
            c.write_all(format!("GET /?state={}&code=4/abc&scope=x HTTP/1.1\r\n\r\n", q["state"]).as_bytes()).unwrap();
            let _ = c.read_to_end(&mut vec![]);
        });
        Ok(())
    };
    let t = s.places().app.sign_in(&open, &AtomicBool::new(false), Duration::from_secs(20)).unwrap();
    assert_eq!(*t.refresh, "first");
}

#[test]
fn stays_signed_in_and_notices_when_it_is_not() {
    let s = start();
    assert!(matches!(open_at(&s.places(), &profile(), Some("old"), None), Err(OpenError::NeedsSecret { rejected: true })));
    let c = connect(&s);
    assert_eq!((c.account(), c.base.id.as_str()), (Some("me@example.com"), "77"));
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
    let odd = "it's ü \\ %#&+1.txt";
    s.state().put(&format!("/Docs/{odd}"), Some(b"hello"));
    s.state().put("/top.txt", Some(b"x"));
    let l = p.list_dir("/Docs").await.unwrap();
    // Is a backslash allowed in names here? Either way nothing may be lost silently.
    assert_eq!(l.entries.len() as u32 + l.skipped, 1);
    let e = "it's ü %#&+1.txt";
    s.state().put(&format!("/Docs/{e}"), Some(b"hello"));
    let e = p.stat(&format!("/Docs/{e}")).await.unwrap();
    assert_eq!((e.size, e.modified), (Some(5), Some(1_835_432_430_000)));
    // Upper and lower case are different here.
    assert_eq!(p.list_dir("/docs").await.unwrap_err().kind, ErrorKind::NotFound);
    assert!(p.list_dir("/top.txt").await.is_err());
    assert_eq!(p.space("/").await.unwrap(), Some(Space { total_bytes: 1000, free_bytes: 250 }));
    s.state().page = 3;
    for i in 0..7 {
        s.state().put(&format!("/many/{i}"), Some(b"1"));
    }
    // A name with "/" in it can't be part of a path.
    let many = s.state().put("/many", None);
    s.state().add(&many, "1/2", "text/plain", b"");
    let l = p.list_dir("/many").await.unwrap();
    assert_eq!((l.entries.len(), l.skipped), (7, 1));

    p.create_dir("/", "New").await.unwrap();
    assert_eq!(p.create_dir("/", "New").await.unwrap_err().kind, ErrorKind::AlreadyExists);
    assert_eq!(p.rename("/top.txt", "Docs").await.unwrap_err().kind, ErrorKind::AlreadyExists);
    p.rename("/top.txt", "TOP.txt").await.unwrap();
    p.rename("/Docs", "Texts").await.unwrap();
    assert_eq!(p.list_dir("/Docs").await.unwrap_err().kind, ErrorKind::NotFound);
    assert_eq!(names(&c, "/"), ["New", "TOP.txt", "Texts", "many"]);

    assert_eq!(p.delete(vec!["/Texts".into()], true).await.unwrap_err().kind, ErrorKind::Unsupported);
    let theirs = s.state().put("/theirs", Some(b"1"));
    s.state().others.push(theirs);
    let r = p.delete(vec!["/Texts".into(), "/".into(), "/gone".into(), "/theirs".into()], false).await.unwrap();
    assert_eq!((r.deleted.len(), r.failed.len(), r.recycled), (1, 3, true));
    assert!(r.failed[2].message.contains("someone else"), "{:?}", r.failed);
    assert_eq!(s.state().nodes.values().filter(|n| n.trashed).count(), 1);
}

#[test]
fn never_guesses_between_items_with_the_same_name() {
    let s = start();
    let c = connect(&s);
    let f = CloudFs(c.clone());
    let a = s.state().add("0ROOT", "R.pdf", "application/pdf", b"first");
    let b = s.state().add("0ROOT", "R.pdf", "application/pdf", b"second");
    let (na, nb) = (format!("/{}", marked("R.pdf", &a)), format!("/{}", marked("R.pdf", &b)));
    assert_eq!(names(&c, "/"), [&na[1..], &nb[1..]]);
    assert!(na.ends_with("].pdf"));
    let text = |p: &str| {
        let mut v = String::new();
        f.open_read(p).unwrap().read_to_string(&mut v).unwrap();
        v
    };
    assert_eq!((text(&na).as_str(), text(&nb).as_str()), ("first", "second"));
    // The plain name could be either.
    for e in [f.lstat("/R.pdf").unwrap_err(), f.remove_file("/R.pdf").unwrap_err(), f.create_sized("/R.pdf", 1, None).map(drop).unwrap_err()] {
        assert!(e.to_string().contains("several items"), "{e}");
    }
    // Saving one of them changes that one, and it keeps its name.
    let mut w = f.create_sized(&nb, 3, None).unwrap();
    w.write_all(b"2nd").unwrap();
    w.finish(None).unwrap();
    let now = s.state().nodes[&b].clone();
    assert_eq!((now.data.as_slice(), now.name.as_str()), (&b"2nd"[..], "R.pdf"));
    // After one is gone, the name on screen still means the other, never the wrong one.
    f.remove_file(&na).unwrap();
    assert!(f.remove_file(&na).is_err() && text(&nb) == "2nd" && text("/R.pdf") == "2nd");
    f.rename(&nb, "/S.pdf", false).unwrap();
    assert_eq!(names(&c, "/"), ["S.pdf"]);
    // Folders too, with what is in them.
    let x = s.state().add("0ROOT", "v1.0", FOLDER, b"");
    let y = s.state().add("0ROOT", "v1.0", FOLDER, b"");
    s.state().add(&x, "in x", "text/plain", b"");
    s.state().add(&y, "in y", "text/plain", b"");
    c.forget();
    assert_eq!(names(&c, &format!("/{}", marked("v1.0", &y))), ["in y"]);
    for (n, id) in [("a.b.txt", "12345678x"), ("none", "abc"), (".git", "abc"), ("x [y].z", "abc"), ("a.b]c", "abc")] {
        assert_eq!(unmarked(&marked(n, id)), Some((n.to_string(), tail(id))), "{n}");
    }
}

#[test]
fn one_folder_even_when_several_want_it() {
    let s = start();
    let c = connect(&s);
    std::thread::scope(|t| {
        for _ in 0..6 {
            t.spawn(|| CloudFs(c.clone()).mkdir_all("/a/b/c").unwrap());
        }
    });
    assert_eq!((s.count("/a"), s.count("/a/b"), s.count("/a/b/c")), (1, 1, 1));
    let f = CloudFs(c);
    s.state().put("/a/b/x", Some(b"1"));
    assert_eq!(f.remove_dir("/a/b").unwrap_err().kind(), K::DirectoryNotEmpty);
    assert!(f.remove_file("/a/b").is_err() && f.remove_dir("/a/b/x").is_err() && f.mkdir_all("/a/b/x/y").is_err());
    // A folder with a name NEXUS can't show is not empty either.
    let id = s.state().put("/a/b/c", None);
    s.state().add(&id, "1/2", "text/plain", b"");
    assert_eq!(f.remove_dir("/a/b/c").unwrap_err().kind(), K::DirectoryNotEmpty);
    assert!(f.rename("/a", "/a/b/a", false).unwrap_err().to_string().contains("into itself"));
}

#[test]
fn google_documents_and_shortcuts_are_not_files() {
    let s = start();
    let c = connect(&s);
    s.state().add("0ROOT", "Plan", "application/vnd.google-apps.document", b"");
    s.state().add("0ROOT", "There", "application/vnd.google-apps.shortcut", b"");
    assert_eq!((c.item("/Plan").unwrap().unwrap().kind, c.item("/There").unwrap().unwrap().kind), (VKind::Other, VKind::Link));
    assert_eq!(c.read("/Plan", 0).map(drop).unwrap_err().kind(), K::Unsupported);
    assert_eq!(c.items("/There").unwrap_err().kind(), K::Unsupported);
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
    assert!(s.count("/ü big") == 0 && f.lstat("/tmp").unwrap().unwrap().size == data.len() as u64);
    s.state().lose_answer = true;
    f.rename("/tmp", "/ü big", false).unwrap();
    assert!(s.data("/ü big").unwrap() == data);
    assert_eq!(f.lstat("/ü big").unwrap().unwrap().modified, Some(1_600_000_000_000));
    // Google may keep less than it was sent; and broken off before anything arrived.
    s.state().keep_less = Some(256 << 10);
    s.state().lose_answer = true;
    send("/second", &data).unwrap();
    s.state().cut_upload = Some(0);
    f.rename("/tmp", "/second", false).unwrap();
    assert!(s.data("/second").unwrap() == data);

    // An empty file, whose answer got lost; and emptying a file.
    send("/empty", b"").unwrap();
    s.state().lose_answer = true;
    f.rename("/tmp", "/empty", false).unwrap();
    assert!(s.data("/empty").unwrap().is_empty());
    s.state().put("/full", Some(b"123"));
    send("/full", b"").unwrap();
    f.rename("/tmp", "/full", true).unwrap();
    assert!(s.data("/full").unwrap().is_empty());

    // Something appeared or changed meanwhile: not replaced, and no second file.
    send("/x", b"mine").unwrap();
    s.state().put("/x", Some(b"theirs"));
    assert_eq!(f.rename("/tmp", "/x", true).unwrap_err().kind(), K::AlreadyExists);
    send("/x", b"mine").unwrap();
    s.state().put("/x", Some(b"newer"));
    assert_eq!(f.rename("/tmp", "/x", true).unwrap_err().kind(), K::AlreadyExists);
    assert_eq!(s.data("/x").unwrap(), b"newer");
    // Replacing keeps the item, and so its sharing.
    let id = s.state().put("/x", None);
    send("/x", b"new").unwrap();
    f.rename("/tmp", "/x", true).unwrap();
    assert!(s.data("/x").unwrap() == b"new" && s.state().put("/x", None) == id);
    // The upload was given up on Google's side.
    send("/lost", &data).unwrap();
    s.state().forget_uploads();
    assert!(f.rename("/tmp", "/lost", false).unwrap_err().to_string().contains("given up"));
    // Moving onto another file.
    s.state().put("/z", Some(b"z"));
    assert!(f.rename("/z", "/x", false).is_err());
    f.rename("/z", "/x", true).unwrap();
    assert_eq!(s.data("/x").unwrap(), b"z");
    assert_eq!(names(&f.0, "/"), ["empty", "full", "second", "x", "ü big"]);

    s.state().damage = true;
    send("/broken", b"data").unwrap();
    assert!(f.rename("/tmp", "/broken", false).unwrap_err().to_string().contains("removed again"));
    assert_eq!(s.count("/broken"), 0);
}

fn transfers(c: &Arc<GoogleDrive>) -> TransferManager {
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
    fs::write(tree.join("it's #1.png"), &big).unwrap();
    fs::write(tree.join("empty"), "").unwrap();
    let text = |p: &std::path::Path| p.to_string_lossy().into_owned();
    let pid = c.base.pid.clone();
    let r = wait_for(&m, m.start(TransferKind::Copy, "local", vec![text(&tree)], &pid, "/", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((r.status, r.done_files), (JobStatus::Completed, 2), "{r:?}");
    assert!(s.data("/Fotos ü/it's #1.png").unwrap() == big && s.data("/Fotos ü/empty").unwrap().is_empty() && s.count("/Fotos ü/leer") == 1);

    s.state().put("/B", None);
    let r = wait_for(&m, m.start(TransferKind::Move, &pid, vec!["/Fotos ü".into()], &pid, "/B", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    // A Google document can't come along, so it and its folder stay in Google Drive.
    let id = s.state().put("/B/Fotos ü", None);
    s.state().add(&id, "Plan", "application/vnd.google-apps.document", b"");
    fs::remove_dir_all(&tree).unwrap();
    let r = wait_for(&m, m.start(TransferKind::Move, &pid, vec!["/B/Fotos ü".into()], "local", &text(pc.path()), ConflictPolicy::Ask).unwrap()).await;
    assert!(r.status != JobStatus::Completed || !r.errors.is_empty() || r.skipped_files > 0, "said nothing: {r:?}");
    assert!(fs::read(tree.join("it's #1.png")).unwrap() == big && s.count("/B/Fotos ü/Plan") == 1);

    s.state().full = true;
    let r = wait_for(&m, m.start(TransferKind::Move, "local", vec![text(&tree.join("it's #1.png"))], &pid, "/B", ConflictPolicy::Ask).unwrap()).await;
    assert!(r.status == JobStatus::Failed && r.errors[0].message.contains("space"), "{r:?}");
    assert!(tree.join("it's #1.png").exists() && s.count("/B/it's #1.png") == 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn google_documents_are_copied_as_office_files_and_never_moved_out() {
    let s = start();
    let c = connect(&s);
    let m = transfers(&c);
    let pc = tempfile::tempdir().unwrap();
    let to = pc.path().to_string_lossy().into_owned();
    let pid = c.base.pid.clone();
    let dir = s.state().put("/Work", None);
    for (name, kind, data) in [("Plan", "document", "plan"), ("Sums.xlsx", "spreadsheet", "sums"), ("Huge", "presentation", ""), ("Poll", "form", "")] {
        s.state().add(&dir, name, &format!("application/vnd.google-apps.{kind}"), data.as_bytes());
    }
    let r = wait_for(&m, m.start(TransferKind::Copy, &pid, vec!["/Work".into()], "local", &to, ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((r.status, r.done_files, r.skipped_files), (JobStatus::CompletedWithErrors, 2, 1), "{r:?}");
    assert!(r.errors.iter().any(|e| e.message.contains("10 MB")), "{r:?}");
    let got = |n: &str| fs::read_to_string(pc.path().join("Work").join(n)).unwrap();
    assert!(got("Plan.docx").starts_with("plan.") && got("Sums.xlsx").starts_with("sums."));
    // Each was converted once, although the engine looks at it several times.
    let types = s.state().converted.clone();
    assert!(types.len() == 2 && types.iter().any(|t| t.ends_with("wordprocessingml.document")) && types.iter().any(|t| t.ends_with("spreadsheetml.sheet")), "{types:?}");
    assert_eq!(fs::read_dir(pc.path().join("Work")).unwrap().count(), 2);

    // One that is there already is a conflict like any other.
    let r = wait_for(&m, m.start(TransferKind::Copy, &pid, vec!["/Work/Plan".into()], "local", &format!("{to}\\Work"), ConflictPolicy::KeepBoth).unwrap()).await;
    assert!(r.status == JobStatus::Completed && pc.path().join("Work/Plan (2).docx").exists(), "{r:?}");

    let r = wait_for(&m, m.start(TransferKind::Move, &pid, vec!["/Work/Plan".into()], "local", &to, ConflictPolicy::Ask).unwrap()).await;
    assert!(r.done_files == 0 && r.warnings.iter().any(|e| e.message.contains("Copy it instead")), "{r:?}");
    assert!(s.count("/Work/Plan") == 1 && !pc.path().join("Plan.docx").exists());
    // Within Google Drive it moves as it is.
    let r = wait_for(&m, m.start(TransferKind::Move, &pid, vec!["/Work/Plan".into()], &pid, "/", ConflictPolicy::Ask).unwrap()).await;
    assert!(r.status == JobStatus::Completed && s.count("/Plan") == 1 && s.count("/Work/Plan") == 0, "{r:?}");
}

/// Needs the internet: the real servers' certificates, and their answers to a made-up app.
#[test]
#[ignore]
fn the_real_servers_answer() {
    let mut at = places();
    at.app.client_id = "0-madeup.apps.googleusercontent.com".into();
    match at.app.renew("made-up") {
        Err(Refused::Failed(e)) => assert!(e.message.starts_with("Google refused the sign-in ("), "{e:?}"),
        Err(Refused::SignInAgain) => {}
        Ok(_) => panic!(),
    }
    let http = Arc::new(oauth::http(&at.api).unwrap());
    for target in ["/drive/v3/about?fields=user", "/drive/v3/files/root?fields=id"] {
        assert_eq!(http.call("GET", target, &[("Authorization", "Bearer made-up")], &[]).unwrap().status, 401);
    }
}
