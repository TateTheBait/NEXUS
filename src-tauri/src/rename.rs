//! Renaming many items of one folder at once.
//!
//! Everything that can be known beforehand is checked before the first rename: names that
//! aren't allowed, two items with the same new name, and names other items already have. New
//! names may be the present names of other items in the list (1→2, 2→3, or a swap), so the
//! order matters: an item waits until its new name is free, and a circle is opened by giving
//! one item a temporary name. Each rename is the provider's own, which never replaces anything.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::ops::DeleteFailure as Failure;
use crate::providers::StorageProvider;
use crate::transfer::vfs::Vfs;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewName {
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Renamed {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Default, Serialize)]
pub struct RenameReport {
    pub renamed: Vec<Renamed>,
    pub failed: Vec<Failure>,
}

struct Item {
    /// Where it was at the start, for the report.
    from: String,
    old_name: String,
    /// Where it is now; differs from `from` while it has a temporary name.
    path: String,
    now: String,
    new_name: String,
    wanted: String,
}

pub async fn rename_many(provider: Arc<dyn StorageProvider>, fs: Arc<dyn Vfs>, names: Vec<NewName>) -> NexusResult<RenameReport> {
    let err = |kind, m: String| NexusError::new(kind, m).op("rename");
    let windows = !crate::providers::is_server(fs.provider_id());
    // What counts as the same name: Windows ignores case, servers usually don't.
    let key = |n: &str| if windows { n.to_lowercase() } else { n.to_string() };

    let mut folder: Option<String> = None;
    let mut items: Vec<Item> = vec![];
    let (mut sources, mut targets) = (HashSet::new(), HashSet::new());
    for n in names {
        let path = fs.normalize(&n.path).map_err(|e| err(ErrorKind::InvalidPath, e.to_string()))?;
        let (Some(dir), Some(old_name)) = (fs.parent(&path), fs.file_name(&path)) else {
            return Err(err(ErrorKind::InvalidPath, format!("\"{path}\" is a drive or server root and can't be renamed.")));
        };
        if !fs.same_path(folder.get_or_insert(dir.clone()), &dir) {
            return Err(err(ErrorKind::InvalidPath, "Only items in the same folder can be renamed together.".into()));
        }
        let new_name = n.name.trim().to_string();
        if windows {
            crate::path_safety::validate_entry_name(&new_name).map_err(|e| e.op("rename"))?;
        } else {
            crate::sftp::provider::validate_name(&new_name)?;
        }
        if !sources.insert(key(&old_name)) {
            return Err(err(ErrorKind::InvalidPath, format!("\"{old_name}\" is in the list twice.")));
        }
        if !targets.insert(key(&new_name)) {
            return Err(err(ErrorKind::AlreadyExists, format!("Two items would both be called \"{new_name}\". Nothing was renamed.")));
        }
        items.push(Item { from: path.clone(), path, now: key(&old_name), wanted: key(&new_name), old_name, new_name });
    }
    let Some(folder) = folder else { return Ok(RenameReport::default()) };

    let (list_fs, dir) = (fs.clone(), folder.clone());
    let listed = crate::providers::local::run_blocking(move || list_fs.list(&dir).map_err(|e| NexusError::from_io(&e, &dir))).await.map_err(|e| e.op("rename"))?;
    let mut taken: HashSet<String> = listed.iter().map(|(n, _)| key(n)).collect();
    if let Some(i) = items.iter().find(|i| taken.contains(&i.wanted) && !sources.contains(&i.wanted)) {
        return Err(err(ErrorKind::AlreadyExists, format!("An item named \"{}\" already exists in this folder. Nothing was renamed.", i.new_name)));
    }
    items.retain(|i| i.new_name != i.old_name);

    let mut report = RenameReport::default();
    if let Some(a) = fs.archive().filter(|_| !items.is_empty()) {
        // An archive is written anew once, with all the new names, so their order doesn't matter.
        let moves: Vec<(String, String)> = items.iter().map(|i| (i.from.clone(), fs.join(&folder, &i.new_name))).collect();
        let all = moves.clone();
        crate::providers::local::run_blocking(move || a.change_names(&crate::archive::Changes { moves: all, ..Default::default() })).await?;
        report.renamed = moves.into_iter().map(|(from, to)| Renamed { from, to }).collect();
        return Ok(report);
    }
    while !items.is_empty() {
        let before = items.len();
        let mut waiting = vec![];
        for i in items {
            if i.wanted != i.now && taken.contains(&i.wanted) {
                waiting.push(i);
                continue;
            }
            match provider.rename(&i.path, &i.new_name).await {
                Ok(e) => {
                    taken.remove(&i.now);
                    taken.insert(i.wanted);
                    report.renamed.push(Renamed { from: i.from, to: e.path });
                }
                Err(e) => {
                    let mut message = e.message;
                    if i.path != i.from {
                        // It has the temporary name: give it its own back, if that is still free.
                        match provider.rename(&i.path, &i.old_name).await {
                            Ok(_) => {
                                taken.remove(&i.now);
                                taken.insert(key(&i.old_name));
                            }
                            Err(_) => message = format!("{message} It is now called \"{}\".", fs.file_name(&i.path).unwrap_or_default()),
                        }
                    }
                    report.failed.push(Failure { path: i.from, message });
                }
            }
        }
        items = waiting;
        if items.len() < before {
            continue;
        }
        // Nothing moved. An item waits for one that failed, or they all wait in circles.
        let held: HashSet<String> = items.iter().map(|i| i.now.clone()).collect();
        let (circle, stuck): (Vec<Item>, Vec<Item>) = items.into_iter().partition(|i| held.contains(&i.wanted));
        let none_stuck = stuck.is_empty();
        for i in stuck {
            report.failed.push(Failure { message: format!("\"{}\" is still the name of another item.", i.new_name), path: i.from });
        }
        items = circle;
        if none_stuck {
            let mut i = items.remove(0);
            let temp = (1..).map(|n| format!("~nexus-rename-{n}")).find(|t| !taken.contains(&key(t))).expect("unbounded range");
            match provider.rename(&i.path, &temp).await {
                Ok(e) => {
                    taken.remove(&i.now);
                    i.now = key(&temp);
                    taken.insert(i.now.clone());
                    i.path = e.path;
                    items.push(i);
                }
                Err(e) => report.failed.push(Failure { path: i.from, message: e.message }),
            }
        }
    }
    Ok(report)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::providers::local::LocalProvider;
    use crate::transfer::vfs::LocalFs;
    use std::fs;
    use std::path::Path;

    async fn run(dir: &Path, names: &[(&str, &str)]) -> NexusResult<RenameReport> {
        let names = names.iter().map(|(a, b)| NewName { path: dir.join(a).to_string_lossy().into_owned(), name: b.to_string() }).collect();
        rename_many(Arc::new(LocalProvider), Arc::new(LocalFs), names).await
    }
    fn folder(names: &[&str]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        names.iter().for_each(|n| fs::write(d.path().join(n), n).unwrap());
        d
    }
    /// `name=contents`, sorted.
    fn state(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(d).unwrap().flatten().map(|f| format!("{}={}", f.file_name().to_string_lossy(), fs::read_to_string(f.path()).unwrap())).collect();
        v.sort();
        v
    }

    #[tokio::test]
    async fn shifts_swaps_and_changes_case() {
        let d = folder(&["1", "2", "3", "a", "b", "c", "Case.TXT", "same"]);
        let r = run(d.path(), &[("1", "2"), ("2", "3"), ("3", "4"), ("a", "b"), ("b", "c"), ("c", "a"), ("Case.TXT", "case.txt"), ("same", "same")]).await.unwrap();
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert_eq!(r.renamed.len(), 7);
        assert_eq!(state(d.path()), ["2=1", "3=2", "4=3", "a=c", "b=a", "c=b", "case.txt=Case.TXT", "same=same"]);
    }

    #[tokio::test]
    async fn refuses_before_renaming_anything() {
        let d = folder(&["a", "b", "other"]);
        fs::create_dir(d.path().join("sub")).unwrap();
        for names in [
            [("a", "x"), ("b", "OTHER")],
            [("a", "x"), ("b", "X")],
            [("a", "x"), ("b", "b?")],
            [("a", "x"), ("b", "..")],
            [("a", "x"), ("b", " ")],
            [("a", "x"), ("sub\\b", "y")],
            [("a", "x"), ("A", "y")],
        ] {
            assert!(run(d.path(), &names).await.is_err(), "{names:?}");
        }
        fs::remove_dir(d.path().join("sub")).unwrap();
        assert_eq!(state(d.path()), ["a=a", "b=b", "other=other"]);
    }

    #[tokio::test]
    async fn a_file_in_use_stops_only_those_waiting_for_its_name() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = folder(&["1", "2", "3", "x", "y"]);
        // Open without letting others rename it.
        let held = |n: &str| fs::OpenOptions::new().read(true).share_mode(1).open(d.path().join(n)).unwrap();
        let (_two, _x) = (held("2"), held("x"));
        let r = run(d.path(), &[("1", "2"), ("2", "3"), ("3", "4"), ("x", "y"), ("y", "x")]).await.unwrap();
        drop((_two, _x));
        assert_eq!(r.renamed.len(), 1, "{r:?}");
        assert_eq!(r.failed.len(), 4);
        assert_eq!(state(d.path()), ["1=1", "2=2", "4=3", "x=x", "y=y"], "nothing lost, no temporary name left");
    }
}
