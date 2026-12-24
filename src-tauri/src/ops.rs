//! Single-step local file operations: create folder, rename, delete.
//! Multi-file copy and move go through the transfer engine instead.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::path_safety::validate_entry_name;
use crate::providers::local::{entry_from_path, normalize_local_path};
use crate::providers::Entry;
use crate::volumes::{self};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

fn display(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn stat(p: &Path) -> NexusResult<Entry> {
    let md = fs::symlink_metadata(p).map_err(|e| NexusError::from_io(&e, &display(p)))?;
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| display(p));
    Ok(entry_from_path(p, name, &md))
}

pub fn create_folder(parent: &str, name: &str) -> NexusResult<Entry> {
    validate_entry_name(name).map_err(|e| e.op("create_folder"))?;
    let parent = normalize_local_path(parent)?;
    let target = parent.join(name);
    if fs::symlink_metadata(&target).is_ok() {
        return Err(NexusError::new(ErrorKind::AlreadyExists, format!("An item named \"{name}\" already exists here."))
            .op("create_folder")
            .hint("Choose a different name."));
    }
    fs::create_dir(&target).map_err(|e| NexusError::from_io(&e, &display(&target)).op("create_folder"))?;
    stat(&target)
}

pub fn rename(path: &str, new_name: &str) -> NexusResult<Entry> {
    validate_entry_name(new_name).map_err(|e| e.op("rename"))?;
    let src = normalize_local_path(path)?;
    let parent = src.parent().ok_or_else(|| NexusError::new(ErrorKind::InvalidPath, "A drive or share root can't be renamed here.").op("rename"))?;
    let dst = parent.join(new_name);
    if dst == src {
        return stat(&src);
    }
    // Case-only renames (photo.JPG -> photo.jpg) are allowed: Windows paths are case-insensitive.
    let case_only = display(&dst).to_lowercase() == display(&src).to_lowercase();
    if !case_only && fs::symlink_metadata(&dst).is_ok() {
        return Err(NexusError::new(ErrorKind::AlreadyExists, format!("An item named \"{new_name}\" already exists in this folder."))
            .op("rename")
            .hint("Choose a different name, or move the other item first."));
    }
    crate::transfer::vfs::rename_new(&src, &dst).map_err(|e| NexusError::from_io(&e, &display(&src)).op("rename"))?;
    stat(&dst)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteFailure {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteReport {
    pub deleted: Vec<String>,
    pub failed: Vec<DeleteFailure>,
    pub recycled: bool,
}

/// Remove one item permanently without following links.
fn remove_permanently(p: &Path) -> std::io::Result<()> {
    let md = fs::symlink_metadata(p)?;
    if md.file_type().is_symlink() {
        // A link to a folder (symlink or junction) is removed as a directory entry; its target is untouched.
        return if fs::metadata(p).map(|t| t.is_dir()).unwrap_or(false) { fs::remove_dir(p) } else { fs::remove_file(p) };
    }
    if md.is_dir() {
        // std::fs::remove_dir_all does not follow links inside the tree.
        fs::remove_dir_all(p)
    } else {
        fs::remove_file(p)
    }
}

pub async fn delete(paths: Vec<String>, permanent: bool) -> NexusResult<DeleteReport> {
    if paths.is_empty() {
        return Ok(DeleteReport { deleted: vec![], failed: vec![], recycled: !permanent });
    }
    let targets: Vec<PathBuf> = paths.iter().map(|p| normalize_local_path(p)).collect::<NexusResult<_>>()?;
    for t in &targets {
        if t.parent().is_none() {
            return Err(NexusError::new(ErrorKind::InvalidPath, format!("\"{}\" is a drive root and can't be deleted.", display(t))).op("delete"));
        }
    }
    if !permanent {
        // Refuse rather than let Windows silently delete permanently on drives without a Recycle Bin.
        for t in &targets {
            let vol = volumes::volume_for_path(t.clone()).await;
            if !vol.map(|v| v.has_recycle_bin()).unwrap_or(false) {
                return Err(NexusError::new(ErrorKind::Unsupported, format!("The drive holding \"{}\" has no Recycle Bin.", display(t)))
                    .op("delete")
                    .hint("Use Delete permanently instead, after confirming you no longer need these items."));
            }
        }
    }
    crate::providers::local::run_blocking(move || {
        let mut report = DeleteReport { deleted: vec![], failed: vec![], recycled: !permanent };
        for t in targets {
            let result = if permanent { remove_permanently(&t).map_err(|e| NexusError::from_io(&e, &display(&t)).message) } else { recycle(&t) };
            match result {
                Ok(()) => report.deleted.push(display(&t)),
                Err(message) => report.failed.push(DeleteFailure { path: display(&t), message }),
            }
        }
        Ok(report)
    })
    .await
}

#[cfg(windows)]
fn recycle(p: &Path) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW};
    if fs::symlink_metadata(p).is_err() {
        return Err(format!("\"{}\" no longer exists.", display(p)));
    }
    // pFrom must be double-NUL terminated.
    let from: Vec<u16> = p.as_os_str().to_string_lossy().encode_utf16().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        // WANTNUKEWARNING: if Windows can't recycle an item it asks the user instead of deleting permanently.
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 {
        return Err(format!("Windows could not move \"{}\" to the Recycle Bin (code {rc:#x}). It may be in use.", display(p)));
    }
    if op.fAnyOperationsAborted != 0 {
        return Err(format!("Deleting \"{}\" was cancelled.", display(p)));
    }
    Ok(())
}

