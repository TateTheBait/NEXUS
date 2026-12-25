use super::test_server::{start, TestServer, CERT, PASSWORD, USER};
use super::*;
use crate::db::Store;
use crate::providers::local::LocalProvider;
use crate::providers::ProviderRegistry;
use crate::sftp::{ConnectOutcome, SftpManager};
use crate::transfer::vfs::LocalFs;
use crate::transfer::{ConflictPolicy, JobSnapshot, JobStatus, TransferKind, TransferManager};
use std::collections::HashSet;
use std::fs;
use std::sync::atomic::Ordering::SeqCst;

/// Servers whose test certificate counts as issued by a trusted authority.
static TRUSTED: Mutex<Option<HashSet<u16>>> = Mutex::new(None);

pub(super) fn trust_test_server(b: &mut schannel::tls_stream::Builder, port: u16) {
    if TRUSTED.lock().unwrap().as_ref().is_some_and(|t| t.contains(&port)) {
        let mut m = schannel::cert_store::Memory::new().unwrap();
        m.add_encoded_certificate(CERT).unwrap();
        b.cert_store(m.into_store());
    }
}

fn trust(s: &TestServer) {
    TRUSTED.lock().unwrap().get_or_insert_with(HashSet::new).insert(s.port);
}

fn profile(protocol: &str, port: u16) -> ConnectionProfile {
    ConnectionProfile {
        id: 0,
        protocol: protocol.into(),
        name: "Server".into(),
        host: "127.0.0.1".into(),
        port,
        username: USER.into(),
        auth: AuthMethod::Password,
        key_path: None,
        start_path: None,
        remember_secret: false,
        last_connected_at: None,
    }
}

fn connect(protocol: &str, s: &TestServer) -> Arc<FtpConn> {
    match open(&profile(protocol, s.port), Some(PASSWORD), None) {
        Ok(c) => Arc::new(c),
        Err(OpenError::Failed(e)) => panic!("{e:?}"),
        Err(OpenError::NeedsSecret { .. }) => panic!("password refused"),
    }
}

fn error(p: &ConnectionProfile) -> NexusError {
    match open(p, Some(PASSWORD), None) {
        Err(OpenError::Failed(e)) => e,
        Err(OpenError::NeedsSecret { .. }) => panic!("password refused"),
        Ok(_) => panic!("connected"),
    }
}

fn asked(s: &TestServer, verb: &str) -> bool {
    s.how.log.lock().unwrap().iter().any(|l| l.split(' ').next() == Some(verb))
}

#[test]
fn profiles_are_checked() {
    assert!(validate(&profile("ftps", 21)).is_ok());
    let bad: [fn(&mut ConnectionProfile); 6] = [|p| p.host = "ftp://x".into(), |p| p.host.clear(), |p| p.username = "a\r\nDELE x".into(), |p| p.port = 0, |p| p.port = 990, |p| p.auth = AuthMethod::Agent];
    for f in bad {
        let mut p = profile("ftp", 21);
        f(&mut p);
        assert!(validate(&p).is_err());
    }
}

#[test]
fn encrypted_sign_in_and_files() {
    let s = start(false);
    trust(&s);
    let mut steps = vec![];
    assert!(open(&profile("ftps", s.port), Some(PASSWORD), Some(&mut steps)).is_ok());
    assert!(steps.len() == 3 && steps.iter().all(|x| x.ok) && !format!("{steps:?}").contains(PASSWORD));
    assert_eq!(s.how.log.lock().unwrap()[0], "AUTH TLS", "nothing goes before encryption");
    let v = FtpFs(connect("ftps", &s));
    let data: Vec<u8> = (0..700_000u32).map(|i| (i / 3) as u8).collect();
    let mut w = v.create("/f").unwrap();
    w.write_all(&data).unwrap();
    w.finish(Some(884_597_156_000)).unwrap();
    assert_eq!(fs::read(s.root.path().join("f")).unwrap(), data);
    assert_eq!(v.lstat("/f").unwrap().unwrap().modified, Some(884_597_156_000));
    let mut back = vec![];
    v.open_read("/f").unwrap().read_to_end(&mut back).unwrap();
    assert_eq!(back, data);
    let (secured, resumed) = (s.how.secured.load(SeqCst), s.how.resumed.load(SeqCst));
    assert!(secured >= 4);
    assert_eq!(resumed, secured, "many servers insist that file connections resume the session");
}

