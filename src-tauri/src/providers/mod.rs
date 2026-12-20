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
use std::sync::Arc;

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

#[async_trait]
pub trait StorageProvider: Send + Sync {
    fn info(&self) -> ProviderInfo;

    /// Capabilities at a specific location. Evaluated at runtime because they
    /// can differ per volume (NTFS vs FAT32) or per remote server.
    async fn capabilities(&self, path: &str) -> NexusResult<CapabilitySet>;

    async fn list_dir(&self, path: &str) -> NexusResult<Listing>;

    async fn stat(&self, path: &str) -> NexusResult<Entry>;
}

#[derive(Default)]
pub struct ProviderRegistry {
    providers: BTreeMap<String, Arc<dyn StorageProvider>>,
}

impl ProviderRegistry {
    pub fn register(&mut self, provider: Arc<dyn StorageProvider>) {
        self.providers.insert(provider.info().id, provider);
    }

    pub fn get(&self, id: &str) -> NexusResult<Arc<dyn StorageProvider>> {
        self.providers.get(id).cloned().ok_or_else(|| {
            NexusError::new(ErrorKind::UnknownProvider, format!("No storage provider named \"{id}\" is available."))
        })
    }

    pub fn list(&self) -> Vec<ProviderInfo> {
        self.providers.values().map(|p| p.info()).collect()
    }
}
