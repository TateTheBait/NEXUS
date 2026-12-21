use super::*;
use crate::providers::local::LocalProvider;
use crate::transfer::{ConflictPolicy, JobStatus, TransferKind, TransferManager};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use zip::write::SimpleFileOptions;

fn make_zip(path: &Path, entries: &[(&str, &[u8], bool)]) {
    let mut w = zip::ZipWriter::new(File::create(path).unwrap());
    for (name, data, deflate) in entries {
        let opts = SimpleFileOptions::default().compression_method(if *deflate { zip::CompressionMethod::Deflated } else { zip::CompressionMethod::Stored });
        if name.ends_with('/') {
            w.add_directory(*name, opts).unwrap();
        } else {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
    }
    w.finish().unwrap();
}

fn manager() -> (ArchiveManager, Arc<ProviderRegistry>) {
    let reg = Arc::new(ProviderRegistry::default());
    reg.register(Arc::new(LocalProvider));
    (ArchiveManager::new(reg.clone()), reg)
}

fn big() -> Vec<u8> {
    (0..300_000u32).map(|i| (i % 97) as u8).collect()
}

#[tokio::test]
async fn browse_listing_and_metadata() {
    let d = tempfile::tempdir().unwrap();
    let z = d.path().join("photos.zip");
    make_zip(&z, &[("top.txt", b"hello", false), ("a/b/deep.bin", &big(), true), ("empty/", b"", false)]);
    let (m, reg) = manager();
    let info = m.open("local", &z.to_string_lossy(), None).await.unwrap();
    assert_eq!(info.name, "photos.zip");
    assert_eq!((info.files, info.total_size, info.skipped_count), (2, 5 + 300_000, 0));
    assert!(info.compressed_size.unwrap() < info.total_size);
    let p = reg.get(&info.provider_id).unwrap();
    let root = p.list_dir("/").await.unwrap();
    let mut names: Vec<_> = root.entries.iter().map(|e| (e.name.clone(), e.kind)).collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(names, [("a".into(), EntryKind::Directory), ("empty".into(), EntryKind::Directory), ("top.txt".into(), EntryKind::File)]);
    assert_eq!(root.parent, None);
    let a = p.list_dir("/a").await.unwrap();
    assert_eq!(a.parent.as_deref(), Some("/"));
    assert_eq!(a.entries[0].name, "b", "implied folder synthesized");
    let deep = p.stat("/a/b/deep.bin").await.unwrap();
    assert_eq!((deep.size, deep.readonly), (Some(300_000), true));
    assert_eq!(p.list_dir("/nope").await.unwrap_err().kind, ErrorKind::NotFound);
    // Read-only.
    assert_eq!(p.create_dir("/", "x").await.unwrap_err().kind, ErrorKind::Unsupported);
    // Opening again reuses the same provider.
    assert_eq!(m.open("local", &z.to_string_lossy(), None).await.unwrap().provider_id, info.provider_id);
}

#[tokio::test]
async fn unsafe_names_are_never_exposed() {
    let d = tempfile::tempdir().unwrap();
    let z = d.path().join("evil.zip");
    make_zip(
        &z,
        &[
            ("../escape.txt", b"x", false),
            ("/absolute.txt", b"x", false),
            ("C:/drive.txt", b"x", false),
            ("a/../../up.txt", b"x", false),
            ("nested/CON.txt", b"x", false),
            ("trailing. ", b"x", false),
            ("ok/fine.txt", b"fine", false),
        ],
    );
    let (m, reg) = manager();
    let info = m.open("local", &z.to_string_lossy(), None).await.unwrap();
    assert_eq!(info.files, 1);
    assert_eq!(info.skipped_count, 6, "{:?}", info.skipped);
    let p = reg.get(&info.provider_id).unwrap();
    let names: Vec<_> = p.list_dir("/").await.unwrap().entries.into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["ok"]);
    assert!(safe_components("a\\..\\b").is_none());
    assert_eq!(safe_components("a//b/").unwrap(), ["a", "b"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn extract_through_the_transfer_queue() {
    let d = tempfile::tempdir().unwrap();
    let z = d.path().join("data.zip");
    let data = big();
    make_zip(&z, &[("folder/x.bin", &data, true), ("folder/sub/y.txt", b"why", false), ("folder/empty/", b"", false)]);
    let (m, _) = manager();
    let m = Arc::new(m);
    let info = m.open("local", &z.to_string_lossy(), None).await.unwrap();
    let out = d.path().join("out");
    fs::create_dir(&out).unwrap();
    let m2 = m.clone();
    let t = TransferManager::new(
        Arc::new(|_| {}),
        2,
        Arc::new(move |id: &str| if id == "local" { Ok(Arc::new(crate::transfer::vfs::LocalFs) as Arc<dyn Vfs>) } else { m2.vfs(id) }),
    );
    let job = t.start(TransferKind::Copy, &info.provider_id, vec!["/folder".into()], "local", &out.to_string_lossy(), ConflictPolicy::Ask).unwrap();
    let snap = loop {
        let s = t.get(job).unwrap();
        if s.status.is_finished() {
            break s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(snap.status, JobStatus::Completed, "{snap:?}");
    assert_eq!(fs::read(out.join("folder/x.bin")).unwrap(), data);
    assert_eq!(fs::read(out.join("folder/sub/y.txt")).unwrap(), b"why");
    assert!(out.join("folder/empty").is_dir());
    // Moving out of an archive must never delete from it: the source is read-only,
    // so the move fails at the "delete source" step and the archive is untouched.
    let out2 = d.path().join("out2");
    fs::create_dir(&out2).unwrap();
    let before = fs::read(&z).unwrap();
    let job = t.start(TransferKind::Move, &info.provider_id, vec!["/folder/sub".into()], "local", &out2.to_string_lossy(), ConflictPolicy::Ask).unwrap();
    let snap = loop {
        let s = t.get(job).unwrap();
        if s.status.is_finished() {
            break s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_ne!(snap.status, JobStatus::Completed, "{snap:?}");
    assert_eq!(fs::read(&z).unwrap(), before);
}

#[tokio::test]
async fn damaged_entries_fail_their_check() {
    let d = tempfile::tempdir().unwrap();
    let z = d.path().join("damaged.zip");
    make_zip(&z, &[("plain.txt", b"0123456789abcdef", false)]);
    // Flip one byte of the stored data (it follows the 30-byte local header + name).
    let mut bytes = fs::read(&z).unwrap();
    let at = 30 + "plain.txt".len() + 3;
    bytes[at] ^= 0x55;
    fs::write(&z, &bytes).unwrap();
    let (m, _) = manager();
    let info = m.open("local", &z.to_string_lossy(), None).await.unwrap();
    let fs_ = m.vfs(&info.provider_id).unwrap();
    let mut out = vec![];
    let err = fs_.open_read("/plain.txt").unwrap().read_to_end(&mut out).unwrap_err();
    assert!(err.to_string().contains("CRC-32"), "{err}");
}

#[test]
fn inflating_past_the_declared_size_is_stopped() {
    let mut r = Checked { inner: Box::new(io::Cursor::new(vec![0u8; 1000])), expected: 10, crc: None, read: 0, hasher: crc32fast::Hasher::new(), name: "bomb".into() };
    let mut out = vec![];
    let err = r.read_to_end(&mut out).unwrap_err();
    assert!(err.to_string().contains("expands beyond"), "{err}");
}

#[tokio::test]
async fn changed_archive_is_not_read() {
    let d = tempfile::tempdir().unwrap();
    let z = d.path().join("changing.zip");
    make_zip(&z, &[("a.txt", b"one", false)]);
    let (m, _) = manager();
    let info = m.open("local", &z.to_string_lossy(), None).await.unwrap();
    std::thread::sleep(Duration::from_millis(20));
    make_zip(&z, &[("a.txt", b"two!", false), ("b.txt", b"more", false)]);
    let err = m.vfs(&info.provider_id).unwrap().open_read("/a.txt").err().unwrap();
    assert!(err.to_string().contains("changed"), "{err}");
    // Opening again picks up the new contents.
    let again = m.open("local", &z.to_string_lossy(), None).await.unwrap();
    assert_eq!(again.files, 2);
}

#[tokio::test]
async fn not_a_zip() {
    let d = tempfile::tempdir().unwrap();
    let z = d.path().join("fake.zip");
    fs::write(&z, b"this is not a zip").unwrap();
    let (m, _) = manager();
    assert_eq!(m.open("local", &z.to_string_lossy(), None).await.unwrap_err().kind, ErrorKind::Unsupported);
    assert_eq!(m.open("sftp:1", "/x.zip", None).await.unwrap_err().kind, ErrorKind::Unsupported);
}

// ---- Other formats -------------------------------------------------------------

async fn extract_all(m: &Arc<ArchiveManager>, pid: &str, from: &str, out: &Path) -> crate::transfer::JobSnapshot {
    let m2 = m.clone();
    let t = TransferManager::new(
        Arc::new(|_| {}),
        2,
        Arc::new(move |id: &str| if id == "local" { Ok(Arc::new(crate::transfer::vfs::LocalFs) as Arc<dyn Vfs>) } else { m2.vfs(id) }),
    );
    let job = t.start(TransferKind::Copy, pid, vec![from.into()], "local", &out.to_string_lossy(), ConflictPolicy::Ask).unwrap();
    loop {
        let s = t.get(job).unwrap();
        if s.status.is_finished() {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn tar_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut b = tar::Builder::new(vec![]);
    for (name, data) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_mtime(1_700_000_000);
        h.set_entry_type(tar::EntryType::Regular);
        // set_path refuses "..", so unsafe names are written into the raw header.
        let raw = &mut h.as_old_mut().name;
        raw[..name.len()].copy_from_slice(name.as_bytes());
        h.set_cksum();
        b.append(&h, *data).unwrap();
    }
    let mut link = tar::Header::new_gnu();
    link.set_entry_type(tar::EntryType::Symlink);
    link.set_size(0);
    link.set_path("evil-link").unwrap();
    link.set_link_name("C:/Windows").unwrap();
    link.set_cksum();
    b.append(&link, io::empty()).unwrap();
    b.into_inner().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn tar_gz_lists_safely_and_extracts() {
    let d = tempfile::tempdir().unwrap();
    let data = big();
    let tar = tar_bytes(&[("pkg/a.bin", &data), ("pkg/sub/b.txt", b"bee"), ("../escape.txt", b"no")]);
    let z = d.path().join("pkg.tar.gz");
    let mut enc = flate2::write::GzEncoder::new(File::create(&z).unwrap(), flate2::Compression::default());
    enc.write_all(&tar).unwrap();
    enc.finish().unwrap();
    let (m, reg) = manager();
    let m = Arc::new(m);
    let info = m.open("local", &z.to_string_lossy(), None).await.unwrap();
    assert_eq!((info.format.as_str(), info.files, info.skipped_count, info.unpacks_to_temp), ("TAR.GZ", 2, 2, true), "{:?}", info.skipped);
    assert_eq!(info.compressed_size, None);
    let p = reg.get(&info.provider_id).unwrap();
    assert_eq!(p.stat("/pkg/a.bin").await.unwrap().modified, Some(1_700_000_000_000));
    let out = d.path().join("out");
    fs::create_dir(&out).unwrap();
    let snap = extract_all(&m, &info.provider_id, "/pkg", &out).await;
    assert_eq!(snap.status, JobStatus::Completed, "{snap:?}");
    assert_eq!(fs::read(out.join("pkg/a.bin")).unwrap(), data);
    assert_eq!(fs::read(out.join("pkg/sub/b.txt")).unwrap(), b"bee");
    assert!(!d.path().join("escape.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_tar_bz2_xz_zst() {
    let d = tempfile::tempdir().unwrap();
    let tar = tar_bytes(&[("x/one.txt", b"one")]);
    let write = |name: &str, bytes: Vec<u8>| {
        let p = d.path().join(name);
        fs::write(&p, bytes).unwrap();
        p
    };
    let mut bz = bzip2::write::BzEncoder::new(vec![], bzip2::Compression::default());
    bz.write_all(&tar).unwrap();
    let mut xz = lzma_rust2::XzWriter::new(vec![], lzma_rust2::XzOptions::default()).unwrap();
    xz.write_all(&tar).unwrap();
    let files = [
        write("a.tar", tar.clone()),
        write("b.tar.bz2", bz.finish().unwrap()),
        write("c.txz", xz.finish().unwrap()),
        write("d.tar.zst", zstd::encode_all(&tar[..], 3).unwrap()),
    ];
    let (m, _) = manager();
    let m = Arc::new(m);
    for (i, f) in files.iter().enumerate() {
        let info = m.open("local", &f.to_string_lossy(), None).await.unwrap();
        assert_eq!(info.files, 1, "{f:?}");
        let out = d.path().join(format!("out{i}"));
        fs::create_dir(&out).unwrap();
        let snap = extract_all(&m, &info.provider_id, "/x", &out).await;
        assert_eq!(snap.status, JobStatus::Completed, "{f:?} {snap:?}");
        assert_eq!(fs::read(out.join("x/one.txt")).unwrap(), b"one");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn single_gz_file() {
    let d = tempfile::tempdir().unwrap();
    let z = d.path().join("log.txt.gz");
    let data = big();
    let mut enc = flate2::write::GzEncoder::new(File::create(&z).unwrap(), flate2::Compression::default());
    enc.write_all(&data).unwrap();
    enc.finish().unwrap();
    let (m, reg) = manager();
    let m = Arc::new(m);
    let info = m.open("local", &z.to_string_lossy(), None).await.unwrap();
    let p = reg.get(&info.provider_id).unwrap();
    let e = p.stat("/log.txt").await.unwrap();
    assert_eq!(e.size, Some(data.len() as u64));
    let out = d.path().join("out");
    fs::create_dir(&out).unwrap();
    assert_eq!(extract_all(&m, &info.provider_id, "/log.txt", &out).await.status, JobStatus::Completed);
    assert_eq!(fs::read(out.join("log.txt")).unwrap(), data);
}

#[tokio::test(flavor = "multi_thread")]
async fn seven_zip() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    fs::create_dir_all(src.join("inner")).unwrap();
    let data = big();
    fs::write(src.join("inner/big.bin"), &data).unwrap();
    fs::write(src.join("top.txt"), b"top").unwrap();
    let z = d.path().join("bundle.7z");
    sevenz_rust2::compress_to_path(&src, &z).unwrap();
    let (m, reg) = manager();
    let m = Arc::new(m);
    let info = m.open("local", &z.to_string_lossy(), None).await.unwrap();
    assert_eq!((info.format.as_str(), info.files), ("7z", 2));
    let p = reg.get(&info.provider_id).unwrap();
    let names: Vec<_> = p.list_dir("/").await.unwrap().entries.into_iter().map(|e| e.name).collect();
    assert!(names.contains(&"inner".to_string()) && names.contains(&"top.txt".to_string()), "{names:?}");
    let out = d.path().join("out");
    fs::create_dir(&out).unwrap();
    assert_eq!(extract_all(&m, &info.provider_id, "/inner", &out).await.status, JobStatus::Completed);
    assert_eq!(fs::read(out.join("inner/big.bin")).unwrap(), data);
}

#[tokio::test(flavor = "multi_thread")]
async fn rar_fixture() {
    // tests/fixtures/sample.rar: a solid RAR5 archive made with WinRAR
    // (hello.txt, docs/deep/data.txt = "0123456789" × 3000).
    let d = tempfile::tempdir().unwrap();
    let z = d.path().join("sample.rar");
    fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.rar"), &z).unwrap();
    let (m, reg) = manager();
    let m = Arc::new(m);
    let info = m.open("local", &z.to_string_lossy(), None).await.unwrap();
    assert_eq!((info.format.as_str(), info.files, info.total_size), ("RAR", 2, 14 + 30_000));
    let p = reg.get(&info.provider_id).unwrap();
    assert_eq!(p.stat("/docs/deep/data.txt").await.unwrap().size, Some(30_000));
    let out = d.path().join("out");
    fs::create_dir(&out).unwrap();
    let snap = extract_all(&m, &info.provider_id, "/docs", &out).await;
    assert_eq!(snap.status, JobStatus::Completed, "{snap:?}");
    assert_eq!(fs::read_to_string(out.join("docs/deep/data.txt")).unwrap(), "0123456789".repeat(3000));
    // The temporary folder goes away with the archive.
    let cache = m.open.lock().unwrap().values().next().unwrap().cache_root.clone();
    assert!(cache.exists());
    drop(p);
    m.open.lock().unwrap().clear();
    reg.remove(&info.provider_id);
    assert!(!cache.exists());
}

#[test]
fn formats_by_name() {
    for (n, f) in [("a.ZIP", Format::Zip), ("a.tar.gz", Format::TarGz), ("a.tgz", Format::TarGz), ("a.gz", Format::Gz), ("a.7z", Format::SevenZ), ("a.tar.zst", Format::TarZst), ("x.rar", Format::Rar), ("x.tbz2", Format::TarBz2)] {
        assert_eq!(Format::detect(n), Some(f), "{n}");
    }
    assert_eq!(Format::detect("a.txt"), None);
}

// ---- Passwords ------------------------------------------------------------

fn fixture(d: &Path, name: &str) -> String {
    let p = d.join(name);
    fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name), &p).unwrap();
    p.to_string_lossy().into_owned()
}

fn read_all(m: &ArchiveManager, pid: &str, path: &str) -> io::Result<Vec<u8>> {
    let mut v = vec![];
    m.vfs(pid).unwrap().open_read(path)?.read_to_end(&mut v)?;
    Ok(v)
}

fn pw(s: &str) -> Zeroizing<String> {
    Zeroizing::new(s.to_string())
}

#[test]
fn zipcrypto_keys_match_the_appnote() {
    // Decrypting with the wrong keys must not round-trip; the right ones must.
    let mut enc = ZipKeys::new(b"secret");
    let plain = b"The quick brown fox";
    // Encrypt: c = p ^ keystream, keys updated with the plain byte.
    let cipher: Vec<u8> = plain
        .iter()
        .map(|&p| {
            let t = (enc.0[2] | 2) & 0xffff;
            let c = p ^ (t.wrapping_mul(t ^ 1) >> 8) as u8;
            enc.update(p);
            c
        })
        .collect();
    let mut dec = ZipKeys::new(b"secret");
    assert_eq!(cipher.iter().map(|&c| dec.decrypt(c)).collect::<Vec<_>>(), plain);
    let mut wrong = ZipKeys::new(b"Secret");
    assert_ne!(cipher.iter().map(|&c| wrong.decrypt(c)).collect::<Vec<_>>(), plain);
}

#[tokio::test(flavor = "multi_thread")]
async fn classic_zip_encryption_needs_the_right_password() {
    // tests/fixtures/zipcrypto.zip, made with 7-Zip: plain.txt (not encrypted);
    // hello.txt (ZipCrypto, stored) and big.txt (ZipCrypto, deflate), password "nexus pw".
    let d = tempfile::tempdir().unwrap();
    let z = fixture(d.path(), "zipcrypto.zip");
    let (m, _) = manager();
    let info = m.open("local", &z, None).await.unwrap();
    assert_eq!((info.files, info.encrypted_files, info.password_set), (3, 2, false));
    let pid = info.provider_id.clone();

    // Unencrypted files read as before; encrypted ones ask for the password.
    assert_eq!(read_all(&m, &pid, "/plain.txt").unwrap(), b"not secret\n");
    let e = read_all(&m, &pid, "/hello.txt").unwrap_err();
    assert_eq!(io_to_nexus(e, "read", &pid).kind, ErrorKind::PasswordRequired);

    // A wrong password is refused and not kept.
    let e = m.unlock(&pid, pw("nexus PW")).unwrap_err();
    assert_eq!(e.kind, ErrorKind::PasswordRequired);
    assert!(e.message.contains("wrong"));
    assert!(!e.message.contains("nexus"), "the password must never appear in messages");
    assert!(!m.list()[0].password_set);

    // The right one unlocks every encrypted file, CRC-checked.
    assert!(m.unlock(&pid, pw("nexus pw")).unwrap().password_set);
    assert_eq!(read_all(&m, &pid, "/hello.txt").unwrap(), b"hello encrypted\n");
    let big = read_all(&m, &pid, "/big.txt").unwrap();
    // (written on Windows, so lines end in CRLF)
    let want: String = (0..20_000).map(|i| format!("line {i} of a compressible text file\r\n")).collect();
    assert_eq!(big, want.as_bytes());

    // Locking forgets it again.
    assert!(!m.lock(&pid).unwrap().password_set);
    assert!(read_all(&m, &pid, "/hello.txt").is_err());
}

fn big_lf() -> Vec<u8> {
    (0..20_000).map(|i| format!("line {i} of a compressible text file\n")).collect::<String>().into_bytes()
}

#[tokio::test(flavor = "multi_thread")]
async fn aes_zip_needs_the_right_password() {
    // tests/fixtures/aes-mixed.zip, made with 7-Zip (-mem=AES256), password "nexus pw":
    // hello.txt (stored) and big.txt (deflate).
    let d = tempfile::tempdir().unwrap();
    let (m, _) = manager();
    let info = m.open("local", &fixture(d.path(), "aes-mixed.zip"), None).await.unwrap();
    assert_eq!((info.files, info.encrypted_files), (2, 2));
    let pid = info.provider_id.clone();
    assert_eq!(io_to_nexus(read_all(&m, &pid, "/hello.txt").unwrap_err(), "read", &pid).kind, ErrorKind::PasswordRequired);

    let e = m.unlock(&pid, pw("nexus PW")).unwrap_err();
    assert_eq!(e.kind, ErrorKind::PasswordRequired);
    assert!(e.message.contains("wrong") && !e.message.contains("nexus"), "{}", e.message);

    assert!(m.unlock(&pid, pw("nexus pw")).unwrap().password_set);
    assert_eq!(read_all(&m, &pid, "/hello.txt").unwrap(), b"hello aes\n");
    assert_eq!(read_all(&m, &pid, "/big.txt").unwrap(), big_lf());

    // AES-128 too.
    let info = m.open("local", &fixture(d.path(), "aes128.zip"), None).await.unwrap();
    m.unlock(&info.provider_id, pw("nexus pw")).unwrap();
    assert_eq!(read_all(&m, &info.provider_id, "/hello.txt").unwrap(), b"hello aes\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn tampered_aes_zip_fails_its_authentication_check() {
    let d = tempfile::tempdir().unwrap();
    let z = fixture(d.path(), "aes-mixed.zip");
    // Flip one encrypted byte in the middle of big.txt's data (well past every header).
    let mut bytes = fs::read(&z).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0x40;
    fs::write(&z, bytes).unwrap();
    let (m, _) = manager();
    let info = m.open("local", &z, None).await.unwrap();
    let pid = info.provider_id.clone();
    // hello.txt (the smallest) is intact, so the password is accepted...
    m.unlock(&pid, pw("nexus pw")).unwrap();
    // ...but the damaged file never reads as if it were fine.
    let e = read_all(&m, &pid, "/big.txt").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn encrypted_7z_files() {
    // tests/fixtures/encrypted-files.7z: 7-Zip, AES-256, file list not encrypted, password "nexus pw".
    let d = tempfile::tempdir().unwrap();
    let (m, _) = manager();
    let info = m.open("local", &fixture(d.path(), "encrypted-files.7z"), None).await.unwrap();
    assert_eq!((info.files, info.encrypted_files, info.password_set), (2, 2, false));
    let pid = info.provider_id.clone();
    assert_eq!(io_to_nexus(read_all(&m, &pid, "/hello.txt").unwrap_err(), "read", &pid).kind, ErrorKind::PasswordRequired);
    let e = m.unlock(&pid, pw("wrong")).unwrap_err();
    assert_eq!(e.kind, ErrorKind::PasswordRequired);
    assert!(!m.list().iter().find(|a| a.provider_id == pid).unwrap().password_set);
    m.unlock(&pid, pw("nexus pw")).unwrap();
    assert_eq!(read_all(&m, &pid, "/hello.txt").unwrap(), b"hello aes\n");
    assert_eq!(read_all(&m, &pid, "/big.txt").unwrap(), big_lf());
}

#[tokio::test(flavor = "multi_thread")]
async fn encrypted_7z_file_list() {
    // tests/fixtures/encrypted-list.7z: 7-Zip -mhe=on (the file list is encrypted too).
    let d = tempfile::tempdir().unwrap();
    let z = fixture(d.path(), "encrypted-list.7z");
    let (m, _) = manager();
    let e = m.open("local", &z, None).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::PasswordRequired, "{}", e.message);
    let e = m.open("local", &z, Some(pw("wrong"))).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::PasswordRequired);
    assert!(e.message.contains("wrong"));
    let info = m.open("local", &z, Some(pw("nexus pw"))).await.unwrap();
    assert!(info.password_set);
    assert_eq!(info.files, 2);
    assert_eq!(read_all(&m, &info.provider_id, "/big.txt").unwrap(), big_lf());
}

#[tokio::test(flavor = "multi_thread")]
async fn rar_with_encrypted_files() {
    // tests/fixtures/crypted.rar from the unrar crate's test data (MIT/Apache-2.0):
    // .gitignore = "target\nCargo.lock\n", password "unrar".
    let d = tempfile::tempdir().unwrap();
    let (m, _) = manager();
    let info = m.open("local", &fixture(d.path(), "crypted.rar"), None).await.unwrap();
    assert_eq!(info.encrypted_files, 1);
    let pid = info.provider_id.clone();
    let e = io_to_nexus(read_all(&m, &pid, "/.gitignore").unwrap_err(), "read", &pid);
    assert_eq!(e.kind, ErrorKind::PasswordRequired);
    assert_eq!(m.unlock(&pid, pw("wrong")).unwrap_err().kind, ErrorKind::PasswordRequired);
    assert!(m.unlock(&pid, pw("unrar")).unwrap().password_set);
    assert_eq!(read_all(&m, &pid, "/.gitignore").unwrap(), b"target\nCargo.lock\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn rar_with_encrypted_file_list() {
    // tests/fixtures/encrypted-list.rar (unrar crate's comment-hpw-password.rar): the
    // file list itself is encrypted, password "password".
    let d = tempfile::tempdir().unwrap();
    let z = fixture(d.path(), "encrypted-list.rar");
    let (m, _) = manager();
    let e = m.open("local", &z, None).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::PasswordRequired);
    let info = m.open("local", &z, Some(pw("password"))).await.unwrap();
    assert!(info.password_set);
    assert_eq!(read_all(&m, &info.provider_id, "/.gitignore").unwrap(), b"target\nCargo.lock\n");
}