#[cfg(not(windows))]
fn recycle(_p: &Path) -> Result<(), String> {
    Err("Recycle Bin is only supported on Windows.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_and_rejects_duplicate_folders() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().to_str().unwrap();
        let e = create_folder(root, "New folder").unwrap();
        assert!(e.is_container());
        assert_eq!(create_folder(root, "New folder").unwrap_err().kind, ErrorKind::AlreadyExists);
        assert_eq!(create_folder(root, "bad:name").unwrap_err().kind, ErrorKind::InvalidPath);
        assert_eq!(create_folder(root, "..").unwrap_err().kind, ErrorKind::InvalidPath);
    }

    #[test]
    fn renames_without_overwriting() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a.txt"), "a").unwrap();
        fs::write(d.path().join("b.txt"), "b").unwrap();
        let a = d.path().join("a.txt");
        let err = rename(a.to_str().unwrap(), "b.txt").unwrap_err();
        assert_eq!(err.kind, ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(d.path().join("b.txt")).unwrap(), "b", "existing file untouched");
        let e = rename(a.to_str().unwrap(), "c.txt").unwrap();
        assert_eq!(e.name, "c.txt");
        // case-only rename
        let e = rename(d.path().join("c.txt").to_str().unwrap(), "C.TXT").unwrap();
        assert_eq!(e.name, "C.TXT");
        assert!(rename(d.path().join("C.TXT").to_str().unwrap(), "x/y").is_err());
    }

    #[tokio::test]
    async fn permanent_delete_removes_files_and_trees() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("tree/sub")).unwrap();
        fs::write(d.path().join("tree/sub/f.bin"), "x").unwrap();
        fs::write(d.path().join("g.txt"), "x").unwrap();
        let report = delete(
            vec![d.path().join("tree").to_string_lossy().into(), d.path().join("g.txt").to_string_lossy().into(), d.path().join("missing").to_string_lossy().into()],
            true,
        )
        .await
        .unwrap();
        assert_eq!(report.deleted.len(), 2);
        assert_eq!(report.failed.len(), 1);
        assert!(!d.path().join("tree").exists());
    }

    #[tokio::test]
    async fn refuses_drive_roots() {
        let err = delete(vec!["C:\\".into()], true).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidPath);
    }

    /// Puts a real file and folder in the user's Recycle Bin and takes them out again, so it only runs on request:
    /// `cargo test -- --ignored recycles_to_recycle_bin`
    #[cfg(windows)]
    #[tokio::test]
    #[ignore]
    async fn recycles_to_recycle_bin() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("nexus-recycle-test.txt");
        fs::write(&f, "nexus test").unwrap();
        let dir = d.path().join("nexus-recycle-test");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("inside.txt"), "inside").unwrap();
        let now = || crate::transfer::vfs::ms(std::time::SystemTime::now()).unwrap();
        let from = now();
        let report = delete(vec![f.to_string_lossy().into(), dir.to_string_lossy().into()], false).await.unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(!f.exists() && !dir.exists());
        for (p, r) in crate::recycle_bin::restore(&report.deleted, from, now()) {
            r.unwrap_or_else(|e| panic!("{p}: {e:?}"));
        }
        assert_eq!(fs::read_to_string(&f).unwrap(), "nexus test");
        assert_eq!(fs::read_to_string(dir.join("inside.txt")).unwrap(), "inside");
    }
}
