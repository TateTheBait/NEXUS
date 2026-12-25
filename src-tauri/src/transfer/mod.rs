//! Transfer engine: one queue for every copy and move.
//!
//! Guarantees:
//! - Files are written to a temporary name, size-verified, then renamed into place.
//! - Existing files are never overwritten unless the user chose Replace. That is checked
//!   when each file is put in place, not only when the job is planned.
//! - A move deletes a source file only after its copy has been verified and is on the
//!   disk (or uses an atomic same-volume rename).
//! - Verified means the size matches; for moves (or every copy, see `VerifyMode`) the copy
//!   is also read back and its SHA-256 compared with what was read from the source.
//! - A source that changes while it is copied is reported, never moved.
//! - Links are never followed; they are skipped and reported.
//! - Cancel leaves already-completed files in place and removes the partial one.
//! - A copy that fails part-way keeps its partial file (named after the source's
//!   size and date), and a retry continues from it once its last bytes have been
//!   checked against the source. Anything that doesn't match starts over.
//!
//! The engine runs on the `Vfs` interface (see vfs.rs), so the same rules
//! apply to every pair of providers (local, SFTP, ...).

pub(crate) mod compress;
mod into_archive;
pub mod vfs;

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::undo::{self, UndoLog};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashSet, VecDeque};
use std::io::{self, Read};
use vfs::{VKind, VStat, Vfs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferKind {
    Copy,
    Move,
    /// Make a ZIP archive: `destination` is the archive's full path.
    Compress,
    /// Undo a copy: delete the files it made. Only ever started from the undo list.
    Remove,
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

/// When a copy is read back and compared with its source, on top of the size check.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum VerifyMode {
    /// Size only.
    Size,
    /// Before a move deletes its source.
    #[default]
    Moves,
    /// Every copy.
    Always,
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
    /// It undoes an earlier transfer.
    pub undo: bool,
    /// Provider of the sources.
    pub provider_id: String,
    pub sources: Vec<String>,
    pub destination_provider_id: String,
    pub destination: String,
    pub policy: ConflictPolicy,
    pub status: JobStatus,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub total_files: u64,
    pub done_files: u64,
    /// Files whose destination size was checked against the source after writing.
    pub verified_files: u64,
    /// Of those, files read back and compared by contents.
    pub read_back_files: u64,
    /// The current file is written and is being read back.
    pub checking: bool,
    pub skipped_files: u64,
    /// Files continued from a partial copy left by an earlier attempt.
    pub resumed_files: u64,
    pub current: Option<String>,
    pub bytes_per_sec: f64,
    pub errors: Vec<ItemIssue>,
    pub warnings: Vec<ItemIssue>,
    pub conflict: Option<Conflict>,
    pub message: Option<String>,
    /// Place in the queue while it waits for its turn, from 1.
    pub queue_place: Option<u32>,
    /// Retry does only these failed items again; 0 = the whole transfer.
    pub retry_items: u64,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}

pub type Emitter = Arc<dyn Fn(&JobSnapshot) + Send + Sync>;
/// Looks up the filesystem for a provider id ("local", "sftp:3", ...).
pub type Resolver = Arc<dyn Fn(&str) -> NexusResult<Arc<dyn Vfs>> + Send + Sync>;

struct JobControl {
    cancel: AtomicBool,
    paused: AtomicBool,
    conflict_tx: Mutex<Option<mpsc::Sender<(ConflictAction, bool)>>>,
}

struct JobEntry {
    snap: JobSnapshot,
    ctl: Arc<JobControl>,
    origin: Origin,
    failed: Option<Arc<Failed>>,
}

/// Who asked for a transfer.
#[derive(Clone)]
enum Origin {
    User,
    Other,
    Replay(Again),
    /// The failed part of an earlier transfer.
    Retry { what: Arc<Failed>, by_user: bool },
}

/// What a transfer couldn't do.
#[derive(Debug, Default)]
struct Failed {
    /// (source, destination)
    items: Vec<(String, String)>,
    /// A move's source folders that weren't empty yet, deepest first.
    dirs: Vec<String>,
}

/// Transfers waiting for their turn, in order.
struct Queue {
    free: usize,
    waiting: VecDeque<Waiting>,
}

struct Waiting {
    id: u64,
    ctl: Arc<JobControl>,
    run: Box<dyn FnOnce() + Send>,
}

/// An undo or redo that runs as a transfer.
#[derive(Clone)]
pub struct Again {
    pub what: Replay,
    /// Undo; otherwise redo.
    pub back: bool,
    pub label: String,
    /// See `UndoLog::replayed`.
    pub epoch: u64,
}

#[derive(Debug, Clone)]
pub enum Replay {
    /// Move everything back to where it was. Undoes a move, and also the undo of a move.
    MoveBack(Arc<Record>),
    /// Delete the copies a copy made.
    RemoveCopies(Arc<Record>),
    /// Make those copies again.
    CopyAgain(Arc<Record>),
}

/// Both ends of a transfer.
struct Ends {
    src_provider: String,
    src_fs: Arc<dyn Vfs>,
    dst_provider: String,
    dst_fs: Arc<dyn Vfs>,
}

/// One copied file, with what both files looked like right after.
#[derive(Debug, Clone)]
struct Copied {
    src: String,
    dst: String,
    size: u64,
    src_modified: Option<i64>,
    dst_modified: Option<i64>,
}

/// What a transfer really did, item by item, so it can be undone.
#[derive(Debug, Default)]
pub struct Record {
    pub src_provider: String,
    pub dst_provider: String,
    pub sources: Vec<String>,
    pub destination: String,
    /// (where it was, where it is now): files, and folders that were renamed whole.
    pairs: Vec<(String, String)>,
    /// Copies made, or deleted again by an undo. Not those that replaced a file: what they
    /// replaced is gone, so deleting them would leave nothing there.
    copies: Vec<Copied>,
    /// Folders made at the destination, parents first.
    created_dirs: Vec<String>,
    /// Folders removed once empty, deepest first: a move's source folders, or an undone copy's.
    removed_dirs: Vec<String>,
    /// Files at the destination that were replaced, which undoing can't bring back.
    replaced: u64,
}

/// Above this many separate files the list would take too much memory.
const MAX_UNDO_PAIRS: usize = 200_000;

struct Inner {
    jobs: Mutex<Vec<JobEntry>>,
    next_id: AtomicU64,
    queue: Mutex<Queue>,
    emit: Emitter,
    /// Held from taking a snapshot to sending it, so an older one never arrives last.
    emitting: Mutex<()>,
    /// Bytes per second for all transfers together; 0 = no limit.
    limit: AtomicU64,
    /// When the next bytes may be transferred, under a limit.
    next_bytes: Mutex<Instant>,
    resolve: Resolver,
    verify: Mutex<VerifyMode>,
    undo: UndoLog,
}

#[derive(Clone)]
pub struct TransferManager {
    inner: Arc<Inner>,
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn io_msg(e: &io::Error, path: &str) -> String {
    NexusError::from_io(e, path).message
}

/// `name (2).ext`, `name (3).ext`, … — first one that doesn't exist.
pub fn unique_destination(fs: &dyn Vfs, dst: &str) -> String {
    let parent = fs.parent(dst).unwrap_or_default();
    let name = fs.file_name(dst).unwrap_or_default();
    let is_dir = matches!(fs.lstat(dst), Ok(Some(VStat { kind: VKind::Dir, .. })));
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.clone(), String::new()),
    };
    (2..)
        .map(|n| fs.join(&parent, &format!("{stem} ({n}){ext}")))
        // An error (say, the connection dropped) ends the search too: the write that follows
        // reports it, and never replaces anything.
        .find(|p| !matches!(fs.lstat(p), Ok(Some(_))))
        .expect("unbounded range")
}