#[test]
fn encryption_is_never_dropped() {
    // A certificate nobody vouches for.
    let s = start(false);
    let e = error(&profile("ftps", s.port));
    assert!(e.kind == ErrorKind::ConnectionFailed && e.message.contains("authority"), "{e:?}");
    // For another name.
    trust(&s);
    let mut p = profile("ftps", s.port);
    p.host = "localhost".into();
    assert!(error(&p).message.contains("different address"));
    assert!(!asked(&s, "USER"));
    // A server, or someone in between, that says no to encryption or slips something in.
    s.how.no_tls.store(true, SeqCst);
    assert_eq!(error(&profile("ftps", s.port)).kind, ErrorKind::Unsupported);
    s.how.no_tls.store(false, SeqCst);
    s.how.inject.store(true, SeqCst);
    assert!(error(&profile("ftps", s.port)).message.contains("before encryption"));
    assert!(!asked(&s, "USER"));
    s.how.inject.store(false, SeqCst);
    s.how.no_private_files.store(true, SeqCst);
    assert!(error(&profile("ftps", s.port)).message.contains("only the sign-in"));
    assert!(!asked(&s, "MLSD"));
}

#[test]
fn encrypted_from_the_first_byte() {
    let s = start(true);
    trust(&s);
    let t = Arc::new(Target::new("127.0.0.1", s.port, Encryption::Implicit).unwrap());
    let mut x = Session::reach(&t).unwrap();
    assert!(x.sign_in(USER, PASSWORD).is_ok());
    assert!(items(&mut x, "/").unwrap().0.is_empty());
    assert!(!asked(&s, "AUTH"));
}

