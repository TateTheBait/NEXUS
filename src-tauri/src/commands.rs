//! Tauri command layer. Thin: validates input, routes to providers, returns
//! typed results. No provider-specific logic lives here.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::providers::capabilities::CapabilitySet;
use crate::providers::local::{normalize_local_path, LOCAL_PROVIDER_ID};
use crate::providers::{Entry, Listing, ProviderInfo, ProviderRegistry};
use crate::volumes::{self, Volume};
use serde::Serialize;
use tauri::State;
use tauri_plugin_opener::OpenerExt;

pub struct AppState {
    pub registry: ProviderRegistry,
}

#[tauri::command]
pub fn list_providers(state: State<'_, AppState>) -> Vec<ProviderInfo> {
    state.registry.list()
}

#[tauri::command]
pub async fn list_volumes() -> Vec<Volume> {
    volumes::list_volumes().await
}

#[tauri::command]
pub async fn list_directory(state: State<'_, AppState>, provider_id: String, path: String) -> NexusResult<Listing> {
    state.registry.get(&provider_id)?.list_dir(&path).await
}

#[tauri::command]
pub async fn stat_entry(state: State<'_, AppState>, provider_id: String, path: String) -> NexusResult<Entry> {
    state.registry.get(&provider_id)?.stat(&path).await
}

