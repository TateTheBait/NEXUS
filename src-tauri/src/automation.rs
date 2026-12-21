//! Folder rules: copy or move files whose names match a pattern from one
//! folder to another, by hand or on a schedule while NEXUS is open.
//!
//! Rules only queue ordinary transfers, so every transfer rule applies:
//! temporary file → size check → rename, a move's source is deleted only
//! after the copy is verified, and existing files are never replaced
//! (a rule may only skip or keep both). Only files directly in the source
//! folder are considered (no subfolders, no links), files changed in the
//! last few minutes are left alone (they may still be downloading), and
//! names of unfinished downloads and Office lock files are ignored.
//!
//! A sync rule instead mirrors a whole folder one way: it compares source and
//! destination (as folder comparison does, at every depth) and copies what is
//! new in the source, and, if the rule says so, files that are newer in the
//! source over their older copies. It never deletes anything and never
//! replaces a destination file that is newer or the same age.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::search::Matcher;
use crate::transfer::vfs::{VKind, Vfs};
use crate::transfer::{ConflictPolicy, TransferKind, TransferManager};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuleAction {
    Copy,
    Move,
    /// One-way mirror of the whole folder.
    Sync,
}

/// What happens when a file of the same name is already there. Never "replace".
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuleConflict {
    Skip,
    KeepBoth,
    /// Sync only: a file newer in the source replaces its older copy.
    ReplaceOlder,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub source_provider: String,
    pub source_path: String,
    /// Words or a wildcard pattern, as in name search (`*.pdf`, `invoice ????`).
    pub pattern: String,
    #[serde(default)]
    pub match_case: bool,
    /// Files changed more recently than this are left for the next run.
    pub min_age_minutes: u32,
    pub action: RuleAction,
    pub dest_provider: String,
    pub dest_path: String,
    pub conflict: RuleConflict,
    /// 0 = only when run by hand.
    pub interval_minutes: u32,
    #[serde(default)]
    pub last_run: Option<i64>,
    #[serde(default)]
    pub last_result: Option<String>,
}

pub const MAX_INTERVAL: u32 = 7 * 24 * 60;
pub const MIN_INTERVAL: u32 = 5;
/// Files one run queues at most; the rest wait for the next run.
pub const MAX_PER_RUN: usize = 5_000;

/// Unfinished downloads and lock files: never moved, whatever the pattern says.
const PARTIAL: &[&str] = &["crdownload", "part", "partial", "download", "opdownload", "tmp", "!ut", "aria2", "nexus-partial"];

fn invalid(msg: impl Into<String>) -> NexusError {
    NexusError::new(ErrorKind::InvalidPath, msg).op("automation")
}

fn same_place(rule: &Rule) -> bool {
    let norm = |p: &str| p.trim_end_matches(['\\', '/']).to_lowercase();
    rule.source_provider == rule.dest_provider && norm(&rule.source_path) == norm(&rule.dest_path)
}

