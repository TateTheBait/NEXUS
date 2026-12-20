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
