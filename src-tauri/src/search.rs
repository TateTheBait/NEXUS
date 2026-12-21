//! Find files and folders by name under a folder, on any provider (this PC,
//! shares, SFTP, archives) through the transfer engine's `Vfs`.
//!
//! Only names are compared; no file is opened, so online-only cloud files are
//! never downloaded. Links are listed but never followed (no loops). The walk
//! runs on its own thread; the view polls for new results.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::transfer::vfs::{VKind, Vfs};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_LIMIT: usize = 10_000;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum KindFilter {
    #[default]
    All,
    Files,
    Folders,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchOptions {
    pub query: String,
    #[serde(default)]
    pub match_case: bool,
    #[serde(default)]
    pub kind: KindFilter,
    /// Stop after this many matches (default 10,000).
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: Option<u64>,
    pub modified: Option<i64>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SearchStatus {
    Running,
    Completed,
    /// Stopped at the result limit.
    Limited,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchUpdate {
    pub id: u64,
    pub status: SearchStatus,
    pub folders: u64,
    pub items: u64,
    /// Folders that could not be read (no permission, gone, ...).
    pub unreadable: u64,
    pub current: Option<String>,
    pub elapsed_ms: u64,
    pub error: Option<NexusError>,
    /// Total matches so far.
    pub total: usize,
    /// Matches from `from` onwards.
    pub hits: Vec<SearchHit>,
}

/// How a name is compared: words (every word must appear) or a wildcard pattern.
#[derive(Debug, Clone)]
pub enum Matcher {
    Words(Vec<String>),
    Glob(Vec<char>),
}

impl Matcher {
    pub fn new(query: &str, match_case: bool) -> Option<Self> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        let q = if match_case { q.to_string() } else { q.to_lowercase() };
        Some(if q.contains(['*', '?']) { Matcher::Glob(q.chars().collect()) } else { Matcher::Words(q.split_whitespace().map(str::to_string).collect()) })
    }

    /// `name` must already be lower-cased when matching is case-insensitive.
    pub fn is_match(&self, name: &str) -> bool {
        match self {
            Matcher::Words(w) => w.iter().all(|t| name.contains(t.as_str())),
            Matcher::Glob(p) => glob(p, &name.chars().collect::<Vec<_>>()),
        }
    }
}

/// `*` any run, `?` one character; the whole name must match.
fn glob(p: &[char], s: &[char]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

struct Search {
    started: Instant,
    cancel: AtomicBool,
    folders: AtomicU64,
    items: AtomicU64,
    unreadable: AtomicU64,
    current: Mutex<Option<String>>,
    state: Mutex<(SearchStatus, Option<NexusError>, Option<u64>)>,
    hits: Mutex<Vec<SearchHit>>,
}

pub struct SearchManager {
    searches: Mutex<HashMap<u64, Arc<Search>>>,
    next: AtomicU64,
}

impl Default for SearchManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchManager {
    pub fn new() -> Self {
        // Unique across runs, so a restored tab never shows another run's search.
        let first = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1).max(1);
        Self { searches: Mutex::new(HashMap::new()), next: AtomicU64::new(first) }
    }

    pub fn start(&self, fs: Arc<dyn Vfs>, root: String, opts: SearchOptions) -> NexusResult<u64> {
        let matcher = Matcher::new(&opts.query, opts.match_case).ok_or_else(|| NexusError::new(ErrorKind::InvalidPath, "Type part of a name to search for.").op("search"))?;
        let root = fs.normalize(&root).map_err(|e| NexusError::new(ErrorKind::InvalidPath, e.to_string()).op("search"))?;
        match fs.lstat(&root) {
            Ok(Some(st)) if st.kind == VKind::Dir => {}
            Ok(_) => return Err(NexusError::new(ErrorKind::NotFound, "This folder no longer exists.").op("search")),
            Err(e) => return Err(NexusError::from_io(&e, &root).op("search")),
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let s = Arc::new(Search {
            started: Instant::now(),
            cancel: AtomicBool::new(false),
            folders: AtomicU64::new(0),
            items: AtomicU64::new(0),
            unreadable: AtomicU64::new(0),
            current: Mutex::new(None),
            state: Mutex::new((SearchStatus::Running, None, None)),
            hits: Mutex::new(Vec::new()),
        });
        self.searches.lock().unwrap().insert(id, s.clone());
        std::thread::Builder::new()
            .name(format!("nexus-search-{id}"))
            .spawn(move || walk(&s, fs.as_ref(), root, &matcher, &opts))
            .map_err(|e| NexusError::new(ErrorKind::Internal, format!("Couldn't start the search: {e}")).op("search"))?;
        Ok(id)
    }

    fn get(&self, id: u64) -> NexusResult<Arc<Search>> {
        self.searches.lock().unwrap().get(&id).cloned().ok_or_else(|| NexusError::new(ErrorKind::NotFound, "This search is no longer available. Search again.").op("search"))
    }

    pub fn update(&self, id: u64, from: usize) -> NexusResult<SearchUpdate> {
        let s = self.get(id)?;
        let (status, error, finished) = s.state.lock().unwrap().clone();
        let current = s.current.lock().unwrap().clone();
        let (total, hits) = {
            let hits = s.hits.lock().unwrap();
            (hits.len(), hits.get(from.min(hits.len())..).unwrap_or_default().to_vec())
        };
        Ok(SearchUpdate {
            id,
            status,
            folders: s.folders.load(Ordering::Relaxed),
            items: s.items.load(Ordering::Relaxed),
            unreadable: s.unreadable.load(Ordering::Relaxed),
            current,
            elapsed_ms: finished.unwrap_or_else(|| s.started.elapsed().as_millis() as u64),
            error,
            total,
            hits,
        })
    }

    pub fn cancel(&self, id: u64) -> NexusResult<()> {
        self.get(id)?.cancel.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Stop (if running) and forget a search.
    pub fn close(&self, id: u64) {
        if let Some(s) = self.searches.lock().unwrap().remove(&id) {
            s.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Items were deleted or renamed through NEXUS: keep the results in step.
    pub fn forget(&self, id: u64, paths: &[String]) -> NexusResult<()> {
        let s = self.get(id)?;
        let gone: Vec<String> = paths.iter().map(|p| p.to_lowercase()).collect();
        s.hits.lock().unwrap().retain(|h| {
            let l = h.path.to_lowercase();
            !gone.iter().any(|g| l == *g || l.starts_with(&format!("{g}\\")) || l.starts_with(&format!("{g}/")))
        });
        Ok(())
    }
}

fn walk(s: &Search, fs: &dyn Vfs, root: String, m: &Matcher, opts: &SearchOptions) {
    let limit = opts.limit.unwrap_or(DEFAULT_LIMIT).max(1);
    let mut stack = vec![root];
    let mut outcome = SearchStatus::Completed;
    'outer: while let Some(dir) = stack.pop() {
        if s.cancel.load(Ordering::Relaxed) {
            outcome = SearchStatus::Cancelled;
            break;
        }
        *s.current.lock().unwrap() = Some(dir.clone());
        let entries = match fs.list(&dir) {
            Ok(e) => e,
            Err(_) => {
                s.unreadable.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        };
        s.folders.fetch_add(1, Ordering::Relaxed);
        let mut found = vec![];
        let mut subdirs = vec![];
        for (name, st) in entries {
            s.items.fetch_add(1, Ordering::Relaxed);
            let path = fs.join(&dir, &name);
            let is_dir = st.kind == VKind::Dir;
            if is_dir {
                subdirs.push(path.clone());
            }
            let kind_ok = match opts.kind {
                KindFilter::All => true,
                KindFilter::Files => !is_dir,
                KindFilter::Folders => is_dir,
            };
            let cmp = if opts.match_case { std::borrow::Cow::Borrowed(name.as_str()) } else { std::borrow::Cow::Owned(name.to_lowercase()) };
            if kind_ok && m.is_match(&cmp) {
                found.push(SearchHit {
                    path,
                    is_dir,
                    is_link: st.kind == VKind::Link,
                    size: (st.kind == VKind::File).then_some(st.size),
                    modified: st.modified,
                    name,
                });
            }
        }
        {
            let mut hits = s.hits.lock().unwrap();
            for h in found {
                if hits.len() >= limit {
                    outcome = SearchStatus::Limited;
                    break 'outer;
                }
                hits.push(h);
            }
        }
        // Depth-first, visiting sub-folders in name order.
        subdirs.sort_by(|a, b| b.to_lowercase().cmp(&a.to_lowercase()));
        stack.extend(subdirs);
    }
    *s.current.lock().unwrap() = None;
    *s.state.lock().unwrap() = (outcome, None, Some(s.started.elapsed().as_millis() as u64));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::vfs::LocalFs;
    use std::fs;

    fn wait(m: &SearchManager, id: u64) -> SearchUpdate {
        for _ in 0..500 {
            let u = m.update(id, 0).unwrap();
            if u.status != SearchStatus::Running {
                return u;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("search did not finish");
    }

    fn opts(q: &str) -> SearchOptions {
        SearchOptions { query: q.into(), match_case: false, kind: KindFilter::All, limit: None }
    }

    #[test]
    fn matching_rules() {
        let w = Matcher::new("Report  2024", false).unwrap();
        assert!(w.is_match("annual report final 2024.pdf"));
        assert!(!w.is_match("report.pdf"));
        let g = Matcher::new("*.JPG", false).unwrap();
        assert!(g.is_match("holiday.jpg"));
        assert!(!g.is_match("holiday.jpg.txt"));
        let q = Matcher::new("img_??.png", false).unwrap();
        assert!(q.is_match("img_01.png") && !q.is_match("img_1.png"));
        let c = Matcher::new("Readme", true).unwrap();
        assert!(c.is_match("Readme.md") && !c.is_match("readme.md"));
        assert!(Matcher::new("   ", false).is_none());
    }

    #[test]
    fn finds_names_recursively_with_filters_limits_and_forget() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("a/photos")).unwrap();
        fs::create_dir_all(d.path().join("b")).unwrap();
        fs::write(d.path().join("a/photos/Cat.JPG"), b"x").unwrap();
        fs::write(d.path().join("a/dog.jpg"), b"xy").unwrap();
        fs::write(d.path().join("b/notes.txt"), b"z").unwrap();
        let m = SearchManager::new();
        let root = d.path().to_string_lossy().into_owned();

        let id = m.start(Arc::new(LocalFs), root.clone(), opts("*.jpg")).unwrap();
        let u = wait(&m, id);
        assert_eq!(u.status, SearchStatus::Completed);
        let mut names: Vec<_> = u.hits.iter().map(|h| h.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["Cat.JPG", "dog.jpg"]);
        assert_eq!(u.hits.iter().find(|h| h.name == "dog.jpg").unwrap().size, Some(2));
        assert_eq!(u.folders, 4);
        assert_eq!(m.update(id, 1).unwrap().hits.len(), 1, "only results after `from`");

        // Deleting a folder through NEXUS drops what was inside it.
        m.forget(id, &[d.path().join("a").join("photos").to_string_lossy().into_owned()]).unwrap();
        assert_eq!(m.update(id, 0).unwrap().total, 1);

        let folders = m.start(Arc::new(LocalFs), root.clone(), SearchOptions { kind: KindFilter::Folders, ..opts("o") }).unwrap();
        assert_eq!(wait(&m, folders).hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["photos"]);

        let limited = m.start(Arc::new(LocalFs), root.clone(), SearchOptions { limit: Some(1), ..opts("*") }).unwrap();
        let u = wait(&m, limited);
        assert_eq!((u.status, u.total), (SearchStatus::Limited, 1));

        assert!(m.start(Arc::new(LocalFs), root.clone(), opts(" ")).is_err());
        assert!(m.start(Arc::new(LocalFs), format!("{root}\\missing"), opts("x")).is_err());
        m.close(id);
        assert!(m.update(id, 0).is_err());
    }
}
