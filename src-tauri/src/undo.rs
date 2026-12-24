//! Undo (Ctrl+Z) for renames, new folders, moves and Recycle Bin deletes.
//!
//! The list lives in memory, newest last, shared by every window. Undoing follows the
//! same rules as doing: nothing is overwritten without a decision, moves run through the
//! transfer queue (copied, verified, then the source removed), and a new folder is only
//! removed while it is empty. Folder rules are not recorded: Ctrl+Z is for what the user did.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::providers::ProviderRegistry;
use crate::transfer::{vfs::VKind, MoveRecord, TransferManager};
use serde::Serialize;
use std::sync::{Arc, Mutex};

const KEEP: usize = 50;

#[derive(Debug, Clone)]
pub enum Action {
    /// `now` is the item's path after the rename.
    Rename { provider: String, now: String, old_name: String },
    NewFolder { provider: String, path: String },
    /// Deleted between these times (ms), which tells the right Recycle Bin entry from older ones.
    Recycle { paths: Vec<String>, from: i64, to: i64 },
    Move(Arc<MoveRecord>),
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UndoInfo {
    pub id: u64,
    /// Follows "Undo": `rename of "a.txt"`.
    pub label: String,
    /// What undoing can't bring back, to be confirmed first.
    pub note: Option<String>,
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
    /// A move is undone by this transfer, which may still be running.
    pub job_id: Option<u64>,
    /// Folders whose contents changed.
    pub folders: Vec<UndoFolder>,
}

struct Item {
    info: UndoInfo,
    action: Action,
    /// Undoing it failed once; it is dropped the next time, so it can't block older ones.
    failed: bool,
}

type OnChange = Box<dyn Fn(Option<UndoInfo>) + Send + Sync>;

#[derive(Default)]
struct Inner {
    items: Mutex<(u64, Vec<Item>)>,
    on_change: Mutex<Option<OnChange>>,
    /// One undo at a time. Holds the transfer that is moving files back, if any.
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

impl UndoLog {
    pub fn on_change(&self, f: impl Fn(Option<UndoInfo>) + Send + Sync + 'static) {
        *self.0.on_change.lock().unwrap() = Some(Box::new(f));
    }

    /// What Ctrl+Z would undo.
    pub fn peek(&self) -> Option<UndoInfo> {
        self.0.items.lock().unwrap().1.last().map(|i| i.info.clone())
    }

    fn changed(&self) {
        if let Some(f) = &*self.0.on_change.lock().unwrap() {
            f(self.peek());
        }
    }

    pub fn push(&self, label: String, note: Option<String>, action: Action) {
        {
            let mut items = self.0.items.lock().unwrap();
            items.0 += 1;
            let info = UndoInfo { id: items.0, label, note };
            items.1.push(Item { info, action, failed: false });
            if items.1.len() > KEEP {
                items.1.remove(0);
            }
        }
        self.changed();
    }

