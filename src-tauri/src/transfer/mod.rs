//! Transfer engine: one queue for every copy and move.
//!
//! Guarantees:
//! - Files are written to a temporary name, size-verified, then renamed into place.
//! - Existing files are never overwritten unless the user chose Replace.
//! - A move deletes a source file only after its copy has been verified
//!   (or uses an atomic same-volume rename).
//! - Links are never followed; they are skipped and reported.
//! - Cancel leaves already-completed files in place and removes the partial one.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::providers::local::normalize_local_path;
use crate::volumes::volume_root;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferKind {
    Copy,
    Move,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    Ask,
    Skip,
    Replace,
    KeepBoth,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConflictAction {
    Skip,
    Replace,
    KeepBoth,
    Cancel,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Planning,
    Running,
    Paused,
    AwaitingConflict,
    Completed,
    CompletedWithErrors,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn is_finished(self) -> bool {
        matches!(self, JobStatus::Completed | JobStatus::CompletedWithErrors | JobStatus::Failed | JobStatus::Cancelled)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conflict {
    pub source: String,
    pub destination: String,
    pub source_size: Option<u64>,
    pub destination_size: Option<u64>,
    pub source_modified: Option<i64>,
    pub destination_modified: Option<i64>,
    /// Number of conflicts already resolved in this job, for "apply to remaining" context.
    pub index: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemIssue {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSnapshot {
    pub id: u64,
    pub kind: TransferKind,
    pub provider_id: String,
    pub sources: Vec<String>,
    pub destination: String,
    pub policy: ConflictPolicy,
    pub status: JobStatus,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub total_files: u64,
    pub done_files: u64,
    /// Files whose destination size was checked against the source after writing.
    pub verified_files: u64,
    pub skipped_files: u64,
    pub current: Option<String>,
    pub bytes_per_sec: f64,
    pub errors: Vec<ItemIssue>,
    pub warnings: Vec<ItemIssue>,
    pub conflict: Option<Conflict>,
    pub message: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}

pub type Emitter = Arc<dyn Fn(&JobSnapshot) + Send + Sync>;

struct JobControl {
    cancel: AtomicBool,
    paused: AtomicBool,
    conflict_tx: Mutex<Option<mpsc::Sender<(ConflictAction, bool)>>>,
}

struct JobEntry {
    snap: JobSnapshot,
    ctl: Arc<JobControl>,
}

struct Inner {
    jobs: Mutex<Vec<JobEntry>>,
    next_id: AtomicU64,
    slots: Arc<Semaphore>,
    emit: Emitter,
}

#[derive(Clone)]
pub struct TransferManager {
    inner: Arc<Inner>,
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn mtime_ms(md: &fs::Metadata) -> Option<i64> {
    md.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as i64)
}

fn disp(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn same_path(a: &Path, b: &Path) -> bool {
    disp(a).to_lowercase() == disp(b).to_lowercase()
}

fn same_volume(a: &Path, b: &Path) -> bool {
    match (volume_root(a), volume_root(b)) {
        (Some(x), Some(y)) => same_path(&x, &y),
        _ => false,
    }
}

/// `name (2).ext`, `name (3).ext`, … — first one that doesn't exist.
pub fn unique_destination(dst: &Path) -> PathBuf {
    let parent = dst.parent().unwrap_or(Path::new(""));
    let stem = dst.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = dst.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let (stem, ext) = if dst.is_dir() { (dst.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), String::new()) } else { (stem, ext) };
    (2..)
        .map(|n| parent.join(format!("{stem} ({n}){ext}")))
        .find(|p| fs::symlink_metadata(p).is_err())
        .expect("unbounded range")
}

impl TransferManager {
    pub fn new(emit: Emitter, concurrency: usize) -> Self {
        Self {
            inner: Arc::new(Inner { jobs: Mutex::new(Vec::new()), next_id: AtomicU64::new(1), slots: Arc::new(Semaphore::new(concurrency.max(1))), emit }),
        }
    }

    pub fn list(&self) -> Vec<JobSnapshot> {
        self.inner.jobs.lock().unwrap().iter().map(|j| j.snap.clone()).collect()
    }

    pub fn get(&self, id: u64) -> Option<JobSnapshot> {
        self.inner.jobs.lock().unwrap().iter().find(|j| j.snap.id == id).map(|j| j.snap.clone())
    }

    fn update(&self, id: u64, emit: bool, f: impl FnOnce(&mut JobSnapshot)) {
        let snap = {
            let mut jobs = self.inner.jobs.lock().unwrap();
            let Some(j) = jobs.iter_mut().find(|j| j.snap.id == id) else { return };
            f(&mut j.snap);
            j.snap.clone()
        };
        if emit {
            (self.inner.emit)(&snap);
        }
    }

    fn ctl(&self, id: u64) -> Option<Arc<JobControl>> {
        self.inner.jobs.lock().unwrap().iter().find(|j| j.snap.id == id).map(|j| j.ctl.clone())
    }

    /// Queue a transfer. Validation errors are returned immediately; per-file
    /// problems are reported on the job.
    pub fn start(&self, kind: TransferKind, provider_id: &str, sources: Vec<String>, destination: &str, policy: ConflictPolicy) -> NexusResult<u64> {
        if provider_id != crate::providers::local::LOCAL_PROVIDER_ID {
            return Err(NexusError::new(ErrorKind::Unsupported, "Transfers for this storage type are not available yet.").op("transfer").provider(provider_id));
        }
        if sources.is_empty() {
            return Err(NexusError::new(ErrorKind::InvalidPath, "Nothing was selected to transfer.").op("transfer"));
        }
        let dest = normalize_local_path(destination)?;
        let srcs: Vec<PathBuf> = sources.iter().map(|s| normalize_local_path(s)).collect::<NexusResult<_>>()?;
        for s in &srcs {
            if s.parent().is_none() {
                return Err(NexusError::new(ErrorKind::InvalidPath, format!("\"{}\" is a drive root and can't be {}.", disp(s), if kind == TransferKind::Move { "moved" } else { "copied as an item" })).op("transfer"));
            }
            // A folder can't be copied or moved into itself or one of its subfolders.
            let s_l = disp(s).to_lowercase();
            let d_l = disp(&dest).to_lowercase();
            if d_l == s_l || d_l.starts_with(&format!("{}\\", s_l.trim_end_matches('\\'))) {
                return Err(NexusError::new(ErrorKind::InvalidPath, format!("\"{}\" can't be {} into itself.", disp(s), if kind == TransferKind::Move { "moved" } else { "copied" }))
                    .op("transfer")
                    .hint("Choose a destination outside this folder."));
            }
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let snap = JobSnapshot {
            id,
            kind,
            provider_id: provider_id.into(),
            sources: srcs.iter().map(|p| disp(p)).collect(),
            destination: disp(&dest),
            policy,
            status: JobStatus::Queued,
            total_bytes: 0,
            done_bytes: 0,
            total_files: 0,
            done_files: 0,
            verified_files: 0,
            skipped_files: 0,
            current: None,
            bytes_per_sec: 0.0,
            errors: vec![],
            warnings: vec![],
            conflict: None,
            message: None,
            created_at: now_ms(),
            finished_at: None,
        };
        let ctl = Arc::new(JobControl { cancel: AtomicBool::new(false), paused: AtomicBool::new(false), conflict_tx: Mutex::new(None) });
        self.inner.jobs.lock().unwrap().push(JobEntry { snap: snap.clone(), ctl: ctl.clone() });
        (self.inner.emit)(&snap);

        let me = self.clone();
        let slots = self.inner.slots.clone();
        // Tauri's runtime handle works from any thread, including the main thread
        // that synchronous commands run on (tokio::spawn would panic there).
        tauri::async_runtime::spawn(async move {
            let Ok(_permit) = slots.acquire_owned().await else { return };
            if ctl.cancel.load(Ordering::Relaxed) {
                me.finish(id, JobStatus::Cancelled, None);
                return;
            }
            let runner = me.clone();
            let res = tauri::async_runtime::spawn_blocking(move || Runner::new(runner, id, ctl, kind, srcs, dest, policy).run()).await;
            if let Err(e) = res {
                me.finish(id, JobStatus::Failed, Some(format!("The transfer stopped unexpectedly: {e}")));
            }
        });
        Ok(id)
    }

    fn finish(&self, id: u64, status: JobStatus, message: Option<String>) {
        self.update(id, true, |s| {
            s.status = status;
            s.current = None;
            s.conflict = None;
            s.bytes_per_sec = 0.0;
            if message.is_some() {
                s.message = message;
            }
            s.finished_at = Some(now_ms());
        });
    }

    pub fn cancel(&self, id: u64) -> NexusResult<()> {
        let ctl = self.ctl(id).ok_or_else(|| not_found(id))?;
        ctl.cancel.store(true, Ordering::Relaxed);
        ctl.paused.store(false, Ordering::Relaxed);
        if let Some(tx) = ctl.conflict_tx.lock().unwrap().take() {
            let _ = tx.send((ConflictAction::Cancel, false));
        }
        Ok(())
    }

    pub fn set_paused(&self, id: u64, paused: bool) -> NexusResult<()> {
        let ctl = self.ctl(id).ok_or_else(|| not_found(id))?;
        let status = self.get(id).map(|s| s.status);
        if status.map(|s| s.is_finished()).unwrap_or(true) {
            return Err(NexusError::new(ErrorKind::Unsupported, "This transfer has already finished.").op("pause"));
        }
        ctl.paused.store(paused, Ordering::Relaxed);
        self.update(id, true, |s| {
            if paused && matches!(s.status, JobStatus::Running | JobStatus::Queued) {
                s.status = JobStatus::Paused;
            } else if !paused && s.status == JobStatus::Paused {
                s.status = JobStatus::Running;
            }
        });
        Ok(())
    }

    pub fn resolve_conflict(&self, id: u64, action: ConflictAction, apply_to_remaining: bool) -> NexusResult<()> {
        let ctl = self.ctl(id).ok_or_else(|| not_found(id))?;
        let tx = ctl.conflict_tx.lock().unwrap().take();
        match tx {
            Some(tx) => {
                let _ = tx.send((action, apply_to_remaining));
                Ok(())
            }
            None => Err(NexusError::new(ErrorKind::Unsupported, "This transfer is not waiting for a decision.").op("resolve_conflict")),
        }
    }

    pub fn retry(&self, id: u64) -> NexusResult<u64> {
        let s = self.get(id).ok_or_else(|| not_found(id))?;
        if !s.status.is_finished() || s.status == JobStatus::Completed {
            return Err(NexusError::new(ErrorKind::Unsupported, "Only failed, cancelled or partially completed transfers can be retried.").op("retry"));
        }
        // Retrying with Ask means files that already arrived show up as conflicts the user can skip.
        self.start(s.kind, &s.provider_id, s.sources.clone(), &s.destination, s.policy)
    }

    pub fn clear_finished(&self) {
        self.inner.jobs.lock().unwrap().retain(|j| !j.snap.status.is_finished());
    }
}

fn not_found(id: u64) -> NexusError {
    NexusError::new(ErrorKind::NotFound, format!("Transfer #{id} no longer exists."))
}

enum Step {
    Mkdir { dst: PathBuf },
    File { src: PathBuf, dst: PathBuf, size: u64 },
    /// Same-volume move of a whole top-level item with no destination conflict.
    RenameWhole { src: PathBuf, dst: PathBuf, bytes: u64, files: u64 },
}

struct Runner {
    mgr: TransferManager,
    id: u64,
    ctl: Arc<JobControl>,
    kind: TransferKind,
    sources: Vec<PathBuf>,
    dest: PathBuf,
    sticky: Option<ConflictAction>,
    conflicts_seen: u32,
    last_emit: Instant,
    window_start: Instant,
    window_bytes: u64,
    /// Source directories that may be removed after a cross-volume move, deepest first.
    moved_dirs: Vec<PathBuf>,
}

enum Resolution {
    Write { dst: PathBuf, replace: bool },
    Skip,
    Cancel,
}

impl Runner {
    fn new(mgr: TransferManager, id: u64, ctl: Arc<JobControl>, kind: TransferKind, sources: Vec<PathBuf>, dest: PathBuf, policy: ConflictPolicy) -> Self {
        Self {
            mgr,
            id,
            ctl,
            kind,
            sources,
            dest,
            sticky: match policy {
                ConflictPolicy::Ask => None,
                ConflictPolicy::Skip => Some(ConflictAction::Skip),
                ConflictPolicy::Replace => Some(ConflictAction::Replace),
                ConflictPolicy::KeepBoth => Some(ConflictAction::KeepBoth),
            },
            conflicts_seen: 0,
            last_emit: Instant::now(),
            window_start: Instant::now(),
            window_bytes: 0,
            moved_dirs: vec![],
        }
    }

    fn cancelled(&self) -> bool {
        self.ctl.cancel.load(Ordering::Relaxed)
    }

    fn issue(&self, warn: bool, path: &Path, message: String) {
        self.mgr.update(self.id, true, |s| {
            let it = ItemIssue { path: disp(path), message };
            if warn {
                s.warnings.push(it)
            } else {
                s.errors.push(it)
            }
        });
    }

    fn wait_if_paused(&mut self) {
        while self.ctl.paused.load(Ordering::Relaxed) && !self.cancelled() {
            std::thread::sleep(Duration::from_millis(100));
            self.window_start = Instant::now();
            self.window_bytes = 0;
        }
    }

    fn progress(&mut self, bytes: u64, force: bool) {
        self.window_bytes += bytes;
        let elapsed = self.window_start.elapsed().as_secs_f64();
        let speed = if elapsed > 0.25 { Some(self.window_bytes as f64 / elapsed) } else { None };
        if elapsed > 3.0 {
            self.window_start = Instant::now();
            self.window_bytes = 0;
        }
        let emit = force || self.last_emit.elapsed() >= Duration::from_millis(120);
        if emit {
            self.last_emit = Instant::now();
        }
        self.mgr.update(self.id, emit, |s| {
            s.done_bytes += bytes;
            if let Some(v) = speed {
                s.bytes_per_sec = v;
            }
        });
    }

    fn run(mut self) {
        self.mgr.update(self.id, true, |s| s.status = JobStatus::Planning);
        let steps = self.plan();
        if self.cancelled() {
            return self.mgr.finish(self.id, JobStatus::Cancelled, None);
        }
        let (tb, tf) = steps.iter().fold((0u64, 0u64), |(b, f), st| match st {
            Step::File { size, .. } => (b + size, f + 1),
            Step::RenameWhole { bytes, files, .. } => (b + bytes, f + files),
            Step::Mkdir { .. } => (b, f),
        });
        let paused = self.ctl.paused.load(Ordering::Relaxed);
        self.mgr.update(self.id, true, |s| {
            s.total_bytes = tb;
            s.total_files = tf;
            s.status = if paused { JobStatus::Paused } else { JobStatus::Running };
        });

        for step in steps {
            self.wait_if_paused();
            if self.cancelled() {
                return self.mgr.finish(self.id, JobStatus::Cancelled, Some("Cancelled. Files that finished before cancelling were kept.".into()));
            }
            match step {
                Step::Mkdir { dst } => {
                    if let Err(e) = fs::create_dir_all(&dst) {
                        self.issue(false, &dst, NexusError::from_io(&e, &disp(&dst)).message);
                    }
                }
                Step::RenameWhole { src, dst, bytes, files } => {
                    self.mgr.update(self.id, true, |s| s.current = Some(disp(&src)));
                    match fs::rename(&src, &dst) {
                        Ok(()) => {
                            self.mgr.update(self.id, true, |s| {
                                s.done_files += files;
                                s.verified_files += files;
                            });
                            self.progress(bytes, true);
                        }
                        Err(e) => self.issue(false, &src, NexusError::from_io(&e, &disp(&src)).message),
                    }
                }
                Step::File { src, dst, size } => {
                    if !self.file_step(&src, &dst, size) {
                        return self.mgr.finish(self.id, JobStatus::Cancelled, Some("Cancelled. Files that finished before cancelling were kept.".into()));
                    }
                }
            }
        }

        // Cross-volume move: remove source folders that are now empty. Non-empty
        // folders (something was skipped or failed) are left alone.
        for d in std::mem::take(&mut self.moved_dirs) {
            let _ = fs::remove_dir(&d);
        }

        let s = self.mgr.get(self.id).unwrap();
        let status = if s.errors.is_empty() {
            JobStatus::Completed
        } else if s.done_files == 0 && s.total_files > 0 {
            JobStatus::Failed
        } else {
            JobStatus::CompletedWithErrors
        };
        self.mgr.finish(self.id, status, None);
    }

    /// Walk sources into steps without following links.
    fn plan(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        for src in self.sources.clone() {
            if self.cancelled() {
                break;
            }
            let Some(name) = src.file_name() else { continue };
            let mut dst = self.dest.join(name);
            let md = match fs::symlink_metadata(&src) {
                Ok(m) => m,
                Err(e) => {
                    self.issue(false, &src, NexusError::from_io(&e, &disp(&src)).message);
                    continue;
                }
            };
            if md.file_type().is_symlink() {
                self.issue(true, &src, "Skipped: links are not followed or copied yet.".into());
                self.mgr.update(self.id, false, |s| s.skipped_files += 1);
                continue;
            }
            if same_path(&src, &dst) {
                if self.kind == TransferKind::Move {
                    self.issue(true, &src, "Skipped: it is already in this folder.".into());
                    continue;
                }
                // Copy into the same folder: always make a new name, never "replace" the source.
                dst = unique_destination(&dst);
            }
            if self.kind == TransferKind::Move && same_volume(&src, &self.dest) && fs::symlink_metadata(&dst).is_err() {
                let (bytes, files) = if md.is_dir() { tree_size(&src) } else { (md.len(), 1) };
                steps.push(Step::RenameWhole { src, dst, bytes, files });
                continue;
            }
            if md.is_dir() {
                self.plan_dir(&src, &dst, &mut steps);
            } else {
                steps.push(Step::File { src, dst, size: md.len() });
            }
        }
        steps
    }

    fn plan_dir(&mut self, src: &Path, dst: &Path, steps: &mut Vec<Step>) {
        if fs::symlink_metadata(dst).map(|m| !m.is_dir()).unwrap_or(false) {
            self.issue(false, src, format!("A file named \"{}\" is in the way of this folder.", disp(dst)));
            return;
        }
        steps.push(Step::Mkdir { dst: dst.to_path_buf() });
        let rd = match fs::read_dir(src) {
            Ok(r) => r,
            Err(e) => {
                self.issue(false, src, NexusError::from_io(&e, &disp(src)).message);
                return;
            }
        };
        for item in rd.flatten() {
            if self.cancelled() {
                return;
            }
            let p = item.path();
            let Ok(md) = item.metadata() else {
                self.issue(false, &p, "Could not read this item.".into());
                continue;
            };
            if md.file_type().is_symlink() {
                self.issue(true, &p, "Skipped: links are not followed or copied yet.".into());
                self.mgr.update(self.id, false, |s| s.skipped_files += 1);
            } else if md.is_dir() {
                self.plan_dir(&p, &dst.join(item.file_name()), steps);
            } else {
                steps.push(Step::File { src: p, dst: dst.join(item.file_name()), size: md.len() });
            }
        }
        if self.kind == TransferKind::Move {
            self.moved_dirs.push(src.to_path_buf()); // children pushed earlier, so deepest come first
        }
    }

    fn resolve(&mut self, src: &Path, dst: &Path) -> Resolution {
        let Ok(dmd) = fs::symlink_metadata(dst) else { return Resolution::Write { dst: dst.to_path_buf(), replace: false } };
        if dmd.is_dir() {
            self.issue(false, src, format!("A folder named \"{}\" is in the way of this file.", disp(dst)));
            return Resolution::Skip;
        }
        let action = match self.sticky {
            Some(a) => a,
            None => {
                let smd = fs::metadata(src).ok();
                let (tx, rx) = mpsc::channel();
                *self.ctl.conflict_tx.lock().unwrap() = Some(tx);
                let conflict = Conflict {
                    source: disp(src),
                    destination: disp(dst),
                    source_size: smd.as_ref().map(|m| m.len()),
                    destination_size: Some(dmd.len()),
                    source_modified: smd.as_ref().and_then(mtime_ms),
                    destination_modified: mtime_ms(&dmd),
                    index: self.conflicts_seen,
                };
                self.mgr.update(self.id, true, |s| {
                    s.status = JobStatus::AwaitingConflict;
                    s.conflict = Some(conflict);
                });
                let answer = loop {
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(a) => break a,
                        Err(mpsc::RecvTimeoutError::Timeout) if !self.cancelled() => continue,
                        _ => break (ConflictAction::Cancel, false),
                    }
                };
                self.conflicts_seen += 1;
                let paused = self.ctl.paused.load(Ordering::Relaxed);
                self.mgr.update(self.id, true, |s| {
                    s.conflict = None;
                    s.status = if paused { JobStatus::Paused } else { JobStatus::Running };
                });
                if answer.1 {
                    self.sticky = Some(answer.0);
                }
                self.window_start = Instant::now();
                self.window_bytes = 0;
                answer.0
            }
        };
        match action {
            ConflictAction::Skip => Resolution::Skip,
            ConflictAction::Replace => Resolution::Write { dst: dst.to_path_buf(), replace: true },
            ConflictAction::KeepBoth => Resolution::Write { dst: unique_destination(dst), replace: false },
            ConflictAction::Cancel => Resolution::Cancel,
        }
    }

    /// Returns false if the job was cancelled.
    fn file_step(&mut self, src: &Path, dst: &Path, size: u64) -> bool {
        self.mgr.update(self.id, true, |s| s.current = Some(disp(src)));
        let (target, replace) = match self.resolve(src, dst) {
            Resolution::Write { dst, replace } => (dst, replace),
            Resolution::Skip => {
                self.mgr.update(self.id, true, |s| {
                    s.skipped_files += 1;
                    s.done_bytes += size;
                });
                return true;
            }
            Resolution::Cancel => return false,
        };

        // Same-volume move of a single file: atomic rename.
        if self.kind == TransferKind::Move && same_volume(src, &target) {
            match fs::rename(src, &target) {
                Ok(()) => {
                    self.mgr.update(self.id, false, |s| {
                        s.done_files += 1;
                        s.verified_files += 1;
                    });
                    self.progress(size, true);
                }
                Err(e) => self.issue(false, src, NexusError::from_io(&e, &disp(src)).message),
            }
            return true;
        }

        match self.copy_file(src, &target, replace) {
            Ok(true) => {
                self.mgr.update(self.id, true, |s| {
                    s.done_files += 1;
                    s.verified_files += 1;
                });
                if self.kind == TransferKind::Move {
                    // Only now, with a verified copy in place, remove the source.
                    if let Err(e) = fs::remove_file(src) {
                        self.issue(false, src, format!("Copied and verified, but the original could not be removed: {}", NexusError::from_io(&e, &disp(src)).message));
                    }
                }
                true
            }
            Ok(false) => false,
            Err(msg) => {
                self.issue(false, src, msg);
                true
            }
        }
    }

    /// Copy via a temporary file, verify size, then rename into place.
    /// Ok(false) means cancelled.
    fn copy_file(&mut self, src: &Path, dst: &Path, replace: bool) -> Result<bool, String> {
        let io = |e: std::io::Error, p: &Path| NexusError::from_io(&e, &disp(p)).message;
        let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let tmp = dst.with_file_name(format!("{name}.nexus-partial"));
        let mut input = File::open(src).map_err(|e| io(e, src))?;
        let src_md = input.metadata().map_err(|e| io(e, src))?;
        let mut out = File::create(&tmp).map_err(|e| io(e, dst))?;
        let mut buf = vec![0u8; 1 << 20];
        let mut written: u64 = 0;
        let cleanup = |tmp: &Path| {
            let _ = fs::remove_file(tmp);
        };
        loop {
            self.wait_if_paused();
            if self.cancelled() {
                drop(out);
                cleanup(&tmp);
                return Ok(false);
            }
            let n = match input.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    drop(out);
                    cleanup(&tmp);
                    return Err(io(e, src));
                }
            };
            if let Err(e) = out.write_all(&buf[..n]) {
                drop(out);
                cleanup(&tmp);
                return Err(io(e, dst));
            }
            written += n as u64;
            self.progress(n as u64, false);
        }
        if let Err(e) = out.flush() {
            drop(out);
            cleanup(&tmp);
            return Err(io(e, dst));
        }
        if let Ok(m) = src_md.modified() {
            let _ = out.set_modified(m);
        }
        drop(out);

        // Verify: the written file must match the source size.
        let actual = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(u64::MAX);
        if actual != src_md.len() || written != src_md.len() {
            cleanup(&tmp);
            return Err(format!("Verification failed: wrote {actual} bytes but the source has {} bytes. The source was not changed.", src_md.len()));
        }
        if !replace && fs::symlink_metadata(dst).is_ok() {
            cleanup(&tmp);
            return Err(format!("\"{}\" appeared while copying; it was not overwritten.", disp(dst)));
        }
        // fs::rename replaces an existing file atomically on the same volume (MoveFileEx REPLACE_EXISTING).
        if let Err(e) = fs::rename(&tmp, dst) {
            cleanup(&tmp);
            return Err(io(e, dst));
        }
        Ok(true)
    }
}

fn tree_size(p: &Path) -> (u64, u64) {
    let mut bytes = 0;
    let mut files = 0;
    if let Ok(rd) = fs::read_dir(p) {
        for item in rd.flatten() {
            if let Ok(md) = item.metadata() {
                if md.file_type().is_symlink() {
                    continue;
                } else if md.is_dir() {
                    let (b, f) = tree_size(&item.path());
                    bytes += b;
                    files += f;
                } else {
                    bytes += md.len();
                    files += 1;
                }
            }
        }
    }
    (bytes, files)
}

#[cfg(test)]
mod tests;
