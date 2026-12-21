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
}

/// What happens when a file of the same name is already there. Never "replace".
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuleConflict {
    Skip,
    KeepBoth,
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
        if Matcher::new(&self.pattern, self.match_case).is_none() {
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
    pub files: usize,
    pub message: String,
}

/// Run a rule once: plan it and queue one transfer for the files found.
pub fn run(transfers: &TransferManager, rule: &Rule, now_ms: i64) -> NexusResult<RunResult> {
    let fs = transfers.vfs(&rule.source_provider)?;
    // The destination must be reachable before anything is queued.
    transfers.vfs(&rule.dest_provider)?;
    let p = plan(fs.as_ref(), rule, now_ms)?;
    let waiting = if p.too_recent > 0 { format!(" {} changed too recently, left for later.", p.too_recent) } else { String::new() };
    if p.files.is_empty() {
        return Ok(RunResult { job_id: None, files: 0, message: format!("No files to {}.{waiting}", if rule.action == RuleAction::Move { "move" } else { "copy" }) });
    }
    let kind = if rule.action == RuleAction::Move { TransferKind::Move } else { TransferKind::Copy };
    let policy = if rule.conflict == RuleConflict::KeepBoth { ConflictPolicy::KeepBoth } else { ConflictPolicy::Skip };
    let n = p.files.len();
    let id = transfers.start(kind, &rule.source_provider, p.files.into_iter().map(|f| f.path).collect(), &rule.dest_provider, &rule.dest_path, policy)?;
    let more = if p.truncated { " More remain; they go on the next run.".to_string() } else { String::new() };
    Ok(RunResult {
        job_id: Some(id),
        files: n,
        // The transfer decides what actually happens (a name clash is skipped), so say "queued", not "moved".
        message: format!("Queued {n} file{} to {} (transfer #{id}; results in Transfers).{more}{waiting}", if n == 1 { "" } else { "s" }, if rule.action == RuleAction::Move { "move" } else { "copy" }),
    })
}

/// Run a rule and keep what happened as its last result.
/// A rule's transfer from its last run, so a run never overlaps the previous one.
static LAST_JOB: std::sync::Mutex<Option<std::collections::HashMap<i64, u64>>> = std::sync::Mutex::new(None);

pub fn run_and_record(store: &crate::db::Store, transfers: &TransferManager, rule: &Rule) -> NexusResult<RunResult> {
    let now = crate::transfer::vfs::ms(std::time::SystemTime::now()).unwrap_or(0);
    let mut last = LAST_JOB.lock().unwrap();
    let jobs = last.get_or_insert_with(Default::default);
    if let Some(&prev) = jobs.get(&rule.id) {
        if transfers.get(prev).is_some_and(|j| !j.status.is_finished()) {
            return Ok(RunResult { job_id: Some(prev), files: 0, message: format!("Transfer #{prev} from the last run is still going; this run was skipped.") });
        }
    }
    let res = run(transfers, rule, now);
    if let Ok(RunResult { job_id: Some(id), .. }) = &res {
        jobs.insert(rule.id, *id);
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
}
