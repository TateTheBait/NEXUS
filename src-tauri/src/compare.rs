//! Folder comparison: walk two folders (on any providers) side by side and
//! report, for every relative path, whether it exists on one side only, is the
//! same on both, or differs (and which side is newer).
//!
//! "Same" means same size and modification times within the tolerance (FAT
//! and many servers store times to the second or 2 s). With content checking
//! on, files of the same size are compared byte by byte instead, so a copy
//! with a different time but identical bytes counts as the same.
//! Links and special files are listed as "skipped", never followed.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::transfer::vfs::{VKind, VStat, Vfs};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Times closer than this count as equal.
pub const TIME_TOLERANCE_MS: i64 = 2_000;
const MAX_ROWS: usize = 500_000;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompareOptions {
    /// Compare same-size files byte by byte.
    #[serde(default)]
    pub content: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Diff {
    Same,
    LeftOnly,
    RightOnly,
    LeftNewer,
    RightNewer,
    /// Same time (or no times) but different size or bytes.
    Different,
    /// A file on one side, a folder on the other.
    KindMismatch,
    /// A link or special file: not compared.
    Skipped,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Side {
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompareRow {
    /// Relative path, `/`-separated.
    pub rel: String,
    pub diff: Diff,
    pub left: Option<Side>,
    pub right: Option<Side>,
    /// Why, when it isn't obvious (e.g. "same size, different bytes").
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CompareStatus {
    Running,
    Done,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompareUpdate {
    pub id: u64,
    pub status: CompareStatus,
    pub folders: u64,
    pub files: u64,
    pub bytes_compared: u64,
    pub unreadable: Vec<String>,
    pub current: Option<String>,
    pub elapsed_ms: u64,
    pub error: Option<NexusError>,
    /// Rows from `from` on (all of them once done).
    pub total: usize,
    pub rows: Vec<CompareRow>,
}

struct Job {
    started: Instant,
    cancel: AtomicBool,
    folders: AtomicU64,
    files: AtomicU64,
    bytes: AtomicU64,
    unreadable: Mutex<Vec<String>>,
    current: Mutex<Option<String>>,
    state: Mutex<(CompareStatus, Option<NexusError>, Option<u64>)>,
    rows: Mutex<Vec<CompareRow>>,
}

pub struct CompareManager {
    jobs: Mutex<HashMap<u64, Arc<Job>>>,
    next: AtomicU64,
}

impl Default for CompareManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Windows names (this PC, shares) compare without regard to case.
pub fn case_insensitive(provider_id: &str) -> bool {
    provider_id == "local" || provider_id.starts_with("smb:")
}

fn side(st: &VStat) -> Side {
    Side { is_dir: st.kind == VKind::Dir, size: (st.kind == VKind::File).then_some(st.size), modified: st.modified }
}

impl CompareManager {
    pub fn new() -> Self {
        let first = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1).max(1);
        Self { jobs: Mutex::new(HashMap::new()), next: AtomicU64::new(first) }
    }

    pub fn start(&self, left: Arc<dyn Vfs>, left_root: String, right: Arc<dyn Vfs>, right_root: String, opts: CompareOptions) -> NexusResult<u64> {
        let check = |fs: &dyn Vfs, root: &str| -> NexusResult<String> {
            let root = fs.normalize(root).map_err(|e| NexusError::new(ErrorKind::InvalidPath, e.to_string()).op("compare"))?;
            match fs.lstat(&root) {
                Ok(Some(st)) if st.kind == VKind::Dir => Ok(root),
                Ok(_) => Err(NexusError::new(ErrorKind::NotFound, format!("\"{root}\" is not a folder that exists.")).op("compare")),
                Err(e) => Err(NexusError::from_io(&e, &root).op("compare")),
            }
        };
        let lr = check(left.as_ref(), &left_root)?;
        let rr = check(right.as_ref(), &right_root)?;
        if left.provider_id() == right.provider_id() && (left.is_within(&lr, &rr) || left.is_within(&rr, &lr)) {
            return Err(NexusError::new(ErrorKind::InvalidPath, "Choose two separate folders: one is inside the other.").op("compare"));
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let job = Arc::new(Job {
            started: Instant::now(),
            cancel: AtomicBool::new(false),
            folders: AtomicU64::new(0),
            files: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            unreadable: Mutex::new(vec![]),
            current: Mutex::new(None),
            state: Mutex::new((CompareStatus::Running, None, None)),
            rows: Mutex::new(vec![]),
        });
        self.jobs.lock().unwrap().insert(id, job.clone());
        let ci = case_insensitive(left.provider_id()) || case_insensitive(right.provider_id());
        std::thread::Builder::new()
            .name(format!("nexus-compare-{id}"))
            .spawn(move || {
                let w = Walker { job: &job, left: left.as_ref(), right: right.as_ref(), ci, content: opts.content };
                w.dir(&lr, &rr, "");
                let elapsed = job.started.elapsed().as_millis() as u64;
                let mut st = job.state.lock().unwrap();
                st.0 = if job.cancel.load(Ordering::Relaxed) { CompareStatus::Cancelled } else { CompareStatus::Done };
                st.2 = Some(elapsed);
                *job.current.lock().unwrap() = None;
            })
            .map_err(|e| NexusError::new(ErrorKind::Internal, format!("Couldn't start comparing: {e}")).op("compare"))?;
        Ok(id)
    }

    fn get(&self, id: u64) -> NexusResult<Arc<Job>> {
        self.jobs.lock().unwrap().get(&id).cloned().ok_or_else(|| NexusError::new(ErrorKind::NotFound, "This comparison is no longer available. Compare again.").op("compare"))
    }

    pub fn update(&self, id: u64, from: usize) -> NexusResult<CompareUpdate> {
        let j = self.get(id)?;
        let (status, error, finished) = j.state.lock().unwrap().clone();
        let (total, rows) = {
            let rows = j.rows.lock().unwrap();
            (rows.len(), rows.get(from.min(rows.len())..).unwrap_or_default().to_vec())
        };
        Ok(CompareUpdate {
            id,
            status,
            folders: j.folders.load(Ordering::Relaxed),
            files: j.files.load(Ordering::Relaxed),
            bytes_compared: j.bytes.load(Ordering::Relaxed),
            unreadable: { let u = j.unreadable.lock().unwrap().clone(); u },
            current: { let c = j.current.lock().unwrap().clone(); c },
            elapsed_ms: finished.unwrap_or_else(|| j.started.elapsed().as_millis() as u64),
            error,
            total,
            rows,
        })
    }

    pub fn cancel(&self, id: u64) -> NexusResult<()> {
        self.get(id)?.cancel.store(true, Ordering::Relaxed);
        Ok(())
    }

    pub fn close(&self, id: u64) {
        if let Some(j) = self.jobs.lock().unwrap().remove(&id) {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Run a comparison to the end on this thread (scheduled sync uses this).
    pub fn compare_now(left: &dyn Vfs, left_root: &str, right: &dyn Vfs, right_root: &str, opts: &CompareOptions, cancel: &AtomicBool) -> Result<Vec<CompareRow>, Vec<String>> {
        let job = Job {
            started: Instant::now(),
            cancel: AtomicBool::new(cancel.load(Ordering::Relaxed)),
            folders: AtomicU64::new(0),
            files: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            unreadable: Mutex::new(vec![]),
            current: Mutex::new(None),
            state: Mutex::new((CompareStatus::Running, None, None)),
            rows: Mutex::new(vec![]),
        };
        let ci = case_insensitive(left.provider_id()) || case_insensitive(right.provider_id());
        Walker { job: &job, left, right, ci, content: opts.content }.dir(left_root, right_root, "");
        let unreadable = job.unreadable.into_inner().unwrap();
        if unreadable.is_empty() {
            Ok(job.rows.into_inner().unwrap())
        } else {
            Err(unreadable)
        }
    }
}

struct Walker<'a> {
    job: &'a Job,
    left: &'a dyn Vfs,
    right: &'a dyn Vfs,
    ci: bool,
    content: bool,
}

impl Walker<'_> {
    fn cancelled(&self) -> bool {
        self.job.cancel.load(Ordering::Relaxed)
    }

    fn push(&self, row: CompareRow) {
        let mut rows = self.job.rows.lock().unwrap();
        if rows.len() < MAX_ROWS {
            rows.push(row);
        }
    }

    fn list(&self, fs: &dyn Vfs, dir: &str) -> Option<Vec<(String, VStat)>> {
        match fs.list(dir) {
            Ok(v) => Some(v),
            Err(e) => {
                let mut u = self.job.unreadable.lock().unwrap();
                if u.len() < 200 {
                    u.push(format!("{dir}: {e}"));
                }
                None
            }
        }
    }

    /// Pair the entries of two listings by name (case-insensitively when either
    /// side is Windows, unless that would merge two different names on one side).
    fn pair(&self, l: Vec<(String, VStat)>, r: Vec<(String, VStat)>) -> BTreeMap<String, (Option<(String, VStat)>, Option<(String, VStat)>)> {
        let key = |n: &str| if self.ci { n.to_lowercase() } else { n.to_string() };
        let collides = |v: &[(String, VStat)]| {
            let mut seen = std::collections::HashSet::new();
            v.iter().any(|(n, _)| !seen.insert(key(n)))
        };
        let exact = self.ci && (collides(&l) || collides(&r));
        let k = |n: &str| if exact { n.to_string() } else { key(n) };
        let mut m: BTreeMap<String, (Option<(String, VStat)>, Option<(String, VStat)>)> = BTreeMap::new();
        for e in l {
            let key = k(&e.0);
            m.entry(key).or_default().0 = Some(e);
        }
        for e in r {
            let key = k(&e.0);
            m.entry(key).or_default().1 = Some(e);
        }
        m
    }

    fn dir(&self, lp: &str, rp: &str, rel: &str) {
        if self.cancelled() {
            return;
        }
        self.job.folders.fetch_add(1, Ordering::Relaxed);
        *self.job.current.lock().unwrap() = Some(if rel.is_empty() { "/".into() } else { rel.to_string() });
        let (Some(l), Some(r)) = (self.list(self.left, lp), self.list(self.right, rp)) else { return };
        for (_, (le, re)) in self.pair(l, r) {
            if self.cancelled() {
                return;
            }
            let name = le.as_ref().or(re.as_ref()).map(|e| e.0.clone()).unwrap_or_default();
            let rel_child = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            let (ls, rs) = (le.as_ref().map(|e| side(&e.1)), re.as_ref().map(|e| side(&e.1)));
            let row = |diff, note: Option<String>| CompareRow { rel: rel_child.clone(), diff, left: ls.clone(), right: rs.clone(), note };
            match (&le, &re) {
                (Some((ln, l)), Some((rn, r))) => {
                    let special = |s: &VStat| matches!(s.kind, VKind::Link | VKind::Other);
                    if special(l) || special(r) {
                        self.push(row(Diff::Skipped, Some("Links and special files are not compared.".into())));
                    } else if l.kind == VKind::Dir && r.kind == VKind::Dir {
                        self.dir(&self.left.join(lp, ln), &self.right.join(rp, rn), &rel_child);
                    } else if l.kind != r.kind {
                        self.push(row(Diff::KindMismatch, Some("A file on one side and a folder on the other.".into())));
                    } else {
                        self.job.files.fetch_add(1, Ordering::Relaxed);
                        let (d, note) = self.files(&self.left.join(lp, ln), l, &self.right.join(rp, rn), r);
                        self.push(row(d, note));
                    }
                }
                (Some((_, l)), None) => {
                    if l.kind == VKind::File {
                        self.job.files.fetch_add(1, Ordering::Relaxed);
                    }
                    self.push(row(if matches!(l.kind, VKind::Link | VKind::Other) { Diff::Skipped } else { Diff::LeftOnly }, None));
                }
                (None, Some((_, r))) => {
                    if r.kind == VKind::File {
                        self.job.files.fetch_add(1, Ordering::Relaxed);
                    }
                    self.push(row(if matches!(r.kind, VKind::Link | VKind::Other) { Diff::Skipped } else { Diff::RightOnly }, None));
                }
                (None, None) => {}
            }
        }
    }

    fn newer(l: &VStat, r: &VStat) -> Option<Diff> {
        match (l.modified, r.modified) {
            (Some(a), Some(b)) if (a - b).abs() > TIME_TOLERANCE_MS => Some(if a > b { Diff::LeftNewer } else { Diff::RightNewer }),
            _ => None,
        }
    }

    fn files(&self, lp: &str, l: &VStat, rp: &str, r: &VStat) -> (Diff, Option<String>) {
        if l.size != r.size {
            return (Self::newer(l, r).unwrap_or(Diff::Different), Some("Different sizes.".into()));
        }
        if !self.content {
            return match Self::newer(l, r) {
                Some(d) => (d, Some("Same size, different times.".into())),
                None => (Diff::Same, None),
            };
        }
        *self.job.current.lock().unwrap() = Some(lp.to_string());
        match self.same_bytes(lp, rp) {
            Ok(true) => (Diff::Same, Self::newer(l, r).map(|_| "Same bytes; only the times differ.".to_string())),
            Ok(false) => (Self::newer(l, r).unwrap_or(Diff::Different), Some("Same size, different bytes.".into())),
            Err(e) => (Self::newer(l, r).unwrap_or(Diff::Different), Some(format!("Couldn't compare the bytes: {e}"))),
        }
    }

    fn same_bytes(&self, lp: &str, rp: &str) -> std::io::Result<bool> {
        let mut a = self.left.open_read(lp)?;
        let mut b = self.right.open_read(rp)?;
        let (mut ba, mut bb) = (vec![0u8; 256 * 1024], vec![0u8; 256 * 1024]);
        loop {
            if self.cancelled() {
                return Err(std::io::Error::other("cancelled"));
            }
            let n = read_full(&mut a, &mut ba)?;
            let m = read_full(&mut b, &mut bb)?;
            if n != m || ba[..n] != bb[..m] {
                return Ok(false);
            }
            if n == 0 {
                return Ok(true);
            }
            self.job.bytes.fetch_add(n as u64, Ordering::Relaxed);
        }
    }
}

/// Fill `buf` as far as the stream allows (reads may return short).
fn read_full(r: &mut dyn Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::vfs::LocalFs;
    use std::fs;
    use std::time::Duration;

    fn set_time(p: &std::path::Path, secs_ago: u64) {
        let t = SystemTime::now() - Duration::from_secs(secs_ago);
        fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
    }

    fn run(l: &std::path::Path, r: &std::path::Path, content: bool) -> Vec<CompareRow> {
        let m = CompareManager::new();
        let id = m.start(Arc::new(LocalFs), l.to_string_lossy().into(), Arc::new(LocalFs), r.to_string_lossy().into(), CompareOptions { content }).unwrap();
        for _ in 0..500 {
            let u = m.update(id, 0).unwrap();
            if u.status != CompareStatus::Running {
                assert_eq!(u.status, CompareStatus::Done);
                return u.rows;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("comparison didn't finish");
    }

    fn diff_of(rows: &[CompareRow], rel: &str) -> Diff {
        rows.iter().find(|r| r.rel == rel).unwrap_or_else(|| panic!("no row for {rel}: {rows:?}")).diff
    }

    #[test]
    fn classifies_every_case() {
        let d = tempfile::tempdir().unwrap();
        let (l, r) = (d.path().join("left"), d.path().join("right"));
        for p in [&l, &r] {
            fs::create_dir_all(p.join("both/deeper")).unwrap();
        }
        fs::write(l.join("same.txt"), b"abc").unwrap();
        fs::write(r.join("same.txt"), b"abc").unwrap();
        fs::write(l.join("only-left.txt"), b"x").unwrap();
        fs::create_dir(l.join("left-folder")).unwrap();
        fs::write(r.join("both/deeper/only-right.txt"), b"y").unwrap();
        fs::write(l.join("newer.txt"), b"new!").unwrap();
        fs::write(r.join("newer.txt"), b"old").unwrap();
        set_time(&r.join("newer.txt"), 3600);
        fs::write(l.join("CASE.txt"), b"c").unwrap();
        fs::write(r.join("case.txt"), b"c").unwrap();
        fs::write(l.join("kind"), b"file").unwrap();
        fs::create_dir(r.join("kind")).unwrap();
        // Same size, different bytes, same time.
        fs::write(l.join("sneaky.bin"), b"AAAA").unwrap();
        fs::write(r.join("sneaky.bin"), b"AAAB").unwrap();
        let t = fs::metadata(l.join("sneaky.bin")).unwrap().modified().unwrap();
        fs::File::options().write(true).open(r.join("sneaky.bin")).unwrap().set_modified(t).unwrap();
        for p in ["same.txt", "CASE.txt", "case.txt"] {
            for side in [&l, &r] {
                if side.join(p).exists() {
                    fs::File::options().write(true).open(side.join(p)).unwrap().set_modified(t).unwrap();
                }
            }
        }

        let rows = run(&l, &r, false);
        assert_eq!(diff_of(&rows, "same.txt"), Diff::Same);
        assert_eq!(diff_of(&rows, "only-left.txt"), Diff::LeftOnly);
        assert_eq!(diff_of(&rows, "left-folder"), Diff::LeftOnly);
        assert_eq!(diff_of(&rows, "both/deeper/only-right.txt"), Diff::RightOnly);
        assert_eq!(diff_of(&rows, "newer.txt"), Diff::LeftNewer);
        assert_eq!(diff_of(&rows, "CASE.txt"), Diff::Same, "Windows names pair regardless of case");
        assert_eq!(diff_of(&rows, "kind"), Diff::KindMismatch);
        // Without content checking, same size and time look the same...
        assert_eq!(diff_of(&rows, "sneaky.bin"), Diff::Same);
        assert!(!rows.iter().any(|r| r.rel == "both" || r.rel == "both/deeper"), "folders on both sides are descended, not listed");
        // ...with it, the bytes decide.
        let rows = run(&l, &r, true);
        assert_eq!(diff_of(&rows, "sneaky.bin"), Diff::Different);
        assert_eq!(diff_of(&rows, "same.txt"), Diff::Same);
    }

    #[test]
    fn refuses_nested_folders() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("inner")).unwrap();
        let m = CompareManager::new();
        let e = m.start(Arc::new(LocalFs), d.path().to_string_lossy().into(), Arc::new(LocalFs), d.path().join("inner").to_string_lossy().into(), CompareOptions::default()).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidPath);
    }
}
