//! Open any file in the app of your choice and keep remote files in sync.
//!
//! - This PC and network shares: the app opens the real file; nothing to sync.
//! - SFTP (and any provider without real Windows paths that can be written):
//!   NEXUS downloads a working copy, watches it, and uploads each save. The
//!   upload goes to a temporary name next to the file, its size is checked,
//!   then it replaces the original. If the server copy changed since NEXUS
//!   last synced it, nothing is overwritten: the session waits for a decision.
//! - Archives: a read-only copy (NEXUS can't write into archives yet).
//!
//! Working copies live in `%LOCALAPPDATA%\<app>\edit\<session>`, with a small state
//! file so edits not yet uploaded survive a restart and are offered again.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::transfer::vfs::{VKind, Vfs};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Working copies larger than this are refused (they would take long to download and upload on every save).
pub const MAX_WORKING_COPY: u64 = 1024 * 1024 * 1024;
const STATE_FILE: &str = ".nexus-edit.json";
const POLL: Duration = Duration::from_millis(700);
/// A failed upload is tried again after this long, or at once on the next save.
const RETRY: Duration = Duration::from_secs(20);

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

// ---- Editors -----------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Editor {
    /// "vscode", "notepadpp", … or "custom:<n>" for ones the user added.
    pub id: String,
    pub name: String,
    pub path: String,
    /// Good for text and code (shown as the suggestion for text files).
    pub code_editor: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CustomEditor {
    pub name: String,
    pub path: String,
}

/// Well-known editors and where their installers put them.
fn known_editors() -> Vec<(&'static str, &'static str, bool, Vec<PathBuf>)> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let local = env("LOCALAPPDATA").map(|p| p.join("Programs"));
    let pf = env("ProgramFiles");
    let pf86 = env("ProgramFiles(x86)");
    let sys = env("SystemRoot");
    let under = |base: &Option<PathBuf>, rel: &str| base.as_ref().map(|b| b.join(rel));
    vec![
        ("vscode", "Visual Studio Code", true, [under(&local, "Microsoft VS Code\\Code.exe"), under(&pf, "Microsoft VS Code\\Code.exe")].into_iter().flatten().collect()),
        (
            "vscode-insiders",
            "VS Code Insiders",
            true,
            [under(&local, "Microsoft VS Code Insiders\\Code - Insiders.exe"), under(&pf, "Microsoft VS Code Insiders\\Code - Insiders.exe")].into_iter().flatten().collect(),
        ),
        ("cursor", "Cursor", true, [under(&local, "cursor\\Cursor.exe")].into_iter().flatten().collect()),
        ("zed", "Zed", true, [under(&local, "Zed\\Zed.exe")].into_iter().flatten().collect()),
        ("sublime", "Sublime Text", true, [under(&pf, "Sublime Text\\sublime_text.exe"), under(&pf, "Sublime Text 3\\sublime_text.exe")].into_iter().flatten().collect()),
        ("notepadpp", "Notepad++", true, [under(&pf, "Notepad++\\notepad++.exe"), under(&pf86, "Notepad++\\notepad++.exe")].into_iter().flatten().collect()),
        ("notepad", "Notepad", false, [under(&sys, "System32\\notepad.exe")].into_iter().flatten().collect()),
    ]
}

/// Editors installed on this PC, then the ones the user added.
pub fn detect_editors(custom: &[CustomEditor]) -> Vec<Editor> {
    let mut out: Vec<Editor> = known_editors()
        .into_iter()
        .filter_map(|(id, name, code, paths)| paths.into_iter().find(|p| p.is_file()).map(|p| Editor { id: id.into(), name: name.into(), path: p.to_string_lossy().into_owned(), code_editor: code }))
        .collect();
    for (i, c) in custom.iter().enumerate() {
        if Path::new(&c.path).is_file() {
            out.push(Editor { id: format!("custom:{i}"), name: c.name.clone(), path: c.path.clone(), code_editor: true });
        }
    }
    out
}

