//! Storage provider architecture.
//!
//! Each storage system is a `StorageProvider` registered in the
//! `ProviderRegistry`. The frontend addresses storage only through
//! `(provider_id, path)` pairs and never contains provider-specific logic.

pub mod capabilities;
pub mod local;

use crate::error::{ErrorKind, NexusError, NexusResult};
use async_trait::async_trait;
use capabilities::CapabilitySet;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Local,
    Smb,
    Sftp,
    Ftp,
    WebDav,
    Cloud,
    ObjectStorage,
    Archive,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Directory,
    /// Symbolic link or junction. `link_target_kind` says what it points at.
    Link,
    Other,
}

/// One item in a directory listing. Sizes are logical sizes as reported by
/// the provider; `None` means the provider did not report one.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub kind: EntryKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_target_kind: Option<EntryKind>,
    pub size: Option<u64>,
    /// Milliseconds since the Unix epoch.
    pub modified: Option<i64>,
    pub created: Option<i64>,
    pub extension: Option<String>,
    pub hidden: bool,
    pub system: bool,
    pub readonly: bool,
    /// A cloud placeholder (OneDrive etc.): reading its contents would download it.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub online_only: bool,
}

impl Entry {
    /// True if opening this entry should navigate into it.
    pub fn is_container(&self) -> bool {
        self.kind == EntryKind::Directory
            || (self.kind == EntryKind::Link && self.link_target_kind == Some(EntryKind::Directory))
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub provider_id: String,
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<Entry>,
    /// Entries that could not be read (e.g. access denied on a single item).
    pub skipped: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    pub id: String,
    pub kind: ProviderKind,
    pub display_name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Space {
    pub total_bytes: u64,
    /// Free for this account (not counting space reserved for the administrator).
    pub free_bytes: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UnixPermissions {
    /// Permission bits only (0o7777).
    pub mode: u32,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub user: Option<String>,
    pub group: Option<String>,
}

#[async_trait]
pub trait StorageProvider: Send + Sync {
    fn info(&self) -> ProviderInfo;

    /// Capabilities at a specific location. Evaluated at runtime because they
    /// can differ per volume (NTFS vs FAT32) or per remote server.
    async fn capabilities(&self, path: &str) -> NexusResult<CapabilitySet>;

    async fn list_dir(&self, path: &str) -> NexusResult<Listing>;

    async fn stat(&self, path: &str) -> NexusResult<Entry>;

    /// Create the folder `name` inside `parent`. Never replaces anything.
    async fn create_dir(&self, parent: &str, name: &str) -> NexusResult<Entry> {
        let _ = (parent, name);
        Err(self.unsupported("create_folder"))
    }

    /// Rename within the same folder. Never overwrites an existing item.
    async fn rename(&self, path: &str, new_name: &str) -> NexusResult<Entry> {
        let _ = (path, new_name);
        Err(self.unsupported("rename"))
    }

    /// Delete items. `permanent == false` asks for a recoverable delete
    /// (Recycle Bin); providers without one must refuse, never delete permanently instead.
    async fn delete(&self, paths: Vec<String>, permanent: bool) -> NexusResult<crate::ops::DeleteReport> {
        let _ = (paths, permanent);
        Err(self.unsupported("delete"))
    }

    /// Space on the storage holding `path`, if the storage reports it.
    async fn space(&self, path: &str) -> NexusResult<Option<Space>> {
        let _ = path;
        Ok(None)
    }

    /// Unix permissions and owner of one item (servers only).
    async fn unix_permissions(&self, path: &str) -> NexusResult<Option<UnixPermissions>> {
        let _ = path;
        Ok(None)
    }

    /// Change the permission bits (0o7777) of one item.
    async fn set_unix_mode(&self, path: &str, mode: u32) -> NexusResult<UnixPermissions> {
        let _ = (path, mode);
        Err(self.unsupported("permissions"))
    }

    fn unsupported(&self, op: &str) -> NexusError {
        NexusError::new(ErrorKind::Unsupported, "This operation is not available for this storage type yet.").op(op).provider(&self.info().id)
    }
}

/// Servers with their own `/`-separated paths, as opposed to Windows paths.
pub fn is_server(id: &str) -> bool {
    ["sftp:", "webdav:", "ftp:", "s3:", "onedrive:", "dropbox:", "google_drive:"].iter().any(|p| id.starts_with(p))
}

/// Providers are added and removed at runtime (a connection registers
/// `sftp:<id>` while it is open).
#[derive(Default)]
pub struct ProviderRegistry {
    providers: RwLock<BTreeMap<String, Arc<dyn StorageProvider>>>,
}

impl ProviderRegistry {
    pub fn register(&self, provider: Arc<dyn StorageProvider>) {
        self.providers.write().unwrap().insert(provider.info().id, provider);
    }

    pub fn remove(&self, id: &str) {
        self.providers.write().unwrap().remove(id);
    }

    pub fn get(&self, id: &str) -> NexusResult<Arc<dyn StorageProvider>> {
        if let Some(p) = self.providers.read().unwrap().get(id).cloned() {
            return Ok(p);
        }
        if id.starts_with("archive:") {
            return Err(NexusError::new(ErrorKind::NotConnected, "This archive is closed.").provider(id).hint("Open the archive file again from its folder."));
        }
        if is_server(id) || id.starts_with("smb:") {
            return Err(NexusError::new(ErrorKind::NotConnected, if id.starts_with("smb:") { "This share is not connected." } else { "This server is not connected." })
                .provider(id)
                .hint("Connect to it from Remote & Cloud in the sidebar, or press Connect here."));
        }
        Err(NexusError::new(ErrorKind::UnknownProvider, format!("No storage provider named \"{id}\" is available.")))
    }

    pub fn list(&self) -> Vec<ProviderInfo> {
        self.providers.read().unwrap().values().map(|p| p.info()).collect()
    }
}
