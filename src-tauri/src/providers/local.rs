//! Local filesystem provider: internal and external drives, mapped network
//! drives, UNC paths and mounted directories that Windows exposes as paths.

use super::capabilities::{Capability, CapabilitySet, Support};
use super::{Entry, EntryKind, Listing, ProviderInfo, ProviderKind, StorageProvider};
use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::volumes;
use async_trait::async_trait;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const LOCAL_PROVIDER_ID: &str = "local";

pub struct LocalProvider;

/// Accept only absolute paths. A bare drive like `C:` is treated as `C:\`.
pub fn normalize_local_path(raw: &str) -> NexusResult<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(NexusError::new(ErrorKind::InvalidPath, "Enter a path such as C:\\Users or \\\\server\\share."));
    }
    let mut s = trimmed.replace('/', "\\");
    if s.len() == 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic() {
        s.push('\\');
    }
    let p = PathBuf::from(&s);
    let absolute = if cfg!(windows) { p.is_absolute() } else { p.is_absolute() || s.starts_with('\\') };
    if !absolute {
        return Err(NexusError::new(
            ErrorKind::InvalidPath,
            format!("\"{trimmed}\" is not a full path. Start with a drive letter (C:\\) or a network path (\\\\server\\share)."),
        ));
    }
    Ok(p)
}

fn to_ms(t: std::io::Result<SystemTime>) -> Option<i64> {
    t.ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as i64)
}

#[cfg(windows)]
fn attrs(md: &fs::Metadata) -> (bool, bool, bool) {
    use std::os::windows::fs::MetadataExt;
    let a = md.file_attributes();
    (a & 0x2 != 0, a & 0x4 != 0, a & 0x1 != 0)
}

/// A cloud placeholder whose contents are not on this PC (reading would download it).
#[cfg(windows)]
pub fn online_only(md: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x40000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x400000;
    md.file_attributes() & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) != 0
}
#[cfg(not(windows))]
pub fn online_only(_: &fs::Metadata) -> bool {
    false
}

#[cfg(not(windows))]
fn attrs(md: &fs::Metadata) -> (bool, bool, bool) {
    (false, false, md.permissions().readonly())
}

pub fn entry_from_path(path: &Path, name: String, md: &fs::Metadata) -> Entry {
    let ft = md.file_type();
    let (kind, link_target_kind) = if ft.is_symlink() {
        // Resolve the target only to learn whether it is a folder; we never
        // follow links implicitly during recursive operations.
        let target = fs::metadata(path).ok().map(|t| if t.is_dir() { EntryKind::Directory } else { EntryKind::File });
        (EntryKind::Link, target)
    } else if ft.is_dir() {
        (EntryKind::Directory, None)
    } else if ft.is_file() {
        (EntryKind::File, None)
    } else {
        (EntryKind::Other, None)
    };
    let (hidden, system, readonly) = attrs(md);
    let extension = if kind == EntryKind::File {
        Path::new(&name).extension().map(|e| e.to_string_lossy().to_lowercase())
    } else {
        None
    };
    Entry {
        path: path.to_string_lossy().into_owned(),
        size: if kind == EntryKind::File { Some(md.len()) } else { None },
        modified: to_ms(md.modified()),
        created: to_ms(md.created()),
        name,
        kind,
        link_target_kind,
        extension,
        hidden,
        system,
        readonly,
        online_only: kind == EntryKind::File && online_only(md),
    }
}

fn list_blocking(path: PathBuf) -> NexusResult<Listing> {
    let display = path.to_string_lossy().into_owned();
    let md = fs::metadata(&path).map_err(|e| NexusError::from_io(&e, &display))?;
    if !md.is_dir() {
        return Err(NexusError::new(ErrorKind::InvalidPath, format!("\"{display}\" is a file, not a folder.")));
    }
    let rd = fs::read_dir(&path).map_err(|e| NexusError::from_io(&e, &display))?;
    let mut entries = Vec::new();
    let mut skipped = 0u32;
    for item in rd {
        let Ok(item) = item else { skipped += 1; continue };
        // DirEntry::metadata does not follow links on Windows.
        match item.metadata() {
            Ok(md) => entries.push(entry_from_path(&item.path(), item.file_name().to_string_lossy().into_owned(), &md)),
            Err(_) => skipped += 1,
        }
    }
    Ok(Listing {
        provider_id: LOCAL_PROVIDER_ID.into(),
        parent: path.parent().map(|p| p.to_string_lossy().into_owned()),
        path: display,
        entries,
        skipped,
    })
}

fn stat_blocking(path: PathBuf) -> NexusResult<Entry> {
    let display = path.to_string_lossy().into_owned();
    let md = fs::symlink_metadata(&path).map_err(|e| NexusError::from_io(&e, &display))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| display.clone());
    Ok(entry_from_path(&path, name, &md))
}

