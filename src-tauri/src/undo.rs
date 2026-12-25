//! Undo (Ctrl+Z) and redo (Ctrl+Y) for renames, new folders, moves, copies and Recycle Bin deletes.
//!
//! The lists live in memory, newest last, shared by every window. Undoing and redoing follow
//! the same rules as doing: nothing is overwritten without a decision, moves run through the
//! transfer queue (copied, verified, then the source removed), a new folder is only removed
//! while it is empty, and a copy only while it is unchanged and its original still exists.
//! Folder rules are not recorded: Ctrl+Z is for what the user did.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::providers::ProviderRegistry;
use crate::rename::{NewName, Renamed};
use crate::transfer::{vfs::{VKind, Vfs}, Again, Replay, TransferManager};
use serde::Serialize;
use std::sync::{Arc, Mutex};

const KEEP: usize = 50;

/// How to undo something, or do it again. Carrying one out gives its opposite.
#[derive(Debug, Clone)]
pub enum Action {
    /// `now` is the item's present path.
    Rename { provider: String, now: String, old_name: String },
    RenameMany { provider: String, names: Vec<NewName> },
    /// Remove a new folder.
    NewFolder { provider: String, path: String },
    CreateFolder { provider: String, parent: String, name: String },
    /// Put back what was deleted between these times (ms), which tells the right Recycle Bin
    /// entry from older ones.
    Restore { paths: Vec<String>, from: i64, to: i64 },
    /// Move to the Recycle Bin.
    Recycle { paths: Vec<String> },
    Transfer(Replay),
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UndoInfo {
    pub id: u64,
    /// Follows "Undo" or "Redo": `rename of "a.txt"`.
    pub label: String,
    /// What can't be brought back afterwards, to be confirmed first.
    pub note: Option<String>,
}

/// What Ctrl+Z and Ctrl+Y would do.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct UndoState {
    pub undo: Option<UndoInfo>,
    pub redo: Option<UndoInfo>,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UndoFolder {
    pub provider_id: String,
    pub path: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoResult {
    pub label: String,
    /// Moves and copies are undone by this transfer, which may still be running.
    pub job_id: Option<u64>,
    /// Folders whose contents changed.
    pub folders: Vec<UndoFolder>,
    /// It was done, but not for every item.
    pub problem: Option<String>,
}

struct Item {
    info: UndoInfo,
    action: Action,
    /// It failed once; it is dropped the next time, so it can't block older ones.
    failed: bool,
}

type OnChange = Box<dyn Fn(UndoState) + Send + Sync>;

#[derive(Default)]
struct Lists {
    last_id: u64,
    /// Counts what the user did, not undos and redos.
    epoch: u64,
    undo: Vec<Item>,
    redo: Vec<Item>,
}

impl Lists {
    fn of(&mut self, undo: bool) -> &mut Vec<Item> {
        if undo {
            &mut self.undo
        } else {
            &mut self.redo
        }
    }

    fn add(&mut self, undo: bool, label: String, note: Option<String>, action: Action) {
        self.last_id += 1;
        let info = UndoInfo { id: self.last_id, label, note };
        let list = self.of(undo);
        list.push(Item { info, action, failed: false });
        if list.len() > KEEP {
            list.remove(0);
        }
    }
}

#[derive(Default)]
struct Inner {
    lists: Mutex<Lists>,
    on_change: Mutex<Option<OnChange>>,
    /// One undo or redo at a time. Holds the transfer that is still doing it, if any.
    busy: tokio::sync::Mutex<Option<u64>>,
}

#[derive(Clone, Default)]
pub struct UndoLog(Arc<Inner>);

/// `"a.txt"` or `3 items`.
pub fn what(names: &[String]) -> String {
    match names {
        [one] => format!("\"{one}\""),
        _ => format!("{} items", names.len()),
    }
}

/// How to undo renaming several items.
pub fn renamed(provider: &str, fs: &dyn Vfs, done: &[Renamed]) -> Option<(String, Action)> {
    let names: Vec<NewName> = done.iter().filter_map(|r| Some(NewName { path: r.to.clone(), name: fs.file_name(&r.from)? })).collect();
    let old: Vec<String> = names.iter().map(|n| n.name.clone()).collect();
    (!names.is_empty()).then(|| (format!("rename of {}", what(&old)), Action::RenameMany { provider: provider.into(), names }))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// What a finished undo or redo leaves behind.
#[derive(Default)]
struct Outcome {
    job_id: Option<u64>,
    folders: Vec<UndoFolder>,
    /// How to reverse it. Transfers add theirs when they finish.
    opposite: Option<Action>,
    problem: Option<String>,
}

impl UndoLog {
    pub fn on_change(&self, f: impl Fn(UndoState) + Send + Sync + 'static) {
        *self.0.on_change.lock().unwrap() = Some(Box::new(f));
    }

    pub fn state(&self) -> UndoState {
        let l = self.0.lists.lock().unwrap();
        let top = |v: &Vec<Item>| v.last().map(|i| i.info.clone());
        UndoState { undo: top(&l.undo), redo: top(&l.redo) }
    }

    fn changed(&self) {
        if let Some(f) = &*self.0.on_change.lock().unwrap() {
            f(self.state());
        }
    }

    /// The user did something. What was undone before can't be redone any more: it may not fit.
    pub fn push(&self, label: String, note: Option<String>, undo: Action) {
        {
            let mut l = self.0.lists.lock().unwrap();
            l.epoch += 1;
            l.redo.clear();
            l.add(true, label, note, undo);
        }
        self.changed();
    }

    /// An undo (`back`) or redo is done; `opposite` reverses it. A redo is not offered if the
    /// user did something since the undo began (`epoch`).
    pub fn replayed(&self, back: bool, epoch: u64, label: String, note: Option<String>, opposite: Action) {
        {
            let mut l = self.0.lists.lock().unwrap();
            if back && l.epoch != epoch {
                return;
            }
            l.add(!back, label, note, opposite);
        }
        self.changed();
    }

    /// Undo (`back`) or redo the newest action, which must still be `id` (what the user was shown).
    pub async fn step(&self, back: bool, id: u64, registry: &ProviderRegistry, transfers: &TransferManager) -> NexusResult<UndoResult> {
        let op = if back { "undo" } else { "redo" };
        let err = |kind, m: &str| NexusError::new(kind, m).op(op);
        let mut busy = self.0.busy.lock().await;
        if busy.and_then(|job| transfers.get(job)).is_some_and(|j| !j.status.is_finished()) {
            return Err(err(ErrorKind::Unavailable, "The last undo or redo is still running.").hint("Try again when it has finished; the Transfers panel shows it."));
        }
        let (mut item, epoch) = {
            let mut l = self.0.lists.lock().unwrap();
            let epoch = l.epoch;
            let list = l.of(back);
            if list.last().map(|i| i.info.id) != Some(id) {
                return Err(err(ErrorKind::NotFound, "Something else was done since. Try again to see what is next."));
            }
            (list.pop().unwrap(), epoch)
        };
        let label = item.info.label.clone();
        let res = match run(&mut item.action, back, &label, epoch, registry, transfers).await {
            Ok(o) => {
                *busy = o.job_id;
                if let Some(opposite) = o.opposite {
                    self.replayed(back, epoch, label.clone(), None, opposite);
                }
                Ok(UndoResult { label, job_id: o.job_id, folders: o.folders, problem: o.problem })
            }
            Err(e) if e.kind != ErrorKind::NotFound && !item.failed => {
                item.failed = true;
                let mut l = self.0.lists.lock().unwrap();
                if back || l.epoch == epoch {
                    // Something done meanwhile stays the newest.
                    let list = l.of(back);
                    let at = list.iter().position(|i| i.info.id > item.info.id).unwrap_or(list.len());
                    list.insert(at, item);
                }
                Err(e.op(op))
            }
            Err(e) => Err(e.op(op)),
        };
        self.changed();
        res
    }
}

async fn run(action: &mut Action, back: bool, label: &str, epoch: u64, registry: &ProviderRegistry, transfers: &TransferManager) -> NexusResult<Outcome> {
    let folder = |provider: &str, path: &str| -> Vec<UndoFolder> {
        let parent = transfers.vfs(provider).ok().and_then(|fs| fs.parent(path));
        parent.map(|path| UndoFolder { provider_id: provider.into(), path }).into_iter().collect()
    };
    let folders_of = |paths: &[String]| {
        let mut all: Vec<UndoFolder> = vec![];
        for f in paths.iter().flat_map(|p| folder("local", p)) {
            if !all.contains(&f) {
                all.push(f);
            }
        }
        all
    };
    match action {
        Action::Rename { provider, now, old_name } => {
            let name = transfers.vfs(provider)?.file_name(now);
            let e = registry.get(provider)?.rename(now, old_name).await?;
            let opposite = name.map(|old_name| Action::Rename { provider: provider.clone(), now: e.path, old_name });
            Ok(Outcome { folders: folder(provider, now), opposite, ..Default::default() })
        }
        Action::RenameMany { provider, names } => {
            let fs = transfers.vfs(provider)?;
            let folders = names.first().map(|n| folder(provider, &n.path)).unwrap_or_default();
            let report = crate::rename::rename_many(registry.get(provider)?, fs.clone(), names.clone()).await?;
            let problem = report.failed.first().map(|f| format!("{} of {} items couldn't be renamed. {}", report.failed.len(), names.len(), f.message));
            match renamed(provider, fs.as_ref(), &report.renamed) {
                Some((_, opposite)) => Ok(Outcome { folders, opposite: Some(opposite), problem, ..Default::default() }),
                None => Err(NexusError::new(ErrorKind::Io, problem.unwrap_or_else(|| "Nothing was renamed.".into()))),
            }
        }
        Action::NewFolder { provider, path } => {
            let fs = transfers.vfs(provider)?;
            let opposite = fs.parent(path).zip(fs.file_name(path)).map(|(parent, name)| Action::CreateFolder { provider: provider.clone(), parent, name });
            let p = path.clone();
            crate::providers::local::run_blocking(move || {
                let io = |e: std::io::Error| NexusError::from_io(&e, &p);
                match fs.lstat(&p).map_err(io)? {
                    Some(st) if st.kind == VKind::Dir => {}
                    _ => return Err(NexusError::new(ErrorKind::NotFound, format!("The folder \"{p}\" no longer exists."))),
                }
                if !fs.list(&p).map_err(io)?.is_empty() {
                    return Err(NexusError::new(ErrorKind::Unsupported, format!("\"{p}\" is no longer empty, so it was not removed.")).hint("Delete it yourself if you don't need what is inside."));
                }
                if let Some(a) = fs.archive() {
                    return a.change_names(&crate::archive::Changes { delete: vec![p.clone()], ..Default::default() });
                }
                // Refuses a folder that isn't empty, should something appear just now.
                fs.remove_dir(&p).map_err(io)
            })
            .await?;
            Ok(Outcome { folders: folder(provider, path), opposite, ..Default::default() })
        }
        Action::CreateFolder { provider, parent, name } => {
            let e = registry.get(provider)?.create_dir(parent, name).await?;
            let folders = vec![UndoFolder { provider_id: provider.clone(), path: parent.clone() }];
            Ok(Outcome { folders, opposite: Some(Action::NewFolder { provider: provider.clone(), path: e.path }), ..Default::default() })
        }
        Action::Restore { paths, from, to } => {
            let (items, from, to) = (paths.clone(), *from, *to);
            let results = crate::providers::local::run_blocking(move || Ok(crate::recycle_bin::restore(&items, from, to))).await?;
            let mut failed: Vec<(String, NexusError)> = results.into_iter().filter_map(|(p, r)| Some((p, r.err()?))).collect();
            if failed.is_empty() {
                return Ok(Outcome { folders: folders_of(paths), opposite: Some(Action::Recycle { paths: paths.clone() }), ..Default::default() });
            }
            // What was restored is done; only the rest can be tried again.
            let (n, total) = (failed.len(), paths.len());
            *paths = failed.iter().map(|f| f.0.clone()).collect();
            let first = failed.remove(0).1;
            Err(if total == 1 { first } else { NexusError::new(first.kind, format!("{n} of {total} items couldn't be restored. {}", first.message)) })
        }
        Action::Recycle { paths } => {
            let from = now_ms();
            let report = registry.get("local")?.delete(paths.clone(), false).await?;
            let problem = report.failed.first().map(|f| format!("{} of {} items couldn't be deleted. {}", report.failed.len(), paths.len(), f.message));
            if report.deleted.is_empty() {
                return Err(NexusError::new(ErrorKind::Io, problem.unwrap_or_else(|| "Nothing was deleted.".into())));
            }
            Ok(Outcome { folders: folders_of(&report.deleted), opposite: Some(Action::Restore { paths: report.deleted, from, to: now_ms() }), problem, ..Default::default() })
        }
        Action::Transfer(what) => {
            let job = transfers.replay(Again { what: what.clone(), back, label: label.into(), epoch })?;
            Ok(Outcome { job_id: Some(job), ..Default::default() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::{vfs, ConflictAction, ConflictPolicy, JobSnapshot, JobStatus, TransferKind};
    use std::fs;
    use std::path::Path;
    use std::time::Duration;

    fn setup() -> (tempfile::TempDir, ProviderRegistry, TransferManager) {
        let registry = ProviderRegistry::default();
        registry.register(Arc::new(crate::providers::local::LocalProvider));
        let m = TransferManager::new(Arc::new(|_| {}), 2, Arc::new(|_: &str| Ok(Arc::new(vfs::LocalFs) as Arc<dyn vfs::Vfs>)));
        (tempfile::tempdir().unwrap(), registry, m)
    }
    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }
    async fn wait(m: &TransferManager, id: u64) -> JobSnapshot {
        for _ in 0..500 {
            let j = m.get(id).unwrap();
            if j.status.is_finished() {
                return j;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{:?}", m.get(id));
    }
    async fn undo(r: &ProviderRegistry, m: &TransferManager) -> NexusResult<UndoResult> {
        let id = m.undo_log().state().undo.expect("something to undo").id;
        m.undo_log().step(true, id, r, m).await
    }
    async fn redo(r: &ProviderRegistry, m: &TransferManager) -> NexusResult<UndoResult> {
        let id = m.undo_log().state().redo.expect("something to redo").id;
        m.undo_log().step(false, id, r, m).await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn undoes_newest_first_and_never_replaces() {
        let (d, r, m) = setup();
        let log = m.undo_log();
        let (a, b, dir) = (d.path().join("a.txt"), d.path().join("b.txt"), d.path().join("New"));
        fs::write(&b, "mine").unwrap();
        fs::create_dir(&dir).unwrap();
        log.push("rename".into(), None, Action::Rename { provider: "local".into(), now: s(&b), old_name: "a.txt".into() });
        log.push("new folder".into(), None, Action::NewFolder { provider: "local".into(), path: s(&dir) });

        // Stale: another window did something after this one was shown.
        let old = log.0.lists.lock().unwrap().undo[0].info.id;
        assert!(log.step(true, old, &r, &m).await.is_err());

        // A folder that got contents is not deleted; the second refusal takes it off the list.
        fs::write(dir.join("x"), "x").unwrap();
        assert_eq!(undo(&r, &m).await.unwrap_err().kind, ErrorKind::Unsupported);
        assert_eq!(log.state().undo.unwrap().label, "new folder");
        assert!(undo(&r, &m).await.is_err());
        assert!(dir.join("x").exists());
        assert_eq!(log.state().undo.unwrap().label, "rename");

        // The old name is taken now.
        fs::write(&a, "other").unwrap();
        assert_eq!(undo(&r, &m).await.unwrap_err().kind, ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&a).unwrap(), "other");
        fs::remove_file(&a).unwrap();
        undo(&r, &m).await.unwrap();
        assert_eq!(fs::read_to_string(&a).unwrap(), "mine");
        assert!(log.state().undo.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn puts_moved_items_back() {
        let (d, r, m) = setup();
        let (one, two, out) = (d.path().join("one"), d.path().join("two"), d.path().join("out"));
        fs::create_dir_all(one.join("tree/empty")).unwrap();
        fs::create_dir_all(&two).unwrap();
        fs::create_dir_all(out.join("tree")).unwrap(); // the folder merges into this one
        fs::write(one.join("tree/in.txt"), "in").unwrap();
        fs::write(out.join("tree/theirs.txt"), "theirs").unwrap();
        fs::write(two.join("f.txt"), "mine").unwrap();
        fs::write(out.join("f.txt"), "old").unwrap();
        let start = |policy| m.start_by_user(TransferKind::Move, "local", vec![s(&one.join("tree")), s(&two.join("f.txt"))], "local", &s(&out), policy).unwrap();
        assert_eq!(wait(&m, start(ConflictPolicy::KeepBoth)).await.status, JobStatus::Completed);
        assert_eq!(fs::read_to_string(out.join("f (2).txt")).unwrap(), "mine");
        assert!(!one.join("tree").exists());
        fs::remove_dir(&two).unwrap(); // the folder it came from is gone

        assert_eq!(m.undo_log().state().undo.unwrap(), UndoInfo { id: 1, label: "move of 2 items".into(), note: None });
        let job = wait(&m, undo(&r, &m).await.unwrap().job_id.unwrap()).await;
        assert_eq!(job.status, JobStatus::Completed, "{job:?}");
        assert!(job.undo);
        assert_eq!(fs::read_to_string(two.join("f.txt")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(one.join("tree/in.txt")).unwrap(), "in");
        assert!(one.join("tree/empty").is_dir());
        assert_eq!(fs::read_to_string(out.join("f.txt")).unwrap(), "old");
        assert_eq!(fs::read_dir(out.join("tree")).unwrap().count(), 1, "what was there before stays, what the move made is gone");
        assert!(m.undo_log().state().undo.is_none(), "an undo is redone, not undone");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_file_in_the_old_place_is_asked_about() {
        let (d, r, m) = setup();
        let (f, out) = (d.path().join("f.txt"), d.path().join("out"));
        fs::create_dir(&out).unwrap();
        fs::write(&f, "moved").unwrap();
        fs::write(out.join("f.txt"), "replaced").unwrap();
        let id = m.start_by_user(TransferKind::Move, "local", vec![s(&f)], "local", &s(&out), ConflictPolicy::Replace).unwrap();
        wait(&m, id).await;
        assert!(m.undo_log().state().undo.unwrap().note.unwrap().contains("replaced a file"));
        fs::write(&f, "newer").unwrap();
        let id = undo(&r, &m).await.unwrap().job_id.unwrap();
        for _ in 0..500 {
            if m.get(id).unwrap().conflict.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Meanwhile no other undo starts.
        m.undo_log().push("x".into(), None, Action::NewFolder { provider: "local".into(), path: s(&out) });
        assert_eq!(undo(&r, &m).await.unwrap_err().kind, ErrorKind::Unavailable);
        m.resolve_conflict(id, ConflictAction::Skip, false).unwrap();
        wait(&m, id).await;
        assert_eq!(fs::read_to_string(&f).unwrap(), "newer");
        assert_eq!(fs::read_to_string(out.join("f.txt")).unwrap(), "moved");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn folder_rules_are_not_listed() {
        let (d, _r, m) = setup();
        let (f, out) = (d.path().join("f.txt"), d.path().join("out"));
        fs::create_dir(&out).unwrap();
        fs::write(&f, "x").unwrap();
        for kind in [TransferKind::Copy, TransferKind::Move] {
            wait(&m, m.start(kind, "local", vec![s(&f)], "local", &s(&out), ConflictPolicy::KeepBoth).unwrap()).await;
        }
        assert_eq!(m.undo_log().state(), UndoState::default());
        // Deleting copies is not something the interface can ask for by itself.
        assert!(m.start_by_user(TransferKind::Remove, "local", vec![s(&out)], "local", &s(d.path()), ConflictPolicy::Ask).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn redoes_until_something_new_is_done() {
        let (d, r, m) = setup();
        let log = m.undo_log();
        let (a, b, dir) = (d.path().join("a.txt"), d.path().join("b.txt"), d.path().join("New"));
        fs::write(&b, "mine").unwrap();
        fs::create_dir(&dir).unwrap();
        log.push("rename".into(), None, Action::Rename { provider: "local".into(), now: s(&b), old_name: "a.txt".into() });
        log.push("new folder".into(), None, Action::NewFolder { provider: "local".into(), path: s(&dir) });
        for _ in 0..2 {
            undo(&r, &m).await.unwrap();
            undo(&r, &m).await.unwrap();
            assert!(a.exists() && !b.exists() && !dir.exists());
            assert!(log.state().undo.is_none());
            assert_eq!(redo(&r, &m).await.unwrap().label, "rename");
            assert_eq!(redo(&r, &m).await.unwrap().label, "new folder");
            assert!(!a.exists() && b.exists() && dir.is_dir());
            assert!(log.state().redo.is_none());
        }
        undo(&r, &m).await.unwrap();
        assert!(log.state().redo.is_some());
        let epoch = log.0.lists.lock().unwrap().epoch;
        log.push("x".into(), None, Action::NewFolder { provider: "local".into(), path: s(&dir) });
        assert!(log.state().redo.is_none());
        // An undo that began before that and ends only now is not offered either.
        log.replayed(true, epoch, "late".into(), None, Action::NewFolder { provider: "local".into(), path: s(&dir) });
        assert!(log.state().redo.is_none());
    }

    #[tokio::test]
    async fn renaming_many_is_one_step() {
        let (d, r, m) = setup();
        for n in ["a", "b", "c"] {
            fs::write(d.path().join(n), n).unwrap();
        }
        let names = [("a", "b"), ("b", "a"), ("c", "d")].map(|(p, n)| NewName { path: s(&d.path().join(p)), name: n.into() });
        let report = crate::rename::rename_many(r.get("local").unwrap(), Arc::new(vfs::LocalFs), names.to_vec()).await.unwrap();
        let (label, action) = renamed("local", &vfs::LocalFs, &report.renamed).unwrap();
        m.undo_log().push(label, None, action);
        let read = |n: &str| fs::read_to_string(d.path().join(n)).ok();
        for _ in 0..2 {
            assert_eq!((read("a").as_deref(), read("b").as_deref(), read("d").as_deref()), (Some("b"), Some("a"), Some("c")));
            assert_eq!(undo(&r, &m).await.unwrap().label, "rename of 3 items");
            assert_eq!((read("a").as_deref(), read("b").as_deref(), read("c").as_deref(), read("d")), (Some("a"), Some("b"), Some("c"), None));
            redo(&r, &m).await.unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_move_can_be_redone_and_undone_again() {
        let (d, r, m) = setup();
        let (one, out) = (d.path().join("one"), d.path().join("out"));
        fs::create_dir_all(one.join("tree/empty")).unwrap();
        fs::create_dir_all(out.join("tree")).unwrap();
        fs::write(one.join("tree/in.txt"), "in").unwrap();
        wait(&m, m.start_by_user(TransferKind::Move, "local", vec![s(&one.join("tree"))], "local", &s(&out), ConflictPolicy::Ask).unwrap()).await;
        for _ in 0..2 {
            let j = wait(&m, undo(&r, &m).await.unwrap().job_id.unwrap()).await;
            assert!(j.status == JobStatus::Completed && j.undo, "{j:?}");
            assert!(one.join("tree/in.txt").exists() && one.join("tree/empty").is_dir() && !out.join("tree/in.txt").exists());
            let j = wait(&m, redo(&r, &m).await.unwrap().job_id.unwrap()).await;
            assert!(j.status == JobStatus::Completed && !j.undo, "{j:?}");
            assert!(!one.join("tree").exists() && out.join("tree/in.txt").exists() && out.join("tree/empty").is_dir());
        }
        assert_eq!(m.undo_log().state().undo.unwrap().label, "move of \"tree\"");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn copies_are_removed_and_made_again() {
        let (d, r, m) = setup();
        let (src, out) = (d.path().join("src"), d.path().join("out"));
        fs::create_dir_all(src.join("tree/empty")).unwrap();
        fs::create_dir_all(&out).unwrap();
        fs::write(src.join("tree/in.txt"), "in").unwrap();
        fs::write(src.join("f.txt"), "mine").unwrap();
        fs::write(out.join("f.txt"), "theirs").unwrap();
        let from = vec![s(&src.join("tree")), s(&src.join("f.txt"))];
        wait(&m, m.start_by_user(TransferKind::Copy, "local", from, "local", &s(&out), ConflictPolicy::KeepBoth).unwrap()).await;
        assert!(m.undo_log().state().undo.unwrap().note.unwrap().contains("deleted for good"));
        for _ in 0..2 {
            let j = wait(&m, undo(&r, &m).await.unwrap().job_id.unwrap()).await;
            assert_eq!((j.status, j.kind, j.done_files), (JobStatus::Completed, TransferKind::Remove, 2), "{j:?}");
            assert_eq!(j.sources, vec![s(&out.join("tree")), s(&out.join("f (2).txt"))]);
            assert_eq!(fs::read_dir(&out).unwrap().count(), 1, "only what was there before");
            assert_eq!(fs::read_to_string(out.join("f.txt")).unwrap(), "theirs");
            assert!(src.join("tree/in.txt").exists() && src.join("f.txt").exists());
            let j = wait(&m, redo(&r, &m).await.unwrap().job_id.unwrap()).await;
            assert_eq!((j.status, j.kind), (JobStatus::Completed, TransferKind::Copy), "{j:?}");
            assert_eq!(fs::read_to_string(out.join("f (2).txt")).unwrap(), "mine");
            assert_eq!(fs::read_to_string(out.join("tree/in.txt")).unwrap(), "in");
            assert!(out.join("tree/empty").is_dir());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn undoing_a_copy_never_deletes_the_only_version() {
        let (d, r, m) = setup();
        let (src, out) = (d.path().join("src"), d.path().join("out"));
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&out).unwrap();
        let names = ["edited", "original gone", "original edited", "replaced", "deleted", "plain"];
        for n in names {
            fs::write(src.join(n), "text").unwrap();
        }
        fs::write(out.join("replaced"), "old").unwrap();
        let from = names.iter().map(|n| s(&src.join(n))).collect();
        wait(&m, m.start_by_user(TransferKind::Copy, "local", from, "local", &s(&out), ConflictPolicy::Replace).unwrap()).await;
        fs::write(out.join("edited"), "new text").unwrap();
        fs::remove_file(src.join("original gone")).unwrap();
        fs::write(src.join("original edited"), "other").unwrap();
        fs::remove_file(out.join("deleted")).unwrap();

        assert!(m.undo_log().state().undo.unwrap().note.unwrap().contains("replaced a file"));
        let j = wait(&m, undo(&r, &m).await.unwrap().job_id.unwrap()).await;
        assert_eq!((j.status, j.done_files, j.warnings.len(), j.errors.len()), (JobStatus::CompletedWithErrors, 1, 3, 0), "{j:?}");
        let mut left: Vec<String> = fs::read_dir(&out).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["edited", "original edited", "original gone", "replaced"]);

        // Redo brings back only what the undo took away.
        let j = wait(&m, redo(&r, &m).await.unwrap().job_id.unwrap()).await;
        assert_eq!((j.status, j.done_files), (JobStatus::Completed, 1), "{j:?}");
        assert!(out.join("plain").exists() && !out.join("deleted").exists());
        assert_eq!(fs::read_to_string(out.join("edited")).unwrap(), "new text");
    }
}
