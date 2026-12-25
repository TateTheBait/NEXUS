//! The same round trip against servers that NEXUS' authors did not write. They are started by
//! `.github/workflows/windows.yml` and named in `NEXUS_LIVE`, one per line:
//! `protocol|host|port|user|password|start folder`.

use crate::db::{AuthMethod, ConnectionProfile, Store};
use crate::providers::local::LocalProvider;
use crate::providers::ProviderRegistry;
use crate::sftp::{ConnectOutcome, SftpManager};
use crate::transfer::vfs::{LocalFs, Vfs};
use crate::transfer::{ConflictPolicy, JobSnapshot, JobStatus, TransferKind, TransferManager};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const NAME: &str = "it's 100% ü & [x].bin";

async fn finished(t: &TransferManager, id: u64) -> JobSnapshot {
    for _ in 0..12_000 {
        let s = t.get(id).unwrap();
        if s.status.is_finished() {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("did not finish: {:?}", t.get(id));
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

async fn round_trip(line: &str) {
    let f: Vec<&str> = line.split('|').collect();
    let [protocol, host, port, user, password, start] = f[..] else { panic!("not a server: {} fields", f.len()) };
    // Several of the servers show the same folder of the PC.
    let folder = format!("nexus live ü #{protocol} {port}");
    let registry = Arc::new(ProviderRegistry::default());
    registry.register(Arc::new(LocalProvider));
    let mgr = Arc::new(SftpManager::new(Arc::new(Store::in_memory()), registry.clone()));
    let profile = ConnectionProfile {
        id: 0,
        protocol: protocol.into(),
        name: "Live".into(),
        host: host.into(),
        port: port.parse().unwrap(),
        username: user.into(),
        auth: AuthMethod::Password,
        key_path: None,
        start_path: Some(start.into()).filter(|s: &String| !s.is_empty()),
        remember_secret: false,
        last_connected_at: None,
    };
    let id = mgr.save(profile, None).unwrap().id;
    let wrong = mgr.connect(id, Some("not the password".into()), false).await;
    if let Ok(ConnectOutcome::HostKeyUnknown { key }) = &wrong {
        mgr.trust_host_key(&key.host, key.port, &key.fingerprint).unwrap();
        let wrong = mgr.connect(id, Some("not the password".into()), false).await;
        assert!(matches!(wrong, Ok(ConnectOutcome::NeedsSecret { rejected: true, .. })), "wrong password: {wrong:?}");
    } else {
        assert!(!matches!(wrong, Ok(ConnectOutcome::Connected { .. })), "accepted a wrong password");
    }
    let (pid, start) = match mgr.connect(id, Some(password.into()), false).await {
        Ok(ConnectOutcome::Connected { provider_id, start_path, .. }) => (provider_id, start_path),
        other => panic!("connect: {other:?}"),
    };
    let m = mgr.clone();
    let t = TransferManager::new(Arc::new(|_| {}), 2, Arc::new(move |id: &str| if id == "local" { Ok(Arc::new(LocalFs) as Arc<dyn Vfs>) } else { m.vfs(id) }));
    let p = registry.get(&pid).unwrap();
    let fs_there = mgr.vfs(&pid).unwrap();
    let names = |path: String| {
        let p = p.clone();
        async move {
            let mut v: Vec<String> = p.list_dir(&path).await.unwrap_or_else(|e| panic!("list {path}: {e:?}")).entries.into_iter().map(|e| e.name).collect();
            v.sort();
            v
        }
    };

    let pc = tempfile::tempdir().unwrap();
    let tree = pc.path().join("tree");
    fs::create_dir_all(tree.join("sub folder")).unwrap();
    let big: Vec<u8> = (0..9_000_000u32).map(|i| (i / 7) as u8).collect();
    fs::write(tree.join(NAME), &big).unwrap();
    fs::write(tree.join("empty.txt"), "").unwrap();
    fs::write(tree.join("sub folder").join("ä.txt"), "deep").unwrap();

    let made = p.create_dir(&start, &folder).await.unwrap_or_else(|e| panic!("new folder: {e:?}")).path;
    assert!(p.create_dir(&start, &folder).await.is_err(), "made the same folder twice");
    let r = finished(&t, t.start(TransferKind::Copy, "local", vec![text(&tree)], &pid, &made, ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((r.status, r.done_files), (JobStatus::Completed, 3), "upload: {r:?}");
    let there = fs_there.join(&made, "tree");
    let file = fs_there.join(&there, NAME);
    assert_eq!(names(there.clone()).await, ["empty.txt", NAME, "sub folder"]);
    let e = p.stat(&file).await.unwrap();
    assert_eq!(e.size, Some(big.len() as u64));

    let back = pc.path().join("back");
    fs::create_dir(&back).unwrap();
    let r = finished(&t, t.start(TransferKind::Copy, &pid, vec![there.clone()], "local", &text(&back), ConflictPolicy::Ask).unwrap()).await;
    assert_eq!((r.status, r.done_files), (JobStatus::Completed, 3), "download: {r:?}");
    assert!(fs::read(back.join("tree").join(NAME)).unwrap() == big, "the contents changed");
    assert_eq!(fs::read(back.join("tree/sub folder/ä.txt")).unwrap(), b"deep");

    // From the middle, as previews and continued downloads do.
    let (there_fs, path) = (fs_there.clone(), file.clone());
    let part = tokio::task::spawn_blocking(move || {
        let mut part = vec![];
        std::io::Read::read_to_end(&mut there_fs.open_read_at(&path, 8_999_990).unwrap(), &mut part).unwrap();
        part
    })
    .await
    .unwrap();
    assert!(part == big[8_999_990..], "reading from the middle");

    // Nothing is replaced without being asked to.
    fs::write(tree.join("empty.txt"), "not empty").unwrap();
    let r = finished(&t, t.start(TransferKind::Copy, "local", vec![text(&tree.join("empty.txt"))], &pid, &there, ConflictPolicy::Skip).unwrap()).await;
    assert_eq!(r.skipped_files, 1, "skip: {r:?}");
    assert_eq!(p.stat(&fs_there.join(&there, "empty.txt")).await.unwrap().size, Some(0));
    assert!(p.rename(&file, "empty.txt").await.is_err(), "renamed over another file");
    let r = finished(&t, t.start(TransferKind::Copy, "local", vec![text(&tree.join("empty.txt"))], &pid, &there, ConflictPolicy::Replace).unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "replace: {r:?}");
    assert_eq!(p.stat(&fs_there.join(&there, "empty.txt")).await.unwrap().size, Some(9));

    let renamed = p.rename(&file, "new näme.bin").await.unwrap_or_else(|e| panic!("rename: {e:?}")).path;
    let r = finished(&t, t.start(TransferKind::Move, &pid, vec![renamed], &pid, &made, ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "move there: {r:?}");
    assert_eq!(names(there.clone()).await, ["empty.txt", "sub folder"]);
    let r = finished(&t, t.start(TransferKind::Move, &pid, vec![fs_there.join(&made, "new näme.bin")], "local", &text(&back), ConflictPolicy::Ask).unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "move here: {r:?}");
    assert!(fs::read(back.join("new näme.bin")).unwrap() == big);
    assert_eq!(names(made.clone()).await, ["tree"]);

    let r = p.delete(vec![made.clone()], true).await.unwrap();
    assert!(r.failed.is_empty(), "delete: {r:?}");
    assert!(!names(start).await.contains(&folder), "still there after deleting, with {:?}", p.list_dir(&made).await.map(|l| l.entries.into_iter().map(|e| e.name).collect::<Vec<_>>()));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the servers in NEXUS_LIVE"]
async fn live_servers() {
    let all = std::env::var("NEXUS_LIVE").expect("NEXUS_LIVE names the servers");
    let mut failed = vec![];
    for line in all.lines().filter(|l| !l.trim().is_empty()) {
        let name: String = line.split('|').take(3).collect::<Vec<_>>().join(" ");
        let line = line.trim().to_string();
        match tokio::spawn(async move { round_trip(&line).await }).await {
            Ok(()) => println!("LIVE ok: {name}"),
            Err(e) => {
                let why = e.into_panic();
                let why = why.downcast_ref::<String>().cloned().or_else(|| why.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                println!("LIVE failed: {name}: {}", why.replace('\n', " "));
                failed.push(name);
            }
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}