#[tauri::command]
pub async fn get_capabilities(state: State<'_, AppState>, provider_id: String, path: String) -> NexusResult<CapabilitySet> {
    state.registry.get(&provider_id)?.capabilities(&path).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownFolder {
    pub id: &'static str,
    pub label: &'static str,
    pub path: String,
}

#[tauri::command]
pub fn known_folders() -> Vec<KnownFolder> {
    let candidates: [(&'static str, &'static str, Option<std::path::PathBuf>); 7] = [
        ("home", "Home", dirs::home_dir()),
        ("desktop", "Desktop", dirs::desktop_dir()),
        ("documents", "Documents", dirs::document_dir()),
        ("downloads", "Downloads", dirs::download_dir()),
        ("pictures", "Pictures", dirs::picture_dir()),
        ("music", "Music", dirs::audio_dir()),
        ("videos", "Videos", dirs::video_dir()),
    ];
    candidates
        .into_iter()
        .filter_map(|(id, label, p)| p.filter(|p| p.is_dir()).map(|p| KnownFolder { id, label, path: p.to_string_lossy().into_owned() }))
        .collect()
}

/// Open a local file with its default Windows application.
#[tauri::command]
pub fn open_with_system(app: tauri::AppHandle, provider_id: String, path: String) -> NexusResult<()> {
    if provider_id != LOCAL_PROVIDER_ID {
        return Err(NexusError::new(ErrorKind::Unsupported, "Opening remote files requires downloading them first, which is not available yet."));
    }
    let p = normalize_local_path(&path)?;
    if !p.exists() {
        return Err(NexusError::new(ErrorKind::NotFound, format!("\"{path}\" no longer exists.")));
    }
    app.opener()
        .open_path(p.to_string_lossy(), None::<&str>)
        .map_err(|e| NexusError::new(ErrorKind::Io, "Windows could not open this file.").with_detail(e.to_string()))
}

/// Show a local item selected in Windows Explorer.
#[tauri::command]
pub fn reveal_in_explorer(app: tauri::AppHandle, path: String) -> NexusResult<()> {
    let p = normalize_local_path(&path)?;
    app.opener()
        .reveal_item_in_dir(&p)
        .map_err(|e| NexusError::new(ErrorKind::Io, "Windows Explorer could not show this item.").with_detail(e.to_string()))
}

// ---- File operations -------------------------------------------------------

fn local_only(provider_id: &str, op: &str) -> NexusResult<()> {
    if provider_id == LOCAL_PROVIDER_ID {
        Ok(())
    } else {
        Err(NexusError::new(ErrorKind::Unsupported, "This operation is not available for this storage type yet.").op(op).provider(provider_id))
    }
}

#[tauri::command]
pub async fn create_folder(provider_id: String, parent: String, name: String) -> NexusResult<Entry> {
    local_only(&provider_id, "create_folder")?;
    crate::providers::local::run_blocking(move || crate::ops::create_folder(&parent, &name)).await
}

#[tauri::command]
pub async fn rename_entry(provider_id: String, path: String, new_name: String) -> NexusResult<Entry> {
    local_only(&provider_id, "rename")?;
    crate::providers::local::run_blocking(move || crate::ops::rename(&path, &new_name)).await
}

#[tauri::command]
pub async fn delete_entries(provider_id: String, paths: Vec<String>, permanent: bool) -> NexusResult<crate::ops::DeleteReport> {
    local_only(&provider_id, "delete")?;
    crate::ops::delete(paths, permanent).await
}

// ---- Transfers -------------------------------------------------------------

use crate::transfer::{ConflictAction, ConflictPolicy, JobSnapshot, TransferKind, TransferManager};

#[tauri::command]
pub fn transfer_start(
    transfers: State<'_, TransferManager>,
    kind: TransferKind,
    provider_id: String,
    sources: Vec<String>,
    destination: String,
    policy: ConflictPolicy,
) -> NexusResult<u64> {
    transfers.start(kind, &provider_id, sources, &destination, policy)
}

#[tauri::command]
pub fn transfer_list(transfers: State<'_, TransferManager>) -> Vec<JobSnapshot> {
    transfers.list()
}

#[tauri::command]
pub fn transfer_cancel(transfers: State<'_, TransferManager>, id: u64) -> NexusResult<()> {
    transfers.cancel(id)
}

#[tauri::command]
pub fn transfer_pause(transfers: State<'_, TransferManager>, id: u64, paused: bool) -> NexusResult<()> {
    transfers.set_paused(id, paused)
}

#[tauri::command]
pub fn transfer_resolve_conflict(transfers: State<'_, TransferManager>, id: u64, action: ConflictAction, apply_to_remaining: bool) -> NexusResult<()> {
    transfers.resolve_conflict(id, action, apply_to_remaining)
}

#[tauri::command]
pub fn transfer_retry(transfers: State<'_, TransferManager>, id: u64) -> NexusResult<u64> {
    transfers.retry(id)
}

#[tauri::command]
pub fn transfer_clear_finished(transfers: State<'_, TransferManager>) {
    transfers.clear_finished()
}

// ---- Bookmarks ---------------------------------------------------------------

use crate::db::{Bookmark, Store};

/// Built-in default bookmarks: (default id, label, path). Only folders that exist.
pub fn default_bookmarks() -> Vec<(String, String, String)> {
    known_folders().into_iter().map(|f| (f.id.to_string(), f.label.to_string(), f.path)).collect()
}

#[tauri::command]
pub fn bookmarks_list(store: State<'_, Store>) -> NexusResult<Vec<Bookmark>> {
    store.list_bookmarks()
}

#[tauri::command]
pub fn bookmark_add(store: State<'_, Store>, provider_id: String, path: String, label: String) -> NexusResult<Bookmark> {
    let path = if provider_id == LOCAL_PROVIDER_ID { normalize_local_path(&path)?.to_string_lossy().into_owned() } else { path };
    store.add_bookmark(&provider_id, &path, &label, None)
}

#[tauri::command]
pub fn bookmark_remove(store: State<'_, Store>, id: i64) -> NexusResult<()> {
    store.remove_bookmark(id)
}

#[tauri::command]
pub fn bookmark_rename(store: State<'_, Store>, id: i64, label: String) -> NexusResult<()> {
    store.rename_bookmark(id, &label)
}

#[tauri::command]
pub fn bookmark_move(store: State<'_, Store>, id: i64, index: usize) -> NexusResult<()> {
    store.move_bookmark(id, index)
}

#[tauri::command]
pub fn bookmarks_restore_defaults(store: State<'_, Store>) -> NexusResult<usize> {
    store.restore_default_bookmarks(&default_bookmarks())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageStatus {
    pub persistent: bool,
}

#[tauri::command]
pub fn storage_status(store: State<'_, Store>) -> StorageStatus {
    StorageStatus { persistent: store.persistent }
}
