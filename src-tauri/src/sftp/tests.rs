//! Integration tests against a real SSH/SFTP server on 127.0.0.1
//! (`test_server`): real key exchange, host keys, auth and SFTP v3.

use super::*;
use crate::db::{AuthMethod, ConnectionProfile, Store};
use crate::providers::EntryKind;
use crate::transfer::{ConflictPolicy, JobStatus, TransferKind, TransferManager};
use std::fs;
use std::time::Duration;

const USER: &str = "tester";
const PASS: &str = "correct horse";

struct Env {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    server: test_server::TestServer,
    mgr: Arc<SftpManager>,
    registry: Arc<ProviderRegistry>,
    store: Arc<Store>,
}

async fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("served");
    fs::create_dir(&root).unwrap();
    let server = test_server::start(root.clone(), USER, PASS, None, 0).await.unwrap();
    let store = Arc::new(Store::in_memory());
    let registry = Arc::new(ProviderRegistry::default());
    registry.register(Arc::new(crate::providers::local::LocalProvider));
    let mgr = Arc::new(SftpManager::new(store.clone(), registry.clone()));
    Env { _dir: dir, root, server, mgr, registry, store }
}

fn profile(port: u16) -> ConnectionProfile {
    ConnectionProfile {
        id: 0,
        protocol: "sftp".into(),
        name: "Test server".into(),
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

/// Save, accept the host key after checking its fingerprint, and connect.
async fn connected(e: &Env) -> (i64, String) {
    let saved = e.mgr.save(profile(e.server.port), None).unwrap();
    match e.mgr.connect(saved.id, Some(PASS.into()), false).await.unwrap() {
        ConnectOutcome::HostKeyUnknown { key } => {
            assert_eq!(key.fingerprint, session::fingerprint(&e.server.host_key));
            e.mgr.trust_host_key(&key.host, key.port, &key.fingerprint).unwrap();
        }
        other => panic!("expected an unknown host key first, got {other:?}"),
    }
    match e.mgr.connect(saved.id, Some(PASS.into()), false).await.unwrap() {
        ConnectOutcome::Connected { provider_id, home, .. } => {
            assert_eq!(home, "/");
            (saved.id, provider_id)
        }
        other => panic!("expected Connected, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_host_key_is_never_accepted_silently() {
    let e = env().await;
    let saved = e.mgr.save(profile(e.server.port), None).unwrap();
    let out = e.mgr.connect(saved.id, Some(PASS.into()), false).await.unwrap();
    let ConnectOutcome::HostKeyUnknown { key } = out else { panic!("{out:?}") };
    assert!(key.fingerprint.starts_with("SHA256:"));
    assert_eq!(key.algorithm, "ssh-ed25519");
    assert!(e.registry.get(&provider::provider_id(saved.id)).is_err(), "nothing registered before trust");
    assert!(e.store.known_hosts_for("127.0.0.1", e.server.port).unwrap().is_empty());

    // A fingerprint that differs from the one shown is refused.
    assert!(e.mgr.trust_host_key("127.0.0.1", e.server.port, "SHA256:not-the-one").is_err());
    // …and consumes the pending key, so the user must look again.
    assert!(e.mgr.trust_host_key("127.0.0.1", e.server.port, &key.fingerprint).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn changed_host_key_is_refused() {
    let e = env().await;
    let (id, _) = connected(&e).await;
    e.mgr.disconnect(id);
    // Same address, different server key (e.g. reinstalled — or intercepted).
    drop(e.server);
    let other = test_server::start(e.root.clone(), USER, PASS, None, 0).await.unwrap();
    let mut p = e.store.get_connection(id).unwrap();
    p.port = other.port;
    e.store.save_connection(&p).unwrap();
    assert!(e.store.known_hosts_for("127.0.0.1", other.port).unwrap().is_empty());
    // Pretend NEXUS had stored a different key for this address.
    let stale = russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519).unwrap();
    let stale_pub = stale.public_key();
    e.store
        .trust_host_key("127.0.0.1", other.port, "ssh-ed25519", &stale_pub.to_openssh().unwrap(), &session::fingerprint(stale_pub))
        .unwrap();
    let out = e.mgr.connect(id, Some(PASS.into()), false).await.unwrap();
    let ConnectOutcome::HostKeyChanged { key, error } = out else { panic!("{out:?}") };
    assert_eq!(key.fingerprint, session::fingerprint(&other.host_key));
    assert_eq!(key.previous_fingerprint.as_deref(), Some(session::fingerprint(stale_pub).as_str()));
    assert_eq!(error.kind, ErrorKind::HostKeyRejected);
    assert!(e.mgr.list().unwrap().iter().all(|c| !c.connected));
    // A changed key can't be trusted through the "new key" path.
    assert!(e.mgr.trust_host_key("127.0.0.1", other.port, &key.fingerprint).is_err());
    // Only after the user explicitly forgets the stored key is it treated as new.
    assert_eq!(e.mgr.forget_host_keys("127.0.0.1", other.port).unwrap(), 1);
    assert!(matches!(e.mgr.connect(id, Some(PASS.into()), false).await.unwrap(), ConnectOutcome::HostKeyUnknown { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_or_missing_password_asks_again() {
    let e = env().await;
    let (id, _) = connected(&e).await;
    e.mgr.disconnect(id);
    let out = e.mgr.connect(id, None, false).await.unwrap();
    assert!(matches!(out, ConnectOutcome::NeedsSecret { rejected: false, .. }), "{out:?}");
    let out = e.mgr.connect(id, Some("wrong".into()), false).await.unwrap();
    assert!(matches!(out, ConnectOutcome::NeedsSecret { rejected: true, .. }), "{out:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_connection_reports_each_step() {
    let e = env().await;
    // Unknown key: stops at the identity step.
    let r = e.mgr.test(profile(e.server.port), Some(PASS.into())).await;
    assert!(!r.ok);
    assert!(matches!(r.outcome, Some(ConnectOutcome::HostKeyUnknown { .. })));
    assert_eq!(r.steps.last().unwrap().name, "Server identity");

    let (_, _) = connected(&e).await;
    let r = e.mgr.test(profile(e.server.port), Some(PASS.into())).await;
    assert!(r.ok, "{r:?}");
    let names: Vec<_> = r.steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Connect", "Server identity", "Sign in", "SFTP"]);
    assert!(r.steps.iter().all(|s| s.ok));
    assert!(r.steps.iter().all(|s| !s.detail.contains(PASS)), "the password never appears in diagnostics");

    let r = e.mgr.test(profile(e.server.port), Some("nope".into())).await;
    assert!(!r.ok);
    assert!(matches!(r.outcome, Some(ConnectOutcome::NeedsSecret { rejected: true, .. })));

    // Nothing listening.
    let r = e.mgr.test(profile(1), Some(PASS.into())).await;
    assert!(!r.ok);
    assert_eq!(r.error.as_ref().unwrap().kind, ErrorKind::ConnectionFailed, "{r:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn browse_and_manage_files() {
    let e = env().await;
    fs::create_dir(e.root.join("docs")).unwrap();
    fs::write(e.root.join("docs/readme.md"), "hello").unwrap();
    fs::write(e.root.join(".hidden"), "x").unwrap();
    let (_, pid) = connected(&e).await;
    let p = e.registry.get(&pid).unwrap();

    let l = p.list_dir("/").await.unwrap();
    assert_eq!(l.provider_id, pid);
    assert_eq!(l.parent, None);
    let mut names: Vec<_> = l.entries.iter().map(|x| (x.name.clone(), x.kind)).collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(names, [(".hidden".into(), EntryKind::File), ("docs".into(), EntryKind::Directory)]);
    assert!(l.entries.iter().find(|x| x.name == ".hidden").unwrap().hidden);

    let l = p.list_dir("/docs").await.unwrap();
    assert_eq!(l.parent.as_deref(), Some("/"));
    let f = &l.entries[0];
    assert_eq!((f.path.as_str(), f.size, f.extension.as_deref()), ("/docs/readme.md", Some(5), Some("md")));

    let made = p.create_dir("/docs", "new folder").await.unwrap();
    assert_eq!(made.path, "/docs/new folder");
    assert!(e.root.join("docs/new folder").is_dir());
    assert_eq!(p.create_dir("/docs", "new folder").await.unwrap_err().kind, ErrorKind::AlreadyExists);
    assert_eq!(p.create_dir("/docs", "a/b").await.unwrap_err().kind, ErrorKind::InvalidPath);

    let renamed = p.rename("/docs/readme.md", "README.md").await.unwrap();
    assert_eq!(renamed.path, "/docs/README.md");
    assert_eq!(p.rename("/docs/README.md", "new folder").await.unwrap_err().kind, ErrorKind::AlreadyExists, "rename never replaces");

    // No Recycle Bin on SFTP: a recoverable delete is refused, not downgraded.
    assert_eq!(p.delete(vec!["/docs".into()], false).await.unwrap_err().kind, ErrorKind::Unsupported);
    assert!(e.root.join("docs").exists());
    let r = p.delete(vec!["/docs".into(), "/".into()], true).await.unwrap();
    assert_eq!(r.deleted, ["/docs"]);
    assert_eq!(r.failed.len(), 1, "the root is never deleted");
    assert!(!e.root.join("docs").exists());

    assert_eq!(p.list_dir("/missing").await.unwrap_err().kind, ErrorKind::NotFound);
    assert_eq!(p.list_dir("relative").await.unwrap_err().kind, ErrorKind::InvalidPath);
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnect_unregisters_the_provider() {
    let e = env().await;
    let (id, pid) = connected(&e).await;
    assert!(e.mgr.list().unwrap()[0].connected);
    e.mgr.disconnect(id);
    assert_eq!(e.registry.get(&pid).err().unwrap().kind, ErrorKind::NotConnected);
    assert_eq!(e.mgr.vfs(&pid).err().unwrap().kind, ErrorKind::NotConnected);
    assert!(!e.mgr.list().unwrap()[0].connected);
}

fn transfers(e: &Env) -> TransferManager {
    let mgr = e.mgr.clone();
    TransferManager::new(
        Arc::new(|_| {}),
        2,
        Arc::new(move |id: &str| -> NexusResult<Arc<dyn Vfs>> {
            if id == "local" {
                Ok(Arc::new(crate::transfer::vfs::LocalFs))
            } else {
                mgr.vfs(id)
            }
        }),
    )
}

async fn wait(m: &TransferManager, id: u64) -> crate::transfer::JobSnapshot {
    for _ in 0..1000 {
        let s = m.get(id).unwrap();
        if s.status.is_finished() {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("transfer {id} did not finish: {:?}", m.get(id));
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_download_and_move_between_local_and_sftp() {
    let e = env().await;
    let (_, pid) = connected(&e).await;
    let t = transfers(&e);
    let local = tempfile::tempdir().unwrap();
    let src = local.path().join("project");
    fs::create_dir_all(src.join("sub")).unwrap();
    let big: Vec<u8> = (0..2_500_000u32).map(|i| (i % 251) as u8).collect();
    fs::write(src.join("sub/big.bin"), &big).unwrap();
    fs::write(src.join("a.txt"), "alpha").unwrap();

    // Upload a tree.
    let id = t.start(TransferKind::Copy, "local", vec![src.to_string_lossy().into()], &pid, "/", ConflictPolicy::Ask).unwrap();
    let r = wait(&t, id).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert_eq!(r.verified_files, 2);
    assert_eq!(fs::read(e.root.join("project/sub/big.bin")).unwrap(), big, "bytes identical after upload");
    assert!(!e.root.join("project/a.txt.nexus-partial").exists());

    // Uploading again never overwrites silently: with Skip, nothing changes.
    fs::write(e.root.join("project/a.txt"), "server copy").unwrap();
    let id = t.start(TransferKind::Copy, "local", vec![src.to_string_lossy().into()], &pid, "/", ConflictPolicy::Skip).unwrap();
    let r = wait(&t, id).await;
    assert!(r.status.is_finished());
    assert_eq!(fs::read_to_string(e.root.join("project/a.txt")).unwrap(), "server copy");

    // Replace goes through temp + verify + rename on the server.
    let id = t.start(TransferKind::Copy, "local", vec![src.join("a.txt").to_string_lossy().into()], &pid, "/project", ConflictPolicy::Replace).unwrap();
    assert_eq!(wait(&t, id).await.status, JobStatus::Completed);
    assert_eq!(fs::read_to_string(e.root.join("project/a.txt")).unwrap(), "alpha");

    // Download.
    let down = local.path().join("down");
    fs::create_dir(&down).unwrap();
    let id = t.start(TransferKind::Copy, &pid, vec!["/project".into()], "local", &down.to_string_lossy(), ConflictPolicy::Ask).unwrap();
    let r = wait(&t, id).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert_eq!(fs::read(down.join("project/sub/big.bin")).unwrap(), big, "bytes identical after download");

    // Move server → local: source removed only after the copy is verified.
    let id = t.start(TransferKind::Move, &pid, vec!["/project/sub".into()], "local", &down.to_string_lossy(), ConflictPolicy::Ask).unwrap();
    let r = wait(&t, id).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert_eq!(fs::read(down.join("sub/big.bin")).unwrap(), big);
    assert!(!e.root.join("project/sub").exists(), "moved source deleted after verification");

    // Move within the server is a rename.
    fs::create_dir(e.root.join("archive")).unwrap();
    let id = t.start(TransferKind::Move, &pid, vec!["/project/a.txt".into()], &pid, "/archive", ConflictPolicy::Ask).unwrap();
    assert_eq!(wait(&t, id).await.status, JobStatus::Completed);
    assert!(e.root.join("archive/a.txt").exists() && !e.root.join("project/a.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn resumes_partial_uploads_and_downloads() {
    use crate::transfer::{partial_path, vfs::LocalFs};
    let e = env().await;
    let (_, pid) = connected(&e).await;
    let t = transfers(&e);
    let remote = e.mgr.vfs(&pid).unwrap();
    let local = tempfile::tempdir().unwrap();
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 253) as u8).collect();
    let src = local.path().join("big.bin");
    fs::write(&src, &big).unwrap();

    // Upload: the first 1.2 MB are already on the server from an earlier attempt.
    fs::create_dir(e.root.join("up")).unwrap();
    let st = LocalFs.lstat(&src.to_string_lossy()).unwrap().unwrap();
    let r2 = remote.clone();
    let part = tokio::task::spawn_blocking(move || partial_path(r2.as_ref(), "/up/big.bin", &st)).await.unwrap();
    fs::write(e.root.join(part.trim_start_matches('/')), &big[..1_200_000]).unwrap();
    let id = t.start(TransferKind::Copy, "local", vec![src.to_string_lossy().into()], &pid, "/up", ConflictPolicy::Ask).unwrap();
    let r = wait(&t, id).await;
    assert_eq!((r.status, r.resumed_files), (JobStatus::Completed, 1), "{r:?}");
    assert_eq!(fs::read(e.root.join("up/big.bin")).unwrap(), big, "upload continued correctly");

    // Download: half of it is already here.
    let down = local.path().join("down");
    fs::create_dir(&down).unwrap();
    let r2 = remote.clone();
    let rst = tokio::task::spawn_blocking(move || r2.lstat("/up/big.bin").unwrap().unwrap()).await.unwrap();
    let part = partial_path(&LocalFs, &down.join("big.bin").to_string_lossy(), &rst);
    fs::write(&part, &big[..1_500_000]).unwrap();
    let id = t.start(TransferKind::Copy, &pid, vec!["/up/big.bin".into()], "local", &down.to_string_lossy(), ConflictPolicy::Ask).unwrap();
    let r = wait(&t, id).await;
    assert_eq!((r.status, r.resumed_files), (JobStatus::Completed, 1), "{r:?}");
    assert_eq!(fs::read(down.join("big.bin")).unwrap(), big, "download continued correctly");
    assert!(!std::path::Path::new(&part).exists());
}

/// An SSH agent on a private named pipe, as the Windows OpenSSH agent would be.
#[cfg(windows)]
fn start_agent(pipe: &str) {
    use tokio::net::windows::named_pipe::ServerOptions;
    let first = ServerOptions::new().first_pipe_instance(true).create(pipe).unwrap();
    let listener = futures::stream::unfold((first, pipe.to_string()), |(srv, name)| async move {
        srv.connect().await.ok()?;
        let next = ServerOptions::new().create(&name).ok()?;
        Some((Ok::<_, std::io::Error>(srv), (next, name)))
    });
    tokio::spawn(russh::keys::agent::server::serve(Box::pin(listener), ()));
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn signs_in_with_keys_from_an_ssh_agent() {
    use russh::keys::agent::client::AgentClient;
    use russh::keys::{Algorithm, PrivateKey};
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let other = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let server = test_server::start(dir.path().to_path_buf(), USER, PASS, Some(key.public_key().clone()), 0).await.unwrap();
    let store = Arc::new(Store::in_memory());
    let mgr = SftpManager::new(store, Arc::new(ProviderRegistry::default()));
    let mut p = profile(server.port);
    p.auth = AuthMethod::Agent;
    p.key_path = Some("ignored".into());
    p.remember_secret = true;
    let saved = mgr.save(p, Some("never stored".into())).unwrap();
    assert_eq!((saved.key_path.as_deref(), saved.remember_secret), (None, false), "agent connections keep no key path or secret");

    // No agent at all.
    agent::set_pipe_for_tests(Some(format!(r"\\.\pipe\nexus-no-agent-{}", std::process::id())));
    let e = mgr.connect(saved.id, None, false).await.unwrap_err();
    assert!(e.message.contains("couldn't reach an SSH agent"), "{e:?}");

    // An agent with no keys, then with a key the server doesn't know.
    let pipe = format!(r"\\.\pipe\nexus-test-agent-{}", std::process::id());
    start_agent(&pipe);
    agent::set_pipe_for_tests(Some(pipe.clone()));
    let e = mgr.connect(saved.id, None, false).await.unwrap_err();
    assert!(e.message.contains("holds no keys"), "{e:?}");
    let mut client = AgentClient::connect_named_pipe(&pipe).await.unwrap();
    client.add_identity(&other, &[]).await.unwrap();
    // The host key is confirmed first, as for any new server.
    match mgr.connect(saved.id, None, false).await.unwrap() {
        ConnectOutcome::HostKeyUnknown { key } => mgr.trust_host_key(&key.host, key.port, &key.fingerprint).unwrap(),
        other => panic!("expected the host key question, got {other:?}"),
    }
    let e = mgr.connect(saved.id, None, false).await.unwrap_err();
    assert!(e.hint.as_deref().unwrap_or("").contains("None of the keys in the SSH agent"), "{e:?}");

    // With the right key added, the agent signs and the session opens.
    client.add_identity(&key, &[]).await.unwrap();
    match mgr.connect(saved.id, None, false).await.unwrap() {
        ConnectOutcome::Connected { home, .. } => assert_eq!(home, "/"),
        other => panic!("expected to connect, got {other:?}"),
    }
    agent::set_pipe_for_tests(None);
}

#[tokio::test(flavor = "multi_thread")]
async fn replacing_works_when_the_server_fails_posix_rename() {
    // Some servers (game-panel SFTP servers among them) advertise posix-rename and then
    // fail it; replacing a file must fall back to remove + rename instead of failing.
    test_server::BROKEN_POSIX_RENAME.store(true, std::sync::atomic::Ordering::SeqCst);
    let e = env().await;
    let (_, pid) = connected(&e).await;
    test_server::BROKEN_POSIX_RENAME.store(false, std::sync::atomic::Ordering::SeqCst);
    fs::write(e.root.join("notes.txt"), b"old").unwrap();
    let local = tempfile::tempdir().unwrap();
    fs::write(local.path().join("notes.txt"), b"new contents").unwrap();
    let t = transfers(&e);
    let id = t.start(TransferKind::Copy, "local", vec![local.path().join("notes.txt").to_string_lossy().into()], &pid, "/", ConflictPolicy::Replace).unwrap();
    let r = wait(&t, id).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert_eq!(fs::read(e.root.join("notes.txt")).unwrap(), b"new contents");
    // The rename used by editing (save over the server copy) works the same way.
    let remote = e.mgr.vfs(&pid).unwrap();
    fs::write(e.root.join("tmp.txt"), b"edited").unwrap();
    tokio::task::spawn_blocking(move || remote.rename("/tmp.txt", "/notes.txt", true)).await.unwrap().unwrap();
    assert_eq!(fs::read(e.root.join("notes.txt")).unwrap(), b"edited");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_session_reconnects_by_itself() {
    let e = env().await;
    let (id, pid) = connected(&e).await;
    assert_eq!(e.mgr.status_of(id).0, ConnStatus::Connected);
    // Simulate the network dropping the session.
    let conn = e.mgr.conns.lock().unwrap().get(&id).cloned().unwrap();
    conn.handle.disconnect(russh::Disconnect::ByApplication, "", "en").await.unwrap();
    for _ in 0..50 {
        if !conn.is_open() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let listed = e.mgr.list().unwrap();
    assert_eq!(listed[0].status, ConnStatus::Reconnecting);
    assert!(!listed[0].connected);
    // The password used for this session is still in memory: no prompt needed.
    e.mgr.reconnect_dropped().await;
    let listed = e.mgr.list().unwrap();
    assert_eq!((listed[0].status, listed[0].connected), (ConnStatus::Connected, true), "{:?}", listed[0].status_detail);
    assert!(e.mgr.vfs(&pid).is_ok(), "the same provider id works again");

    // After a disconnect by the user, nothing reconnects and the secret is gone.
    e.mgr.disconnect(id);
    e.mgr.reconnect_dropped().await;
    assert_eq!(e.mgr.status_of(id).0, ConnStatus::Disconnected);
    assert!(e.mgr.session_secrets.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn connection_status_explains_failures() {
    let e = env().await;
    let (id, _) = connected(&e).await;
    e.mgr.disconnect(id);
    // Wrong password: authentication required, without the password in the text.
    let _ = e.mgr.connect(id, Some("wrong".into()), false).await.unwrap();
    let (s, d) = e.mgr.status_of(id);
    assert_eq!(s, ConnStatus::AuthRequired);
    assert!(!d.unwrap_or_default().contains("wrong"));
    // A server that isn't there: unavailable.
    let mut p = profile(1);
    p.name = "Nowhere".into();
    let saved = e.mgr.save(p, None).unwrap();
    assert!(e.mgr.connect(saved.id, Some(PASS.into()), false).await.is_err());
    assert_eq!(e.mgr.status_of(saved.id).0, ConnStatus::Unavailable);
}

#[tokio::test(flavor = "multi_thread")]
async fn unix_permissions_can_be_read_and_changed() {
    let e = env().await;
    let (_, pid) = connected(&e).await;
    fs::write(e.root.join("script.sh"), b"#!/bin/sh").unwrap();
    let p = e.registry.get(&pid).unwrap();
    let before = p.unix_permissions("/script.sh").await.unwrap().expect("the server reports permissions");
    let after = p.set_unix_mode("/script.sh", 0o750).await.unwrap();
    assert_eq!(after.mode, 0o750);
    assert_eq!(p.unix_permissions("/script.sh").await.unwrap().unwrap().mode, 0o750);
    assert_ne!(before.mode, 0o750);
    // Out of range is refused before anything is sent.
    assert!(p.set_unix_mode("/script.sh", 0o17777).await.is_err());
    // A server that accepts chmod but ignores it is reported, not trusted.
    test_server::IGNORE_CHMOD.store(true, std::sync::atomic::Ordering::SeqCst);
    let err = p.set_unix_mode("/script.sh", 0o700).await.unwrap_err();
    test_server::IGNORE_CHMOD.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(err.message.contains("kept the permissions at 0750"), "{}", err.message);
    // This server doesn't offer statvfs@openssh.com: no free space, and no error.
    assert_eq!(p.space("/").await.unwrap(), None);
    assert!(p.set_unix_mode("/missing", 0o644).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn storage_analysis_and_duplicates_work_over_sftp() {
    let e = env().await;
    let (_, pid) = connected(&e).await;
    fs::create_dir_all(e.root.join("proj/sub")).unwrap();
    fs::write(e.root.join("proj/a.bin"), vec![7u8; 100_000]).unwrap();
    fs::write(e.root.join("proj/sub/copy.bin"), vec![7u8; 100_000]).unwrap();
    fs::write(e.root.join("proj/sub/notes.txt"), b"hello").unwrap();
    let a = std::sync::Arc::new(crate::analyzer::Analyzer::new(std::sync::Arc::new(|_| {})));
    let id = a.start_vfs(pid.clone(), "/proj".into(), e.mgr.vfs(&pid).unwrap());
    let mut done = false;
    for _ in 0..200 {
        let p = a.progress(id).unwrap();
        if p.status != crate::analyzer::ScanStatus::Scanning {
            assert_eq!(p.status, crate::analyzer::ScanStatus::Completed, "{p:?}");
            assert_eq!((p.files, p.dirs, p.bytes), (3, 1, 200_005));
            done = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(done);
    let big = a.largest_files(id, 10, None).unwrap();
    assert_eq!(big[0].size, 100_000);
    assert!(big.iter().any(|f| f.path == "/proj/sub/copy.bin"), "server paths use /: {big:?}");
    let tree = a.tree(id, 0, 2, 10).unwrap();
    assert_eq!(tree.size, 200_005);
    a.start_duplicates(id, 1).unwrap();
    for _ in 0..200 {
        let d = a.duplicates(id).unwrap();
        if matches!(d.status, crate::analyzer::DupStatus::Completed) {
            assert_eq!(d.groups.len(), 1, "{d:?}");
            assert_eq!(d.groups[0].paths, vec!["/proj/a.bin".to_string(), "/proj/sub/copy.bin".to_string()]);
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("duplicates didn't finish");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_time_codes_are_asked_for_and_answered() {
    let e = env().await;
    // Trust the host key and sign in once normally.
    let (id, _) = connected(&e).await;
    e.mgr.disconnect(id);
    *e.server.otp.lock().unwrap() = Some("424242".into());

    // The UI side: answer each question with whatever `reply` says; record what was asked.
    let asked: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let reply: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(Some("424242".into())));
    let (mgr, a, r) = (e.mgr.clone(), asked.clone(), reply.clone());
    e.mgr.on_prompt(Arc::new(move |req| {
        a.lock().unwrap().push(format!("{}|{}|{}", req.connection_id, req.prompt.prompts[0].text, req.prompt.prompts[0].echo));
        let answer = r.lock().unwrap().clone().map(|c| vec![c]);
        let (mgr, rid) = (mgr.clone(), req.request_id);
        // Answer from another task, as the UI would, after the question was sent.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            mgr.answer_prompt(rid, answer).unwrap();
        });
    }));

    // Right code: the password answers "Password:", the user answers the code.
    match e.mgr.connect(id, Some(PASS.into()), false).await.unwrap() {
        ConnectOutcome::Connected { .. } => {}
        other => panic!("expected Connected, got {other:?}"),
    }
    assert_eq!(asked.lock().unwrap().as_slice(), [format!("{id}|Verification code: |false")], "only the code is put to the user");
    e.mgr.disconnect(id);

    // Wrong code: a clear failure, not a password re-prompt.
    *reply.lock().unwrap() = Some("000000".into());
    let err = e.mgr.connect(id, Some(PASS.into()), false).await.unwrap_err();
    assert!(err.message.contains("didn't accept the answers"), "{}", err.message);

    // Cancelled by the user.
    *reply.lock().unwrap() = None;
    let err = e.mgr.connect(id, Some(PASS.into()), false).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Cancelled, "{}", err.message);

    // A connection test is interactive too.
    *reply.lock().unwrap() = Some("424242".into());
    let mut p = profile(e.server.port);
    p.id = id;
    let report = e.mgr.test(p, Some(PASS.into())).await;
    assert!(report.ok, "{report:?}");
    // An answer for a question nobody is waiting for is refused.
    assert!(e.mgr.answer_prompt(999_999, None).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn host_certificates_from_a_trusted_authority_are_verified() {
    use russh::keys::ssh_key::certificate::{Builder, CertType};
    use russh::keys::{Algorithm, PrivateKey};
    let ca = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let make = |principal: Option<&'static str>, valid: std::ops::Range<u64>, signer: PrivateKey| -> test_server::CertMaker {
        Box::new(move |host: &PrivateKey, port: u16| {
            let mut b = Builder::new([1u8; 16], host.public_key().key_data().clone(), valid.start, valid.end).unwrap();
            b.cert_type(CertType::Host).unwrap();
            match principal {
                Some(p) => b.valid_principal(p.replace("PORT", &port.to_string())).unwrap(),
                None => b.valid_principal(format!("[127.0.0.1]:{port}")).unwrap(),
            };
            b.sign(&signer).unwrap()
        })
    };
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    // Unique per test run: other tests never read this file's patterns for their ports.
    std::env::set_var("NEXUS_TEST_KNOWN_HOSTS", &kh);
    let try_connect = |e: &Env, srv_port: u16| {
        let saved = e.mgr.save(profile(srv_port), None).unwrap();
        let mgr = e.mgr.clone();
        async move { mgr.connect(saved.id, Some(PASS.into()), false).await }
    };

    // 1. A valid certificate from the trusted authority: connects with no key prompt.
    let e = env().await;
    let root = e.root.clone();
    let good = test_server::start_with(root.clone(), USER, PASS, None, 0, Some(make(None, now - 60..now + 3600, ca.clone()))).await.unwrap();
    fs::write(&kh, format!("@cert-authority [127.0.0.1]:{} {}\n", good.port, ca.public_key().to_openssh().unwrap())).unwrap();
    match try_connect(&e, good.port).await.unwrap() {
        ConnectOutcome::Connected { .. } => {}
        other => panic!("a certificate from a trusted authority should connect, got {other:?}"),
    }
    assert!(e.store.known_hosts_for("127.0.0.1", good.port).unwrap().is_empty(), "nothing is added to NEXUS's own trusted keys");

    // 2. Signed by someone else: refused, never offered as an unknown key.
    let rogue = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let bad = test_server::start_with(root.clone(), USER, PASS, None, 0, Some(make(None, now - 60..now + 3600, rogue))).await.unwrap();
    fs::write(&kh, format!("@cert-authority [127.0.0.1]:{} {}\n", bad.port, ca.public_key().to_openssh().unwrap())).unwrap();
    let err = try_connect(&e, bad.port).await.unwrap_err();
    assert!(err.message.contains("isn't signed by an authority"), "{}", err.message);

    // 3. Expired.
    let old = test_server::start_with(root.clone(), USER, PASS, None, 0, Some(make(None, now - 7200..now - 3600, ca.clone()))).await.unwrap();
    fs::write(&kh, format!("@cert-authority [127.0.0.1]:{} {}\n", old.port, ca.public_key().to_openssh().unwrap())).unwrap();
    let err = try_connect(&e, old.port).await.unwrap_err();
    assert!(err.message.contains("expired"), "{}", err.message);

    // 4. For another host.
    let other = test_server::start_with(root.clone(), USER, PASS, None, 0, Some(make(Some("files.example.com"), now - 60..now + 3600, ca.clone()))).await.unwrap();
    fs::write(&kh, format!("@cert-authority [127.0.0.1]:{} {}\n", other.port, ca.public_key().to_openssh().unwrap())).unwrap();
    let err = try_connect(&e, other.port).await.unwrap_err();
    assert!(err.message.contains("is for files.example.com"), "{}", err.message);

    // 5. The authority is revoked.
    fs::write(&kh, format!("@cert-authority [127.0.0.1]:{p} {k}\n@revoked * {k}\n", p = good.port, k = ca.public_key().to_openssh().unwrap())).unwrap();
    let err = try_connect(&e, good.port).await.unwrap_err();
    assert!(err.message.contains("revoked"), "{}", err.message);
    std::env::remove_var("NEXUS_TEST_KNOWN_HOSTS");
}

#[tokio::test(flavor = "multi_thread")]
async fn replacing_a_server_file_keeps_its_permissions() {
    let e = env().await;
    let (_, pid) = connected(&e).await;
    let provider = e.registry.get(&pid).unwrap();
    let local = tempfile::tempdir().unwrap();
    let t = transfers(&e);
    for (name, mode) in [("deploy.sh", 0o755), ("secrets.env", 0o600)] {
        fs::write(e.root.join(name), b"old").unwrap();
        provider.set_unix_mode(&format!("/{name}"), mode).await.unwrap();
        fs::write(local.path().join(name), b"new contents").unwrap();
        let id = t.start(TransferKind::Copy, "local", vec![local.path().join(name).to_string_lossy().into()], &pid, "/", ConflictPolicy::Replace).unwrap();
        let r = wait(&t, id).await;
        assert_eq!(r.status, JobStatus::Completed, "{r:?}");
        assert_eq!(fs::read(e.root.join(name)).unwrap(), b"new contents");
        let got = provider.unix_permissions(&format!("/{name}")).await.unwrap().unwrap().mode;
        assert_eq!(got, mode, "{name}: {got:o}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_replace_puts_the_old_file_back() {
    // This server has no posix-rename, so replacing sets the old file aside first.
    let e = env().await;
    let (_, pid) = connected(&e).await;
    fs::write(e.root.join("live.conf"), b"old").unwrap();
    let remote = e.mgr.vfs(&pid).unwrap();
    // The new file is gone by the time it should take the old one's place.
    let r = tokio::task::spawn_blocking(move || remote.rename("/missing.tmp", "/live.conf", true)).await.unwrap();
    assert!(r.is_err());
    assert_eq!(fs::read(e.root.join("live.conf")).unwrap(), b"old");
    let names: Vec<_> = fs::read_dir(&e.root).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
    assert!(!names.iter().any(|n| n.contains("nexus-old")), "{names:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_to_the_server_can_be_undone() {
    let e = env().await;
    let (_, pid) = connected(&e).await;
    let tree = e._dir.path().join("tree");
    fs::create_dir_all(tree.join("sub/empty")).unwrap();
    fs::write(tree.join("sub/a.bin"), vec![3u8; 300_000]).unwrap();
    fs::write(tree.join("b.txt"), "b").unwrap();
    let m = transfers(&e);
    let id = m.start_by_user(TransferKind::Move, "local", vec![tree.to_string_lossy().into()], &pid, "/", ConflictPolicy::Ask).unwrap();
    assert_eq!(wait(&m, id).await.status, JobStatus::Completed);
    assert!(!tree.exists() && e.root.join("tree/sub/a.bin").exists());

    let top = m.undo_log().state().undo.unwrap();
    let id = m.undo_log().step(true, top.id, &e.registry, &m).await.unwrap().job_id.unwrap();
    let r = wait(&m, id).await;
    assert_eq!((r.status, r.read_back_files), (JobStatus::Completed, 2), "{r:?}");
    assert_eq!(fs::read(tree.join("sub/a.bin")).unwrap(), vec![3u8; 300_000]);
    assert_eq!(fs::read_to_string(tree.join("b.txt")).unwrap(), "b");
    assert!(tree.join("sub/empty").is_dir());
    assert!(!e.root.join("tree").exists(), "nothing is left on the server");

    // A copy there, undone and made again.
    let id = m.start_by_user(TransferKind::Copy, "local", vec![tree.to_string_lossy().into()], &pid, "/", ConflictPolicy::Ask).unwrap();
    assert_eq!(wait(&m, id).await.status, JobStatus::Completed);
    let top = m.undo_log().state().undo.unwrap();
    let r = wait(&m, m.undo_log().step(true, top.id, &e.registry, &m).await.unwrap().job_id.unwrap()).await;
    assert_eq!((r.status, r.done_files), (JobStatus::Completed, 2), "{r:?}");
    assert!(!e.root.join("tree").exists() && tree.join("sub/a.bin").exists());
    let top = m.undo_log().state().redo.unwrap();
    let r = wait(&m, m.undo_log().step(false, top.id, &e.registry, &m).await.unwrap().job_id.unwrap()).await;
    assert_eq!(r.status, JobStatus::Completed, "{r:?}");
    assert_eq!(fs::read(e.root.join("tree/sub/a.bin")).unwrap(), vec![3u8; 300_000]);
}

#[tokio::test(flavor = "multi_thread")]
async fn renames_many_on_the_server() {
    let e = env().await;
    let (_, pid) = connected(&e).await;
    let dir = e.root.join("many");
    fs::create_dir(&dir).unwrap();
    for n in ["a", "b", "c"] {
        fs::write(dir.join(n), n).unwrap();
    }
    let name = |p: &str, n: &str| crate::rename::NewName { path: format!("/many/{p}"), name: n.into() };
    let go = |names| crate::rename::rename_many(e.registry.get(&pid).unwrap(), e.mgr.vfs(&pid).unwrap(), names);
    assert!(go(vec![name("a", "x"), name("b", "c")]).await.is_err());
    assert!(go(vec![name("a", "x"), name("b", "y/z")]).await.is_err());
    assert!(dir.join("a").exists(), "nothing was renamed");
    let r = go(vec![name("a", "b"), name("b", "a"), name("c", "c d.txt")]).await.unwrap();
    assert_eq!((r.renamed.len(), r.failed.len()), (3, 0), "{r:?}");
    assert_eq!(fs::read_to_string(dir.join("a")).unwrap(), "b");
    assert_eq!(fs::read_to_string(dir.join("c d.txt")).unwrap(), "c");
}