/// Check a program the user wants to add as an editor.
pub fn validate_custom_editor(name: &str, path: &str) -> NexusResult<CustomEditor> {
    let name = name.trim();
    let path = path.trim().trim_matches('"');
    if name.is_empty() {
        return Err(NexusError::new(ErrorKind::InvalidPath, "Give the editor a name.").op("add_editor"));
    }
    let p = Path::new(path);
    if !p.is_absolute() || !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        return Err(NexusError::new(ErrorKind::InvalidPath, "Enter the full path of the editor's .exe file.").op("add_editor").hint("For example C:\\Program Files\\Notepad++\\notepad++.exe"));
    }
    if !p.is_file() {
        return Err(NexusError::new(ErrorKind::NotFound, format!("\"{path}\" doesn't exist.")).op("add_editor"));
    }
    Ok(CustomEditor { name: name.into(), path: path.into() })
}

/// Start an editor on a file. The file is one argument, so names with spaces are safe.
pub fn launch(editor_path: &str, file: &Path) -> NexusResult<()> {
    std::process::Command::new(editor_path)
        .arg(file)
        .spawn()
        .map(|_| ())
        .map_err(|e| NexusError::from_io(&e, editor_path).op("open_with"))
}

/// Windows' own "How do you want to open this file?" dialog (with "Always use this app").
#[cfg(windows)]
pub fn open_with_dialog(file: &Path) -> NexusResult<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows_sys::Win32::UI::Shell::{SHOpenWithDialog, OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OAIF_REGISTER_EXT, OPENASINFO};
    let wide: Vec<u16> = file.as_os_str().encode_wide().chain(Some(0)).collect();
    // The dialog is modal and needs a COM apartment: run it on its own thread.
    std::thread::spawn(move || unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let info = OPENASINFO { pcszFile: wide.as_ptr(), pcszClass: std::ptr::null(), oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_REGISTER_EXT | OAIF_EXEC };
        // Cancelling returns an error code; that's not a failure worth reporting.
        let _ = SHOpenWithDialog(std::ptr::null_mut(), &info);
        CoUninitialize();
    });
    Ok(())
}

#[cfg(not(windows))]
pub fn open_with_dialog(_file: &Path) -> NexusResult<()> {
    Err(NexusError::new(ErrorKind::Unsupported, "Choosing an app is only available on Windows."))
}

// ---- Sessions ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EditStatus {
    /// Watching the working copy; everything saved so far is on the server.
    Synced,
    Uploading,
    /// The server copy changed since the last sync; waiting for a decision.
    Conflict,
    /// The last upload failed; NEXUS retries on the next save or "Upload now".
    Error,
    /// From an earlier run: the working copy has changes that were never uploaded.
    Unsent,
    /// A copy that can't be written back (inside an archive).
    ReadOnly,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditSession {
    pub id: u64,
    pub provider_id: String,
    pub remote_path: String,
    pub local_path: String,
    pub status: EditStatus,
    pub uploads: u32,
    pub last_upload: Option<i64>,
    pub message: Option<String>,
    /// Saved locally but not uploaded yet.
    pub pending: bool,
}

/// Saved with each working copy.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Persisted {
    provider_id: String,
    remote_path: String,
    file: String,
    /// Server copy (modified ms, size) when last synced.
    remote: (Option<i64>, u64),
    /// Working copy (modified ms, size) when last synced.
    local: (Option<i64>, u64),
    read_only: bool,
}

struct Live {
    snap: EditSession,
    state: Persisted,
    dir: PathBuf,
    stop: Arc<AtomicBool>,
    /// Set by "Upload now" / conflict decisions so the watcher acts at once.
    kick: Arc<AtomicBool>,
}

pub type EditEmitter = Arc<dyn Fn(&EditSession) + Send + Sync>;
pub type EditResolver = Arc<dyn Fn(&str) -> NexusResult<Arc<dyn Vfs>> + Send + Sync>;

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConflictChoice {
    /// Replace the server copy with my version.
    Overwrite,
    /// Throw my changes away and load the server copy.
    UseServer,
    /// Upload mine next to the original as "name (my edit).ext".
    KeepBoth,
}

pub struct EditManager {
    root: PathBuf,
    sessions: Mutex<HashMap<u64, Live>>,
    next: AtomicU64,
    emit: EditEmitter,
    resolve: EditResolver,
}

fn local_stat(p: &Path) -> Option<(Option<i64>, u64)> {
    let md = std::fs::metadata(p).ok()?;
    Some((md.modified().ok().and_then(crate::transfer::vfs::ms), md.len()))
}