/// Capabilities for a local location, based on its volume's filesystem and drive type.
pub fn local_capabilities(fs_name: Option<&str>, read_only: bool, recycle_bin: bool) -> CapabilitySet {
    let fs_upper = fs_name.unwrap_or("").to_ascii_uppercase();
    let fat = fs_upper == "FAT32" || fs_upper == "FAT" || fs_upper == "EXFAT";
    let fs_label = fs_name.unwrap_or("This filesystem").to_string();
    CapabilitySet::from_fn(|c| {
        let writes = matches!(
            c,
            Capability::WriteFile | Capability::CreateDirectory | Capability::Copy | Capability::Move | Capability::Rename
                | Capability::Delete | Capability::MetadataModification | Capability::AtomicOperations
        );
        if read_only && writes {
            return Support::unsupported("This volume is read-only.");
        }
        match c {
            Capability::ListDirectory | Capability::MetadataRetrieval | Capability::QuotaInformation => Support::Native,
            Capability::CreateDirectory | Capability::Rename => Support::Native,
            Capability::Delete => {
                if recycle_bin {
                    Support::Native
                } else {
                    Support::managed("This drive has no Recycle Bin, so deleting is permanent. NEXUS asks for confirmation first.")
                }
            }
            Capability::Copy => Support::managed("NEXUS copies through its transfer queue: temporary file, then size verification, then rename into place."),
            Capability::Move => Support::managed("Instant rename on the same drive; across drives NEXUS copies, verifies, then deletes the source."),
            Capability::AtomicOperations => Support::Native,
            Capability::ReadFile => Support::managed("Read for previews: up to 256 KB of text, or an image of up to 20 MB."),
            Capability::WriteFile => Support::managed("Open a file in an editor of your choice (Open with / Edit with); it saves straight to the drive."),
            Capability::Upload | Capability::Download => {
                Support::unsupported("Files here are opened directly, like a drive. Use Copy or Move instead.")
            }
            Capability::ServerSideCopy => Support::unsupported("Not applicable: local copies are performed by Windows directly."),
            Capability::ResumableTransfers => Support::managed("A copy that fails part-way keeps what it wrote; Retry continues from there after checking the end of it against the source."),
            Capability::Search => Support::managed("Search by name, or by text inside text and Office files, in a folder and every folder inside it (F3)."),
            Capability::RecursiveScan => Support::managed("Analyze storage: sizes of every folder and file type, largest files, with progress."),
            Capability::FilePreview => Support::managed("Text, code, JSON, Markdown (as text), Office files, images, PDF, video and audio."),
            Capability::FileWatching => Support::Native,
            Capability::Checksums => Support::managed("SHA-256, SHA-512, SHA-1 and MD5 in Properties, computed by reading the file; paste a published hash to compare."),
            Capability::MetadataModification => Support::managed("Read-only and hidden can be changed in Properties. Timestamps are not offered."),
            Capability::VersionHistory => Support::unsupported("Local drives don't keep file versions that NEXUS can read."),
            Capability::Permissions => {
                if fat {
                    Support::unsupported(format!("{fs_label} has no file permissions."))
                } else {
                    Support::managed("Properties shows the owner and who has access (view only); change them in Windows Explorer → Properties → Security.")
                }
            }
            Capability::SymbolicLinks => {
                if fat {
                    Support::unsupported(format!("{fs_label} does not support symbolic links."))
                } else {
                    Support::Native
                }
            }
        }
    })
}

#[async_trait]
impl StorageProvider for LocalProvider {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: LOCAL_PROVIDER_ID.into(), kind: ProviderKind::Local, display_name: "This PC".into() }
    }

    async fn capabilities(&self, path: &str) -> NexusResult<CapabilitySet> {
        let p = normalize_local_path(path)?;
        let vol = volumes::volume_for_path(p).await;
        Ok(match vol {
            Some(v) => local_capabilities(v.filesystem.as_deref(), v.read_only, v.has_recycle_bin()),
            None => local_capabilities(None, false, false),
        })
    }

    async fn list_dir(&self, path: &str) -> NexusResult<Listing> {
        let p = normalize_local_path(path)?;
        run_blocking(move || list_blocking(p)).await
    }

    async fn stat(&self, path: &str) -> NexusResult<Entry> {
        let p = normalize_local_path(path)?;
        run_blocking(move || stat_blocking(p)).await
    }

    async fn create_dir(&self, parent: &str, name: &str) -> NexusResult<Entry> {
        let (parent, name) = (parent.to_string(), name.to_string());
        run_blocking(move || crate::ops::create_folder(&parent, &name)).await
    }

    async fn rename(&self, path: &str, new_name: &str) -> NexusResult<Entry> {
        let (path, new_name) = (path.to_string(), new_name.to_string());
        run_blocking(move || crate::ops::rename(&path, &new_name)).await
    }

    async fn delete(&self, paths: Vec<String>, permanent: bool) -> NexusResult<crate::ops::DeleteReport> {
        crate::ops::delete(paths, permanent).await
    }
}