impl TransferManager {
    pub fn new(emit: Emitter, concurrency: usize, resolve: Resolver) -> Self {
        Self {
            inner: Arc::new(Inner {
                jobs: Mutex::new(Vec::new()),
                next_id: AtomicU64::new(1),
                queue: Mutex::new(Queue { free: concurrency.max(1), waiting: VecDeque::new() }),
                emit,
                emitting: Mutex::new(()),
                limit: AtomicU64::new(0),
                next_bytes: Mutex::new(Instant::now()),
                resolve,
                verify: Mutex::new(VerifyMode::default()),
                undo: UndoLog::default(),
            }),
        }
    }

    pub fn verify_mode(&self) -> VerifyMode {
        *self.inner.verify.lock().unwrap()
    }

    /// Applies from the next file on, also in running jobs.
    pub fn set_verify_mode(&self, mode: VerifyMode) {
        *self.inner.verify.lock().unwrap() = mode;
    }

    pub fn speed_limit(&self) -> u64 {
        self.inner.limit.load(Ordering::Relaxed)
    }

    /// Bytes per second for all transfers together, 0 for no limit. Applies at once.
    pub fn set_speed_limit(&self, limit: u64) {
        self.inner.limit.store(limit, Ordering::Relaxed);
        *self.inner.next_bytes.lock().unwrap() = Instant::now();
    }

    /// Wait as long as these bytes should take under the limit.
    fn throttle(&self, bytes: usize, ctl: &JobControl) {
        let limit = self.speed_limit();
        if limit == 0 {
            return;
        }
        let until = {
            let mut next = self.inner.next_bytes.lock().unwrap();
            *next = (*next).max(Instant::now()) + Duration::from_secs_f64(bytes as f64 / limit as f64);
            *next
        };
        while !ctl.cancel.load(Ordering::Relaxed) && self.speed_limit() == limit {
            match until.checked_duration_since(Instant::now()) {
                Some(d) if !d.is_zero() => std::thread::sleep(d.min(Duration::from_millis(100))),
                _ => break,
            }
        }
    }

    /// How much to read at once: little enough for a limit to give an even speed.
    fn chunk(&self) -> usize {
        match self.speed_limit() {
            0 => 1 << 20,
            n => (n / 8).clamp(16 << 10, 1 << 20) as usize,
        }
    }

    pub fn list(&self) -> Vec<JobSnapshot> {
        self.inner.jobs.lock().unwrap().iter().map(|j| j.snap.clone()).collect()
    }

    pub fn get(&self, id: u64) -> Option<JobSnapshot> {
        self.inner.jobs.lock().unwrap().iter().find(|j| j.snap.id == id).map(|j| j.snap.clone())
    }

