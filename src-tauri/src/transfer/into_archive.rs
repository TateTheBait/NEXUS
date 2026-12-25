//! Copying into an open ZIP archive, and moving inside one, as a transfer job.
//!
//! All of it is one change: conflicts are asked about first, then the archive is written
//! anew with everything in it, checked, and put in place (see `archive/rewrite.rs`). If
//! anything can't be read, or the job is cancelled, the archive stays as it was.

use super::compress::CANCEL_MARK;
use super::*;
use crate::archive::{Changes, NewFile, OpenArchive};
use std::collections::HashSet;

const UNCHANGED: &str = "Cancelled. The archive was not changed.";

impl Runner {
    pub(super) fn run_into_archive(mut self, archive: Arc<OpenArchive>) {
        self.mgr.update(self.id, true, |s| s.status = JobStatus::Planning);
        let (status, message) = if self.kind == TransferKind::Move { self.move_inside(&archive) } else { self.add_to(&archive) };
        self.mgr.finish(self.id, status, message);
    }

    fn move_inside(&mut self, archive: &OpenArchive) -> (JobStatus, Option<String>) {
        let mut c = Changes::default();
        for from in self.sources.clone() {
            let Some(name) = self.src_fs.file_name(&from) else { continue };
            let to = self.dst_fs.join(&self.dest, &name);
            if to == from {
                continue;
            }
            if archive.existing(&to).is_some() {
                self.issue(false, &from, "Not moved: the folder already has an item with this name.".into());
            } else {
                c.moves.push((from, to));
            }
        }
        if c.moves.is_empty() {
            let nothing = self.mgr.get(self.id).is_some_and(|s| s.errors.is_empty());
            return if nothing { (JobStatus::Completed, None) } else { (JobStatus::Failed, Some("Nothing was moved.".into())) };
        }
        self.mgr.update(self.id, true, |s| s.total_files = c.moves.len() as u64);
        let n = c.moves.len() as u64;
        self.change(archive, &c, &[], n)
    }

    fn add_to(&mut self, archive: &OpenArchive) -> (JobStatus, Option<String>) {
        let prefix = format!("{}/", self.dest.trim_end_matches('/'));
        let items = self.collect_all(&prefix);
        if self.cancelled() {
            return (JobStatus::Cancelled, Some(UNCHANGED.into()));
        }
        if self.mgr.get(self.id).is_some_and(|s| !s.errors.is_empty()) {
            return (JobStatus::Failed, Some("Some selected items couldn't be read, so nothing was added.".into()));
        }
        self.mgr.update(self.id, true, |s| {
            s.total_files = items.iter().filter(|i| !i.is_dir).count() as u64;
            s.status = JobStatus::Running;
        });
        let (mut c, mut from) = (Changes::default(), vec![]);
        // Folders that can't be made because a file has their name; what is in them is left out.
        let mut blocked: HashSet<String> = HashSet::new();
        for it in items {
            let inside = |dirs: &HashSet<String>| dirs.iter().any(|d| self.dst_fs.is_within(&it.name, d));
            if inside(&blocked) {
                self.mgr.update(self.id, false, |s| s.skipped_files += u64::from(!it.is_dir));
                continue;
            }
            let name = it.name.rsplit('/').next().unwrap_or_default();
            if let Err(e) = crate::path_safety::validate_entry_name(name) {
                self.issue(false, &it.src, format!("Not added: {}", e.message));
                if it.is_dir {
                    blocked.insert(it.name);
                }
                continue;
            }
            // An item that is there under the same name in other letters is the same one on Windows.
            let there = archive.existing(&it.name);
            if it.is_dir {
                match there.map(|p| self.dst_fs.lstat(&p).ok().flatten().is_some_and(|s| s.kind == VKind::Dir)) {
                    None => c.folders.push((it.name, it.modified)),
                    Some(true) => {}
                    Some(false) => {
                        self.issue(false, &it.src, "Not added: a file in the archive has this folder's name.".into());
                        blocked.insert(it.name);
                    }
                }
                continue;
            }
            match self.resolve(&it.src, &there.clone().unwrap_or_else(|| it.name.clone())) {
                Resolution::Write { dst, replace } => {
                    if replace {
                        c.delete.extend(there);
                    }
                    c.files.push(NewFile { path: dst, size: it.size, modified: it.modified });
                    from.push(it.src);
                }
                Resolution::Skip => self.mgr.update(self.id, true, |s| s.skipped_files += 1),
                Resolution::Cancel => return (JobStatus::Cancelled, Some(UNCHANGED.into())),
            }
        }
        if c.files.is_empty() && c.folders.is_empty() {
            let failed = self.mgr.get(self.id).is_some_and(|s| !s.errors.is_empty());
            return (if failed { JobStatus::Failed } else { JobStatus::Completed }, Some("Nothing was added.".into()));
        }
        let n = c.files.len() as u64;
        self.change(archive, &c, &from, n)
    }

    fn change(&mut self, archive: &OpenArchive, c: &Changes, from: &[String], files: u64) -> (JobStatus, Option<String>) {
        let (mgr, id, fs) = (self.mgr.clone(), self.id, self.src_fs.clone());
        let mut source = |i: usize| {
            mgr.update(id, true, |s| {
                s.current = Some(from[i].clone());
                s.done_files = i as u64;
            });
            fs.open_read(&from[i]).map_err(|e| io::Error::new(e.kind(), format!("Could not read \"{}\": {}.", from[i], io_msg(&e, &from[i]))))
        };
        let mgr2 = self.mgr.clone();
        let mut total = |n: u64| {
            mgr2.update(id, true, |s| {
                s.total_bytes = n;
                s.status = JobStatus::Running;
            })
        };
        let mut tick = |n: u64| {
            self.wait_if_paused();
            if self.cancelled() {
                return Err(io::Error::other(CANCEL_MARK));
            }
            self.progress(n, false);
            Ok(())
        };
        let done = archive.change(c, &mut source, &mut total, &mut tick);
        match done {
            Ok(()) => {
                let s = self.mgr.get(id);
                self.mgr.update(id, true, |s| {
                    s.done_files = files;
                    s.verified_files = files;
                });
                let clean = s.is_some_and(|s| s.errors.is_empty() && s.warnings.is_empty());
                (if clean { JobStatus::Completed } else { JobStatus::CompletedWithErrors }, None)
            }
            Err(_) if self.cancelled() => (JobStatus::Cancelled, Some(UNCHANGED.into())),
            Err(e) => (JobStatus::Failed, Some(e.message)),
        }
    }
}
