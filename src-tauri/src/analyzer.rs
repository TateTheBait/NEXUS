//! Storage analyzer: a real scan of a local or SMB folder tree.
//!
//! - Sizes are logical file sizes (what Explorer shows as "Size"), not size on disk.
//! - Symbolic links and junctions are listed but never followed, so nothing is
//!   counted twice and a scan cannot loop.
//! - Folders that can't be read are counted and listed, never silently skipped.
//! - Duplicate search narrows by size, then by a hash of the first 64 KiB, then a
//!   full SHA-256. Cloud placeholder / offline files are never read (that would
//!   download them).
//!
//! The tree is kept in one flat arena. A folder's entries are pushed together,
//! so its children are the contiguous range `first_child..first_child+child_count`
//! and every child has a larger index than its parent.

use crate::error::{ErrorKind, NexusError, NexusResult};
use serde::Serialize;
use std::collections::{BinaryHeap, HashMap};
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use crate::transfer::vfs::{VKind, Vfs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FLAG_DIR: u8 = 1;
const FLAG_LINK: u8 = 2;
/// Cloud placeholder or offline file: reading it would fetch it.
const FLAG_REMOTE_ONLY: u8 = 4;
const FLAG_UNREADABLE: u8 = 8;
/// Deleted from disk after the scan (through NEXUS); left out of every view and total.
const FLAG_REMOVED: u8 = 16;

const MAX_ISSUES: usize = 200;

#[derive(Debug, Clone, Copy, Serialize, serde::Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Video,
    Images,
    Audio,
    Documents,
    Archives,
    Code,
    Programs,
    DiskImages,
    Other,
}

pub const CATEGORIES: [Category; 9] = [
    Category::Video,
    Category::Images,
    Category::Audio,
    Category::Documents,
    Category::Archives,
    Category::Code,
    Category::Programs,
    Category::DiskImages,
    Category::Other,
];

pub fn category_of(name: &str) -> Category {
    let ext = match name.rsplit_once('.') {
        Some((stem, e)) if !stem.is_empty() => e.to_ascii_lowercase(),
        _ => return Category::Other,
    };
    match ext.as_str() {
        "mp4" | "mkv" | "mov" | "avi" | "wmv" | "webm" | "m4v" | "flv" | "mpg" | "mpeg" | "mts" | "m2ts" | "3gp" | "braw" | "r3d" => Category::Video,
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "heic" | "heif" | "raw" | "cr2" | "cr3" | "nef" | "arw" | "dng" | "psd" | "svg" | "ico" | "avif" => {
            Category::Images
        }
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" | "aiff" | "aif" | "mid" | "midi" | "flp" => Category::Audio,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp" | "txt" | "rtf" | "md" | "csv" | "epub" => Category::Documents,
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "cab" => Category::Archives,
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "c" | "h" | "cpp" | "hpp" | "cs" | "java" | "go" | "rb" | "php" | "html" | "css" | "json" | "toml" | "yaml" | "yml" | "xml"
        | "lua" | "sh" | "ps1" | "sql" => Category::Code,
        "exe" | "dll" | "msi" | "sys" | "appx" | "msix" | "pak" | "bin" | "dat" | "so" | "dylib" => Category::Programs,
        "iso" | "img" | "vhd" | "vhdx" | "vmdk" | "qcow2" | "wim" | "esd" => Category::DiskImages,
        _ => Category::Other,
    }
}

struct Node {
    name: Box<str>,
    parent: u32,
    first_child: u32,
    child_count: u32,
    size: u64,
    files: u64,
    dirs: u64,
    modified: i64,
    flags: u8,
    category: Category,
}