    fn update(&self, id: u64, emit: bool, f: impl FnOnce(&mut JobSnapshot)) {
        let _sending = emit.then(|| self.inner.emitting.lock().unwrap());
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

    /// The filesystem for a provider id, as transfers see it.
    pub fn vfs(&self, provider_id: &str) -> NexusResult<Arc<dyn Vfs>> {
        (self.inner.resolve)(provider_id)
    }

    fn ctl(&self, id: u64) -> Option<Arc<JobControl>> {
        self.inner.jobs.lock().unwrap().iter().find(|j| j.snap.id == id).map(|j| j.ctl.clone())
    }

    /// Queue a transfer that Ctrl+Z leaves alone (folder rules). Validation errors are
    /// returned immediately; per-file problems are reported on the job.
    pub fn start(&self, kind: TransferKind, src_provider: &str, sources: Vec<String>, dst_provider: &str, destination: &str, policy: ConflictPolicy) -> NexusResult<u64> {
        self.start_as(Origin::Other, kind, src_provider, sources, dst_provider, destination, policy)
    }

    /// Queue a transfer the user started, which can be undone.
    pub fn start_by_user(&self, kind: TransferKind, src_provider: &str, sources: Vec<String>, dst_provider: &str, destination: &str, policy: ConflictPolicy) -> NexusResult<u64> {
        self.start_as(Origin::User, kind, src_provider, sources, dst_provider, destination, policy)
    }

    pub fn undo_log(&self) -> &UndoLog {
        &self.inner.undo
    }

    #[allow(clippy::too_many_arguments)]
    fn start_as(
        &self,
        origin: Origin,
        kind: TransferKind,
        src_provider: &str,
        sources: Vec<String>,
        dst_provider: &str,
        destination: &str,
        policy: ConflictPolicy,
    ) -> NexusResult<u64> {
        let verb = match kind {
            TransferKind::Move => "moved",
            TransferKind::Copy => "copied",
            TransferKind::Compress => "compressed",
            TransferKind::Remove => return Err(NexusError::new(ErrorKind::Unsupported, "Copies are only removed by undoing them.").op("transfer")),
        };
        if sources.is_empty() {
            return Err(NexusError::new(ErrorKind::InvalidPath, "Nothing was selected to transfer.").op("transfer"));
        }
        if kind == TransferKind::Compress {
            if !(dst_provider == "local" || dst_provider.starts_with("smb:")) {
                return Err(NexusError::new(ErrorKind::Unsupported, "Archives can be made on this PC or an SMB share.")
                    .op("compress")
                    .hint("Make the archive here first, then copy it to the server."));
            }
            if compress::out_format(destination).is_none() {
                return Err(NexusError::new(ErrorKind::InvalidPath, compress::FORMATS_MSG).op("compress"));
            }
            if let Some(name) = destination.rsplit(['\\', '/']).next() {
                crate::path_safety::validate_entry_name(name).map_err(|e| e.op("compress"))?;
            }
        }
        let src_fs = (self.inner.resolve)(src_provider).map_err(|e| e.op("transfer"))?;
        let dst_fs = (self.inner.resolve)(dst_provider).map_err(|e| e.op("transfer"))?;
        let bad = |e: io::Error| NexusError::new(ErrorKind::InvalidPath, e.to_string()).op("transfer");
        let dest = dst_fs.normalize(destination).map_err(bad)?;
        let srcs: Vec<String> = sources.iter().map(|s| src_fs.normalize(s)).collect::<Result<_, _>>().map_err(bad)?;
        let same_provider = src_provider == dst_provider;
        for s in &srcs {
            if src_fs.parent(s).is_none() || src_fs.file_name(s).is_none() {
                return Err(NexusError::new(ErrorKind::InvalidPath, format!("\"{s}\" is a drive or server root and can't be {verb} as an item.")).op("transfer"));
            }
            // A folder can't be copied or moved into itself or one of its subfolders.
            if same_provider && dst_fs.is_within(&dest, s) {
                return Err(NexusError::new(ErrorKind::InvalidPath, format!("\"{s}\" can't be {verb} into itself."))
                    .op("transfer")
                    .hint("Choose a destination outside this folder."));
            }
        }
        if let Some(a) = dst_fs.archive() {
            a.check_writable(kind == TransferKind::Copy)?;
            if kind == TransferKind::Move && !same_provider {
                return Err(NexusError::new(ErrorKind::Unsupported, "Files can be copied into an archive, not moved.").op("transfer").hint("Copy them, then delete the originals."));
            }
        }
        let ends = Ends { src_provider: src_provider.into(), src_fs, dst_provider: dst_provider.into(), dst_fs };
        Ok(self.launch(kind, ends, srcs, dest, policy, origin))
    }

    /// Undo or redo a transfer. Moves and copies are ordinary ones with a fixed destination
    /// per item, so conflicts are asked about and copies are verified.
    pub fn replay(&self, again: Again) -> NexusResult<u64> {
        let fs = |provider: &str| (self.inner.resolve)(provider).map_err(|e| e.op(if again.back { "undo" } else { "redo" }));
        let (kind, ends, sources, dest) = match &again.what {
            Replay::MoveBack(r) => {
                let ends = Ends { src_fs: fs(&r.dst_provider)?, src_provider: r.dst_provider.clone(), dst_fs: fs(&r.src_provider)?, dst_provider: r.src_provider.clone() };
                let sources = r.sources.iter().filter_map(|s| Some(ends.src_fs.join(&r.destination, &ends.dst_fs.file_name(s)?))).collect();
                let home = r.sources.first().and_then(|s| ends.dst_fs.parent(s)).unwrap_or_default();
                (TransferKind::Move, ends, sources, home)
            }
            Replay::CopyAgain(r) => {
                let ends = Ends { src_fs: fs(&r.src_provider)?, src_provider: r.src_provider.clone(), dst_fs: fs(&r.dst_provider)?, dst_provider: r.dst_provider.clone() };
                (TransferKind::Copy, ends, r.sources.clone(), r.destination.clone())
            }
            Replay::RemoveCopies(r) => {
                // Shown as a job in the folder the copies are in; `dst_fs` is where the originals are.
                let ends = Ends { src_fs: fs(&r.dst_provider)?, src_provider: r.dst_provider.clone(), dst_fs: fs(&r.src_provider)?, dst_provider: r.dst_provider.clone() };
                let on = ends.src_fs.clone();
                let top = |p: &&String| on.parent(p).is_some_and(|d| on.same_path(&d, &r.destination));
                let mut items: Vec<String> = r.created_dirs.iter().chain(r.copies.iter().map(|c| &c.dst)).filter(top).cloned().collect();
                if items.is_empty() {
                    // Everything went into folders that were there already.
                    items = r.sources.iter().filter_map(|s| Some(on.join(&r.destination, &ends.dst_fs.file_name(s)?))).collect();
                }
                (TransferKind::Remove, ends, items, r.destination.clone())
            }
        };
        Ok(self.launch(kind, ends, sources, dest, ConflictPolicy::Ask, Origin::Replay(again)))
    }

    fn launch(&self, kind: TransferKind, ends: Ends, srcs: Vec<String>, dest: String, policy: ConflictPolicy, origin: Origin) -> u64 {
        let Ends { src_provider, src_fs, dst_provider, dst_fs } = ends;
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let snap = JobSnapshot {
            id,
            kind,
            undo: matches!(&origin, Origin::Replay(a) if a.back),
            provider_id: src_provider,
            sources: srcs.clone(),
            destination_provider_id: dst_provider,
            destination: dest.clone(),
            policy,
            status: JobStatus::Queued,
            total_bytes: 0,
            done_bytes: 0,
            total_files: 0,
            done_files: 0,
            verified_files: 0,
            read_back_files: 0,
            checking: false,
            skipped_files: 0,
            resumed_files: 0,
            current: None,
            bytes_per_sec: 0.0,
            errors: vec![],
            warnings: vec![],
            conflict: None,
            message: None,
            queue_place: None,
            retry_items: 0,
            created_at: now_ms(),
            finished_at: None,
        };
        let ctl = Arc::new(JobControl { cancel: AtomicBool::new(false), paused: AtomicBool::new(false), conflict_tx: Mutex::new(None) });
        self.inner.jobs.lock().unwrap().push(JobEntry { snap: snap.clone(), ctl: ctl.clone(), origin: origin.clone(), failed: None });
        self.update(id, true, |_| {});

        let me = self.clone();
        let job_ctl = ctl.clone();
        // Tauri's runtime handle works from any thread, including the main thread
        // that synchronous commands run on (tokio::spawn would panic there).
        let run = Box::new(move || {
            tauri::async_runtime::spawn(async move {
                let runner = me.clone();
                let res = tauri::async_runtime::spawn_blocking(move || Runner::new(runner, id, job_ctl, kind, src_fs, srcs, dst_fs, dest, policy, origin).run()).await;
                if let Err(e) = res {
                    me.finish(id, JobStatus::Failed, Some(format!("The transfer stopped unexpectedly: {e}")));
                }
                me.inner.queue.lock().unwrap().free += 1;
                me.start_waiting();
            });
        });
        self.inner.queue.lock().unwrap().waiting.push_back(Waiting { id, ctl, run });
        self.start_waiting();
        id
    }

    /// Start what there is room for, in order. Paused transfers keep their place but don't
    /// hold up the others.
    fn start_waiting(&self) {
        loop {
            let next = {
                let mut q = self.inner.queue.lock().unwrap();
                let at = q.waiting.iter().position(|w| !w.ctl.paused.load(Ordering::Relaxed));
                match at {
                    Some(at) if q.free > 0 => {
                        q.free -= 1;
                        q.waiting.remove(at).unwrap()
                    }
                    _ => break,
                }
            };
            self.update(next.id, false, |s| s.queue_place = None);
            (next.run)();
        }
        self.number_queue();
    }

    fn number_queue(&self) {
        let ids: Vec<u64> = self.inner.queue.lock().unwrap().waiting.iter().map(|w| w.id).collect();
        for (i, id) in ids.into_iter().enumerate() {
            if self.get(id).is_some_and(|s| s.queue_place != Some(i as u32 + 1)) {
                // Looked up again under the job lock: its turn may have come meanwhile.
                self.update(id, true, |s| s.queue_place = self.inner.queue.lock().unwrap().waiting.iter().position(|w| w.id == id).map(|at| at as u32 + 1));
            }
        }
    }

    fn is_waiting(&self, id: u64) -> bool {
        self.inner.queue.lock().unwrap().waiting.iter().any(|w| w.id == id)
    }

    /// Move a waiting transfer `by` places back (or, negative, forward) in the queue.
    pub fn reorder(&self, id: u64, by: i32) -> NexusResult<()> {
        {
            let mut q = self.inner.queue.lock().unwrap();
            let at = q.waiting.iter().position(|w| w.id == id);
            let at = at.ok_or_else(|| NexusError::new(ErrorKind::Unsupported, "This transfer is not waiting in the queue any more.").op("reorder"))?;
            let to = (at as i64 + by as i64).clamp(0, q.waiting.len() as i64 - 1) as usize;
            let w = q.waiting.remove(at).unwrap();
            q.waiting.insert(to, w);
        }
        self.number_queue();
        Ok(())
    }

    fn finish(&self, id: u64, status: JobStatus, message: Option<String>) {
        self.update(id, true, |s| {
            s.status = status;
            s.current = None;
            s.conflict = None;
            s.checking = false;
            s.queue_place = None;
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
        // Not started yet: gone at once, not only when its turn comes.
        let waiting = {
            let mut q = self.inner.queue.lock().unwrap();
            let at = q.waiting.iter().position(|w| w.id == id);
            at.and_then(|at| q.waiting.remove(at))
        };
        if waiting.is_some() {
            self.finish(id, JobStatus::Cancelled, None);
            self.number_queue();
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
        let waiting = self.is_waiting(id);
        self.update(id, true, |s| {
            if paused && matches!(s.status, JobStatus::Running | JobStatus::Queued) {
                s.status = JobStatus::Paused;
            } else if !paused && s.status == JobStatus::Paused {
                s.status = if waiting { JobStatus::Queued } else { JobStatus::Running };
            }
        });
        if !paused {
            self.start_waiting();
        }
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
        let (origin, failed) = self.inner.jobs.lock().unwrap().iter().find(|j| j.snap.id == id).map(|j| (j.origin.clone(), j.failed.clone())).unwrap_or((Origin::Other, None));
        let again = match (origin, failed) {
            // Only what failed: files that arrived are left alone and not asked about.
            (Origin::User | Origin::Replay(Again { what: Replay::CopyAgain(_), .. }), Some(what)) => Some((what, true)),
            (Origin::Other, Some(what)) => Some((what, false)),
            (Origin::Retry { by_user, .. }, Some(what)) => Some((what, by_user)),
            (Origin::Retry { what, by_user }, None) => Some((what, by_user)),
            (Origin::Replay(again), _) => return self.replay(again),
            _ => None,
        };
        if let Some((what, by_user)) = again {
            let fs = |p: &str| (self.inner.resolve)(p).map_err(|e| e.op("retry"));
            let ends = Ends { src_fs: fs(&s.provider_id)?, src_provider: s.provider_id.clone(), dst_fs: fs(&s.destination_provider_id)?, dst_provider: s.destination_provider_id.clone() };
            let sources = what.items.iter().map(|i| i.0.clone()).collect();
            return Ok(self.launch(s.kind, ends, sources, s.destination.clone(), s.policy, Origin::Retry { what, by_user }));
        }
        let origin = self.inner.jobs.lock().unwrap().iter().find(|j| j.snap.id == id).map(|j| j.origin.clone()).unwrap_or(Origin::Other);
        // Retrying with Ask means files that already arrived show up as conflicts the user can skip.
        self.start_as(origin, s.kind, &s.provider_id, s.sources.clone(), &s.destination_provider_id, &s.destination, s.policy)
    }

    pub fn clear_finished(&self) {
        self.inner.jobs.lock().unwrap().retain(|j| !j.snap.status.is_finished());
    }
}

fn not_found(id: u64) -> NexusError {
    NexusError::new(ErrorKind::NotFound, format!("Transfer #{id} no longer exists."))
}

enum Step {
    Mkdir { dst: String },
    File { src: String, dst: String, size: u64 },
    /// Move of a whole top-level item by rename (same volume / same server), no destination conflict.
    RenameWhole { src: String, dst: String, bytes: u64, files: u64 },
}

struct Runner {
    mgr: TransferManager,
    id: u64,
    ctl: Arc<JobControl>,
    kind: TransferKind,
    src_fs: Arc<dyn Vfs>,
    sources: Vec<String>,
    dst_fs: Arc<dyn Vfs>,
    dest: String,
    /// Source and destination are on the same provider.
    same_provider: bool,
    sticky: Option<ConflictAction>,
    conflicts_seen: u32,
    last_emit: Instant,
    window_start: Instant,
    window_bytes: u64,
    /// Source directories that may be removed after a copy-based move, deepest first.
    moved_dirs: Vec<String>,
    origin: Origin,
    done: Record,
    /// Source and copy of the last copied file, as they were right after.
    copied: Option<(VStat, VStat)>,
    failed: Failed,
}

enum Resolution {
    Write { dst: String, replace: bool },
    Skip,
    Cancel,
}

const CANCELLED_MSG: &str = "Cancelled. Files that finished before cancelling were kept.";

impl Runner {
    #[allow(clippy::too_many_arguments)]
    fn new(
        mgr: TransferManager,
        id: u64,
        ctl: Arc<JobControl>,
        kind: TransferKind,
        src_fs: Arc<dyn Vfs>,
        sources: Vec<String>,
        dst_fs: Arc<dyn Vfs>,
        dest: String,
        policy: ConflictPolicy,
        origin: Origin,
    ) -> Self {
        let same_provider = src_fs.provider_id() == dst_fs.provider_id();
        Self {
            mgr,
            id,
            ctl,
            kind,
            src_fs,
            sources,
            dst_fs,
            dest,
            same_provider,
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
            origin,
            done: Record::default(),
            copied: None,
            failed: Failed::default(),
        }
    }

    fn cancelled(&self) -> bool {
        self.ctl.cancel.load(Ordering::Relaxed)
    }

    fn issue(&self, warn: bool, path: &str, message: String) {
        self.mgr.update(self.id, true, |s| {
            let it = ItemIssue { path: path.to_string(), message };
            if warn {
                s.warnings.push(it)
            } else {
                s.errors.push(it)
            }
        });
    }

    /// An error of one item that Retry can do again by itself.
    fn fail(&mut self, src: &str, dst: &str, message: String) {
        self.failed.items.push((src.into(), dst.into()));
        self.issue(false, src, message);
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

    /// Moves by rename only within one provider, and only where it can rename between the two places.
    fn rename_possible(&self, src: &str, dst: &str) -> bool {
        self.kind == TransferKind::Move && self.same_provider && self.src_fs.can_rename(src, dst)
    }

    fn run(mut self) {
        if self.kind == TransferKind::Compress {
            return self.run_compress();
        }
        if let Some(archive) = self.dst_fs.archive().filter(|_| self.kind != TransferKind::Remove) {
            return self.run_into_archive(archive);
        }
        let (status, message) = self.run_steps();
        self.offer_undo();
        self.keep_failed(status);
        self.mgr.finish(self.id, status, message);
    }

    /// Retry can be limited to what failed if that is all that is missing.
    fn keep_failed(&mut self, status: JobStatus) {
        let failed = std::mem::take(&mut self.failed);
        let n = failed.items.len();
        let all = self.mgr.get(self.id).is_some_and(|s| s.errors.len() == n);
        let undo = matches!(&self.origin, Origin::Replay(Again { what: Replay::MoveBack(_) | Replay::RemoveCopies(_), .. }));
        if status == JobStatus::Cancelled || n == 0 || !all || undo {
            return;
        }
        if let Some(j) = self.mgr.inner.jobs.lock().unwrap().iter_mut().find(|j| j.snap.id == self.id) {
            j.failed = Some(Arc::new(failed));
            j.snap.retry_items = n as u64;
        }
    }

    /// What folder rules do is not recorded.
    fn recording(&self) -> bool {
        !matches!(self.origin, Origin::Other | Origin::Retry { by_user: false, .. }) && self.done.pairs.len() + self.done.copies.len() <= MAX_UNDO_PAIRS
    }

    fn moved(&mut self, src: &str, dst: &str) {
        if self.recording() {
            self.done.pairs.push((src.into(), dst.into()));
        }
    }

    /// Also after a cancel or an error: whatever was done can be undone.
    fn offer_undo(&mut self) {
        let recording = self.recording();
        let mut done = std::mem::take(&mut self.done);
        let nothing = done.pairs.is_empty() && done.copies.is_empty() && done.removed_dirs.is_empty() && (self.kind != TransferKind::Copy || done.created_dirs.is_empty());
        if !recording || nothing {
            return;
        }
        let Some(job) = self.mgr.get(self.id) else { return };
        if let Origin::Replay(Again { what: Replay::RemoveCopies(r), .. }) = &self.origin {
            (done.src_provider, done.dst_provider) = (r.src_provider.clone(), r.dst_provider.clone());
            (done.sources, done.destination) = (r.sources.clone(), r.destination.clone());
        } else {
            (done.src_provider, done.dst_provider) = (job.provider_id, job.destination_provider_id);
            (done.sources, done.destination) = (self.sources.clone(), self.dest.clone());
        }
        let again = matches!(&self.origin, Origin::Replay(a) if a.back);
        let names: Vec<String> = done.sources.iter().filter_map(|s| self.src_fs.file_name(s)).collect();
        let replaced = match done.replaced {
            1 => "a file".to_string(),
            n => format!("{n} files"),
        };
        let note = match self.kind {
            TransferKind::Copy => Some(format!(
                "The copies are deleted for good; the originals stay. A copy is kept if it was changed, or if its original was changed or is gone.{}",
                if done.replaced > 0 { format!(" This copy replaced {replaced}, which can't be restored, so what is there now stays.") } else { String::new() }
            )),
            TransferKind::Move if done.replaced > 0 && again => Some(format!("Undoing this move replaced {replaced}. Doing it again moves yours, but what was replaced can't be restored.")),
            TransferKind::Move if done.replaced > 0 => Some(format!("This move replaced {replaced}. Undoing moves yours back, but what was replaced can't be restored.")),
            _ => None,
        };
        let (verb, what) = match self.kind {
            TransferKind::Move => ("move", Replay::MoveBack(Arc::new(done))),
            TransferKind::Remove => ("copy", Replay::CopyAgain(Arc::new(done))),
            _ => ("copy", Replay::RemoveCopies(Arc::new(done))),
        };
        let (log, action) = (self.mgr.undo_log(), undo::Action::Transfer(what));
        match &self.origin {
            Origin::Replay(a) => log.replayed(a.back, a.epoch, a.label.clone(), note, action),
            _ => log.push(format!("{verb} of {}", undo::what(&names)), note, action),
        }
    }

    /// Undo a copy. A copy is only deleted while it is what was written and its original is
    /// still there, unchanged: nothing is lost, and the copy can be made again.
    fn run_remove(&mut self, record: &Record) -> (JobStatus, Option<String>) {
        let paused = self.ctl.paused.load(Ordering::Relaxed);
        self.mgr.update(self.id, true, |s| {
            s.total_bytes = record.copies.iter().map(|c| c.size).sum();
            s.total_files = record.copies.len() as u64;
            s.status = if paused { JobStatus::Paused } else { JobStatus::Running };
        });
        let is = |st: Option<VStat>, size: u64, modified: Option<i64>| st.is_some_and(|s| s.kind == VKind::File && s.size == size && s.modified == modified);
        for c in &record.copies {
            self.wait_if_paused();
            if self.cancelled() {
                return (JobStatus::Cancelled, Some("Cancelled. Copies deleted before cancelling are gone; the originals were not touched.".into()));
            }
            self.mgr.update(self.id, false, |s| s.current = Some(c.dst.clone()));
            let mut removed = false;
            match self.src_fs.lstat(&c.dst) {
                Ok(None) => {} // deleted by hand already
                Ok(st) if !is(st, c.size, c.dst_modified) => self.issue(true, &c.dst, "Kept: it was changed after it was copied.".into()),
                Ok(_) => match self.dst_fs.lstat(&c.src) {
                    Ok(st) if !is(st, c.size, c.src_modified) => self.issue(true, &c.dst, "Kept: its original was changed or is gone, so this may be the only copy.".into()),
                    Err(e) => self.issue(true, &c.dst, format!("Kept: its original could not be checked. {}", io_msg(&e, &c.src))),
                    Ok(_) => match self.src_fs.remove_file(&c.dst) {
                        Ok(()) => {
                            removed = true;
                            if self.recording() {
                                self.done.copies.push(c.clone());
                            }
                        }
                        Err(e) => self.issue(false, &c.dst, io_msg(&e, &c.dst)),
                    },
                },
                Err(e) => self.issue(false, &c.dst, io_msg(&e, &c.dst)),
            }
            self.mgr.update(self.id, false, |s| {
                s.done_bytes += c.size;
                if removed {
                    s.done_files += 1;
                } else {
                    s.skipped_files += 1;
                }
            });
            self.progress(0, false);
        }
        // Folders the copy made go too, if nothing else is in them.
        for d in record.created_dirs.iter().rev() {
            if self.src_fs.remove_dir(d).is_ok() {
                self.done.removed_dirs.push(d.clone());
            }
        }
        let s = self.mgr.get(self.id).unwrap();
        let status = match (s.errors.is_empty(), s.warnings.is_empty()) {
            (true, true) => JobStatus::Completed,
            (false, _) if s.done_files == 0 => JobStatus::Failed,
            _ => JobStatus::CompletedWithErrors,
        };
        (status, None)
    }

    /// The steps that make undone copies again.
    fn plan_copies(&mut self, record: &Record) -> Vec<Step> {
        let mut steps: Vec<Step> = record.removed_dirs.iter().rev().map(|d| Step::Mkdir { dst: d.clone() }).collect();
        let mut parents: HashSet<String> = record.removed_dirs.iter().cloned().collect();
        for c in &record.copies {
            if self.cancelled() {
                break;
            }
            let size = match self.src_fs.lstat(&c.src) {
                Ok(Some(st)) if st.kind == VKind::File => st.size,
                Ok(_) => {
                    self.issue(false, &c.src, "The original no longer exists.".into());
                    continue;
                }
                Err(e) => {
                    self.issue(false, &c.src, io_msg(&e, &c.src));
                    continue;
                }
            };
            if let Some(dir) = self.dst_fs.parent(&c.dst) {
                if parents.insert(dir.clone()) && matches!(self.dst_fs.lstat(&dir), Ok(None)) {
                    steps.push(Step::Mkdir { dst: dir });
                }
            }
            steps.push(Step::File { src: c.src.clone(), dst: c.dst.clone(), size });
        }
        steps
    }

    fn run_steps(&mut self) -> (JobStatus, Option<String>) {
        self.mgr.update(self.id, true, |s| s.status = JobStatus::Planning);
        let steps = match self.origin.clone() {
            Origin::Replay(Again { what: Replay::RemoveCopies(record), .. }) => return self.run_remove(&record),
            Origin::Replay(Again { what: Replay::MoveBack(record), .. }) => self.plan_undo(&record),
            Origin::Replay(Again { what: Replay::CopyAgain(record), .. }) => self.plan_copies(&record),
            Origin::Retry { what, .. } => self.plan_retry(&what),
            _ => self.plan(),
        };
        if self.cancelled() {
            return (JobStatus::Cancelled, None);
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

        let mut steps = VecDeque::from(steps);
        while let Some(step) = steps.pop_front() {
            self.wait_if_paused();
            if self.cancelled() {
                return (JobStatus::Cancelled, Some(CANCELLED_MSG.into()));
            }
            match step {
                Step::Mkdir { dst } => {
                    let new = self.recording() && matches!(self.dst_fs.lstat(&dst), Ok(None));
                    match self.dst_fs.mkdir_all(&dst) {
                        Ok(()) if new => self.done.created_dirs.push(dst),
                        Ok(()) => {}
                        Err(e) => self.issue(false, &dst, io_msg(&e, &dst)),
                    }
                }
                Step::RenameWhole { src, dst, bytes, files } => {
                    self.mgr.update(self.id, true, |s| s.current = Some(src.clone()));
                    // The plan may be old by now: something with this name can have appeared since,
                    // also from an earlier step (two sources with the same name).
                    let renamed = match self.dst_fs.lstat(&dst) {
                        Ok(Some(_)) => Err(io::ErrorKind::AlreadyExists.into()),
                        _ => self.src_fs.rename(&src, &dst, false),
                    };
                    match renamed {
                        // Then it is an ordinary conflict: folders merge, files ask or follow the policy.
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                            let mut again = vec![];
                            match self.src_fs.lstat(&src) {
                                Ok(Some(st)) if st.kind == VKind::Dir => self.plan_dir(&src, &dst, &mut again),
                                Ok(Some(st)) => again.push(Step::File { src, dst, size: st.size }),
                                Ok(None) => self.issue(false, &src, "It no longer exists.".into()),
                                Err(e) => self.issue(false, &src, io_msg(&e, &src)),
                            }
                            again.into_iter().rev().for_each(|st| steps.push_front(st));
                        }
                        Ok(()) => {
                            self.moved(&src, &dst);
                            self.mgr.update(self.id, true, |s| {
                                s.done_files += files;
                                s.verified_files += files;
                            });
                            self.progress(bytes, true);
                        }
                        Err(e) => self.fail(&src, &dst, io_msg(&e, &src)),
                    }
                }
                Step::File { src, dst, size } => {
                    if !self.file_step(&src, &dst, size) {
                        return (JobStatus::Cancelled, Some(CANCELLED_MSG.into()));
                    }
                }
            }
        }

        // Copy-based move: remove source folders that are now empty. Non-empty
        // folders (something was skipped or failed) are left alone.
        for d in std::mem::take(&mut self.moved_dirs) {
            if self.src_fs.remove_dir(&d).is_ok() {
                self.done.removed_dirs.push(d);
            } else {
                self.failed.dirs.push(d);
            }
        }

        let s = self.mgr.get(self.id).unwrap();
        let status = if s.errors.is_empty() {
            JobStatus::Completed
        } else if s.done_files == 0 && s.total_files > 0 {
            JobStatus::Failed
        } else {
            JobStatus::CompletedWithErrors
        };
        (status, None)
    }

    /// The steps that put a recorded move back. Sources and destinations are swapped already.
    fn plan_undo(&mut self, record: &Record) -> Vec<Step> {
        let mut steps: Vec<Step> = record.removed_dirs.iter().rev().map(|d| Step::Mkdir { dst: d.clone() }).collect();
        let mut parents: HashSet<String> = record.removed_dirs.iter().cloned().collect();
        for (was, now) in record.pairs.iter().rev() {
            if self.cancelled() {
                break;
            }
            let st = match self.src_fs.lstat(now) {
                Ok(Some(st)) => st,
                Ok(None) => {
                    // Already back where it was (an earlier attempt, or by hand)?
                    if !matches!(self.dst_fs.lstat(was), Ok(Some(_))) {
                        self.issue(false, now, "It is no longer where it was moved to.".into());
                    }
                    continue;
                }
                Err(e) => {
                    self.issue(false, now, io_msg(&e, now));
                    continue;
                }
            };
            // The folder it was in may have been deleted since.
            if let Some(dir) = self.dst_fs.parent(was) {
                if parents.insert(dir.clone()) && matches!(self.dst_fs.lstat(&dir), Ok(None)) {
                    steps.push(Step::Mkdir { dst: dir });
                }
            }
            if self.rename_possible(now, was) && matches!(self.dst_fs.lstat(was), Ok(None)) {
                let (bytes, files) = if st.kind == VKind::Dir { tree_size(self.src_fs.as_ref(), now) } else { (st.size, 1) };
                steps.push(Step::RenameWhole { src: now.clone(), dst: was.clone(), bytes, files });
            } else if st.kind == VKind::Dir {
                self.plan_dir(now, was, &mut steps);
            } else if st.kind == VKind::File {
                steps.push(Step::File { src: now.clone(), dst: was.clone(), size: st.size });
            } else {
                self.issue(true, now, "Skipped: it is no longer a regular file.".into());
            }
        }
        // Folders the move made go again, if nothing else is in them by then.
        self.moved_dirs.extend(record.created_dirs.iter().rev().cloned());
        steps
    }

    /// The steps for what failed before.
    fn plan_retry(&mut self, failed: &Failed) -> Vec<Step> {
        let mut steps = vec![];
        let mut parents = HashSet::new();
        for (src, dst) in &failed.items {
            if self.cancelled() {
                break;
            }
            let st = match self.src_fs.lstat(src) {
                Ok(Some(st)) => st,
                Ok(None) => {
                    // A move that did succeed when this was tried before?
                    if self.kind != TransferKind::Move || !matches!(self.dst_fs.lstat(dst), Ok(Some(_))) {
                        self.fail(src, dst, "It no longer exists.".into());
                    }
                    continue;
                }
                Err(e) => {
                    self.fail(src, dst, io_msg(&e, src));
                    continue;
                }
            };
            if let Some(dir) = self.dst_fs.parent(dst) {
                if parents.insert(dir.clone()) && matches!(self.dst_fs.lstat(&dir), Ok(None)) {
                    steps.push(Step::Mkdir { dst: dir });
                }
            }
            match st.kind {
                VKind::Dir => self.plan_dir(src, dst, &mut steps),
                VKind::File => steps.push(Step::File { src: src.clone(), dst: dst.clone(), size: st.size }),
                _ => self.issue(true, src, "Skipped: it is no longer a regular file.".into()),
            }
        }
        self.moved_dirs.extend(failed.dirs.iter().cloned());
        steps
    }

    /// Walk sources into steps without following links.
    fn plan(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        for src in self.sources.clone() {
            if self.cancelled() {
                break;
            }
            let Some(name) = self.src_fs.file_name(&src) else { continue };
            let mut dst = self.dst_fs.join(&self.dest, &name);
            let st = match self.src_fs.lstat(&src) {
                Ok(Some(st)) => st,
                Ok(None) => {
                    self.issue(false, &src, "It no longer exists.".into());
                    continue;
                }
                Err(e) => {
                    self.issue(false, &src, io_msg(&e, &src));
                    continue;
                }
            };
            if st.kind == VKind::Link {
                self.issue(true, &src, "Skipped: links are not followed or copied yet.".into());
                self.mgr.update(self.id, false, |s| s.skipped_files += 1);
                continue;
            }
            if self.same_provider && self.src_fs.same_path(&src, &dst) {
                if self.kind == TransferKind::Move {
                    self.issue(true, &src, "Skipped: it is already in this folder.".into());
                    continue;
                }
                // Copy into the same folder: always make a new name, never "replace" the source.
                dst = unique_destination(self.dst_fs.as_ref(), &dst);
            }
            if self.rename_possible(&src, &dst) && matches!(self.dst_fs.lstat(&dst), Ok(None)) {
                let (bytes, files) = if st.kind == VKind::Dir { tree_size(self.src_fs.as_ref(), &src) } else { (st.size, 1) };
                steps.push(Step::RenameWhole { src, dst, bytes, files });
                continue;
            }
            match st.kind {
                VKind::Dir => self.plan_dir(&src, &dst, &mut steps),
                VKind::Other => {
                    let dest = self.dest.clone();
                    self.plan_other(&src, &dest, &name, &mut steps);
                }
                _ => steps.push(Step::File { src, dst, size: st.size }),
            }
        }
        steps
    }

    /// Something that is neither a file nor a folder: a pipe on a server, or a document that
    /// exists only on a website and may be saved as a file.
    fn plan_other(&mut self, src: &str, dir: &str, name: &str, steps: &mut Vec<Step>) {
        let dst = self.dst_fs.join(dir, name);
        if self.rename_possible(src, &dst) {
            return steps.push(Step::File { src: src.into(), dst, size: 0 });
        }
        let why = match self.src_fs.exported(src) {
            Err(e) => return self.fail(src, &dst, io_msg(&e, src)),
            Ok(Some((src, name))) if self.kind == TransferKind::Copy => {
                return steps.push(Step::File { src, dst: self.dst_fs.join(dir, &name), size: 0 });
            }
            Ok(Some((_, name))) => format!("Not moved: outside its website it can only be saved as a converted copy (\"{name}\"). Copy it instead; the original stays where it is."),
            Ok(None) => "Skipped: not a regular file (device, socket or pipe).".into(),
        };
        self.issue(true, src, why);
        self.mgr.update(self.id, false, |s| s.skipped_files += 1);
    }

    fn plan_dir(&mut self, src: &str, dst: &str, steps: &mut Vec<Step>) {
        if matches!(self.dst_fs.lstat(dst), Ok(Some(st)) if st.kind != VKind::Dir) {
            self.issue(false, src, format!("A file named \"{dst}\" is in the way of this folder."));
            return;
        }
        steps.push(Step::Mkdir { dst: dst.to_string() });
        let items = match self.src_fs.list(src) {
            Ok(r) => r,
            Err(e) => {
                self.fail(src, dst, io_msg(&e, src));
                return;
            }
        };
        for (name, st) in items {
            if self.cancelled() {
                return;
            }
            let p = self.src_fs.join(src, &name);
            let d = self.dst_fs.join(dst, &name);
            match st.kind {
                VKind::Link => {
                    self.issue(true, &p, "Skipped: links are not followed or copied yet.".into());
                    self.mgr.update(self.id, false, |s| s.skipped_files += 1);
                }
                VKind::Dir => self.plan_dir(&p, &d, steps),
                VKind::Other => self.plan_other(&p, dst, &name, steps),
                VKind::File => steps.push(Step::File { src: p, dst: d, size: st.size }),
            }
        }
        if self.kind == TransferKind::Move {
            self.moved_dirs.push(src.to_string()); // children pushed earlier, so deepest come first
        }
    }

    fn resolve(&mut self, src: &str, dst: &str) -> Resolution {
        let dst_st = match self.dst_fs.lstat(dst) {
            Ok(None) => return Resolution::Write { dst: dst.to_string(), replace: false },
            Ok(Some(st)) => st,
            Err(e) => {
                self.fail(src, dst, format!("Could not check the destination: {}", io_msg(&e, dst)));
                return Resolution::Skip;
            }
        };
        if dst_st.kind == VKind::Dir {
            self.fail(src, dst, format!("A folder named \"{dst}\" is in the way of this file."));
            return Resolution::Skip;
        }
        let action = match self.sticky {
            Some(a) => a,
            None => {
                let src_st = self.src_fs.lstat(src).ok().flatten();
                let (tx, rx) = mpsc::channel();
                *self.ctl.conflict_tx.lock().unwrap() = Some(tx);
                let conflict = Conflict {
                    source: src.to_string(),
                    destination: dst.to_string(),
                    source_size: src_st.map(|m| m.size),
                    destination_size: Some(dst_st.size),
                    source_modified: src_st.and_then(|m| m.modified),
                    destination_modified: dst_st.modified,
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
            ConflictAction::Replace => Resolution::Write { dst: dst.to_string(), replace: true },
            ConflictAction::KeepBoth => Resolution::Write { dst: unique_destination(self.dst_fs.as_ref(), dst), replace: false },
            ConflictAction::Cancel => Resolution::Cancel,
        }
    }

    /// Returns false if the job was cancelled.
    fn file_step(&mut self, src: &str, dst: &str, size: u64) -> bool {
        self.mgr.update(self.id, true, |s| s.current = Some(src.to_string()));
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

        // Move of a single file within one volume/server: rename.
        if self.rename_possible(src, &target) {
            match self.src_fs.rename(src, &target, replace) {
                Ok(()) => {
                    self.moved(src, &target);
                    self.done.replaced += replace as u64;
                    self.mgr.update(self.id, false, |s| {
                        s.done_files += 1;
                        s.verified_files += 1;
                    });
                    self.progress(size, true);
                }
                Err(e) => self.fail(src, dst, io_msg(&e, src)),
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
                    match self.src_fs.remove_file(src) {
                        Ok(()) => {
                            self.moved(src, &target);
                            self.done.replaced += replace as u64;
                        }
                        Err(e) => self.fail(src, dst, format!("Copied and verified, but the original could not be removed: {}", io_msg(&e, src))),
                    }
                } else if replace {
                    self.done.replaced += 1;
                } else if let (Some((from, to)), true) = (self.copied.take(), self.recording()) {
                    self.done.copies.push(Copied { src: src.into(), dst: target, size: from.size, src_modified: from.modified, dst_modified: to.modified });
                }
                true
            }
            Ok(false) => false,
            Err(msg) => {
                self.fail(src, dst, msg);
                true
            }
        }
    }

    /// Copy via a temporary file, verify size, then rename into place.
    /// Ok(false) means cancelled.
    fn copy_file(&mut self, src: &str, dst: &str, replace: bool) -> Result<bool, String> {
        let src_fs = self.src_fs.clone();
        let dst_fs = self.dst_fs.clone();
        let src_st = match src_fs.lstat(src) {
            Ok(Some(st)) => st,
            Ok(None) => return Err("It no longer exists.".into()),
            Err(e) => return Err(io_msg(&e, src)),
        };
        if src_fs.identity(src).is_some_and(|a| Some(a) == dst_fs.identity(dst)) {
            return Err("The source and the destination are the same file, reached in two ways. Nothing was changed.".into());
        }
        let tmp = partial_path(dst_fs.as_ref(), dst, &src_st);
        let cleanup = || {
            let _ = dst_fs.remove_file(&tmp);
        };

        // Continue an earlier attempt when its partial file still matches the source.
        let can_append = dst_fs.can_append();
        let mut written: u64 = if can_append { resumable(src_fs.as_ref(), src, dst_fs.as_ref(), &tmp, src_st.size).unwrap_or(0) } else { 0 };
        let opened = if written > 0 {
            match (src_fs.open_read_at(src, written), dst_fs.append(&tmp, written)) {
                (Ok(i), Ok(o)) => Some((i, o)),
                _ => None,
            }
        } else {
            None
        };
        let (mut input, mut out) = match opened {
            Some(pair) => {
                self.mgr.update(self.id, false, |s| s.resumed_files += 1);
                self.progress(written, true);
                pair
            }
            None => {
                written = 0;
                let input = src_fs.open_read(src).map_err(|e| io_msg(&e, src))?;
                let out = dst_fs.create_for(&tmp, dst, src_st.size, src_st.modified).map_err(|e| io_msg(&e, dst))?;
                (input, out)
            }
        };
        if let Some(mark) = src_fs.origin_mark(src) {
            dst_fs.set_origin_mark(&tmp, &mark);
        }
        // What is read from the source is hashed as it passes, to compare with the copy later.
        let read_back = match self.mgr.verify_mode() {
            VerifyMode::Size => false,
            VerifyMode::Moves => self.kind == TransferKind::Move,
            VerifyMode::Always => true,
        };
        let mut hash = (read_back && !dst_fs.holds_uploads()).then(Sha256::new);
        if let (Some(h), true) = (&mut hash, written > 0) {
            // Continuing an earlier part: only its end was compared so far, so check all of it.
            let part = src_fs.open_read(src).map_err(|e| io_msg(&e, src))?;
            if !self.hash_into(h, part.take(written)).map_err(|e| io_msg(&e, src))? {
                drop(out);
                cleanup();
                return Ok(false);
            }
        }
        // A failure part-way keeps what was copied so a retry can continue from it.
        let kept = |written: u64, msg: String| -> String {
            if written > 0 && can_append {
                format!("{msg} The part already copied was kept next to the destination; Retry continues from there.")
            } else {
                msg
            }
        };
        let mut buf = vec![0u8; 1 << 20];
        loop {
            self.wait_if_paused();
            if self.cancelled() {
                drop(out);
                cleanup();
                return Ok(false);
            }
            let most = self.mgr.chunk();
            let n = match input.read(&mut buf[..most]) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let _ = out.finish(None);
                    if written == 0 || !can_append {
                        cleanup();
                    }
                    return Err(kept(written, io_msg(&e, src)));
                }
            };
            if let Err(e) = out.write_all(&buf[..n]) {
                drop(out);
                // How much reached the disk is unknown; the next attempt re-checks the tail.
                if written == 0 || !can_append {
                    cleanup();
                }
                return Err(kept(written, io_msg(&e, dst)));
            }
            if let Some(h) = &mut hash {
                h.update(&buf[..n]);
            }
            written += n as u64;
            self.progress(n as u64, false);
            self.mgr.throttle(n, &self.ctl);
        }
        drop(input);
        if let Err(e) = out.finish(src_st.modified) {
            cleanup();
            return Err(io_msg(&e, dst));
        }

        // Verify: the written file must match the source size.
        let mut copy_st = dst_fs.lstat(&tmp).ok().flatten();
        let actual = copy_st.map(|m| m.size).unwrap_or(u64::MAX);
        if actual != src_st.size || written != src_st.size {
            cleanup();
            return Err(format!("Verification failed: wrote {actual} bytes but the source has {} bytes. The source was not changed.", src_st.size));
        }
        // The source must still be the file that was read.
        match src_fs.lstat(src) {
            Ok(Some(now)) if now.size == src_st.size && now.modified == src_st.modified => {}
            _ => {
                cleanup();
                return Err("It changed while it was being copied, so the copy was discarded. Try again when nothing is writing to it.".into());
            }
        }
        if let Some(h) = hash {
            self.mgr.update(self.id, true, |s| s.checking = true);
            let mut copy = Sha256::new();
            let done = dst_fs.open_read(&tmp).and_then(|r| self.hash_into(&mut copy, r));
            self.mgr.update(self.id, true, |s| s.checking = false);
            match done {
                Ok(true) if copy.finalize() == h.finalize() => self.mgr.update(self.id, false, |s| s.read_back_files += 1),
                Ok(true) => {
                    cleanup();
                    return Err("Verification failed: reading the copy back gave different contents, so it was discarded. The source was not changed. The destination drive or connection may be faulty.".into());
                }
                Ok(false) => {
                    cleanup();
                    return Ok(false);
                }
                Err(e) => {
                    cleanup();
                    return Err(format!("The copy could not be read back to check it: {}", io_msg(&e, dst)));
                }
            }
        }
        if replace {
            // The same folder can be reachable in two ways (a drive and a share of it). Replacing a
            // file with itself, and then removing the "source" of a move, would delete the only copy.
            let same_name = match (src_fs.file_name(src), dst_fs.file_name(dst)) {
                (Some(a), Some(b)) => a.to_lowercase() == b.to_lowercase(),
                _ => false,
            };
            if let (true, Some(dir), Some(t)) = (same_name, src_fs.parent(src), dst_fs.file_name(&tmp)) {
                if !matches!(src_fs.lstat(&src_fs.join(&dir, &t)), Ok(None)) {
                    cleanup();
                    return Err("The source and the destination are the same file, reached in two ways. Nothing was changed.".into());
                }
            }
            dst_fs.keep_attributes(dst, &tmp);
        }
        if replace || self.kind == TransferKind::Move {
            if let Err(e) = dst_fs.sync_file(&tmp) {
                cleanup();
                return Err(format!("The copy could not be written to the disk completely: {}", io_msg(&e, dst)));
            }
        }
        if let Err(e) = dst_fs.rename(&tmp, dst, replace) {
            cleanup();
            return Err(if e.kind() == io::ErrorKind::AlreadyExists && !replace {
                format!("\"{dst}\" appeared while copying; it was not overwritten.")
            } else {
                io_msg(&e, dst)
            });
        }
        if dst_fs.holds_uploads() {
            // Only now can it be looked at.
            copy_st = dst_fs.lstat(dst).map_err(|e| format!("The copy could not be checked: {}", io_msg(&e, dst)))?;
            if copy_st.map(|c| c.size) != Some(src_st.size) {
                return Err("Verification failed: the copy on the server doesn't have the size of the source. The source was not changed.".into());
            }
            // Two servers' names can lead to the same file. Then the source is what was just written.
            if replace && !matches!(src_fs.lstat(src), Ok(Some(now)) if now.size == src_st.size && now.modified == src_st.modified) {
                return Err("The source changed when the copy was stored, so it was kept. They may be the same file, reached in two ways.".into());
            }
        }
        self.copied = copy_st.map(|c| (src_st, c));
        Ok(true)
    }

    /// Hash everything `r` gives. Ok(false) = cancelled.
    fn hash_into(&mut self, h: &mut Sha256, mut r: impl Read) -> io::Result<bool> {
        let mut buf = vec![0u8; 1 << 20];
        loop {
            self.wait_if_paused();
            if self.cancelled() {
                return Ok(false);
            }
            let most = self.mgr.chunk();
            match r.read(&mut buf[..most]) {
                Ok(0) => return Ok(true),
                Ok(n) => {
                    h.update(&buf[..n]);
                    self.mgr.throttle(n, &self.ctl);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

/// How many bytes compared when continuing a partial copy.
const RESUME_CHECK: u64 = 256 * 1024;

/// The temporary name for copying `src_st` to `dst`. It carries the source's size and
/// date, so a partial file is only ever continued from the same version of the source.
pub(crate) fn partial_path(fs: &dyn Vfs, dst: &str, src_st: &VStat) -> String {
    let name = fs.file_name(dst).unwrap_or_default();
    let parent = fs.parent(dst).unwrap_or_default();
    let tag = format!("{:x}-{:x}", src_st.size, src_st.modified.unwrap_or(0));
    fs.join(&parent, &format!("{name}.{tag}.nexus-partial"))
}

/// Bytes already copied that can be kept: the partial file's size, if it is a plain
/// file no longer than the source and its last bytes equal the source at that spot.
fn resumable(src_fs: &dyn Vfs, src: &str, dst_fs: &dyn Vfs, tmp: &str, src_size: u64) -> Option<u64> {
    let st = dst_fs.lstat(tmp).ok()??;
    if st.kind != VKind::File || st.size == 0 || st.size > src_size {
        return None;
    }
    let check = st.size.min(RESUME_CHECK);
    let from = st.size - check;
    let read = |fs: &dyn Vfs, path: &str| -> Option<Vec<u8>> {
        let mut v = Vec::with_capacity(check as usize);
        let mut r = fs.open_read_at(path, from).ok()?;
        (&mut r).take(check).read_to_end(&mut v).ok()?;
        (v.len() as u64 == check).then_some(v)
    };
    (read(src_fs, src)? == read(dst_fs, tmp)?).then_some(st.size)
}

fn tree_size(fs: &dyn Vfs, p: &str) -> (u64, u64) {
    let mut bytes = 0;
    let mut files = 0;
    if let Ok(items) = fs.list(p) {
        for (name, st) in items {
            match st.kind {
                VKind::Dir => {
                    let (b, f) = tree_size(fs, &fs.join(p, &name));
                    bytes += b;
                    files += f;
                }
                VKind::File => {
                    bytes += st.size;
                    files += 1;
                }
                _ => {}
            }
        }
    }
    (bytes, files)
}

#[cfg(test)]
mod tests;
