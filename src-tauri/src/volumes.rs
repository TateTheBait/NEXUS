//! Volume discovery (drive letters, capacity, filesystem, removable status).

use serde::Serialize;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DriveType {
    Fixed,
    Removable,
    Network,
    Optical,
    RamDisk,
    Unknown,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VolumeStatus {
    /// The volume answered and reported its details.
    Ready,
    /// The drive letter exists but has no readable media (empty card reader, optical drive).
    NoMedia,
    /// The volume did not answer in time (often a disconnected network drive).
    Unresponsive,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Volume {
    /// Root path, e.g. `C:\`.
    pub root: String,
    pub label: Option<String>,
    pub filesystem: Option<String>,
    pub drive_type: DriveType,
    pub status: VolumeStatus,
    pub total_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub read_only: bool,
    /// For mapped network drives, the UNC path it is connected to.
    pub remote_path: Option<String>,
    /// Plain-language notes about filesystem limitations.
    pub limitations: Vec<String>,
}

impl Volume {
    /// Windows keeps a Recycle Bin on fixed drives only. Removable and network drives delete permanently.
    pub fn has_recycle_bin(&self) -> bool {
        self.drive_type == DriveType::Fixed && self.status == VolumeStatus::Ready && !self.read_only
    }
}

pub fn filesystem_limitations(fs: Option<&str>) -> Vec<String> {
    match fs.map(|s| s.to_ascii_uppercase()).as_deref() {
        Some("FAT32") | Some("FAT") => vec![
            "Files larger than 4 GB cannot be stored.".into(),
            "No file permissions, symbolic links or alternate data streams.".into(),
            "Modified times are stored with 2-second precision.".into(),
        ],
        Some("EXFAT") => vec![
            "No file permissions or symbolic links.".into(),
            "Not journaled: unplugging during writes can corrupt data.".into(),
        ],
        _ => vec![],
    }
}

/// Root of the volume containing `path` (`C:\` or `\\server\share\`).
pub fn volume_root(path: &Path) -> Option<PathBuf> {
    match path.components().next()? {
        Component::Prefix(p) => {
            let mut root = PathBuf::from(p.as_os_str());
            root.push("\\");
            Some(root)
        }
        _ => None,
    }
}

pub async fn list_volumes() -> Vec<Volume> {
    let roots = platform::drive_roots();
    let mut handles = Vec::new();
    for root in roots {
        handles.push(tokio::spawn(query_with_timeout(root)));
    }
    let mut out = Vec::new();
    for h in handles {
        if let Ok(v) = h.await {
            out.push(v);
        }
    }
    out
}

pub async fn volume_for_path(path: PathBuf) -> Option<Volume> {
    let root = volume_root(&path)?;
    Some(query_with_timeout(root.to_string_lossy().into_owned()).await)
}

async fn query_with_timeout(root: String) -> Volume {
    let r2 = root.clone();
    let task = tokio::task::spawn_blocking(move || platform::query_volume(&r2));
    match tokio::time::timeout(Duration::from_secs(4), task).await {
        Ok(Ok(v)) => v,
        _ => Volume {
            drive_type: platform::drive_type(&root),
            root,
            label: None,
            filesystem: None,
            status: VolumeStatus::Unresponsive,
            total_bytes: None,
            free_bytes: None,
            read_only: false,
            remote_path: None,
            limitations: vec![],
        },
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};

    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_CDROM: u32 = 5;
    const DRIVE_RAMDISK: u32 = 6;
    const FILE_READ_ONLY_VOLUME: u32 = 0x0008_0000;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    pub fn drive_roots() -> Vec<String> {
        let mask = unsafe { GetLogicalDrives() };
        (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| format!("{}:\\", (b'A' + i) as char)).collect()
    }

    pub fn drive_type(root: &str) -> DriveType {
        let w = wide(root);
        match unsafe { GetDriveTypeW(w.as_ptr()) } {
            DRIVE_FIXED => DriveType::Fixed,
            DRIVE_REMOVABLE => DriveType::Removable,
            DRIVE_REMOTE => DriveType::Network,
            DRIVE_CDROM => DriveType::Optical,
            DRIVE_RAMDISK => DriveType::RamDisk,
            _ if root.starts_with("\\\\") => DriveType::Network,
            _ => DriveType::Unknown,
        }
    }

    fn remote_path(root: &str) -> Option<String> {
        use windows_sys::Win32::NetworkManagement::WNet::WNetGetConnectionW;
        let local = wide(root.trim_end_matches('\\'));
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let rc = unsafe { WNetGetConnectionW(local.as_ptr(), buf.as_mut_ptr(), &mut len) };
        (rc == 0).then(|| from_wide(&buf))
    }

    pub fn query_volume(root: &str) -> Volume {
        // Suppress "insert a disk" system dialogs for empty drives on this thread.
        unsafe {
            windows_sys::Win32::System::Diagnostics::Debug::SetThreadErrorMode(0x0001, std::ptr::null_mut());
        }
        let w = wide(root);
        let dt = drive_type(root);
        let mut name = [0u16; 261];
        let mut fsname = [0u16; 261];
        let mut flags = 0u32;
        let ok = unsafe {
            GetVolumeInformationW(
                w.as_ptr(),
                name.as_mut_ptr(),
                name.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut flags,
                fsname.as_mut_ptr(),
                fsname.len() as u32,
            )
        } != 0;
        let remote = if dt == DriveType::Network { remote_path(root) } else { None };
        if !ok {
            return Volume {
                root: root.to_string(),
                label: None,
                filesystem: None,
                drive_type: dt,
                status: VolumeStatus::NoMedia,
                total_bytes: None,
                free_bytes: None,
                read_only: false,
                remote_path: remote,
                limitations: vec![],
            };
        }
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        let space_ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) } != 0;
        let fs = Some(from_wide(&fsname)).filter(|s| !s.is_empty());
        let label = Some(from_wide(&name)).filter(|s| !s.is_empty());
        Volume {
            root: root.to_string(),
            limitations: filesystem_limitations(fs.as_deref()),
            label,
            filesystem: fs,
            drive_type: dt,
            status: VolumeStatus::Ready,
            total_bytes: space_ok.then_some(total),
            free_bytes: space_ok.then_some(avail),
            read_only: flags & FILE_READ_ONLY_VOLUME != 0,
            remote_path: remote,
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    pub fn drive_roots() -> Vec<String> { vec!["/".into()] }
    pub fn drive_type(_: &str) -> DriveType { DriveType::Unknown }
    pub fn query_volume(root: &str) -> Volume {
        Volume {
            root: root.into(), label: None, filesystem: None, drive_type: DriveType::Unknown,
            status: VolumeStatus::Ready, total_bytes: None, free_bytes: None, read_only: false,
            remote_path: None, limitations: vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_volume_roots() {
        #[cfg(windows)]
        {
            assert_eq!(volume_root(Path::new(r"C:\Users\x")).unwrap(), PathBuf::from(r"C:\"));
            assert_eq!(volume_root(Path::new(r"\\nas\media\films")).unwrap(), PathBuf::from(r"\\nas\media\"));
        }
        assert!(volume_root(Path::new("relative")).is_none());
    }

    #[test]
    fn fat32_limitations_are_reported() {
        assert!(filesystem_limitations(Some("FAT32")).iter().any(|l| l.contains("4 GB")));
        assert!(filesystem_limitations(Some("NTFS")).is_empty());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn system_drive_is_listed_and_ready() {
        let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let vols = list_volumes().await;
        let v = vols.iter().find(|v| v.root.eq_ignore_ascii_case(&format!("{sys}\\"))).expect("system drive listed");
        assert_eq!(v.status, VolumeStatus::Ready);
        assert!(v.total_bytes.unwrap() > 0);
        assert!(v.filesystem.is_some());
    }
}