fn remote_stat(fs: &dyn Vfs, path: &str) -> NexusResult<(Option<i64>, u64)> {
    match fs.lstat(path).map_err(|e| NexusError::from_io(&e, path))? {
        Some(st) if st.kind == VKind::File => Ok((st.modified, st.size)),
        Some(_) => Err(NexusError::new(ErrorKind::InvalidPath, format!("\"{path}\" is not a file."))),
        None => Err(NexusError::new(ErrorKind::NotFound, format!("\"{path}\" no longer exists on the server."))),
    }
}

/// A local file name for a remote name (which may contain characters Windows doesn't allow).
pub fn safe_local_name(name: &str) -> String {
    let mut s: String = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    s = s.trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() || crate::path_safety::validate_entry_name(&s).is_err() {
        s = format!("file_{s}");
    }
    s
}

fn copy_down(fs: &dyn Vfs, remote: &str, local: &Path) -> NexusResult<()> {
    let mut r = fs.open_read(remote).map_err(|e| NexusError::from_io(&e, remote))?;
    let tmp = local.with_extension("nexus-download");
    {
        let mut f = std::fs::File::create(&tmp).map_err(|e| NexusError::from_io(&e, &tmp.to_string_lossy()))?;
        std::io::copy(&mut r, &mut f).map_err(|e| NexusError::from_io(&e, remote))?;
        f.flush().ok();
    }
    std::fs::rename(&tmp, local).map_err(|e| NexusError::from_io(&e, &local.to_string_lossy()))
}

type Stamp = (Option<i64>, u64);

/// Written aside and renamed, so a crash can't leave half a state file.
fn save_state(dir: &Path, state: &Persisted) {
    let tmp = dir.join(format!("{STATE_FILE}.new"));
    if serde_json::to_vec(state).is_ok_and(|b| std::fs::write(&tmp, b).is_ok()) {
        let _ = std::fs::rename(&tmp, dir.join(STATE_FILE));
    }
}

/// Upload a working copy: temporary name, size check, then replace `remote`.
/// Returns the server's new stamp and the working copy's stamp from before it was read:
/// a save made during the upload then still counts as not uploaded.
fn copy_up(fs: &dyn Vfs, local: &Path, remote: &str) -> NexusResult<(Stamp, Stamp)> {
    let parent = fs.parent(remote).ok_or_else(|| NexusError::new(ErrorKind::InvalidPath, "Can't write to the server root."))?;
    let name = fs.file_name(remote).unwrap_or_default();
    let tmp = fs.join(&parent, &format!(".{name}.nexus-upload"));
    let io = |e: std::io::Error, p: &str| NexusError::from_io(&e, p);
    let before = local_stat(local).unwrap_or((None, 0));
    let mut src = std::fs::File::open(local).map_err(|e| io(e, &local.to_string_lossy()))?;
    let size = src.metadata().map_err(|e| io(e, &local.to_string_lossy()))?.len();
    let _ = fs.remove_file(&tmp); // left by an upload that broke off
    let mut w = fs.create_for(&tmp, remote, size, None).map_err(|e| io(e, &tmp))?;
    // Before any contents arrive: a private file's upload must not be readable by others.
    fs.keep_attributes(remote, &tmp);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = src.read(&mut buf).map_err(|e| io(e, &local.to_string_lossy()))?;
        if n == 0 {
            break;
        }
        if let Err(e) = w.write_all(&buf[..n]) {
            let _ = fs.remove_file(&tmp);
            return Err(io(e, &tmp));
        }
    }
    w.finish(None).map_err(|e| io(e, &tmp))?;
    let written = fs.lstat(&tmp).map_err(|e| io(e, &tmp))?.map(|s| s.size);
    if written != Some(size) {
        let _ = fs.remove_file(&tmp);
        return Err(NexusError::new(ErrorKind::Io, "The uploaded copy didn't match in size, so the original was left unchanged."));
    }
    fs.rename(&tmp, remote, true).map_err(|e| {
        let _ = fs.remove_file(&tmp);
        io(e, remote)
    })?;
    Ok((remote_stat(fs, remote)?, before))
}

impl EditManager {
    pub fn new(root: PathBuf, emit: EditEmitter, resolve: EditResolver) -> Arc<Self> {
        let me = Arc::new(Self { root, sessions: Mutex::new(HashMap::new()), next: AtomicU64::new(now_ms() as u64), emit, resolve });
        me.recover();
        me
    }

