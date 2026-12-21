//! File checksums (MD5, SHA-1, SHA-256, SHA-512) for any provider, computed in
//! one pass over the file. Used to check a download or a copy against a
//! published hash. MD5 and SHA-1 are offered only for comparing with
//! published values; they are not secure against deliberate tampering.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::transfer::vfs::{VKind, Vfs};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Algo {
    Md5,
    Sha1,
    Sha256,
    Sha512,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Checksum {
    pub algo: Algo,
    /// Lower-case hexadecimal.
    pub hex: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecksumResult {
    pub size: u64,
    pub sums: Vec<Checksum>,
}

enum Hasher {
    Md5(md5::Context),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha512(sha2::Sha512),
}

impl Hasher {
    fn new(a: Algo) -> Self {
        use sha2::Digest;
        match a {
            Algo::Md5 => Hasher::Md5(md5::Context::new()),
            Algo::Sha1 => Hasher::Sha1(<sha1::Sha1 as sha1::Digest>::new()),
            Algo::Sha256 => Hasher::Sha256(sha2::Sha256::new()),
            Algo::Sha512 => Hasher::Sha512(sha2::Sha512::new()),
        }
    }
    fn update(&mut self, data: &[u8]) {
        match self {
            Hasher::Md5(c) => c.consume(data),
            Hasher::Sha1(h) => sha1::Digest::update(h, data),
            Hasher::Sha256(h) => sha2::Digest::update(h, data),
            Hasher::Sha512(h) => sha2::Digest::update(h, data),
        }
    }
    fn hex(self) -> String {
        fn hex(b: &[u8]) -> String {
            b.iter().map(|x| format!("{x:02x}")).collect()
        }
        match self {
            Hasher::Md5(c) => format!("{:x}", c.finalize()),
            Hasher::Sha1(h) => hex(&sha1::Digest::finalize(h)),
            Hasher::Sha256(h) => hex(&sha2::Digest::finalize(h)),
            Hasher::Sha512(h) => hex(&sha2::Digest::finalize(h)),
        }
    }
}

const BUF: usize = 1 << 20;

/// Hash one file with every algorithm asked for. `progress(read, total)` is called
/// at most every 100 ms. Returns a Cancelled error if `cancel` is set.
pub fn compute(fs: &dyn Vfs, path: &str, algos: &[Algo], cancel: &AtomicBool, mut progress: impl FnMut(u64, u64)) -> NexusResult<ChecksumResult> {
    let err = |kind, msg: &str| NexusError::new(kind, msg).op("checksum").provider(fs.provider_id());
    let mut algos: Vec<Algo> = algos.to_vec();
    algos.dedup();
    if algos.is_empty() {
        return Err(err(ErrorKind::InvalidPath, "Pick at least one kind of checksum."));
    }
    let st = fs.lstat(path).map_err(|e| err(ErrorKind::Io, "The file could not be read.").with_detail(e.to_string()))?;
    let st = st.ok_or_else(|| err(ErrorKind::NotFound, "The file no longer exists."))?;
    if st.kind != VKind::File {
        return Err(err(ErrorKind::Unsupported, "Checksums are for files. Links and folders are not followed."));
    }
    let mut r = fs.open_read(path).map_err(|e| err(ErrorKind::Io, "The file could not be opened.").with_detail(e.to_string()))?;
    let mut hashers: Vec<(Algo, Hasher)> = algos.iter().map(|&a| (a, Hasher::new(a))).collect();
    let mut buf = vec![0u8; BUF];
    let mut read = 0u64;
    let mut last = Instant::now();
    progress(0, st.size);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(err(ErrorKind::Cancelled, "Stopped."));
        }
        let n = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(err(ErrorKind::Io, "Reading the file failed part-way.").with_detail(e.to_string())),
        };
        for (_, h) in hashers.iter_mut() {
            h.update(&buf[..n]);
        }
        read += n as u64;
        if last.elapsed() >= Duration::from_millis(100) {
            progress(read, st.size.max(read));
            last = Instant::now();
        }
    }
    progress(read, read);
    Ok(ChecksumResult { size: read, sums: hashers.into_iter().map(|(algo, h)| Checksum { algo, hex: h.hex() }).collect() })
}

/// Running checksum jobs, so the UI can stop one.
#[derive(Default)]
pub struct Checksums {
    running: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl Checksums {
    pub fn begin(&self, token: &str) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        self.running.lock().unwrap().insert(token.to_owned(), flag.clone());
        flag
    }
    pub fn end(&self, token: &str) {
        self.running.lock().unwrap().remove(token);
    }
    pub fn cancel(&self, token: &str) {
        if let Some(f) = self.running.lock().unwrap().get(token) {
            f.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::vfs::LocalFs;

    #[test]
    fn known_vectors_in_one_pass() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("abc.txt");
        std::fs::write(&p, b"abc").unwrap();
        let path = p.to_string_lossy().into_owned();
        let mut calls = 0;
        let r = compute(&LocalFs, &path, &[Algo::Md5, Algo::Sha1, Algo::Sha256, Algo::Sha512], &AtomicBool::new(false), |_, _| calls += 1).unwrap();
        assert_eq!(r.size, 3);
        let get = |a| r.sums.iter().find(|s| s.algo == a).unwrap().hex.clone();
        assert_eq!(get(Algo::Md5), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(get(Algo::Sha1), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(get(Algo::Sha256), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(get(Algo::Sha512).starts_with("ddaf35a193617aba"));
        assert!(calls >= 2);
    }

    #[test]
    fn large_file_matches_and_can_stop() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("big.bin");
        let data: Vec<u8> = (0..(3 * BUF + 17)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&p, &data).unwrap();
        let path = p.to_string_lossy().into_owned();
        let r = compute(&LocalFs, &path, &[Algo::Sha256], &AtomicBool::new(false), |_, _| {}).unwrap();
        use sha2::Digest;
        let want: String = sha2::Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(r.sums[0].hex, want);
        let e = compute(&LocalFs, &path, &[Algo::Sha256], &AtomicBool::new(true), |_, _| {}).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Cancelled);
    }

    #[test]
    fn refuses_folders_missing_files_and_no_algorithms() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_string_lossy().into_owned();
        assert_eq!(compute(&LocalFs, &dir, &[Algo::Md5], &AtomicBool::new(false), |_, _| {}).unwrap_err().kind, ErrorKind::Unsupported);
        let gone = d.path().join("nope").to_string_lossy().into_owned();
        assert_eq!(compute(&LocalFs, &gone, &[Algo::Md5], &AtomicBool::new(false), |_, _| {}).unwrap_err().kind, ErrorKind::NotFound);
        assert!(compute(&LocalFs, &dir, &[], &AtomicBool::new(false), |_, _| {}).is_err());
    }
}