    /// Undo the newest action, which must still be `id` (what the user was shown).
    pub async fn undo(&self, id: u64, registry: &ProviderRegistry, transfers: &TransferManager) -> NexusResult<UndoResult> {
        let err = |kind, m: &str| NexusError::new(kind, m).op("undo");
        let mut busy = self.0.busy.lock().await;
        if busy.and_then(|job| transfers.get(job)).is_some_and(|j| !j.status.is_finished()) {
            return Err(err(ErrorKind::Unavailable, "The last undo is still moving files back.").hint("Try again when it has finished; the Transfers panel shows it."));
        }
        let mut item = {
            let mut items = self.0.items.lock().unwrap();
            if items.1.last().map(|i| i.info.id) != Some(id) {
                return Err(err(ErrorKind::NotFound, "Something else was done since. Press Ctrl+Z again to undo that."));
            }
            items.1.pop().unwrap()
        };
        let res = run(&mut item.action, registry, transfers).await;
        let res = match res {
            Ok((job_id, folders)) => {
                *busy = job_id;
                Ok(UndoResult { label: item.info.label, job_id, folders })
            }
            Err(e) if e.kind != ErrorKind::NotFound && !item.failed => {
                item.failed = true;
                let mut items = self.0.items.lock().unwrap();
                // Something done meanwhile stays the newest.
                let at = items.1.iter().position(|i| i.info.id > item.info.id).unwrap_or(items.1.len());
                items.1.insert(at, item);
                Err(e.op("undo"))
            }
            Err(e) => Err(e.op("undo")),
        };
        self.changed();
        res
    }
}

async fn run(action: &mut Action, registry: &ProviderRegistry, transfers: &TransferManager) -> NexusResult<(Option<u64>, Vec<UndoFolder>)> {
    let folder = |provider: &str, path: &str| -> Vec<UndoFolder> {
        let parent = transfers.vfs(provider).ok().and_then(|fs| fs.parent(path));
        parent.map(|path| UndoFolder { provider_id: provider.into(), path }).into_iter().collect()
    };
    match action {
        Action::Rename { provider, now, old_name } => {
            registry.get(provider)?.rename(now, old_name).await?;
            Ok((None, folder(provider, now)))
        }
        Action::NewFolder { provider, path } => {
            let fs = transfers.vfs(provider)?;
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
                // Refuses a folder that isn't empty, should something appear just now.
                fs.remove_dir(&p).map_err(io)
            })
            .await?;
            Ok((None, folder(provider, path)))
        }
        Action::Recycle { paths, from, to } => {
            let (items, from, to) = (paths.clone(), *from, *to);
            let results = crate::providers::local::run_blocking(move || Ok(crate::recycle_bin::restore(&items, from, to))).await?;
            let mut folders: Vec<UndoFolder> = vec![];
            let mut failed: Vec<(String, NexusError)> = vec![];
            for (path, r) in results {
                match r {
                    Ok(()) => folders.extend(folder("local", &path).into_iter().filter(|f| !folders.contains(f)).collect::<Vec<_>>()),
                    Err(e) => failed.push((path, e)),
                }
            }
            if failed.is_empty() {
                return Ok((None, folders));
            }
            // What was restored is done; only the rest can be tried again.
            let (n, total) = (failed.len(), paths.len());
            *paths = failed.iter().map(|f| f.0.clone()).collect();
            let first = failed.remove(0).1;
            Err(if total == 1 { first } else { NexusError::new(first.kind, format!("{n} of {total} items couldn't be restored. {}", first.message)) })
        }
        Action::Move(record) => {
            let id = transfers.start_undo(record.clone())?;
            Ok((Some(id), vec![]))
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
        let id = m.undo_log().peek().expect("something to undo").id;
        m.undo_log().undo(id, r, m).await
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
        let old = log.0.items.lock().unwrap().1[0].info.id;
        assert!(log.undo(old, &r, &m).await.is_err());

        // A folder that got contents is not deleted; the second refusal takes it off the list.
        fs::write(dir.join("x"), "x").unwrap();
        assert_eq!(undo(&r, &m).await.unwrap_err().kind, ErrorKind::Unsupported);
        assert_eq!(log.peek().unwrap().label, "new folder");
        assert!(undo(&r, &m).await.is_err());
        assert!(dir.join("x").exists());
        assert_eq!(log.peek().unwrap().label, "rename");

        // The old name is taken now.
        fs::write(&a, "other").unwrap();
        assert_eq!(undo(&r, &m).await.unwrap_err().kind, ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&a).unwrap(), "other");
        fs::remove_file(&a).unwrap();
        undo(&r, &m).await.unwrap();
        assert_eq!(fs::read_to_string(&a).unwrap(), "mine");
        assert!(log.peek().is_none());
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

        assert_eq!(m.undo_log().peek().unwrap(), UndoInfo { id: 1, label: "move of 2 items".into(), note: None });
        let job = wait(&m, undo(&r, &m).await.unwrap().job_id.unwrap()).await;
        assert_eq!(job.status, JobStatus::Completed, "{job:?}");
        assert!(job.undo);
        assert_eq!(fs::read_to_string(two.join("f.txt")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(one.join("tree/in.txt")).unwrap(), "in");
        assert!(one.join("tree/empty").is_dir());
        assert_eq!(fs::read_to_string(out.join("f.txt")).unwrap(), "old");
        assert_eq!(fs::read_dir(out.join("tree")).unwrap().count(), 1, "what was there before stays, what the move made is gone");
        assert!(m.undo_log().peek().is_none(), "an undo is not itself undone");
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
        assert!(m.undo_log().peek().unwrap().note.unwrap().contains("replaced a file"));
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
    async fn copies_and_folder_rules_are_not_listed() {
        let (d, _r, m) = setup();
        let (f, out) = (d.path().join("f.txt"), d.path().join("out"));
        fs::create_dir(&out).unwrap();
        fs::write(&f, "x").unwrap();
        wait(&m, m.start_by_user(TransferKind::Copy, "local", vec![s(&f)], "local", &s(&out), ConflictPolicy::Ask).unwrap()).await;
        wait(&m, m.start(TransferKind::Move, "local", vec![s(&f)], "local", &s(&out), ConflictPolicy::KeepBoth).unwrap()).await;
        assert!(m.undo_log().peek().is_none());
    }
}