    pub fn list(&self) -> Vec<EditSession> {
        let mut v: Vec<_> = self.sessions.lock().unwrap().values().map(|l| l.snap.clone()).collect();
        v.sort_by_key(|s| std::cmp::Reverse(s.id));
        v
    }

    fn update(&self, id: u64, f: impl FnOnce(&mut Live)) {
        let snap = {
            let mut s = self.sessions.lock().unwrap();
            let Some(l) = s.get_mut(&id) else { return };
            f(l);
            save_state(&l.dir, &l.state);
            l.snap.clone()
        };
        (self.emit)(&snap);
    }

    /// Working copies left by an earlier run: synced ones are removed, ones with unsent changes are listed.
    fn recover(self: &Arc<Self>) {
        let Ok(dirs) = std::fs::read_dir(&self.root) else { return };
        for d in dirs.flatten() {
            let dir = d.path();
            let state: Option<Persisted> = std::fs::read(dir.join(STATE_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok());
            let Some(state) = state else {
                // Which server file it belonged to is unknown, but it may hold unsent work: keep it.
                let holds_file = std::fs::read_dir(&dir).map(|d| d.flatten().any(|f| !f.file_name().to_string_lossy().starts_with(STATE_FILE))).unwrap_or(true);
                if !holds_file {
                    let _ = std::fs::remove_dir_all(&dir);
                }
                continue;
            };
            let local = dir.join(&state.file);
            let changed = !state.read_only && local_stat(&local).is_some_and(|now| now != state.local);
            if !changed {
                let _ = std::fs::remove_dir_all(&dir);
                continue;
            }
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            let snap = EditSession {
                id,
                provider_id: state.provider_id.clone(),
                remote_path: state.remote_path.clone(),
                local_path: local.to_string_lossy().into_owned(),
                status: EditStatus::Unsent,
                uploads: 0,
                last_upload: None,
                message: Some("Saved in an earlier session but never uploaded.".into()),
                pending: true,
            };
            self.sessions.lock().unwrap().insert(id, Live { snap, state, dir, stop: Arc::new(AtomicBool::new(true)), kick: Arc::new(AtomicBool::new(false)) });
        }
    }

    /// Download (or reuse) a working copy of a remote file. Returns the session and the local file.
    pub fn open(self: &Arc<Self>, provider_id: &str, remote_path: &str, read_only: bool) -> NexusResult<(EditSession, PathBuf)> {
        // Already open: reuse it (the app shows the same working copy).
        if let Some(l) = self.sessions.lock().unwrap().values().find(|l| l.snap.provider_id == provider_id && l.snap.remote_path == remote_path && l.snap.status != EditStatus::Unsent) {
            return Ok((l.snap.clone(), PathBuf::from(&l.snap.local_path)));
        }
        let fs = (self.resolve)(provider_id)?;
        let remote_path = fs.normalize(remote_path).map_err(|e| NexusError::new(ErrorKind::InvalidPath, e.to_string()))?;
        let remote = remote_stat(fs.as_ref(), &remote_path)?;
        if remote.1 > MAX_WORKING_COPY {
            return Err(NexusError::new(ErrorKind::Unsupported, "This file is over 1 GB, too large to edit through a working copy.")
                .op("edit")
                .hint("Copy it to this PC, edit it, then copy it back."));
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let dir = self.root.join(id.to_string());
        std::fs::create_dir_all(&dir).map_err(|e| NexusError::from_io(&e, &dir.to_string_lossy()))?;
        let file = safe_local_name(&fs.file_name(&remote_path).unwrap_or_else(|| "file".into()));
        let local = dir.join(&file);
        if let Err(e) = copy_down(fs.as_ref(), &remote_path, &local) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e.op("edit"));
        }
        if read_only {
            if let Ok(md) = std::fs::metadata(&local) {
                let mut p = md.permissions();
                p.set_readonly(true);
                let _ = std::fs::set_permissions(&local, p);
            }
        }
        let state = Persisted {
            provider_id: provider_id.into(),
            remote_path: remote_path.clone(),
            file,
            remote,
            local: local_stat(&local).unwrap_or((None, 0)),
            read_only,
        };
        let snap = EditSession {
            id,
            provider_id: provider_id.into(),
            remote_path,
            local_path: local.to_string_lossy().into_owned(),
            status: if read_only { EditStatus::ReadOnly } else { EditStatus::Synced },
            uploads: 0,
            last_upload: None,
            message: read_only.then(|| "Read-only copy: changes can't be saved back into an archive.".to_string()),
            pending: false,
        };
        let stop = Arc::new(AtomicBool::new(read_only));
        let kick = Arc::new(AtomicBool::new(false));
        save_state(&dir, &state);
        self.sessions.lock().unwrap().insert(id, Live { snap: snap.clone(), state, dir, stop: stop.clone(), kick: kick.clone() });
        (self.emit)(&snap);
        if !read_only {
            let me = self.clone();
            std::thread::spawn(move || me.watch(id, stop, kick));
        }
        Ok((snap, local))
    }