/// Run blocking filesystem work off the async runtime, with a timeout so an
/// unresponsive network drive cannot hang the request forever.
pub async fn run_blocking<T: Send + 'static>(f: impl FnOnce() -> NexusResult<T> + Send + 'static) -> NexusResult<T> {
    let handle = tokio::task::spawn_blocking(f);
    match tokio::time::timeout(std::time::Duration::from_secs(30), handle).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => Err(NexusError::new(ErrorKind::Internal, "The operation failed unexpectedly.").with_detail(e.to_string())),
        Err(_) => Err(NexusError::new(
            ErrorKind::Timeout,
            "The location took longer than 30 seconds to respond. If it is a network drive, check that the device is on and reachable.",
        )),
    }
}

/// The same for work that takes as long as it takes, such as writing a large archive: a
/// time limit would report a failure while the work goes on and succeeds.
pub async fn run_to_end<T: Send + 'static>(f: impl FnOnce() -> NexusResult<T> + Send + 'static) -> NexusResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| NexusError::new(ErrorKind::Internal, "The operation failed unexpectedly.").with_detail(e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How long a very large folder takes, from the disk to the message for the window.
    #[tokio::test]
    #[ignore = "makes 100,000 files"]
    async fn a_hundred_thousand_files() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..100_000 {
            fs::File::create(d.path().join(format!("Holiday picture number {i:06}.jpg"))).unwrap();
        }
        let t = std::time::Instant::now();
        let l = LocalProvider.list_dir(&d.path().to_string_lossy()).await.unwrap();
        let listed = t.elapsed();
        let json = serde_json::to_string(&l).unwrap();
        println!("{} entries: listed in {listed:?}, {} KB of JSON after {:?}", l.entries.len(), json.len() / 1024, t.elapsed());
        assert_eq!(l.entries.len(), 100_000);
    }

    #[test]
    fn normalizes_paths() {
        assert!(normalize_local_path("").is_err());
        assert!(normalize_local_path("relative\\dir").is_err());
        #[cfg(windows)]
        {
            assert_eq!(normalize_local_path("C:").unwrap(), PathBuf::from("C:\\"));
            assert_eq!(normalize_local_path("C:/Users").unwrap(), PathBuf::from("C:\\Users"));
            assert!(normalize_local_path(r"\\server\share\dir").is_ok());
        }
    }

    #[tokio::test]
    async fn lists_real_directory() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("Hello.TXT"), b"hello").unwrap();
        let listing = LocalProvider.list_dir(dir.path().to_str().unwrap()).await.unwrap();
        assert_eq!(listing.entries.len(), 2);
        let file = listing.entries.iter().find(|e| e.name == "Hello.TXT").unwrap();
        assert_eq!(file.kind, EntryKind::File);
        assert_eq!(file.size, Some(5));
        assert_eq!(file.extension.as_deref(), Some("txt"));
        let sub = listing.entries.iter().find(|e| e.name == "sub").unwrap();
        assert!(sub.is_container());
        assert_eq!(sub.size, None);
    }

    #[tokio::test]
    async fn missing_directory_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let err = LocalProvider.list_dir(dir.path().join("nope").to_str().unwrap()).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn listing_a_file_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("f.bin");
        fs::write(&f, b"x").unwrap();
        let err = LocalProvider.list_dir(f.to_str().unwrap()).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidPath);
    }

    #[test]
    fn fat_volumes_lack_links_and_permissions() {
        let caps = local_capabilities(Some("FAT32"), false, false);
        assert!(matches!(caps.get(Capability::SymbolicLinks), Support::Unsupported { .. }));
        assert!(matches!(caps.get(Capability::Permissions), Support::Unsupported { .. }));
        let ntfs = local_capabilities(Some("NTFS"), false, true);
        assert_eq!(ntfs.get(Capability::SymbolicLinks), &Support::Native);
        assert_eq!(ntfs.get(Capability::Delete), &Support::Native);
        // No Recycle Bin: delete is still possible but flagged as permanent.
        assert!(matches!(caps.get(Capability::Delete), Support::Managed { .. }));
    }

    #[test]
    fn read_only_volumes_block_writes() {
        let caps = local_capabilities(Some("UDF"), true, false);
        for c in [Capability::WriteFile, Capability::Delete, Capability::Rename, Capability::Move] {
            assert!(matches!(caps.get(c), Support::Unsupported { .. }), "{c:?}");
        }
        assert_eq!(caps.get(Capability::ListDirectory), &Support::Native);
    }
}