#[test]
fn passwords() {
    let s = start(false);
    let p = profile("ftp", s.port);
    assert!(matches!(open(&p, None, None), Err(OpenError::NeedsSecret { rejected: false })));
    assert!(!asked(&s, "USER"));
    assert!(matches!(open(&p, Some("wrong"), None), Err(OpenError::NeedsSecret { rejected: true })));
    s.how.log.lock().unwrap().clear();
    assert!(matches!(open(&p, Some("x\r\nDELE f"), None), Err(OpenError::Failed(_))));
    assert!(!asked(&s, "PASS") && !asked(&s, "DELE"));
    let mut anyone = p;
    anyone.username = "anonymous".into();
    assert!(open(&anyone, None, None).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn browses_and_changes_folders_on_new_and_old_servers() {
    for old in [false, true] {
        let s = start(false);
        s.how.old.store(old, SeqCst);
        s.how.wrong_address.store(old, SeqCst);
        s.how.always_made.store(old, SeqCst);
        let root = s.root.path();
        fs::create_dir_all(root.join("Büro & Co #1/-a sub")).unwrap();
        fs::write(root.join("Büro & Co #1/a  b.TXT"), "hello").unwrap();
        let p = FtpProvider(connect("ftp", &s));
        let l = p.list_dir("/").await.unwrap();
        assert_eq!((l.entries.len(), l.skipped), (1, 0));
        let l = p.list_dir(&l.entries[0].path).await.unwrap();
        let f = l.entries.iter().find(|e| e.kind == EntryKind::File).unwrap();
        assert_eq!((f.name.as_str(), f.size, f.extension.as_deref()), ("a  b.TXT", Some(5), Some("txt")));
        assert_eq!(p.stat(&f.path).await.unwrap().size, Some(5));
        assert_eq!(p.stat("/Büro & Co #1/-a sub").await.unwrap().kind, EntryKind::Directory);
        assert_eq!(p.list_dir("/Büro & Co #1/-a sub").await.unwrap().entries.len(), 0);
        assert_eq!(p.list_dir("/nope").await.unwrap_err().kind, ErrorKind::NotFound);
        assert_eq!(p.stat("/nope").await.unwrap_err().kind, ErrorKind::NotFound);

        assert_eq!(p.create_dir("/", "Neu ü").await.unwrap().path, "/Neu ü");
        assert_eq!(p.create_dir("/", "Neu ü").await.unwrap_err().kind, ErrorKind::AlreadyExists);
        fs::write(root.join("one"), "1").unwrap();
        fs::write(root.join("two"), "2").unwrap();
        // This server would replace "two" without a word.
        assert_eq!(p.rename("/one", "two").await.unwrap_err().kind, ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(root.join("two")).unwrap(), "2");
        assert_eq!(p.rename("/one", "One").await.unwrap().path, "/One");
        assert_eq!(p.rename("/One", "three").await.unwrap().path, "/three");
        assert!(p.rename("/three", "x\r\nDELE two").await.is_err());

        assert_eq!(p.delete(vec!["/two".into()], false).await.unwrap_err().kind, ErrorKind::Unsupported);
        let r = p.delete(vec!["/two".into(), "/Büro & Co #1".into(), "/".into(), "/x/..".into(), "/gone".into()], true).await.unwrap();
        assert_eq!((r.deleted.len(), r.failed.len()), (2, 3), "{r:?}");
        assert!(root.join("three").exists() && !root.join("Büro & Co #1").exists() && !root.join("two").exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_link_keeps_what_it_points_to() {
    let s = start(false);
    fs::create_dir(s.root.path().join("looks like a folder")).unwrap();
    fs::write(s.root.path().join("looks like a folder/precious"), "x").unwrap();
    *s.how.link.lock().unwrap() = Some("/looks like a folder".into());
    let r = FtpProvider(connect("ftp", &s)).delete(vec!["/looks like a folder".into()], true).await.unwrap();
    assert_eq!(r.deleted.len(), 1);
    assert!(s.root.path().join("looks like a folder/precious").exists());
}

#[test]
fn a_server_cannot_smuggle_in_paths() {
    let s = start(false);
    fs::write(s.root.path().join("ok"), "x").unwrap();
    *s.how.extra.lock().unwrap() = ["type=file;size=1; ../evil", "type=file;size=1; ..", "type=file;size=1; a/b", "type=file;size=1; /etc/x", "type=file;size=1; tab\there", "nonsense"].map(|l| format!("{l}\r\n")).concat();
    let c = connect("ftp", &s);
    let (all, skipped) = items(&mut c.lease().unwrap(), "/").unwrap();
    assert_eq!((all.len(), all[0].name.as_str(), skipped), (1, "ok", 6));
}

#[test]
fn replaces_on_servers_that_refuse_to() {
    let s = start(false);
    s.how.never_replaces.store(true, SeqCst);
    let v = FtpFs(connect("ftp", &s));
    fs::write(s.root.path().join("new"), "new").unwrap();
    fs::write(s.root.path().join("f"), "old").unwrap();
    assert_eq!(v.rename("/new", "/f", false).unwrap_err().kind(), K::AlreadyExists);
    v.rename("/new", "/f", true).unwrap();
    assert_eq!(fs::read_to_string(s.root.path().join("f")).unwrap(), "new");
    assert_eq!(fs::read_dir(s.root.path()).unwrap().count(), 1, "the old file is gone");
    fs::create_dir(s.root.path().join("d")).unwrap();
    fs::write(s.root.path().join("d/x"), "x").unwrap();
    assert!(v.remove_dir("/d").is_err());
    assert!(v.rename("/f", "/d", true).is_err(), "never replaces a folder");
}

fn transfers(c: &Arc<FtpConn>) -> TransferManager {
    let c = c.clone();
    TransferManager::new(
        Arc::new(|_| {}),
        2,
        Arc::new(move |id: &str| Ok(if id == "local" { Arc::new(LocalFs) as Arc<dyn Vfs> } else { Arc::new(FtpFs(c.clone())) })),
    )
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
async fn transfers_both_ways_and_within_the_server() {
    // (encrypted, old server, sessions allowed)
    for (tls, old, max) in [(true, false, 20), (false, true, 2)] {
        let s = start(false);
        trust(&s);
        s.how.old.store(old, SeqCst);
        s.how.max_sessions.store(max, SeqCst);
        let c = connect(if tls { "ftps" } else { "ftp" }, &s);
        let m = transfers(&c);
        let pc = tempfile::tempdir().unwrap();
        let tree = pc.path().join("Fotos ü");
        fs::create_dir_all(tree.join("leer")).unwrap();
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i / 7) as u8).collect();
        fs::write(tree.join("big #1.bin"), &big).unwrap();
        fs::write(tree.join("empty"), "").unwrap();
        let pc_dir = pc.path().to_string_lossy().into_owned();
        let src = tree.to_string_lossy().into_owned();
        let r = wait(&m, m.start(TransferKind::Copy, "local", vec![src], &c.pid, "/", ConflictPolicy::Ask).unwrap()).await;
        assert_eq!((r.status, r.done_files), (JobStatus::Completed, 2), "{r:?}");
        let up = s.root.path().join("Fotos ü");
        assert_eq!(fs::read(up.join("big #1.bin")).unwrap(), big);
        assert_eq!(fs::read_dir(&up).unwrap().count(), 3, "no temporary files left");

        fs::create_dir(s.root.path().join("B")).unwrap();
        let r = wait(&m, m.start(TransferKind::Copy, &c.pid, vec!["/Fotos ü".into()], &c.pid, "/B", ConflictPolicy::Ask).unwrap()).await;
        assert_eq!(r.status, JobStatus::Completed, "{r:?}");
        fs::remove_dir_all(&tree).unwrap();
        let r = wait(&m, m.start(TransferKind::Move, &c.pid, vec!["/B/Fotos ü".into()], "local", &pc_dir, ConflictPolicy::Ask).unwrap()).await;
        assert_eq!((r.status, r.read_back_files), (JobStatus::Completed, 2), "{r:?}");
        assert_eq!(fs::read(tree.join("big #1.bin")).unwrap(), big);
        assert!(!s.root.path().join("B/Fotos ü").exists() && up.exists());
        assert!(s.how.sessions.load(SeqCst) <= max);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn broken_transfers_say_why_and_continue() {
    let s = start(false);
    let c = connect("ftp", &s);
    let m = transfers(&c);
    let pc = tempfile::tempdir().unwrap();
    let data: Vec<u8> = (0..6_000_000u32).map(|i| (i / 3) as u8).collect();
    let file = pc.path().join("f.bin");
    fs::write(&file, &data).unwrap();
    let name = file.to_string_lossy().into_owned();

    s.how.full_after.store(1_500_000, SeqCst);
    let r = wait(&m, m.start(TransferKind::Move, "local", vec![name], &c.pid, "/", ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Failed);
    assert!(r.errors[0].message.contains("space"), "{r:?}");
    assert!(file.exists() && !s.root.path().join("f.bin").exists());
    s.how.full_after.store(0, SeqCst);
    let r = wait(&m, m.retry(r.id).unwrap()).await;
    assert_eq!((r.status, r.resumed_files), (JobStatus::Completed, 1), "{r:?}");
    assert_eq!(fs::read(s.root.path().join("f.bin")).unwrap(), data);
    assert!(!file.exists());

    s.how.cut_download.store(2_500_000, SeqCst);
    let r = wait(&m, m.start(TransferKind::Copy, &c.pid, vec!["/f.bin".into()], "local", &pc.path().to_string_lossy(), ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Failed, "{r:?}");
    s.how.cut_download.store(0, SeqCst);
    let r = wait(&m, m.retry(r.id).unwrap()).await;
    assert_eq!((r.status, r.resumed_files), (JobStatus::Completed, 1), "{r:?}");
    assert_eq!(fs::read(&file).unwrap(), data);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_connection_connects_and_disconnects() {
    let s = start(false);
    trust(&s);
    let registry = Arc::new(ProviderRegistry::default());
    registry.register(Arc::new(LocalProvider));
    let m = SftpManager::new(Arc::new(Store::in_memory()), registry.clone());
    fs::create_dir(s.root.path().join("site")).unwrap();
    let mut p = profile("ftps", s.port);
    p.name.clear();
    p.start_path = Some("/site/".into());
    let saved = m.save(p.clone(), None).unwrap();
    assert_eq!((saved.name.as_str(), saved.protocol.as_str()), ("me@127.0.0.1", "ftps"));
    assert!(matches!(m.connect(saved.id, None, false).await.unwrap(), ConnectOutcome::NeedsSecret { rejected: false, .. }));
    let ConnectOutcome::Connected { provider_id, start_path, home } = m.connect(saved.id, Some(PASSWORD.into()), false).await.unwrap() else { panic!() };
    assert_eq!((provider_id.as_str(), start_path.as_str(), home.as_str()), ("ftp:1", "/site", "/"));
    assert!(m.list().unwrap()[0].connected);
    assert!(registry.get(&provider_id).unwrap().list_dir("/").await.is_ok());
    assert!(m.vfs(&provider_id).unwrap().lstat("/site").unwrap().is_some());
    assert!(m.test(p, Some(PASSWORD.into())).await.ok);
    m.disconnect(saved.id);
    assert_eq!(registry.get(&provider_id).err().unwrap().kind, ErrorKind::NotConnected);
    assert_eq!(m.vfs(&provider_id).err().unwrap().kind, ErrorKind::NotConnected);
}

/// Needs the internet: public servers that let anyone read. Prints what happened with each.
#[test]
#[ignore]
fn public_servers() {
    let tries = [("ftp", "ftp.gnu.org"), ("ftp", "ftp.pureftpd.org"), ("ftps", "ftp.pureftpd.org"), ("ftps", "ftp.scene.org"), ("ftps", "ftp.gnu.org")];
    let found: Vec<_> = tries
        .map(|(protocol, host)| {
            std::thread::spawn(move || {
                let mut p = profile(protocol, 21);
                (p.host, p.username) = (host.into(), "anonymous".into());
                let mut steps = vec![];
                let c = match open(&p, None, Some(&mut steps)) {
                    Ok(c) => Arc::new(c),
                    Err(OpenError::Failed(e)) => return (protocol, host, false, e.message),
                    Err(OpenError::NeedsSecret { .. }) => return (protocol, host, false, "not open to everyone".into()),
                };
                let v = FtpFs(c.clone());
                let all = v.list("/").unwrap();
                let small = all.iter().find(|(_, s)| s.kind == VKind::File && (1..200_000).contains(&s.size));
                let read = small.map(|(n, s)| {
                    let mut b = vec![];
                    v.open_read(&format!("/{n}")).unwrap().read_to_end(&mut b).unwrap();
                    assert_eq!(b.len() as u64, s.size, "{host}: {n}");
                    assert_eq!(v.lstat(&format!("/{n}")).unwrap().unwrap().size, s.size);
                    let mut end = vec![];
                    v.open_read_at(&format!("/{n}"), s.size / 2).unwrap().read_to_end(&mut end).unwrap();
                    assert_eq!(end, b[b.len() / 2..]);
                    n.clone()
                });
                let f = c.lease().unwrap().features;
                (protocol, host, true, format!("{} items, read {read:?}, {f:?}", all.len()))
            })
        })
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect();
    for f in &found {
        println!("{f:?}");
    }
    assert!(found.iter().any(|f| f.2));
}