    /// Poll the working copy; upload each save once the file has stopped changing.
    fn watch(self: Arc<Self>, id: u64, stop: Arc<AtomicBool>, kick: Arc<AtomicBool>) {
        let mut last_seen = None;
        // The version whose upload failed last, and when.
        let mut failed: Option<(Option<Stamp>, std::time::Instant)> = None;
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(POLL);
            let Some((local, baseline, status)) = self.sessions.lock().unwrap().get(&id).map(|l| (l.dir.join(&l.state.file), l.state.local, l.snap.status)) else { return };
            let now = local_stat(&local);
            let forced = kick.swap(false, Ordering::Relaxed);
            let stable = now.is_some() && now == last_seen;
            last_seen = now;
            if status == EditStatus::Conflict && !forced {
                continue;
            }
            let waiting = failed.is_some_and(|(v, at)| v == now && at.elapsed() < RETRY);
            if forced || (stable && now != Some(baseline) && !waiting) {
                if !forced {
                    self.update(id, |l| l.snap.pending = true);
                }
                self.sync(id, false);
                let error = self.sessions.lock().unwrap().get(&id).is_some_and(|l| l.snap.status == EditStatus::Error);
                failed = error.then(|| (now, std::time::Instant::now()));
            }
        }
    }

    /// Upload the working copy if the server copy is still the one we started from (or `force`).
    pub fn sync(&self, id: u64, force: bool) {
        let Some((provider, remote_path, local, expect_remote)) = self.sessions.lock().unwrap().get(&id).map(|l| (l.state.provider_id.clone(), l.state.remote_path.clone(), l.dir.join(&l.state.file), l.state.remote)) else { return };
        self.update(id, |l| {
            l.snap.status = EditStatus::Uploading;
            l.snap.message = None;
        });
        let result = (|| -> NexusResult<(Stamp, Stamp)> {
            let fs = (self.resolve)(&provider)?;
            if !force {
                match remote_stat(fs.as_ref(), &remote_path) {
                    Ok(now) if now != expect_remote => return Err(NexusError::new(ErrorKind::AlreadyExists, "CONFLICT")),
                    Ok(_) | Err(NexusError { kind: ErrorKind::NotFound, .. }) => {}
                    Err(e) => return Err(e),
                }
            }
            copy_up(fs.as_ref(), &local, &remote_path)
        })();
        match result {
            Ok((remote, local_now)) => {
                self.update(id, |l| {
                    l.state.remote = remote;
                    l.state.local = local_now;
                    l.snap.status = EditStatus::Synced;
                    l.snap.pending = false;
                    l.snap.uploads += 1;
                    l.snap.last_upload = Some(now_ms());
                    l.snap.message = None;
                });
            }
            Err(e) if e.message == "CONFLICT" => self.update(id, |l| {
                l.snap.status = EditStatus::Conflict;
                l.snap.pending = true;
                l.snap.message = Some("The file was changed on the server after you opened it. Choose which version to keep.".into());
            }),
            Err(e) => self.update(id, |l| {
                l.snap.status = EditStatus::Error;
                l.snap.pending = true;
                l.snap.message = Some(format!("Not uploaded: {} NEXUS tries again every 20 seconds and when you save, or use Upload now.", e.message));
            }),
        }
    }

    /// "Upload now": also restarts watching for a session recovered from an earlier run.
    pub fn upload_now(self: &Arc<Self>, id: u64) -> NexusResult<()> {
        let (stop, kick, recovered) = {
            let s = self.sessions.lock().unwrap();
            let l = s.get(&id).ok_or_else(not_found)?;
            if l.state.read_only {
                return Err(NexusError::new(ErrorKind::Unsupported, "This copy comes from an archive and can't be uploaded.").op("edit"));
            }
            (l.stop.clone(), l.kick.clone(), l.snap.status == EditStatus::Unsent)
        };
        if recovered {
            stop.store(false, Ordering::Relaxed);
            let me = self.clone();
            let (s2, k2) = (stop.clone(), kick.clone());
            std::thread::spawn(move || me.watch(id, s2, k2));
        }
        kick.store(true, Ordering::Relaxed);
        Ok(())
    }

    pub fn resolve_conflict(&self, id: u64, choice: ConflictChoice) -> NexusResult<()> {
        let (provider, remote_path, local) = {
            let s = self.sessions.lock().unwrap();
            let l = s.get(&id).ok_or_else(not_found)?;
            (l.state.provider_id.clone(), l.state.remote_path.clone(), l.dir.join(&l.state.file))
        };
        match choice {
            ConflictChoice::Overwrite => self.sync(id, true),
            ConflictChoice::UseServer => {
                let fs = (self.resolve)(&provider)?;
                let remote = remote_stat(fs.as_ref(), &remote_path)?;
                copy_down(fs.as_ref(), &remote_path, &local)?;
                let local_now = local_stat(&local).unwrap_or((None, 0));
                self.update(id, |l| {
                    l.state.remote = remote;
                    l.state.local = local_now;
                    l.snap.status = EditStatus::Synced;
                    l.snap.pending = false;
                    l.snap.message = Some("Your changes were replaced with the server copy. Reload the file in your editor if it doesn't do so itself.".into());
                });
            }
            ConflictChoice::KeepBoth => {
                let fs = (self.resolve)(&provider)?;
                let parent = fs.parent(&remote_path).unwrap_or_default();
                let name = fs.file_name(&remote_path).unwrap_or_default();
                let (stem, ext) = match name.rfind('.') {
                    Some(i) if i > 0 => (&name[..i], &name[i..]),
                    _ => (name.as_str(), ""),
                };
                let first = fs.join(&parent, &format!("{stem} (my edit){ext}"));
                let target = if fs.lstat(&first).ok().flatten().is_none() { first } else { crate::transfer::unique_destination(fs.as_ref(), &first) };
                let (remote, local_now) = copy_up(fs.as_ref(), &local, &target)?;
                self.update(id, |l| {
                    l.state.remote_path = target.clone();
                    l.snap.remote_path = target.clone();
                    l.state.remote = remote;
                    l.state.local = local_now;
                    l.snap.status = EditStatus::Synced;
                    l.snap.pending = false;
                    l.snap.uploads += 1;
                    l.snap.last_upload = Some(now_ms());
                    l.snap.message = Some(format!("Saved as \"{}\"; the server's version was kept. Further saves go to this copy.", fs.file_name(&target).unwrap_or_default()));
                });
            }
        }
        Ok(())
    }

    /// Stop watching and delete the working copy. The caller confirms first when changes are unsent.
    pub fn close(&self, id: u64) -> NexusResult<()> {
        let l = self.sessions.lock().unwrap().remove(&id).ok_or_else(not_found)?;
        l.stop.store(true, Ordering::Relaxed);
        if let Ok(md) = std::fs::metadata(l.dir.join(&l.state.file)) {
            let mut p = md.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            let _ = std::fs::set_permissions(l.dir.join(&l.state.file), p);
        }
        let _ = std::fs::remove_dir_all(&l.dir);
        Ok(())
    }
}