impl Rule {
    pub fn validate(&self) -> NexusResult<()> {
        let n = self.name.trim().chars().count();
        if n == 0 || n > 80 {
            return Err(invalid("Give the rule a name of up to 80 characters."));
        }
        if self.conflict == RuleConflict::ReplaceOlder && self.action != RuleAction::Sync {
            return Err(invalid("Only sync rules can replace older copies."));
        }
        if self.action == RuleAction::Sync && self.conflict == RuleConflict::KeepBoth {
            return Err(invalid("A sync rule either skips files that changed or replaces older copies."));
        }
        if self.action != RuleAction::Sync && Matcher::new(&self.pattern, self.match_case).is_none() {
            return Err(invalid("Say which files the rule is for, e.g. *.pdf or a word in their names."));
        }
        if self.source_provider.is_empty() || self.source_path.trim().is_empty() {
            return Err(invalid("Choose the folder to take files from."));
        }
        if self.dest_provider.is_empty() || self.dest_path.trim().is_empty() {
            return Err(invalid("Choose the folder to put files in."));
        }
        if self.source_provider.starts_with("archive:") || self.dest_provider.starts_with("archive:") {
            return Err(invalid("Rules work with folders on this PC, shares and servers, not inside archives (archives close when NEXUS does)."));
        }
        if same_place(self) {
            return Err(invalid("The source and destination are the same folder."));
        }
        if self.interval_minutes != 0 && !(MIN_INTERVAL..=MAX_INTERVAL).contains(&self.interval_minutes) {
            return Err(invalid(format!("Run every {MIN_INTERVAL} minutes to 7 days, or only by hand.")));
        }
        if self.min_age_minutes > MAX_INTERVAL {
            return Err(invalid("Wait at most 7 days before taking a file."));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlannedFile {
    pub path: String,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub files: Vec<PlannedFile>,
    /// Matching files changed too recently; taken on a later run.
    pub too_recent: u32,
    /// Matching names that look like unfinished downloads or lock files.
    pub partial: u32,
    /// More matched than one run takes.
    pub truncated: bool,
    /// Sync: how many of `files` replace an older copy.
    #[serde(default)]
    pub replaces: u32,
    /// Sync: files that differ but are left alone.
    #[serde(default)]
    pub conflicts: u32,
}

/// What a run would do now, for any kind of rule (nothing is changed).
pub fn preview(src: &dyn Vfs, dst: &dyn Vfs, rule: &Rule, now_ms: i64) -> NexusResult<Plan> {
    if rule.action != RuleAction::Sync {
        return plan(src, rule, now_ms);
    }
    rule.validate()?;
    let p = plan_sync(src, dst, rule, now_ms)?;
    let mut out = Plan { too_recent: p.too_recent as u32, conflicts: p.conflicts as u32, ..Default::default() };
    for (replacing, groups) in [(false, &p.new), (true, &p.newer)] {
        for (_, items) in groups {
            for path in items {
                if out.files.len() == MAX_PER_RUN {
                    out.truncated = true;
                    break;
                }
                let size = src.lstat(path).ok().flatten().map(|s| s.size).unwrap_or(0);
                out.files.push(PlannedFile { name: src.file_name(path).unwrap_or_default().to_string(), path: path.clone(), size });
                out.replaces += replacing as u32;
            }
        }
    }
    Ok(out)
}

fn is_partial(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.starts_with("~$") || lower.rsplit_once('.').is_some_and(|(_, ext)| PARTIAL.contains(&ext))
}

/// The files a run of `rule` would take now (`now_ms`: milliseconds since the epoch).
pub fn plan(fs: &dyn Vfs, rule: &Rule, now_ms: i64) -> NexusResult<Plan> {
    rule.validate()?;
    let matcher = Matcher::new(&rule.pattern, rule.match_case).expect("validated");
    let dir = fs.normalize(&rule.source_path).map_err(|e| invalid(e.to_string()))?;
    let entries = fs.list(&dir).map_err(|e| NexusError::new(ErrorKind::Io, format!("The source folder could not be read: {e}")).op("automation").provider(fs.provider_id()))?;
    let cutoff = now_ms - rule.min_age_minutes as i64 * 60_000;
    let mut plan = Plan::default();
    let mut names: Vec<_> = entries.into_iter().filter(|(_, st)| st.kind == VKind::File).collect();
    names.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    for (name, st) in names {
        let key = if rule.match_case { name.clone() } else { name.to_lowercase() };
        if !matcher.is_match(&key) {
            continue;
        }
        if is_partial(&name) {
            plan.partial += 1;
            continue;
        }
        if st.modified.is_none_or(|m| m > cutoff) {
            plan.too_recent += 1;
            continue;
        }
        if plan.files.len() == MAX_PER_RUN {
            plan.truncated = true;
            break;
        }
        plan.files.push(PlannedFile { path: fs.join(&dir, &name), name, size: st.size });
    }
    Ok(plan)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub job_id: Option<u64>,
    /// Every transfer the run queued (a sync may queue several).
    #[serde(default)]
    pub job_ids: Vec<u64>,
    pub files: usize,
    pub message: String,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct SyncPlan {
    /// Destination folder → items to copy there (new, or newer when replacing).
    pub new: Vec<(String, Vec<String>)>,
    pub newer: Vec<(String, Vec<String>)>,
    pub too_recent: usize,
    /// Newer in the destination, or different with the same time: left alone.
    pub conflicts: usize,
    pub up_to_date: bool,
}

fn group(into: &mut Vec<(String, Vec<String>)>, dest: String, src: String) {
    match into.iter_mut().find(|(d, _)| *d == dest) {
        Some((_, v)) => v.push(src),
        None => into.push((dest, vec![src])),
    }
}

/// Work out what a sync rule would copy now.
pub fn plan_sync(src: &dyn Vfs, dst: &dyn Vfs, rule: &Rule, now_ms: i64) -> NexusResult<SyncPlan> {
    use crate::compare::Diff;
    let check = |fs: &dyn Vfs, p: &str, which: &str| -> NexusResult<String> {
        let p = fs.normalize(p).map_err(|e| invalid(e.to_string()))?;
        match fs.lstat(&p) {
            Ok(Some(st)) if st.kind == VKind::Dir => Ok(p),
            Ok(_) => Err(NexusError::new(ErrorKind::NotFound, format!("The {which} folder \"{p}\" doesn't exist.")).op("automation")),
            Err(e) => Err(NexusError::from_io(&e, &p).op("automation")),
        }
    };
    let (sr, dr) = (check(src, &rule.source_path, "source")?, check(dst, &rule.dest_path, "destination")?);
    let rows = crate::compare::CompareManager::compare_now(src, &sr, dst, &dr, &Default::default(), &std::sync::atomic::AtomicBool::new(false)).map_err(|unreadable| {
        NexusError::new(ErrorKind::PermissionDenied, format!("{} folder{} couldn't be read, so nothing was synced.", unreadable.len(), if unreadable.len() == 1 { "" } else { "s" }))
            .op("automation")
            .with_detail(unreadable.join("\n"))
    })?;
    let rel_in = |fs: &dyn Vfs, root: &str, rel: &str| rel.split('/').filter(|s| !s.is_empty()).fold(root.to_string(), |p, part| fs.join(&p, part));
    let parent_rel = |rel: &str| rel.rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_default();
    let min_age = rule.min_age_minutes as i64 * 60_000;
    let mut plan = SyncPlan::default();
    for r in &rows {
        let fresh = r.left.as_ref().is_some_and(|l| !l.is_dir && l.modified.is_some_and(|m| now_ms - m < min_age));
        let partial = r.rel.rsplit('/').next().is_some_and(is_partial);
        match r.diff {
            Diff::LeftOnly | Diff::LeftNewer if partial => {}
            Diff::LeftOnly | Diff::LeftNewer if fresh => plan.too_recent += 1,
            Diff::LeftOnly => group(&mut plan.new, rel_in(dst, &dr, &parent_rel(&r.rel)), rel_in(src, &sr, &r.rel)),
            Diff::LeftNewer if rule.conflict == RuleConflict::ReplaceOlder => group(&mut plan.newer, rel_in(dst, &dr, &parent_rel(&r.rel)), rel_in(src, &sr, &r.rel)),
            Diff::LeftNewer | Diff::RightNewer | Diff::Different | Diff::KindMismatch => plan.conflicts += 1,
            Diff::Same | Diff::RightOnly | Diff::Skipped => {}
        }
    }
    plan.up_to_date = plan.new.is_empty() && plan.newer.is_empty();
    Ok(plan)
}

fn run_sync(transfers: &TransferManager, rule: &Rule, now_ms: i64) -> NexusResult<RunResult> {
    let (src, dst) = (transfers.vfs(&rule.source_provider)?, transfers.vfs(&rule.dest_provider)?);
    let p = plan_sync(src.as_ref(), dst.as_ref(), rule, now_ms)?;
    let mut notes = vec![];
    if p.too_recent > 0 {
        notes.push(format!("{} changed too recently, left for later.", p.too_recent));
    }
    if p.conflicts > 0 {
        notes.push(format!(
            "{} differ{} but weren't replaced ({}).",
            p.conflicts,
            if p.conflicts == 1 { "s" } else { "" },
            if rule.conflict == RuleConflict::ReplaceOlder { "newer or same age in the destination" } else { "this rule doesn't replace files" }
        ));
    }
    let tail = if notes.is_empty() { String::new() } else { format!(" {}", notes.join(" ")) };
    if p.up_to_date {
        return Ok(RunResult { job_id: None, job_ids: vec![], files: 0, message: format!("Already in sync.{tail}") });
    }
    let mut ids = vec![];
    let mut n = 0;
    for (policy, groups) in [(ConflictPolicy::Skip, &p.new), (ConflictPolicy::Replace, &p.newer)] {
        for (dest, items) in groups {
            n += items.len();
            ids.push(transfers.start(TransferKind::Copy, &rule.source_provider, items.clone(), &rule.dest_provider, dest, policy)?);
        }
    }
    let replaced: usize = p.newer.iter().map(|(_, v)| v.len()).sum();
    let what = if replaced > 0 { format!(" ({replaced} replacing older copies)") } else { String::new() };
    let list = ids.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(", ");
    Ok(RunResult {
        job_id: ids.last().copied(),
        job_ids: ids.clone(),
        files: n,
        message: format!("Queued {n} item{} to copy{what} (transfer{} {list}; results in Transfers).{tail}", if n == 1 { "" } else { "s" }, if ids.len() == 1 { "" } else { "s" }),
    })
}

/// Run a rule once: plan it and queue one transfer for the files found.
pub fn run(transfers: &TransferManager, rule: &Rule, now_ms: i64) -> NexusResult<RunResult> {
    if rule.action == RuleAction::Sync {
        return run_sync(transfers, rule, now_ms);
    }
    let fs = transfers.vfs(&rule.source_provider)?;
    // The destination must be reachable before anything is queued.
    transfers.vfs(&rule.dest_provider)?;
    let p = plan(fs.as_ref(), rule, now_ms)?;
    let waiting = if p.too_recent > 0 { format!(" {} changed too recently, left for later.", p.too_recent) } else { String::new() };
    if p.files.is_empty() {
        return Ok(RunResult { job_id: None, job_ids: vec![], files: 0, message: format!("No files to {}.{waiting}", if rule.action == RuleAction::Move { "move" } else { "copy" }) });
    }
    let kind = if rule.action == RuleAction::Move { TransferKind::Move } else { TransferKind::Copy };
    let policy = if rule.conflict == RuleConflict::KeepBoth { ConflictPolicy::KeepBoth } else { ConflictPolicy::Skip };
    let n = p.files.len();
    let id = transfers.start(kind, &rule.source_provider, p.files.into_iter().map(|f| f.path).collect(), &rule.dest_provider, &rule.dest_path, policy)?;
    let more = if p.truncated { " More remain; they go on the next run.".to_string() } else { String::new() };
    Ok(RunResult {
        job_id: Some(id),
        job_ids: vec![id],
        files: n,
        // The transfer decides what actually happens (a name clash is skipped), so say "queued", not "moved".
        message: format!("Queued {n} file{} to {} (transfer #{id}; results in Transfers).{more}{waiting}", if n == 1 { "" } else { "s" }, if rule.action == RuleAction::Move { "move" } else { "copy" }),
    })
}

/// Run a rule and keep what happened as its last result.
/// A rule's transfer from its last run, so a run never overlaps the previous one.
static LAST_JOB: std::sync::Mutex<Option<std::collections::HashMap<i64, Vec<u64>>>> = std::sync::Mutex::new(None);

pub fn run_and_record(store: &crate::db::Store, transfers: &TransferManager, rule: &Rule) -> NexusResult<RunResult> {
    let now = crate::transfer::vfs::ms(std::time::SystemTime::now()).unwrap_or(0);
    let mut last = LAST_JOB.lock().unwrap();
    let jobs = last.get_or_insert_with(Default::default);
    if let Some(prev) = jobs.get(&rule.id).and_then(|v| v.iter().copied().find(|&p| transfers.get(p).is_some_and(|j| !j.status.is_finished()))) {
        return Ok(RunResult { job_id: Some(prev), job_ids: vec![prev], files: 0, message: format!("Transfer #{prev} from the last run is still going; this run was skipped.") });
    }
    let res = run(transfers, rule, now);
    if let Ok(r) = &res {
        if !r.job_ids.is_empty() {
            jobs.insert(rule.id, r.job_ids.clone());
        }
    }
    drop(last);
    let note = match &res {
        Ok(r) => r.message.clone(),
        Err(e) => format!("Didn't run: {}", e.message),
    };
    store.record_rule_run(rule.id, now, &note)?;
    res
}

/// Run every rule that is due. Returns how many ran (successfully or not).
pub fn run_due(store: &crate::db::Store, transfers: &TransferManager) -> usize {
    let now = crate::transfer::vfs::ms(std::time::SystemTime::now()).unwrap_or(0);
    let rules = store.list_rules().unwrap_or_default();
    let due = due(&rules, now);
    for r in &due {
        let _ = run_and_record(store, transfers, r);
    }
    due.len()
}

/// Enabled rules whose interval has passed.
pub fn due(rules: &[Rule], now_ms: i64) -> Vec<Rule> {
    rules
        .iter()
        .filter(|r| r.enabled && r.interval_minutes > 0 && r.last_run.is_none_or(|t| now_ms - t >= r.interval_minutes as i64 * 60_000))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::vfs::LocalFs;
    use std::fs;
    use std::time::{Duration, SystemTime};

    fn rule(src: &str, dst: &str) -> Rule {
        Rule {
            id: 0,
            name: "PDFs to Documents".into(),
            enabled: true,
            source_provider: "local".into(),
            source_path: src.into(),
            pattern: "*.pdf".into(),
            match_case: false,
            min_age_minutes: 5,
            action: RuleAction::Move,
            dest_provider: "local".into(),
            dest_path: dst.into(),
            conflict: RuleConflict::Skip,
            interval_minutes: 15,
            last_run: None,
            last_result: None,
        }
    }

    fn touch(p: &std::path::Path, age: Duration) {
        fs::write(p, b"x").unwrap();
        let f = fs::File::options().write(true).open(p).unwrap();
        f.set_modified(SystemTime::now() - age).unwrap();
    }

    #[test]
    fn validation() {
        assert!(rule("C:\\a", "C:\\b").validate().is_ok());
        assert!(rule("C:\\a", "c:\\A\\").validate().is_err(), "same folder");
        assert!(Rule { pattern: "  ".into(), ..rule("C:\\a", "C:\\b") }.validate().is_err());
        assert!(Rule { name: "".into(), ..rule("C:\\a", "C:\\b") }.validate().is_err());
        assert!(Rule { interval_minutes: 1, ..rule("C:\\a", "C:\\b") }.validate().is_err());
        assert!(Rule { interval_minutes: 0, ..rule("C:\\a", "C:\\b") }.validate().is_ok());
        assert!(Rule { source_provider: "archive:1".into(), ..rule("/", "C:\\b") }.validate().is_err());
    }

    #[test]
    fn plans_only_settled_matching_top_level_files() {
        let d = tempfile::tempdir().unwrap();
        let old = Duration::from_secs(3600);
        touch(&d.path().join("Invoice.PDF"), old);
        touch(&d.path().join("b.pdf"), old);
        touch(&d.path().join("fresh.pdf"), Duration::from_secs(10));
        touch(&d.path().join("notes.txt"), old);
        touch(&d.path().join("big.pdf.crdownload"), old);
        touch(&d.path().join("~$report.pdf"), old);
        fs::create_dir(d.path().join("folder.pdf")).unwrap();
        fs::create_dir(d.path().join("sub")).unwrap();
        touch(&d.path().join("sub").join("deep.pdf"), old);
        let r = rule(&d.path().to_string_lossy(), "C:\\elsewhere");
        let now = crate::transfer::vfs::ms(SystemTime::now()).unwrap();
        let p = plan(&LocalFs, &r, now).unwrap();
        let names: Vec<_> = p.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["b.pdf", "Invoice.PDF"]);
        assert_eq!((p.too_recent, p.partial, p.truncated), (1, 1, false));
        // "~$report.pdf" is a lock file; "big.pdf.crdownload" doesn't match *.pdf at all.
        let p = plan(&LocalFs, &Rule { pattern: "*".into(), ..r.clone() }, now).unwrap();
        assert_eq!(p.partial, 2);
        let p = plan(&LocalFs, &Rule { match_case: true, ..r }, now).unwrap();
        assert_eq!(p.files.len(), 1);
    }

    #[test]
    fn due_rules() {
        let mut r = rule("C:\\a", "C:\\b");
        assert_eq!(due(&[r.clone()], 0).len(), 1, "never run");
        r.last_run = Some(1_000_000);
        assert!(due(&[r.clone()], 1_000_000 + 14 * 60_000).is_empty());
        assert_eq!(due(&[r.clone()], 1_000_000 + 15 * 60_000).len(), 1);
        assert!(due(&[Rule { enabled: false, ..r.clone() }], i64::MAX).is_empty());
        assert!(due(&[Rule { interval_minutes: 0, ..r }], i64::MAX).is_empty(), "manual only");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_moves_through_the_transfer_queue_and_never_replaces() {
        use std::sync::Arc;
        let d = tempfile::tempdir().unwrap();
        let (src, dst) = (d.path().join("in"), d.path().join("out"));
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        let old = Duration::from_secs(3600);
        touch(&src.join("a.pdf"), old);
        touch(&src.join("clash.pdf"), old);
        fs::write(dst.join("clash.pdf"), b"keep me").unwrap();
        let t = TransferManager::new(Arc::new(|_| {}), 2, Arc::new(|_: &str| Ok(Arc::new(LocalFs) as Arc<dyn Vfs>)));
        let r = rule(&src.to_string_lossy(), &dst.to_string_lossy());
        let now = crate::transfer::vfs::ms(SystemTime::now()).unwrap();
        let res = run(&t, &r, now).unwrap();
        assert_eq!(res.files, 2);
        let id = res.job_id.unwrap();
        loop {
            let s = t.get(id).unwrap();
            if s.status.is_finished() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(dst.join("a.pdf").exists() && !src.join("a.pdf").exists(), "moved");
        assert_eq!(fs::read(dst.join("clash.pdf")).unwrap(), b"keep me", "existing file never replaced");
        assert!(src.join("clash.pdf").exists(), "a skipped file stays where it was");
        // Nothing left to do: no transfer is queued.
        let again = run(&t, &Rule { pattern: "a.pdf".into(), ..r }, now).unwrap();
        assert!(again.job_id.is_none());
    }

    #[test]
    fn unfinished_files_are_recognised() {
        for n in ["a.pdf.crdownload", "~$Report.docx", "movie.mkv.PART", "big.bin.2dc6c0-18f.nexus-partial"] {
            assert!(is_partial(n), "{n}");
        }
        for n in ["report.pdf", "part.txt", "notes"] {
            assert!(!is_partial(n), "{n}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sync_mirrors_new_and_newer_files_and_never_deletes() {
        use std::sync::Arc;
        let d = tempfile::tempdir().unwrap();
        let (src, dst) = (d.path().join("src"), d.path().join("dst"));
        for p in [&src, &dst] {
            fs::create_dir_all(p.join("sub")).unwrap();
        }
        let hour = Duration::from_secs(3600);
        touch(&src.join("new.txt"), hour);
        fs::create_dir_all(src.join("newdir/deeper")).unwrap();
        touch(&src.join("newdir/deeper/x.txt"), hour);
        // Newer in the source.
        fs::write(src.join("sub/changed.txt"), b"new version").unwrap();
        fs::File::options().write(true).open(src.join("sub/changed.txt")).unwrap().set_modified(SystemTime::now() - hour).unwrap();
        fs::write(dst.join("sub/changed.txt"), b"old").unwrap();
        fs::File::options().write(true).open(dst.join("sub/changed.txt")).unwrap().set_modified(SystemTime::now() - hour * 5).unwrap();
        // Newer in the destination: never replaced.
        touch(&src.join("theirs.txt"), hour * 5);
        fs::write(dst.join("theirs.txt"), b"edited there").unwrap();
        fs::File::options().write(true).open(dst.join("theirs.txt")).unwrap().set_modified(SystemTime::now() - hour).unwrap();
        // Only in the destination: never deleted.
        fs::write(dst.join("only-there.txt"), b"stay").unwrap();
        // Still being written, and an unfinished download.
        fs::write(src.join("fresh.txt"), b"x").unwrap();
        touch(&src.join("film.mkv.part"), hour);

        let t = TransferManager::new(Arc::new(|_| {}), 2, Arc::new(|_: &str| Ok(Arc::new(LocalFs) as Arc<dyn Vfs>)));
        let r = Rule { action: RuleAction::Sync, pattern: String::new(), conflict: RuleConflict::ReplaceOlder, ..rule(&src.to_string_lossy(), &dst.to_string_lossy()) };
        r.validate().unwrap();
        let now = crate::transfer::vfs::ms(SystemTime::now()).unwrap();
        let pv = preview(&LocalFs, &LocalFs, &r, now).unwrap();
        assert_eq!((pv.files.len(), pv.replaces, pv.conflicts, pv.too_recent), (3, 1, 1, 1), "{pv:?}");
        let res = run(&t, &r, now).unwrap();
        assert_eq!(res.files, 3, "{}", res.message);
        for id in &res.job_ids {
            while !t.get(*id).unwrap().status.is_finished() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(t.get(*id).unwrap().errors.len(), 0);
        }
        assert!(dst.join("new.txt").exists());
        assert!(dst.join("newdir/deeper/x.txt").exists(), "new folders are copied whole");
        assert_eq!(fs::read(dst.join("sub/changed.txt")).unwrap(), b"new version");
        assert_eq!(fs::read(dst.join("theirs.txt")).unwrap(), b"edited there");
        assert!(dst.join("only-there.txt").exists());
        assert!(!dst.join("fresh.txt").exists() && !dst.join("film.mkv.part").exists());
        assert!(src.join("new.txt").exists(), "sync copies, never moves");
        // The next run has nothing to copy.
        let again = run(&t, &r, now).unwrap();
        assert!(again.job_ids.is_empty(), "{}", again.message);
        assert!(again.message.starts_with("Already in sync."), "{}", again.message);
        // Without replacing, the newer source file is reported, not copied.
        fs::File::options().write(true).open(src.join("sub/changed.txt")).unwrap().set_modified(SystemTime::now()).unwrap();
        let skip = Rule { conflict: RuleConflict::Skip, min_age_minutes: 0, ..r.clone() };
        let pv = preview(&LocalFs, &LocalFs, &skip, crate::transfer::vfs::ms(SystemTime::now()).unwrap() + 1000).unwrap();
        assert_eq!(pv.replaces, 0);
        assert!(pv.conflicts >= 2, "{pv:?}");
        // Rules that mix up the options are refused.
        assert!(Rule { conflict: RuleConflict::ReplaceOlder, ..rule("C:\\a", "C:\\b") }.validate().is_err());
        assert!(Rule { conflict: RuleConflict::KeepBoth, ..r }.validate().is_err());
    }
}