impl Node {
    fn is_dir(&self) -> bool {
        self.flags & FLAG_DIR != 0
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScanStatus {
    Scanning,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanIssue {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub id: u64,
    pub provider_id: String,
    pub root: String,
    pub status: ScanStatus,
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub links_skipped: u64,
    pub issue_count: u64,
    pub issues: Vec<ScanIssue>,
    pub current: Option<String>,
    pub elapsed_ms: u64,
    pub error: Option<NexusError>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    pub id: u32,
    pub name: String,
    pub path: String,
    pub size: u64,
    pub files: u64,
    pub dirs: u64,
    pub is_dir: bool,
    pub is_link: bool,
    pub unreadable: bool,
    /// Files only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<Category>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<TreeNode>>,
    /// Children left out of `children` (too many / too small), summed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rest: Option<Rest>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rest {
    pub count: u64,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileItem {
    pub id: u32,
    pub path: String,
    pub name: String,
    pub size: u64,
    pub modified: Option<i64>,
    pub category: Category,
    pub remote_only: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryTotal {
    pub category: Category,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub size: u64,
    pub hash: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DupStatus {
    NotStarted,
    Running,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateReport {
    pub status: DupStatus,
    pub min_size: u64,
    pub candidate_files: u64,
    pub hashed_bytes: u64,
    pub total_bytes: u64,
    pub skipped_remote_only: u64,
    pub unreadable: u64,
    pub groups: Vec<DuplicateGroup>,
    /// Bytes that would be freed by keeping one copy of each group.
    pub reclaimable_bytes: u64,
}

impl DuplicateReport {
    fn empty(status: DupStatus) -> Self {
        Self { status, min_size: 0, candidate_files: 0, hashed_bytes: 0, total_bytes: 0, skipped_remote_only: 0, unreadable: 0, groups: vec![], reclaimable_bytes: 0 }
    }
}

struct Scan {
    id: u64,
    provider_id: String,
    root: String,
    /// Reads files (duplicates) and, for servers and archives, lists folders.
    fs: Arc<dyn Vfs>,
    /// This PC and shares: walked with Windows directly (faster, and sees
    /// files kept online only). Elsewhere: through `fs`.
    native: bool,
    started: Instant,
    cancel: AtomicBool,
    files: AtomicU64,
    dirs: AtomicU64,
    bytes: AtomicU64,
    links: AtomicU64,
    issue_count: AtomicU64,
    issues: Mutex<Vec<ScanIssue>>,
    current: Mutex<Option<String>>,
    state: Mutex<(ScanStatus, Option<NexusError>, Option<u64>)>,
    nodes: RwLock<Vec<Node>>,
    dup_cancel: AtomicBool,
    dup_hashed: AtomicU64,
    dups: Mutex<DuplicateReport>,
}

/// Scan ids are unique across app runs (milliseconds at start-up), so a tab
/// restored with an id from an earlier run never attaches to a different scan.
fn first_scan_id() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1).max(1)
}

pub type ProgressEmitter = Arc<dyn Fn(&ScanProgress) + Send + Sync>;

pub struct Analyzer {
    scans: Mutex<HashMap<u64, Arc<Scan>>>,
    next: AtomicU64,
    emit: ProgressEmitter,
}

fn to_ms(t: std::io::Result<SystemTime>) -> i64 {
    t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(-1)
}

#[cfg(windows)]
fn remote_only(md: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x40000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x400000;
    md.file_attributes() & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) != 0
}
#[cfg(not(windows))]
fn remote_only(_: &fs::Metadata) -> bool {
    false
}

impl Scan {
    fn progress(&self) -> ScanProgress {
        let (status, error, finished_ms) = self.state.lock().unwrap().clone();
        ScanProgress {
            id: self.id,
            provider_id: self.provider_id.clone(),
            root: self.root.clone(),
            status,
            files: self.files.load(Ordering::Relaxed),
            dirs: self.dirs.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
            links_skipped: self.links.load(Ordering::Relaxed),
            issue_count: self.issue_count.load(Ordering::Relaxed),
            issues: self.issues.lock().unwrap().clone(),
            current: if status == ScanStatus::Scanning { self.current.lock().unwrap().clone() } else { None },
            elapsed_ms: finished_ms.unwrap_or_else(|| self.started.elapsed().as_millis() as u64),
            error,
        }
    }

    fn issue(&self, path: &str, message: String) {
        self.issue_count.fetch_add(1, Ordering::Relaxed);
        let mut v = self.issues.lock().unwrap();
        if v.len() < MAX_ISSUES {
            v.push(ScanIssue { path: path.to_string(), message });
        }
    }

    fn path_of(&self, nodes: &[Node], mut i: u32) -> String {
        let mut parts = vec![];
        loop {
            let n = &nodes[i as usize];
            parts.push(&*n.name);
            if i == 0 {
                break;
            }
            i = n.parent;
        }
        let root = parts.pop().unwrap();
        if self.native {
            let mut p = PathBuf::from(root);
            for s in parts.into_iter().rev() {
                p.push(s);
            }
            p.to_string_lossy().into_owned()
        } else {
            parts.into_iter().rev().fold(root.to_string(), |p, s| self.fs.join(&p, s))
        }
    }

    /// Walk a server folder or an archive through its Vfs.
    fn run_vfs(&self, emit: &ProgressEmitter) -> Result<(), NexusError> {
        let fs = self.fs.as_ref();
        match fs.lstat(&self.root) {
            Ok(Some(st)) if st.kind == VKind::Dir => {}
            Ok(_) => return Err(NexusError::new(ErrorKind::InvalidPath, format!("\"{}\" is not a folder.", self.root)).op("analyze")),
            Err(e) => return Err(NexusError::from_io(&e, &self.root).op("analyze")),
        }
        let mut nodes: Vec<Node> = vec![Node { name: self.root.clone().into_boxed_str(), parent: 0, first_child: 0, child_count: 0, size: 0, files: 0, dirs: 0, modified: -1, flags: FLAG_DIR, category: Category::Other }];
        let mut stack: Vec<(u32, String)> = vec![(0, self.root.clone())];
        let mut last_emit = Instant::now();
        while let Some((idx, dir)) = stack.pop() {
            if self.cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            if last_emit.elapsed() >= Duration::from_millis(250) {
                *self.current.lock().unwrap() = Some(dir.clone());
                emit(&self.progress());
                last_emit = Instant::now();
            }
            let list = match fs.list(&dir) {
                Ok(l) => l,
                Err(e) => {
                    nodes[idx as usize].flags |= FLAG_UNREADABLE;
                    self.issue(&dir, NexusError::from_io(&e, &dir).message);
                    continue;
                }
            };
            let first = nodes.len() as u32;
            for (name, st) in list {
                let modified = st.modified.unwrap_or(-1);
                let blank = Node { name: name.clone().into(), parent: idx, first_child: 0, child_count: 0, size: 0, files: 0, dirs: 0, modified, flags: 0, category: Category::Other };
                match st.kind {
                    VKind::Dir => {
                        self.dirs.fetch_add(1, Ordering::Relaxed);
                        nodes.push(Node { dirs: 1, flags: FLAG_DIR, ..blank });
                    }
                    VKind::File => {
                        self.files.fetch_add(1, Ordering::Relaxed);
                        self.bytes.fetch_add(st.size, Ordering::Relaxed);
                        nodes.push(Node { size: st.size, files: 1, category: category_of(&name), ..blank });
                    }
                    VKind::Link | VKind::Other => {
                        self.links.fetch_add(1, Ordering::Relaxed);
                        nodes.push(Node { flags: FLAG_LINK, ..blank });
                    }
                }
            }
            let count = nodes.len() as u32 - first;
            nodes[idx as usize].first_child = first;
            nodes[idx as usize].child_count = count;
            for i in (first..first + count).rev() {
                if nodes[i as usize].flags & FLAG_DIR != 0 {
                    stack.push((i, fs.join(&dir, &nodes[i as usize].name)));
                }
            }
        }
        sum_tree(&mut nodes);
        *self.nodes.write().unwrap() = nodes;
        Ok(())
    }

    /// Walk the tree. Runs on a blocking thread.
    fn run(&self, emit: &ProgressEmitter) -> Result<(), NexusError> {
        if !self.native {
            return self.run_vfs(emit);
        }
        let root = PathBuf::from(&self.root);
        let md = fs::metadata(&root).map_err(|e| NexusError::from_io(&e, &self.root).op("analyze"))?;
        if !md.is_dir() {
            return Err(NexusError::new(ErrorKind::InvalidPath, format!("\"{}\" is not a folder.", self.root)).op("analyze"));
        }
        let mut nodes: Vec<Node> = Vec::with_capacity(1 << 16);
        nodes.push(Node {
            name: self.root.clone().into_boxed_str(),
            parent: 0,
            first_child: 0,
            child_count: 0,
            size: 0,
            files: 0,
            dirs: 0,
            modified: to_ms(md.modified()),
            flags: FLAG_DIR,
            category: Category::Other,
        });
        let mut stack: Vec<(u32, PathBuf)> = vec![(0, root)];
        let mut last_emit = Instant::now();
        let mut ticks: u32 = 0;
        while let Some((idx, dir)) = stack.pop() {
            if self.cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let rd = match fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(e) => {
                    nodes[idx as usize].flags |= FLAG_UNREADABLE;
                    self.issue(&dir.to_string_lossy(), NexusError::from_io(&e, &dir.to_string_lossy()).message);
                    continue;
                }
            };
            let first = nodes.len() as u32;
            for ent in rd {
                ticks = ticks.wrapping_add(1);
                if ticks % 512 == 0 {
                    if self.cancel.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    if last_emit.elapsed() >= Duration::from_millis(250) {
                        *self.current.lock().unwrap() = Some(dir.to_string_lossy().into_owned());
                        emit(&self.progress());
                        last_emit = Instant::now();
                    }
                }
                let ent = match ent {
                    Ok(e) => e,
                    Err(e) => {
                        self.issue(&dir.to_string_lossy(), e.to_string());
                        continue;
                    }
                };
                let name = ent.file_name().to_string_lossy().into_owned();
                let ft = match ent.file_type() {
                    Ok(t) => t,
                    Err(e) => {
                        self.issue(&ent.path().to_string_lossy(), e.to_string());
                        continue;
                    }
                };
                // DirEntry metadata does not follow links.
                let md = ent.metadata().ok();
                let modified = md.as_ref().map(|m| to_ms(m.modified())).unwrap_or(-1);
                if ft.is_symlink() {
                    self.links.fetch_add(1, Ordering::Relaxed);
                    nodes.push(Node { name: name.into(), parent: idx, first_child: 0, child_count: 0, size: 0, files: 0, dirs: 0, modified, flags: FLAG_LINK, category: Category::Other });
                } else if ft.is_dir() {
                    self.dirs.fetch_add(1, Ordering::Relaxed);
                    nodes.push(Node { name: name.into(), parent: idx, first_child: 0, child_count: 0, size: 0, files: 0, dirs: 1, modified, flags: FLAG_DIR, category: Category::Other });
                } else {
                    let size = md.as_ref().map(|m| m.len()).unwrap_or(0);
                    let flags = if md.as_ref().is_some_and(remote_only) { FLAG_REMOTE_ONLY } else { 0 };
                    self.files.fetch_add(1, Ordering::Relaxed);
                    self.bytes.fetch_add(size, Ordering::Relaxed);
                    let category = category_of(&name);
                    nodes.push(Node { name: name.into(), parent: idx, first_child: 0, child_count: 0, size, files: 1, dirs: 0, modified, flags, category });
                }
            }
            let count = nodes.len() as u32 - first;
            nodes[idx as usize].first_child = first;
            nodes[idx as usize].child_count = count;
            for i in (first..first + count).rev() {
                if nodes[i as usize].flags & FLAG_DIR != 0 {
                    let mut p = dir.clone();
                    p.push(&*nodes[i as usize].name);
                    stack.push((i, p));
                }
            }
        }
        sum_tree(&mut nodes);
        *self.nodes.write().unwrap() = nodes;
        Ok(())
    }

    fn tree_node(&self, nodes: &[Node], id: u32, depth: u32, max_children: usize, min_fraction: f64) -> TreeNode {
        let n = &nodes[id as usize];
        let mut t = TreeNode {
            id,
            name: if id == 0 { self.root.clone() } else { n.name.to_string() },
            path: self.path_of(nodes, id),
            size: n.size,
            files: n.files,
            dirs: n.dirs.saturating_sub(if n.is_dir() && id != 0 { 1 } else { 0 }),
            is_dir: n.is_dir(),
            is_link: n.flags & FLAG_LINK != 0,
            unreadable: n.flags & FLAG_UNREADABLE != 0,
            category: (n.flags & (FLAG_DIR | FLAG_LINK) == 0).then_some(n.category),
            children: None,
            rest: None,
        };
        if id == 0 {
            t.dirs = n.dirs;
        }
        if depth > 0 && n.is_dir() && n.child_count > 0 {
            let mut kids: Vec<u32> = (n.first_child..n.first_child + n.child_count).filter(|k| nodes[*k as usize].flags & FLAG_REMOVED == 0).collect();
            kids.sort_by(|a, b| nodes[*b as usize].size.cmp(&nodes[*a as usize].size).then_with(|| nodes[*a as usize].name.cmp(&nodes[*b as usize].name)));
            let threshold = (n.size as f64 * min_fraction) as u64;
            let mut shown = vec![];
            let mut rest = Rest { count: 0, size: 0 };
            for k in kids {
                let c = &nodes[k as usize];
                if shown.len() < max_children && (c.size >= threshold || shown.is_empty()) {
                    shown.push(self.tree_node(nodes, k, depth - 1, max_children, min_fraction));
                } else {
                    rest.count += 1;
                    rest.size += c.size;
                }
            }
            t.children = Some(shown);
            if rest.count > 0 {
                t.rest = Some(rest);
            }
        }
        t
    }

    fn find_duplicates(&self, min_size: u64, emit: &ProgressEmitter) {
        let nodes = self.nodes.read().unwrap();
        let mut report = DuplicateReport::empty(DupStatus::Running);
        report.min_size = min_size;
        // 1. Same size.
        let mut by_size: HashMap<u64, Vec<u32>> = HashMap::new();
        for (i, n) in nodes.iter().enumerate() {
            if n.flags & (FLAG_DIR | FLAG_LINK | FLAG_REMOVED) == 0 && n.size >= min_size.max(1) {
                if n.flags & FLAG_REMOTE_ONLY != 0 {
                    report.skipped_remote_only += 1;
                    continue;
                }
                by_size.entry(n.size).or_default().push(i as u32);
            }
        }
        let candidates: Vec<(u64, Vec<u32>)> = by_size.into_iter().filter(|(_, v)| v.len() > 1).collect();
        report.candidate_files = candidates.iter().map(|(_, v)| v.len() as u64).sum();
        report.total_bytes = candidates.iter().map(|(s, v)| s * v.len() as u64).sum();
        *self.dups.lock().unwrap() = report.clone();
        let paths: HashMap<u32, String> = candidates.iter().flat_map(|(_, v)| v.iter().map(|&i| (i, self.path_of(&nodes, i)))).collect();
        drop(nodes);

        let mut last_emit = Instant::now();
        let mut tick = |s: &Scan| {
            if last_emit.elapsed() >= Duration::from_millis(250) {
                let mut r = s.dups.lock().unwrap();
                r.hashed_bytes = s.dup_hashed.load(Ordering::Relaxed);
                drop(r);
                emit(&s.progress());
                last_emit = Instant::now();
            }
        };
        let mut groups = vec![];
        let mut unreadable = 0u64;
        'outer: for (size, ids) in candidates {
            // 2. Same first 64 KiB.
            let mut by_head: HashMap<[u8; 32], Vec<u32>> = HashMap::new();
            for id in ids {
                if self.dup_cancel.load(Ordering::Relaxed) {
                    break 'outer;
                }
                match hash_file(self.fs.as_ref(), &paths[&id], Some(64 * 1024), &self.dup_cancel, &self.dup_hashed) {
                    Ok(Some(h)) => by_head.entry(h).or_default().push(id),
                    Ok(None) => break 'outer,
                    Err(_) => unreadable += 1,
                }
                tick(self);
            }
            for (_, ids) in by_head.into_iter().filter(|(_, v)| v.len() > 1) {
                // 3. Whole file (files up to 64 KiB were already hashed whole).
                let mut by_full: HashMap<[u8; 32], Vec<u32>> = HashMap::new();
                for id in ids {
                    if self.dup_cancel.load(Ordering::Relaxed) {
                        break 'outer;
                    }
                    let h = if size <= 64 * 1024 { hash_file(self.fs.as_ref(), &paths[&id], Some(64 * 1024), &AtomicBool::new(false), &AtomicU64::new(0)) } else { hash_file(self.fs.as_ref(), &paths[&id], None, &self.dup_cancel, &self.dup_hashed) };
                    match h {
                        Ok(Some(h)) => by_full.entry(h).or_default().push(id),
                        Ok(None) => break 'outer,
                        Err(_) => unreadable += 1,
                    }
                    tick(self);
                }
                for (h, ids) in by_full.into_iter().filter(|(_, v)| v.len() > 1) {
                    let mut ps: Vec<String> = ids.iter().map(|i| paths[i].clone()).collect();
                    ps.sort();
                    groups.push(DuplicateGroup { size, hash: h.iter().map(|b| format!("{b:02x}")).collect(), paths: ps });
                }
            }
        }
        groups.sort_by(|a, b| (b.size * (b.paths.len() as u64 - 1)).cmp(&(a.size * (a.paths.len() as u64 - 1))));
        let mut r = self.dups.lock().unwrap();
        r.status = if self.dup_cancel.load(Ordering::Relaxed) { DupStatus::Cancelled } else { DupStatus::Completed };
        r.hashed_bytes = self.dup_hashed.load(Ordering::Relaxed);
        r.unreadable = unreadable;
        r.reclaimable_bytes = groups.iter().map(|g| g.size * (g.paths.len() as u64 - 1)).sum();
        r.groups = groups;
        drop(r);
        emit(&self.progress());
    }
}

/// Children always come after their parent: one reverse pass sums the tree.
fn sum_tree(nodes: &mut [Node]) {
    for i in (1..nodes.len()).rev() {
        let (size, files, dirs, parent) = {
            let n = &nodes[i];
            (n.size, n.files, n.dirs, n.parent as usize)
        };
        let p = &mut nodes[parent];
        p.size += size;
        p.files += files;
        p.dirs += dirs;
    }
}

/// SHA-256 of a file (or its first `limit` bytes). `Ok(None)` = cancelled.
fn hash_file(fs: &dyn Vfs, p: &str, limit: Option<u64>, cancel: &AtomicBool, counter: &AtomicU64) -> std::io::Result<Option<[u8; 32]>> {
    use sha2::{Digest, Sha256};
    let mut f = fs.open_read(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut left = limit.unwrap_or(u64::MAX);
    while left > 0 {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let want = buf.len().min(left.min(usize::MAX as u64) as usize);
        let n = f.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        counter.fetch_add(n as u64, Ordering::Relaxed);
        left -= n as u64;
    }
    Ok(Some(h.finalize().into()))
}

impl Analyzer {
    pub fn new(emit: ProgressEmitter) -> Self {
        Self { scans: Mutex::new(HashMap::new()), next: AtomicU64::new(first_scan_id()), emit }
    }

    fn scan(&self, id: u64) -> NexusResult<Arc<Scan>> {
        self.scans.lock().unwrap().get(&id).cloned().ok_or_else(|| {
            NexusError::new(ErrorKind::NotFound, "This analysis is no longer available.").op("analyze").hint("Start a new scan.")
        })
    }

    fn completed(&self, id: u64) -> NexusResult<Arc<Scan>> {
        let s = self.scan(id)?;
        let status = s.state.lock().unwrap().0;
        if status != ScanStatus::Completed {
            return Err(NexusError::new(ErrorKind::Unavailable, "The scan has not finished.").op("analyze"));
        }
        Ok(s)
    }

    /// Start scanning `root` on this PC or a share (an already validated local or UNC folder path).
    pub fn start(self: &Arc<Self>, provider_id: String, root: String) -> u64 {
        self.start_with(provider_id, root, Arc::new(crate::transfer::vfs::LocalFs), true)
    }

    /// Start scanning `root` through a provider's Vfs (servers, archives).
    pub fn start_vfs(self: &Arc<Self>, provider_id: String, root: String, fs: Arc<dyn Vfs>) -> u64 {
        self.start_with(provider_id, root, fs, false)
    }

    fn start_with(self: &Arc<Self>, provider_id: String, root: String, fs: Arc<dyn Vfs>, native: bool) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let scan = Arc::new(Scan {
            id,
            provider_id,
            root,
            fs,
            native,
            started: Instant::now(),
            cancel: AtomicBool::new(false),
            files: AtomicU64::new(0),
            dirs: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            links: AtomicU64::new(0),
            issue_count: AtomicU64::new(0),
            issues: Mutex::new(vec![]),
            current: Mutex::new(None),
            state: Mutex::new((ScanStatus::Scanning, None, None)),
            nodes: RwLock::new(vec![]),
            dup_cancel: AtomicBool::new(false),
            dup_hashed: AtomicU64::new(0),
            dups: Mutex::new(DuplicateReport::empty(DupStatus::NotStarted)),
        });
        self.scans.lock().unwrap().insert(id, scan.clone());
        let emit = self.emit.clone();
        std::thread::Builder::new()
            .name(format!("nexus-analyze-{id}"))
            .spawn(move || {
                let r = scan.run(&emit);
                let elapsed = Some(scan.started.elapsed().as_millis() as u64);
                *scan.state.lock().unwrap() = match r {
                    Ok(()) if scan.cancel.load(Ordering::Relaxed) => {
                        scan.nodes.write().unwrap().clear();
                        (ScanStatus::Cancelled, None, elapsed)
                    }
                    Ok(()) => (ScanStatus::Completed, None, elapsed),
                    Err(e) => (ScanStatus::Failed, Some(e), elapsed),
                };
                emit(&scan.progress());
            })
            .expect("spawn analyzer thread");
        id
    }

    pub fn progress(&self, id: u64) -> NexusResult<ScanProgress> {
        Ok(self.scan(id)?.progress())
    }

    pub fn cancel(&self, id: u64) -> NexusResult<()> {
        let s = self.scan(id)?;
        s.cancel.store(true, Ordering::Relaxed);
        s.dup_cancel.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Forget a scan and free its memory.
    pub fn close(&self, id: u64) {
        if let Some(s) = self.scans.lock().unwrap().remove(&id) {
            s.cancel.store(true, Ordering::Relaxed);
            s.dup_cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn tree(&self, id: u64, node: u32, depth: u32, max_children: usize) -> NexusResult<TreeNode> {
        let s = self.completed(id)?;
        let nodes = s.nodes.read().unwrap();
        if node as usize >= nodes.len() {
            return Err(NexusError::new(ErrorKind::NotFound, "That folder is not part of this analysis.").op("analyze"));
        }
        Ok(s.tree_node(&nodes, node, depth.clamp(1, 4), max_children.clamp(1, 500), 0.002))
    }

    pub fn largest_files(&self, id: u64, limit: usize, category: Option<Category>) -> NexusResult<Vec<FileItem>> {
        let s = self.completed(id)?;
        let nodes = s.nodes.read().unwrap();
        let limit = limit.clamp(1, 1000);
        let mut heap: BinaryHeap<std::cmp::Reverse<(u64, u32)>> = BinaryHeap::with_capacity(limit + 1);
        for (i, n) in nodes.iter().enumerate() {
            if n.flags & (FLAG_DIR | FLAG_LINK | FLAG_REMOVED) != 0 || category.is_some_and(|c| c != n.category) {
                continue;
            }
            heap.push(std::cmp::Reverse((n.size, i as u32)));
            if heap.len() > limit {
                heap.pop();
            }
        }
        let mut v: Vec<(u64, u32)> = heap.into_iter().map(|r| r.0).collect();
        v.sort_by(|a, b| b.cmp(a));
        Ok(v.into_iter()
            .map(|(size, i)| {
                let n = &nodes[i as usize];
                FileItem {
                    id: i,
                    path: s.path_of(&nodes, i),
                    name: n.name.to_string(),
                    size,
                    modified: (n.modified >= 0).then_some(n.modified),
                    category: n.category,
                    remote_only: n.flags & FLAG_REMOTE_ONLY != 0,
                }
            })
            .collect())
    }

    pub fn categories(&self, id: u64) -> NexusResult<Vec<CategoryTotal>> {
        let s = self.completed(id)?;
        let nodes = s.nodes.read().unwrap();
        let mut totals: HashMap<Category, (u64, u64)> = HashMap::new();
        for n in nodes.iter().filter(|n| n.flags & (FLAG_DIR | FLAG_LINK | FLAG_REMOVED) == 0) {
            let t = totals.entry(n.category).or_default();
            t.0 += 1;
            t.1 += n.size;
        }
        let mut v: Vec<CategoryTotal> = CATEGORIES.iter().filter_map(|c| totals.get(c).map(|t| CategoryTotal { category: *c, files: t.0, bytes: t.1 })).collect();
        v.sort_by(|a, b| b.bytes.cmp(&a.bytes));
        Ok(v)
    }

    pub fn start_duplicates(&self, id: u64, min_size: u64) -> NexusResult<()> {
        let s = self.completed(id)?;
        {
            let r = s.dups.lock().unwrap();
            if r.status == DupStatus::Running {
                return Ok(());
            }
        }
        s.dup_cancel.store(false, Ordering::Relaxed);
        s.dup_hashed.store(0, Ordering::Relaxed);
        *s.dups.lock().unwrap() = DuplicateReport { min_size, ..DuplicateReport::empty(DupStatus::Running) };
        let emit = self.emit.clone();
        std::thread::Builder::new()
            .name(format!("nexus-dupes-{id}"))
            .spawn(move || s.find_duplicates(min_size, &emit))
            .expect("spawn duplicate finder");
        Ok(())
    }

    pub fn cancel_duplicates(&self, id: u64) -> NexusResult<()> {
        self.scan(id)?.dup_cancel.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Find the node for a path inside this scan (case-insensitive, as on Windows).
    fn find(nodes: &[Node], root: &str, path: &str) -> Option<u32> {
        let rel = path.strip_prefix(root).or_else(|| (path.len() >= root.len() && path[..root.len()].eq_ignore_ascii_case(root)).then(|| &path[root.len()..]))?;
        let mut cur = 0u32;
        for part in rel.split(['\\', '/']).filter(|p| !p.is_empty()) {
            let n = &nodes[cur as usize];
            cur = (n.first_child..n.first_child + n.child_count).find(|k| {
                let c = &nodes[*k as usize];
                c.flags & FLAG_REMOVED == 0 && c.name.eq_ignore_ascii_case(part)
            })?;
        }
        Some(cur)
    }

    /// Items were deleted through NEXUS: drop them from the analysis (totals,
    /// views, duplicate groups) so it matches the disk without a rescan.
    /// Returns how many of the paths were part of the analysis.
    pub fn forget(&self, id: u64, paths: &[String]) -> NexusResult<u32> {
        let s = self.completed(id)?;
        let mut nodes = s.nodes.write().unwrap();
        let root = s.path_of(&nodes, 0);
        let mut found = 0;
        for p in paths {
            let Some(i) = Self::find(&nodes, &root, p) else { continue };
            if i == 0 {
                continue; // the scanned folder itself: nothing left to show
            }
            found += 1;
            let (size, files, dirs) = { let n = &nodes[i as usize]; (n.size, n.files, n.dirs) };
            // The scan's own totals (shown in the header) follow too.
            for (a, v) in [(&s.bytes, size), (&s.files, files), (&s.dirs, dirs)] {
                let _ = a.try_update(Ordering::Relaxed, Ordering::Relaxed, |x| Some(x.saturating_sub(v)));
            }
            // Mark the subtree.
            let mut stack = vec![i];
            while let Some(k) = stack.pop() {
                let n = &mut nodes[k as usize];
                n.flags |= FLAG_REMOVED;
                stack.extend(n.first_child..n.first_child + n.child_count);
            }
            // Subtract from every ancestor.
            let mut a = nodes[i as usize].parent;
            loop {
                let n = &mut nodes[a as usize];
                n.size = n.size.saturating_sub(size);
                n.files = n.files.saturating_sub(files);
                n.dirs = n.dirs.saturating_sub(dirs);
                if a == 0 {
                    break;
                }
                a = n.parent;
            }
        }
        drop(nodes);
        if found > 0 {
            let lower: Vec<String> = paths.iter().map(|p| p.to_lowercase()).collect();
            let gone = |q: &str| {
                let q = q.to_lowercase();
                lower.iter().any(|p| q == *p || q.starts_with(&format!("{}\\", p.trim_end_matches('\\'))))
            };
            let mut r = s.dups.lock().unwrap();
            for g in r.groups.iter_mut() {
                g.paths.retain(|q| !gone(q));
            }
            r.groups.retain(|g| g.paths.len() > 1);
            r.reclaimable_bytes = r.groups.iter().map(|g| g.size * (g.paths.len() as u64 - 1)).sum();
        }
        Ok(found)
    }

    /// An item was renamed through NEXUS: keep the analysis's names in step.
    pub fn renamed(&self, id: u64, path: &str, new_name: &str) -> NexusResult<()> {
        let s = self.completed(id)?;
        let mut nodes = s.nodes.write().unwrap();
        let root = s.path_of(&nodes, 0);
        if let Some(i) = Self::find(&nodes, &root, path).filter(|i| *i != 0) {
            nodes[i as usize].name = new_name.into();
        }
        drop(nodes);
        let old = path.to_lowercase();
        let new_path = match path.rsplit_once('\\') {
            Some((dir, _)) => format!("{dir}\\{new_name}"),
            None => new_name.to_string(),
        };
        let mut r = s.dups.lock().unwrap();
        for g in r.groups.iter_mut() {
            for q in g.paths.iter_mut() {
                let ql = q.to_lowercase();
                if ql == old {
                    *q = new_path.clone();
                } else if ql.starts_with(&format!("{old}\\")) {
                    *q = format!("{new_path}{}", &q[path.len()..]);
                }
            }
        }
        Ok(())
    }

    pub fn duplicates(&self, id: u64) -> NexusResult<DuplicateReport> {
        let s = self.scan(id)?;
        let mut r = s.dups.lock().unwrap().clone();
        if r.status == DupStatus::Running {
            r.hashed_bytes = s.dup_hashed.load(Ordering::Relaxed);
        }
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(a: &Analyzer, id: u64) -> ScanProgress {
        for _ in 0..500 {
            let p = a.progress(id).unwrap();
            if p.status != ScanStatus::Scanning {
                return p;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("scan did not finish");
    }

    fn analyzer() -> Arc<Analyzer> {
        Arc::new(Analyzer::new(Arc::new(|_| {})))
    }

    #[test]
    fn forgets_deleted_items_and_follows_renames() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("a/b")).unwrap();
        fs::write(d.path().join("a/b/one.bin"), vec![7u8; 4000]).unwrap();
        fs::write(d.path().join("a/two.bin"), vec![7u8; 4000]).unwrap();
        fs::write(d.path().join("three.bin"), vec![7u8; 4000]).unwrap();
        fs::write(d.path().join("small.txt"), vec![1u8; 10]).unwrap();
        let a = analyzer();
        let id = a.start("local".into(), d.path().to_string_lossy().into());
        assert_eq!(wait(&a, id).status, ScanStatus::Completed);
        a.start_duplicates(id, 1000).unwrap();
        for _ in 0..500 {
            if a.duplicates(id).unwrap().status != DupStatus::Running { break; }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(a.duplicates(id).unwrap().groups[0].paths.len(), 3);
        let root = d.path().to_string_lossy().into_owned();

        // Rename a folder: names, file paths and duplicate paths follow.
        a.renamed(id, &format!("{root}\\a"), "renamed").unwrap();
        assert!(a.largest_files(id, 10, None).unwrap().iter().any(|f| f.path == format!("{root}\\renamed\\b\\one.bin")));
        assert!(a.duplicates(id).unwrap().groups[0].paths.contains(&format!("{root}\\renamed\\two.bin")));

        // Delete the folder (any case): totals, lists and duplicates drop it.
        assert_eq!(a.forget(id, &[format!("{root}\\RENAMED"), format!("{root}\\nothere")]).unwrap(), 1);
        let t = a.tree(id, 0, 1, 50).unwrap();
        assert_eq!((t.size, t.files), (4010, 2));
        let p = a.progress(id).unwrap();
        assert_eq!((p.bytes, p.files, p.dirs), (4010, 2, 0));
        assert_eq!(t.children.unwrap().len(), 2);
        assert_eq!(a.largest_files(id, 10, None).unwrap().len(), 2);
        assert!(a.duplicates(id).unwrap().groups.is_empty(), "one copy left is no longer a duplicate");
        assert_eq!(a.categories(id).unwrap().iter().map(|c| c.files).sum::<u64>(), 2);
    }

    #[test]
    fn scans_sizes_counts_and_categories() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("a/b")).unwrap();
        fs::create_dir(d.path().join("empty")).unwrap();
        fs::write(d.path().join("top.mp4"), vec![0u8; 5000]).unwrap();
        fs::write(d.path().join("a/x.jpg"), vec![1u8; 300]).unwrap();
        fs::write(d.path().join("a/b/y.txt"), vec![2u8; 200]).unwrap();
        fs::write(d.path().join("a/b/noext"), vec![3u8; 7]).unwrap();
        let a = analyzer();
        let id = a.start("local".into(), d.path().to_string_lossy().into());
        let p = wait(&a, id);
        assert_eq!(p.status, ScanStatus::Completed, "{p:?}");
        assert_eq!((p.files, p.dirs, p.bytes), (4, 3, 5507));

        let t = a.tree(id, 0, 2, 50).unwrap();
        assert_eq!(t.size, 5507);
        assert_eq!((t.files, t.dirs), (4, 3));
        let kids = t.children.unwrap();
        assert_eq!(kids[0].name, "top.mp4", "sorted by size");
        let a_dir = kids.iter().find(|k| k.name == "a").unwrap();
        assert_eq!((a_dir.size, a_dir.files, a_dir.dirs), (507, 3, 1));
        assert!(a_dir.path.ends_with("a"));
        let b = a_dir.children.as_ref().unwrap().iter().find(|k| k.name == "b").unwrap();
        assert!(b.children.is_none(), "depth limit");
        let b2 = a.tree(id, b.id, 1, 50).unwrap();
        assert_eq!(b2.children.unwrap().len(), 2);

        let big = a.largest_files(id, 2, None).unwrap();
        assert_eq!(big.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["top.mp4", "x.jpg"]);
        assert!(std::path::Path::new(&big[1].path).exists());
        let imgs = a.largest_files(id, 10, Some(Category::Images)).unwrap();
        assert_eq!(imgs.len(), 1);

        let cats = a.categories(id).unwrap();
        assert_eq!(cats[0].category, Category::Video);
        assert_eq!(cats.iter().map(|c| c.bytes).sum::<u64>(), 5507);
        assert_eq!(cats.iter().find(|c| c.category == Category::Other).unwrap().files, 1);
    }

    #[test]
    fn small_children_are_summed_into_rest() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..30 {
            fs::write(d.path().join(format!("f{i:02}")), vec![0u8; 10 + i]).unwrap();
        }
        let a = analyzer();
        let id = a.start("local".into(), d.path().to_string_lossy().into());
        wait(&a, id);
        let t = a.tree(id, 0, 1, 10).unwrap();
        assert_eq!(t.children.as_ref().unwrap().len(), 10);
        let rest = t.rest.unwrap();
        assert_eq!(rest.count, 20);
        let shown: u64 = t.children.unwrap().iter().map(|c| c.size).sum();
        assert_eq!(shown + rest.size, t.size);
    }

    #[test]
    fn finds_true_duplicates_only() {
        let d = tempfile::tempdir().unwrap();
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let mut same_head = big.clone();
        *same_head.last_mut().unwrap() ^= 0xFF; // same size and first 64 KiB, different end
        fs::create_dir(d.path().join("sub")).unwrap();
        fs::write(d.path().join("one.bin"), &big).unwrap();
        fs::write(d.path().join("sub/two.bin"), &big).unwrap();
        fs::write(d.path().join("three.bin"), &big).unwrap();
        fs::write(d.path().join("near.bin"), &same_head).unwrap();
        fs::write(d.path().join("small1"), b"hello").unwrap();
        fs::write(d.path().join("small2"), b"hello").unwrap();
        fs::write(d.path().join("small3"), b"world").unwrap();
        let a = analyzer();
        let id = a.start("local".into(), d.path().to_string_lossy().into());
        wait(&a, id);
        a.start_duplicates(id, 1).unwrap();
        let r = loop {
            let r = a.duplicates(id).unwrap();
            if r.status != DupStatus::Running {
                break r;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(r.status, DupStatus::Completed);
        assert_eq!(r.groups.len(), 2, "{:?}", r.groups);
        assert_eq!(r.groups[0].paths.len(), 3);
        assert!(r.groups[0].paths.iter().all(|p| !p.ends_with("near.bin")));
        assert_eq!(r.groups[1].paths.len(), 2);
        assert!(r.groups[1].paths[0].ends_with("small1"));
        assert_eq!(r.reclaimable_bytes, 2 * 200_000 + 5);

        // Min size filter.
        a.start_duplicates(id, 1000).unwrap();
        let r = loop {
            let r = a.duplicates(id).unwrap();
            if r.status != DupStatus::Running {
                break r;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(r.groups.len(), 1);
    }

    #[test]
    fn unreadable_and_missing_roots() {
        let a = analyzer();
        let id = a.start("local".into(), "C:\\definitely\\not\\here\\nexus".into());
        let p = wait(&a, id);
        assert_eq!(p.status, ScanStatus::Failed);
        assert_eq!(p.error.unwrap().kind, ErrorKind::NotFound);
        assert_eq!(a.tree(id, 0, 1, 5).unwrap_err().kind, ErrorKind::Unavailable);
        a.close(id);
        assert_eq!(a.progress(id).unwrap_err().kind, ErrorKind::NotFound);
    }

    #[cfg(windows)]
    #[test]
    fn links_are_not_followed() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("real")).unwrap();
        fs::write(d.path().join("real/data"), vec![0u8; 1000]).unwrap();
        // A junction back to the root would loop forever if followed. Junctions need no privilege.
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(d.path().join("loop"))
            .arg(d.path())
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("mklink /J unavailable; skipping");
            return;
        }
        let a = analyzer();
        let id = a.start("local".into(), d.path().to_string_lossy().into());
        let p = wait(&a, id);
        assert_eq!(p.status, ScanStatus::Completed);
        assert_eq!(p.links_skipped, 1);
        assert_eq!(p.bytes, 1000);
        let t = a.tree(id, 0, 1, 10).unwrap();
        // The link has no size of its own, so it is folded into the "smaller items" total.
        assert_eq!(t.children.unwrap().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["real"]);
        assert_eq!((t.rest.as_ref().unwrap().count, t.rest.unwrap().size), (1, 0));
    }

    #[test]
    fn categories_by_extension() {
        assert_eq!(category_of("Movie.MKV"), Category::Video);
        assert_eq!(category_of(".gitignore"), Category::Other);
        assert_eq!(category_of("archive.tar.gz"), Category::Archives);
        assert_eq!(category_of("noext"), Category::Other);
    }
}