fn not_found() -> NexusError {
    NexusError::new(ErrorKind::NotFound, "This editing session has ended.").op("edit")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::vfs::{LocalFs, VStat, VWrite};

    fn wait_for(m: &EditManager, id: u64, want: EditStatus) -> EditSession {
        for _ in 0..60 {
            if let Some(s) = m.list().into_iter().find(|s| s.id == id && s.status == want) {
                return s;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("session never reached {want:?}: {:?}", m.list());
    }

    fn bump(p: &Path, text: &str) {
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn names_are_made_safe_for_windows() {
        assert_eq!(safe_local_name("report: v2?.txt"), "report_ v2_.txt");
        assert_eq!(safe_local_name("CON"), "file_CON");
        assert_eq!(safe_local_name("ok.md"), "ok.md");
    }

    #[test]
    fn uploads_saves_and_never_overwrites_a_server_change() {
        let server = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let remote = server.path().join("notes.txt");
        std::fs::write(&remote, "v1").unwrap();
        let m = EditManager::new(work.path().to_path_buf(), Arc::new(|_| {}), Arc::new(|_| Ok(Arc::new(LocalFs) as Arc<dyn Vfs>)));
        let rp = remote.to_string_lossy().into_owned();

        let (s, local) = m.open("sftp:test", &rp, false).unwrap();
        assert_eq!(std::fs::read_to_string(&local).unwrap(), "v1");
        assert_eq!(m.open("sftp:test", &rp, false).unwrap().0.id, s.id, "reopening reuses the working copy");

        bump(&local, "v2 from my editor");
        let st = wait_for(&m, s.id, EditStatus::Synced);
        for _ in 0..30 {
            if std::fs::read_to_string(&remote).unwrap() == "v2 from my editor" {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(std::fs::read_to_string(&remote).unwrap(), "v2 from my editor");
        assert!(st.uploads <= 1);
        assert!(!server.path().join(".notes.txt.nexus-upload").exists(), "temporary upload removed");

        // Someone else changes the server copy; my next save must not replace it.
        bump(&remote, "their change, longer");
        bump(&local, "v3 mine");
        wait_for(&m, s.id, EditStatus::Conflict);
        assert_eq!(std::fs::read_to_string(&remote).unwrap(), "their change, longer");

        m.resolve_conflict(s.id, ConflictChoice::KeepBoth).unwrap();
        assert_eq!(std::fs::read_to_string(server.path().join("notes (my edit).txt")).unwrap(), "v3 mine");
        assert_eq!(std::fs::read_to_string(&remote).unwrap(), "their change, longer");

        m.close(s.id).unwrap();
        assert!(!local.exists(), "working copy removed");
    }

    /// This PC, except that the first upload is interrupted by another save of the working copy.
    struct SaveDuringUpload(PathBuf, AtomicBool);
    struct HookWriter(Box<dyn VWrite>, Option<PathBuf>);
    impl std::io::Write for HookWriter {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.write(b)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.0.flush()
        }
    }
    impl VWrite for HookWriter {
        fn finish(self: Box<Self>, m: Option<i64>) -> std::io::Result<()> {
            if let Some(p) = &self.1 {
                std::fs::write(p, "v3, saved while v2 was uploading").unwrap();
            }
            self.0.finish(m)
        }
    }
    impl Vfs for SaveDuringUpload {
        fn provider_id(&self) -> &str {
            "sftp:test"
        }
        fn join(&self, d: &str, n: &str) -> String {
            LocalFs.join(d, n)
        }
        fn file_name(&self, p: &str) -> Option<String> {
            LocalFs.file_name(p)
        }
        fn parent(&self, p: &str) -> Option<String> {
            LocalFs.parent(p)
        }
        fn same_path(&self, a: &str, b: &str) -> bool {
            LocalFs.same_path(a, b)
        }
        fn is_within(&self, p: &str, a: &str) -> bool {
            LocalFs.is_within(p, a)
        }
        fn normalize(&self, p: &str) -> std::io::Result<String> {
            LocalFs.normalize(p)
        }
        fn can_rename(&self, _: &str, _: &str) -> bool {
            false
        }
        fn lstat(&self, p: &str) -> std::io::Result<Option<VStat>> {
            LocalFs.lstat(p)
        }
        fn list(&self, p: &str) -> std::io::Result<Vec<(String, VStat)>> {
            LocalFs.list(p)
        }
        fn mkdir_all(&self, p: &str) -> std::io::Result<()> {
            LocalFs.mkdir_all(p)
        }
        fn rename(&self, f: &str, t: &str, r: bool) -> std::io::Result<()> {
            LocalFs.rename(f, t, r)
        }
        fn remove_file(&self, p: &str) -> std::io::Result<()> {
            LocalFs.remove_file(p)
        }
        fn remove_dir(&self, p: &str) -> std::io::Result<()> {
            LocalFs.remove_dir(p)
        }
        fn open_read(&self, p: &str) -> std::io::Result<Box<dyn std::io::Read + Send>> {
            LocalFs.open_read(p)
        }
        fn create(&self, p: &str) -> std::io::Result<Box<dyn VWrite>> {
            let once = (!self.1.swap(true, Ordering::SeqCst)).then(|| self.0.clone());
            Ok(Box::new(HookWriter(LocalFs.create(p)?, once)))
        }
    }

    #[test]
    fn a_save_made_during_an_upload_is_uploaded_too() {
        let server = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let remote = server.path().join("notes.txt");
        std::fs::write(&remote, "v1").unwrap();
        let fs: Arc<Mutex<Arc<dyn Vfs>>> = Arc::new(Mutex::new(Arc::new(LocalFs)));
        let f = fs.clone();
        let m = EditManager::new(work.path().to_path_buf(), Arc::new(|_| {}), Arc::new(move |_| Ok(f.lock().unwrap().clone())));
        let (s, local) = m.open("sftp:test", &remote.to_string_lossy(), false).unwrap();
        *fs.lock().unwrap() = Arc::new(SaveDuringUpload(local.clone(), AtomicBool::new(false)));
        bump(&local, "v2");
        let mut now = String::new();
        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(100));
            now = std::fs::read_to_string(&remote).unwrap_or_default();
            if now.starts_with("v3") {
                break;
            }
        }
        assert!(now.starts_with("v3"), "the server has {now:?}: {:?}", m.list());
        m.close(s.id).unwrap();
    }

    #[test]
    fn a_damaged_state_file_never_deletes_the_edits() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().join("7");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), "hours of work").unwrap();
        std::fs::write(dir.join(STATE_FILE), "{\"provi").unwrap();
        let _m = EditManager::new(work.path().to_path_buf(), Arc::new(|_| {}), Arc::new(|_| Ok(Arc::new(LocalFs) as Arc<dyn Vfs>)));
        assert_eq!(std::fs::read_to_string(dir.join("notes.txt")).unwrap(), "hours of work");
    }

    #[test]
    fn unsent_edits_survive_a_restart() {
        let server = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let remote = server.path().join("a.cfg");
        std::fs::write(&remote, "x=1").unwrap();
        let rp = remote.to_string_lossy().into_owned();
        // A resolver that fails: the "server" is offline, so the save can't be uploaded.
        let offline: EditResolver = Arc::new(|_| Err(NexusError::new(ErrorKind::NotConnected, "offline")));
        let online: EditResolver = Arc::new(|_| Ok(Arc::new(LocalFs) as Arc<dyn Vfs>));
        let m = EditManager::new(work.path().to_path_buf(), Arc::new(|_| {}), online.clone());
        let (s, local) = m.open("sftp:test", &rp, false).unwrap();
        m.sessions.lock().unwrap().get(&s.id).unwrap().stop.store(true, Ordering::Relaxed);
        bump(&local, "x=2");
        drop(m);

        let m2 = EditManager::new(work.path().to_path_buf(), Arc::new(|_| {}), offline);
        let rec = m2.list();
        assert_eq!(rec.len(), 1);
        assert_eq!(rec[0].status, EditStatus::Unsent);
        drop(m2);

        let m3 = EditManager::new(work.path().to_path_buf(), Arc::new(|_| {}), online);
        let id = m3.list()[0].id;
        m3.upload_now(id).unwrap();
        wait_for(&m3, id, EditStatus::Synced);
        assert_eq!(std::fs::read_to_string(&remote).unwrap(), "x=2");
    }

    #[test]
    fn read_only_copies_are_read_only() {
        let server = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let remote = server.path().join("in-archive.txt");
        std::fs::write(&remote, "hello").unwrap();
        let m = EditManager::new(work.path().to_path_buf(), Arc::new(|_| {}), Arc::new(|_| Ok(Arc::new(LocalFs) as Arc<dyn Vfs>)));
        let (s, local) = m.open("archive:1", &remote.to_string_lossy(), true).unwrap();
        assert_eq!(s.status, EditStatus::ReadOnly);
        assert!(std::fs::metadata(&local).unwrap().permissions().readonly());
        assert!(m.upload_now(s.id).is_err());
        m.close(s.id).unwrap();
        assert!(!local.exists());
    }
}
