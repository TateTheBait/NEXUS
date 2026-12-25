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
    pub registry: std::sync::Arc<ProviderRegistry>,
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

/// Where NEXUS keeps its own data, for the Settings dialog. No secrets live there:
/// passwords are in Windows Credential Manager.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    version: String,
    data_dir: Option<String>,
    database: Option<String>,
}

#[tauri::command]
pub fn app_info(app: tauri::AppHandle) -> AppInfo {
    use tauri::Manager;
    let dir = app.path().app_data_dir().ok();
    AppInfo {
        version: app.package_info().version.to_string(),
        database: dir.as_ref().map(|d| d.join("nexus.db").to_string_lossy().into_owned()),
        data_dir: dir.map(|d| d.to_string_lossy().into_owned()),
    }
}

#[tauri::command]
pub async fn update_check(app: tauri::AppHandle) -> NexusResult<crate::update::Update> {
    let current = app.package_info().version.to_string();
    tokio::task::spawn_blocking(move || crate::update::check(&current)).await.map_err(|e| NexusError::new(ErrorKind::Internal, "The check failed unexpectedly.").with_detail(e.to_string()).op("update_check"))?
}

#[tauri::command]
pub fn update_open_page(app: tauri::AppHandle) -> NexusResult<()> {
    app.opener().open_url(crate::update::RELEASES, None::<&str>).map_err(|_| NexusError::new(ErrorKind::Internal, "Windows could not open your browser.").op("update_open_page"))
}

// ---- File operations -------------------------------------------------------

#[tauri::command]
pub async fn create_folder(state: State<'_, AppState>, transfers: State<'_, TransferManager>, provider_id: String, parent: String, name: String) -> NexusResult<Entry> {
    let e = state.registry.get(&provider_id)?.create_dir(&parent, &name).await?;
    transfers.undo_log().push(format!("new folder \"{}\"", e.name), None, Action::NewFolder { provider: provider_id, path: e.path.clone() });
    Ok(e)
}

#[tauri::command]
pub async fn rename_entry(state: State<'_, AppState>, transfers: State<'_, TransferManager>, provider_id: String, path: String, new_name: String) -> NexusResult<Entry> {
    let e = state.registry.get(&provider_id)?.rename(&path, &new_name).await?;
    let old_name = transfers.vfs(&provider_id).ok().and_then(|fs| fs.file_name(&fs.normalize(&path).ok()?));
    if let Some(old_name) = old_name.filter(|n| *n != e.name) {
        transfers.undo_log().push(format!("rename of \"{old_name}\""), None, Action::Rename { provider: provider_id, now: e.path.clone(), old_name });
    }
    Ok(e)
}

/// Rename several items of one folder. Nothing is renamed if any new name can't be used.
#[tauri::command]
pub async fn rename_many(state: State<'_, AppState>, transfers: State<'_, TransferManager>, provider_id: String, items: Vec<crate::rename::NewName>) -> NexusResult<crate::rename::RenameReport> {
    let fs = transfers.vfs(&provider_id)?;
    let report = crate::rename::rename_many(state.registry.get(&provider_id)?, fs.clone(), items).await?;
    if let Some((label, action)) = crate::undo::renamed(&provider_id, fs.as_ref(), &report.renamed) {
        transfers.undo_log().push(label, None, action);
    }
    Ok(report)
}

#[tauri::command]
pub async fn delete_entries(state: State<'_, AppState>, transfers: State<'_, TransferManager>, provider_id: String, paths: Vec<String>, permanent: bool) -> NexusResult<crate::ops::DeleteReport> {
    let from = crate::undo::now_ms();
    let report = state.registry.get(&provider_id)?.delete(paths, permanent).await?;
    // Only Windows' own Recycle Bin can be restored from; cloud drives have theirs on their websites.
    if report.recycled && !report.deleted.is_empty() && !crate::providers::is_server(&provider_id) {
        let names: Vec<String> = report.deleted.iter().map(|p| p.rsplit('\\').next().unwrap_or(p).to_string()).collect();
        transfers.undo_log().push(format!("delete of {}", crate::undo::what(&names)), None, Action::Restore { paths: report.deleted.clone(), from, to: crate::undo::now_ms() });
    }
    Ok(report)
}

/// What Ctrl+Z and Ctrl+Y would do, if anything.
#[tauri::command]
pub fn undo_state(transfers: State<'_, TransferManager>) -> crate::undo::UndoState {
    transfers.undo_log().state()
}

#[tauri::command]
pub async fn undo_last(state: State<'_, AppState>, transfers: State<'_, TransferManager>, id: u64) -> NexusResult<crate::undo::UndoResult> {
    transfers.undo_log().step(true, id, &state.registry, &transfers).await
}

#[tauri::command]
pub async fn redo_last(state: State<'_, AppState>, transfers: State<'_, TransferManager>, id: u64) -> NexusResult<crate::undo::UndoResult> {
    transfers.undo_log().step(false, id, &state.registry, &transfers).await
}

// ---- Transfers -------------------------------------------------------------

use crate::undo::Action;
use crate::transfer::{ConflictAction, ConflictPolicy, JobSnapshot, TransferKind, TransferManager};

#[tauri::command]
pub fn transfer_start(
    transfers: State<'_, TransferManager>,
    kind: TransferKind,
    provider_id: String,
    sources: Vec<String>,
    destination_provider_id: Option<String>,
    destination: String,
    policy: ConflictPolicy,
) -> NexusResult<u64> {
    let dst = destination_provider_id.unwrap_or_else(|| provider_id.clone());
    transfers.start_by_user(kind, &provider_id, sources, &dst, &destination, policy)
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

// ---- Files on the Windows clipboard ------------------------------------------

#[cfg(windows)]
fn window_handle(w: &tauri::WebviewWindow) -> isize {
    w.hwnd().map(|h| h.0 as isize).unwrap_or(0)
}

/// Put files on the Windows clipboard. Returns the clipboard's sequence number.
#[tauri::command]
pub fn clipboard_write_files(window: tauri::WebviewWindow, paths: Vec<String>, cut: bool) -> NexusResult<u32> {
    crate::clipboard::write(window_handle(&window), &paths, cut)
}

#[tauri::command]
pub fn clipboard_read_files(window: tauri::WebviewWindow) -> NexusResult<crate::clipboard::ClipboardState> {
    crate::clipboard::read(window_handle(&window))
}

#[tauri::command]
pub fn clipboard_clear(window: tauri::WebviewWindow, sequence: u32) -> NexusResult<()> {
    crate::clipboard::clear(window_handle(&window), sequence)
}

pub const VERIFY_MODE: &str = "transfers.verify";

#[tauri::command]
pub fn transfer_verify_mode(transfers: State<'_, TransferManager>) -> crate::transfer::VerifyMode {
    transfers.verify_mode()
}

#[tauri::command]
pub fn transfer_set_verify_mode(transfers: State<'_, TransferManager>, store: State<'_, std::sync::Arc<Store>>, mode: crate::transfer::VerifyMode) -> NexusResult<()> {
    store.set_setting(VERIFY_MODE, &serde_json::to_string(&mode).unwrap_or_default())?;
    transfers.set_verify_mode(mode);
    Ok(())
}

pub const SPEED_LIMIT: &str = "transfers.speed_limit";

/// Bytes per second for all transfers together, 0 for no limit.
#[tauri::command]
pub fn transfer_speed_limit(transfers: State<'_, TransferManager>) -> u64 {
    transfers.speed_limit()
}

#[tauri::command]
pub fn transfer_set_speed_limit(transfers: State<'_, TransferManager>, store: State<'_, std::sync::Arc<Store>>, bytes_per_sec: u64) -> NexusResult<()> {
    store.set_setting(SPEED_LIMIT, &bytes_per_sec.to_string())?;
    transfers.set_speed_limit(bytes_per_sec);
    Ok(())
}

/// Move a waiting transfer in the queue: -1 is one place earlier.
#[tauri::command]
pub fn transfer_reorder(transfers: State<'_, TransferManager>, id: u64, by: i32) -> NexusResult<()> {
    transfers.reorder(id, by)
}

// ---- Bookmarks ---------------------------------------------------------------

use crate::db::{Bookmark, Store};

type StoreState<'a> = State<'a, std::sync::Arc<Store>>;

// ---- Opening and editing files in other apps -------------------------------

const EDITOR_DEFAULT: &str = "editor.default";
const EDITOR_CUSTOM: &str = "editor.custom";

fn custom_editors(store: &Store) -> Vec<crate::edit::CustomEditor> {
    store.get_setting(EDITOR_CUSTOM).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorList {
    pub editors: Vec<crate::edit::Editor>,
    /// The editor the user chose to remember, if it's still installed.
    pub default_editor: Option<String>,
}

#[tauri::command]
pub fn editors_list(store: StoreState<'_>) -> NexusResult<EditorList> {
    let editors = crate::edit::detect_editors(&custom_editors(&store));
    let default_editor = store.get_setting(EDITOR_DEFAULT)?.filter(|d| editors.iter().any(|e| &e.id == d));
    Ok(EditorList { editors, default_editor })
}

#[tauri::command]
pub fn editor_add(store: StoreState<'_>, name: String, path: String) -> NexusResult<EditorList> {
    let mut list = custom_editors(&store);
    list.push(crate::edit::validate_custom_editor(&name, &path)?);
    store.set_setting(EDITOR_CUSTOM, &serde_json::to_string(&list).unwrap_or_default())?;
    editors_list(store)
}

#[tauri::command]
pub fn editor_remove(store: StoreState<'_>, id: String) -> NexusResult<EditorList> {
    let mut list = custom_editors(&store);
    if let Some(i) = id.strip_prefix("custom:").and_then(|n| n.parse::<usize>().ok()).filter(|i| *i < list.len()) {
        list.remove(i);
        store.set_setting(EDITOR_CUSTOM, &serde_json::to_string(&list).unwrap_or_default())?;
        if store.get_setting(EDITOR_DEFAULT)?.as_deref() == Some(id.as_str()) {
            store.set_setting(EDITOR_DEFAULT, "")?;
        }
    }
    editors_list(store)
}

#[tauri::command]
pub fn editor_set_default(store: StoreState<'_>, id: Option<String>) -> NexusResult<()> {
    store.set_setting(EDITOR_DEFAULT, id.as_deref().unwrap_or(""))
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OpenHow {
    /// The app Windows uses for this file type.
    Default,
    /// One of the editors from `editors_list`.
    Editor { id: String },
    /// Windows' "Open with" dialog.
    Choose,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenResult {
    /// "direct" (the real file), "synced" (working copy uploaded on save) or "read_only".
    pub mode: &'static str,
    pub session: Option<crate::edit::EditSession>,
}

/// Open a file from any provider in another app. Remote files get a working copy that is uploaded on save.
#[tauri::command]
pub async fn file_open(
    app: tauri::AppHandle,
    store: StoreState<'_>,
    edits: State<'_, std::sync::Arc<crate::edit::EditManager>>,
    provider_id: String,
    path: String,
    how: OpenHow,
) -> NexusResult<OpenResult> {
    let editor_path = match &how {
        OpenHow::Editor { id } => Some(
            crate::edit::detect_editors(&custom_editors(&store))
                .into_iter()
                .find(|e| &e.id == id)
                .map(|e| e.path)
                .ok_or_else(|| NexusError::new(ErrorKind::NotFound, "That editor is no longer installed.").op("open_with").hint("Choose another one with Edit with…"))?,
        ),
        _ => None,
    };
    let direct = provider_id == LOCAL_PROVIDER_ID || provider_id.starts_with("smb:");
    let edits = edits.inner().clone();
    let (mode, session, file) = if direct {
        let p = std::path::PathBuf::from(&path);
        if !p.is_file() {
            return Err(NexusError::new(ErrorKind::NotFound, format!("\"{path}\" no longer exists.")).op("open_with"));
        }
        ("direct", None, p)
    } else {
        let read_only = provider_id.starts_with("archive:");
        let (pid, pth) = (provider_id.clone(), path.clone());
        let (s, f) = off_main(move || edits.open(&pid, &pth, read_only)).await?;
        (if read_only { "read_only" } else { "synced" }, Some(s), f)
    };
    match how {
        OpenHow::Default => app
            .opener()
            .open_path(file.to_string_lossy(), None::<&str>)
            .map_err(|e| NexusError::new(ErrorKind::Io, "Windows could not open this file.").with_detail(e.to_string()).hint("Use Open with… to pick an app."))?,
        OpenHow::Editor { .. } => crate::edit::launch(editor_path.as_deref().unwrap_or_default(), &file)?,
        OpenHow::Choose => crate::edit::open_with_dialog(&file)?,
    }
    Ok(OpenResult { mode, session })
}

/// Visual Studio Code's official download page (the only site this opens).
#[tauri::command]
pub fn open_vscode_website(app: tauri::AppHandle) -> NexusResult<()> {
    app.opener()
        .open_url("https://code.visualstudio.com/", None::<&str>)
        .map_err(|e| NexusError::new(ErrorKind::Io, "The browser couldn't be opened.").with_detail(e.to_string()))
}

type EditState<'a> = State<'a, std::sync::Arc<crate::edit::EditManager>>;

#[tauri::command]
pub fn edit_sessions(edits: EditState<'_>) -> Vec<crate::edit::EditSession> {
    edits.list()
}

#[tauri::command]
pub fn edit_upload_now(edits: EditState<'_>, id: u64) -> NexusResult<()> {
    edits.upload_now(id)
}

#[tauri::command]
pub async fn edit_resolve(edits: EditState<'_>, id: u64, choice: crate::edit::ConflictChoice) -> NexusResult<()> {
    let edits = edits.inner().clone();
    off_main(move || edits.resolve_conflict(id, choice)).await
}

#[tauri::command]
pub fn edit_close(edits: EditState<'_>, id: u64) -> NexusResult<()> {
    edits.close(id)
}

#[tauri::command]
pub fn transfer_history(store: StoreState<'_>, limit: Option<u32>) -> NexusResult<Vec<crate::db::HistoryEntry>> {
    store.transfer_history(limit.unwrap_or(200).min(500))
}

/// Remove one history entry, or all of them when `id` is missing.
#[tauri::command]
pub fn transfer_history_clear(store: StoreState<'_>, id: Option<i64>) -> NexusResult<usize> {
    store.clear_transfer_history(id)
}

#[tauri::command]
pub fn saved_searches_list(store: StoreState<'_>) -> NexusResult<Vec<crate::db::SavedSearch>> {
    store.list_saved_searches()
}

#[tauri::command]
pub fn saved_search_add(store: StoreState<'_>, search: crate::db::SavedSearch) -> NexusResult<crate::db::SavedSearch> {
    store.save_search(&search)
}

#[tauri::command]
pub fn saved_search_delete(store: StoreState<'_>, id: i64) -> NexusResult<()> {
    store.delete_saved_search(id)
}

#[tauri::command]
pub fn layouts_list(store: StoreState<'_>) -> NexusResult<Vec<crate::db::SavedLayout>> {
    store.list_layouts()
}

#[tauri::command]
pub fn layout_get(store: StoreState<'_>, name: String) -> NexusResult<String> {
    store.get_layout(&name)
}

#[tauri::command]
pub fn layout_save(store: StoreState<'_>, name: String, data: String) -> NexusResult<crate::db::SavedLayout> {
    store.save_layout(&name, &data)
}

#[tauri::command]
pub fn layout_delete(store: StoreState<'_>, name: String) -> NexusResult<()> {
    store.delete_layout(&name)
}

/// Built-in default bookmarks: (default id, label, path). Only folders that exist.
pub fn default_bookmarks() -> Vec<(String, String, String)> {
    known_folders().into_iter().map(|f| (f.id.to_string(), f.label.to_string(), f.path)).collect()
}

#[tauri::command]
pub fn bookmarks_list(store: State<'_, std::sync::Arc<Store>>) -> NexusResult<Vec<Bookmark>> {
    store.list_bookmarks()
}

#[tauri::command]
pub fn bookmark_add(store: State<'_, std::sync::Arc<Store>>, provider_id: String, path: String, label: String) -> NexusResult<Bookmark> {
    let path = if provider_id == LOCAL_PROVIDER_ID || provider_id.starts_with("smb:") {
        normalize_local_path(&path)?.to_string_lossy().into_owned()
    } else if crate::providers::is_server(&provider_id) {
        crate::sftp::provider::normalize(&path)?
    } else {
        path
    };
    store.add_bookmark(&provider_id, &path, &label, None)
}

#[tauri::command]
pub fn bookmark_remove(store: State<'_, std::sync::Arc<Store>>, id: i64) -> NexusResult<()> {
    store.remove_bookmark(id)
}

#[tauri::command]
pub fn bookmark_rename(store: State<'_, std::sync::Arc<Store>>, id: i64, label: String) -> NexusResult<()> {
    store.rename_bookmark(id, &label)
}

#[tauri::command]
pub fn bookmark_move(store: State<'_, std::sync::Arc<Store>>, id: i64, index: usize) -> NexusResult<()> {
    store.move_bookmark(id, index)
}

#[tauri::command]
pub fn bookmarks_restore_defaults(store: State<'_, std::sync::Arc<Store>>) -> NexusResult<usize> {
    store.restore_default_bookmarks(&default_bookmarks())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageStatus {
    pub persistent: bool,
}

#[tauri::command]
pub fn storage_status(store: State<'_, std::sync::Arc<Store>>) -> StorageStatus {
    StorageStatus { persistent: store.persistent }
}

// ---- Connections (SFTP) -------------------------------------------------------

use crate::db::ConnectionProfile;
use crate::sftp::{ConnectOutcome, ConnectionState, SftpManager, TestReport};
use std::sync::Arc;

/// The user's answers to a server question during sign-in (`None` = cancel).
/// The answers are secrets: passed straight to the waiting sign-in, never stored or logged.
#[tauri::command]
pub fn connection_prompt_answer(sftp: State<'_, Arc<SftpManager>>, request_id: u64, answers: Option<Vec<String>>) -> NexusResult<()> {
    sftp.answer_prompt(request_id, answers)
}

#[tauri::command]
pub fn connections_list(sftp: State<'_, Arc<SftpManager>>) -> NexusResult<Vec<ConnectionState>> {
    sftp.list()
}

/// `secret` is a password or key passphrase. It goes to Windows Credential
/// Manager (only when `profile.rememberSecret`), never to the database.
#[tauri::command]
pub fn connection_save(sftp: State<'_, Arc<SftpManager>>, profile: ConnectionProfile, secret: Option<String>) -> NexusResult<ConnectionProfile> {
    sftp.save(profile, secret)
}

#[tauri::command]
pub fn connection_delete(sftp: State<'_, Arc<SftpManager>>, id: i64) -> NexusResult<()> {
    sftp.delete(id)
}

#[tauri::command]
pub async fn connection_test(sftp: State<'_, Arc<SftpManager>>, profile: ConnectionProfile, secret: Option<String>) -> NexusResult<TestReport> {
    Ok(sftp.test(profile, secret).await)
}

#[tauri::command]
pub async fn connection_connect(sftp: State<'_, Arc<SftpManager>>, id: i64, secret: Option<String>, remember: bool) -> NexusResult<ConnectOutcome> {
    sftp.connect(id, secret, remember).await
}

/// Cloud services this build can sign in to.
#[tauri::command]
pub fn cloud_services() -> Vec<&'static str> {
    crate::cloud::SERVICES.iter().filter(|s| s.offered().is_ok()).map(|s| s.protocol).collect()
}

/// Sign in to a saved cloud connection in the user's browser, then connect.
#[tauri::command]
pub async fn connection_sign_in(app: tauri::AppHandle, sftp: State<'_, Arc<SftpManager>>, id: i64) -> NexusResult<ConnectOutcome> {
    let service = sftp.cloud_service(id)?;
    service.offered()?;
    let open = move |url: &str| app.opener().open_url(url, None::<&str>).map_err(|_| NexusError::new(ErrorKind::Internal, "Windows could not open your browser.").op("sign_in"));
    sftp.sign_in(id, (service.app)(), Box::new(open)).await
}

#[tauri::command]
pub fn connection_sign_in_cancel(sftp: State<'_, Arc<SftpManager>>, id: i64) {
    sftp.cancel_sign_in(id)
}

#[tauri::command]
pub fn connection_disconnect(sftp: State<'_, Arc<SftpManager>>, id: i64) {
    sftp.disconnect(id)
}

#[tauri::command]
pub fn host_key_trust(sftp: State<'_, Arc<SftpManager>>, host: String, port: u16, fingerprint: String) -> NexusResult<()> {
    sftp.trust_host_key(&host, port, &fingerprint)
}

#[tauri::command]
pub fn host_key_forget(sftp: State<'_, Arc<SftpManager>>, host: String, port: u16) -> NexusResult<usize> {
    sftp.forget_host_keys(&host, port)
}

// ---- Storage analyzer ------------------------------------------------------

use crate::analyzer::{Analyzer, Category, CategoryTotal, DuplicateReport, FileItem, ScanProgress, TreeNode};
type AnalyzerState<'a> = State<'a, std::sync::Arc<Analyzer>>;

/// Work over a whole analysis (up to millions of entries) runs off the main
/// thread, so the window stays responsive.
async fn off_main<T: Send + 'static>(f: impl FnOnce() -> NexusResult<T> + Send + 'static) -> NexusResult<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| NexusError::new(ErrorKind::Internal, "The analysis query stopped unexpectedly.").with_detail(e.to_string()))?
}

/// Scan a folder. Local drives and SMB shares are read directly (SMB paths are
/// checked against the share first); servers and archives through their Vfs.
#[tauri::command]
pub async fn analyzer_start(state: State<'_, AppState>, transfers: State<'_, crate::transfer::TransferManager>, analyzer: AnalyzerState<'_>, provider_id: String, path: String) -> NexusResult<u64> {
    if provider_id == LOCAL_PROVIDER_ID {
        return Ok(analyzer.start(provider_id, normalize_local_path(&path)?.to_string_lossy().into_owned()));
    }
    if provider_id.starts_with("smb:") {
        let e = state.registry.get(&provider_id)?.stat(&path).await?;
        return Ok(analyzer.start(provider_id, e.path));
    }
    let fs = transfers.vfs(&provider_id)?;
    let root = fs.normalize(&path).map_err(|e| NexusError::new(ErrorKind::InvalidPath, e.to_string()).op("analyze"))?;
    Ok(analyzer.start_vfs(provider_id, root, fs))
}

#[tauri::command]
pub fn analyzer_progress(analyzer: AnalyzerState<'_>, id: u64) -> NexusResult<ScanProgress> {
    analyzer.progress(id)
}

#[tauri::command]
pub fn analyzer_cancel(analyzer: AnalyzerState<'_>, id: u64) -> NexusResult<()> {
    analyzer.cancel(id)
}

#[tauri::command]
pub fn analyzer_close(analyzer: AnalyzerState<'_>, id: u64) {
    analyzer.close(id)
}

#[tauri::command]
pub async fn analyzer_tree(analyzer: AnalyzerState<'_>, id: u64, node: u32, depth: u32, max_children: usize) -> NexusResult<TreeNode> {
    let a = analyzer.inner().clone();
    off_main(move || a.tree(id, node, depth, max_children)).await
}

#[tauri::command]
pub async fn analyzer_largest(analyzer: AnalyzerState<'_>, id: u64, limit: usize, category: Option<Category>) -> NexusResult<Vec<FileItem>> {
    let a = analyzer.inner().clone();
    off_main(move || a.largest_files(id, limit, category)).await
}

#[tauri::command]
pub async fn analyzer_categories(analyzer: AnalyzerState<'_>, id: u64) -> NexusResult<Vec<CategoryTotal>> {
    let a = analyzer.inner().clone();
    off_main(move || a.categories(id)).await
}

#[tauri::command]
pub fn analyzer_duplicates_start(analyzer: AnalyzerState<'_>, id: u64, min_size: u64) -> NexusResult<()> {
    analyzer.start_duplicates(id, min_size)
}

#[tauri::command]
pub fn analyzer_duplicates_cancel(analyzer: AnalyzerState<'_>, id: u64) -> NexusResult<()> {
    analyzer.cancel_duplicates(id)
}

#[tauri::command]
pub async fn analyzer_duplicates(analyzer: AnalyzerState<'_>, id: u64) -> NexusResult<DuplicateReport> {
    let a = analyzer.inner().clone();
    off_main(move || a.duplicates(id)).await
}

// ---- ZIP archives ----------------------------------------------------------

#[tauri::command]
pub async fn archive_open(archives: State<'_, std::sync::Arc<crate::archive::ArchiveManager>>, provider_id: String, path: String, password: Option<String>) -> NexusResult<crate::archive::ArchiveInfo> {
    archives.open(&provider_id, &path, password.filter(|p| !p.is_empty()).map(zeroize::Zeroizing::new)).await
}

/// Enter the password of an open archive. It's checked against one of its
/// encrypted files and kept in memory until the archive closes.
#[tauri::command]
pub async fn archive_unlock(archives: State<'_, std::sync::Arc<crate::archive::ArchiveManager>>, provider_id: String, password: String) -> NexusResult<crate::archive::ArchiveInfo> {
    let a = archives.inner().clone();
    let password = zeroize::Zeroizing::new(password);
    off_main(move || a.unlock(&provider_id, password)).await
}

#[tauri::command]
pub fn archive_lock(archives: State<'_, std::sync::Arc<crate::archive::ArchiveManager>>, provider_id: String) -> NexusResult<crate::archive::ArchiveInfo> {
    archives.lock(&provider_id)
}

#[tauri::command]
pub fn archives_list(archives: State<'_, std::sync::Arc<crate::archive::ArchiveManager>>) -> Vec<crate::archive::ArchiveInfo> {
    archives.list()
}

// ---- Previews --------------------------------------------------------------

#[tauri::command]
pub async fn preview_file(transfers: State<'_, crate::transfer::TransferManager>, token: State<'_, crate::media::MediaToken>, provider_id: String, path: String, sheet: Option<String>) -> NexusResult<crate::preview::Preview> {
    let fs = transfers.vfs(&provider_id)?;
    let path = fs.normalize(&path).map_err(|e| NexusError::new(ErrorKind::InvalidPath, e.to_string()).op("preview"))?;
    if is_online_only(&provider_id, &path) {
        return Ok(crate::preview::Preview::Unsupported { reason: "This file is stored online only. NEXUS doesn't preview it, because reading it would download it.".into() });
    }
    if let Some((media, mime)) = crate::media::media_kind(&crate::media::ext_of(&path)) {
        let url = crate::media::url(&token.0, &provider_id, &path);
        return Ok(crate::preview::Preview::Media { media: media.into(), mime: mime.into(), url });
    }
    off_main(move || crate::preview::preview_sheet(fs.as_ref(), &path, sheet.as_deref())).await
}

#[tauri::command]
pub async fn analyzer_forget(analyzer: AnalyzerState<'_>, id: u64, paths: Vec<String>) -> NexusResult<u32> {
    let a = analyzer.inner().clone();
    off_main(move || a.forget(id, &paths)).await
}

#[tauri::command]
pub async fn analyzer_renamed(analyzer: AnalyzerState<'_>, id: u64, path: String, new_name: String) -> NexusResult<()> {
    let a = analyzer.inner().clone();
    off_main(move || a.renamed(id, &path, &new_name)).await
}

// ---- Icons and thumbnails --------------------------------------------------

/// Windows shell icon for an entry, as PNG bytes (empty if there is none).
#[tauri::command]
pub async fn system_icon(provider_id: String, path: String, is_dir: bool, size: u32) -> NexusResult<tauri::ipc::Response> {
    let local = provider_id == "local";
    let real = local || provider_id.starts_with("smb:");
    let key = crate::shell_icon::key_for(&path, is_dir, real, local);
    let png = off_main(move || Ok(crate::shell_icon::icon(key, crate::shell_icon::IconSize::from_px(size)))).await?;
    Ok(tauri::ipc::Response::new(png.unwrap_or_default()))
}

/// The bytes of an image file (for thumbnails, decoded and shrunk in the view).
#[tauri::command]
pub async fn read_image(transfers: State<'_, crate::transfer::TransferManager>, provider_id: String, path: String) -> NexusResult<tauri::ipc::Response> {
    let fs = transfers.vfs(&provider_id)?;
    let path = fs.normalize(&path).map_err(|e| NexusError::new(ErrorKind::InvalidPath, e.to_string()).op("thumbnail"))?;
    if is_online_only(&provider_id, &path) {
        return Err(NexusError::new(ErrorKind::Unsupported, "Stored online only; no thumbnail, so it isn't downloaded.").op("thumbnail"));
    }
    let bytes = off_main(move || crate::preview::image_bytes(fs.as_ref(), &path)).await?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// True for a cloud placeholder on this PC or a share (reading it would download it).
fn is_online_only(provider_id: &str, path: &str) -> bool {
    (provider_id == "local" || provider_id.starts_with("smb:"))
        && std::fs::symlink_metadata(path).map(|m| crate::providers::local::online_only(&m)).unwrap_or(false)
}

// ---- Automation ------------------------------------------------------------

#[tauri::command]
pub fn automation_list(store: StoreState<'_>) -> NexusResult<Vec<crate::automation::Rule>> {
    store.list_rules()
}

#[tauri::command]
pub fn automation_save(store: StoreState<'_>, rule: crate::automation::Rule) -> NexusResult<crate::automation::Rule> {
    store.save_rule(&rule)
}

#[tauri::command]
pub fn automation_delete(store: StoreState<'_>, id: i64) -> NexusResult<()> {
    store.delete_rule(id)
}

/// Which files a rule would take now (nothing is changed).
#[tauri::command]
pub async fn automation_preview(transfers: State<'_, crate::transfer::TransferManager>, rule: crate::automation::Rule) -> NexusResult<crate::automation::Plan> {
    let fs = transfers.vfs(&rule.source_provider)?;
    let dst = transfers.vfs(&rule.dest_provider)?;
    off_main(move || crate::automation::preview(fs.as_ref(), dst.as_ref(), &rule, crate::transfer::vfs::ms(std::time::SystemTime::now()).unwrap_or(0))).await
}

#[tauri::command]
pub async fn automation_run(store: StoreState<'_>, transfers: State<'_, crate::transfer::TransferManager>, id: i64) -> NexusResult<crate::automation::RunResult> {
    let store = store.inner().clone();
    let transfers = transfers.inner().clone();
    off_main(move || {
        let rule = store.list_rules()?.into_iter().find(|r| r.id == id).ok_or_else(|| NexusError::new(ErrorKind::NotFound, "That rule no longer exists.").op("automation"))?;
        crate::automation::run_and_record(&store, &transfers, &rule)
    })
    .await
}

// ---- Checksums -------------------------------------------------------------

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ChecksumProgress<'a> {
    token: &'a str,
    read: u64,
    total: u64,
}

/// Hash a file from any provider. Progress goes out as `checksum://progress`
/// events tagged with the caller's token; `checksum_cancel(token)` stops it.
#[tauri::command]
pub async fn checksum_file(
    app: tauri::AppHandle,
    transfers: State<'_, crate::transfer::TransferManager>,
    jobs: State<'_, Arc<crate::checksum::Checksums>>,
    provider_id: String,
    path: String,
    algos: Vec<crate::checksum::Algo>,
    token: String,
) -> NexusResult<crate::checksum::ChecksumResult> {
    use tauri::Emitter;
    if token.is_empty() || token.len() > 64 {
        return Err(NexusError::new(ErrorKind::Internal, "Invalid checksum request.").op("checksum"));
    }
    let fs = transfers.vfs(&provider_id)?;
    let path = fs.normalize(&path).map_err(|e| NexusError::new(ErrorKind::InvalidPath, e.to_string()).op("checksum"))?;
    if is_online_only(&provider_id, &path) {
        return Err(NexusError::new(ErrorKind::Unsupported, "This file is stored online only. NEXUS doesn't read it, because that would download it. Make it available offline first (right-click in Explorer → Always keep on this device).").op("checksum"));
    }
    let jobs = jobs.inner().clone();
    let cancel = jobs.begin(&token);
    let result = off_main({
        let jobs = jobs.clone();
        let token = token.clone();
        move || {
            let r = crate::checksum::compute(fs.as_ref(), &path, &algos, &cancel, |read, total| {
                let _ = app.emit("checksum://progress", ChecksumProgress { token: &token, read, total });
            });
            jobs.end(&token);
            r
        }
    })
    .await;
    jobs.end(&token);
    result
}

#[tauri::command]
pub fn checksum_cancel(jobs: State<'_, Arc<crate::checksum::Checksums>>, token: String) {
    jobs.cancel(&token);
}

// ---- Space and permissions -----------------------------------------------------

/// The real Windows path of an item on this PC or an SMB share.
async fn windows_path(state: &AppState, provider_id: &str, path: &str) -> NexusResult<String> {
    if provider_id == LOCAL_PROVIDER_ID {
        Ok(normalize_local_path(path)?.to_string_lossy().into_owned())
    } else if provider_id.starts_with("smb:") {
        Ok(state.registry.get(provider_id)?.stat(path).await?.path)
    } else {
        Err(NexusError::new(ErrorKind::Unsupported, "Windows permissions and attributes apply to this PC and SMB shares.").op("permissions"))
    }
}

#[tauri::command]
pub async fn win_permissions(state: State<'_, AppState>, provider_id: String, path: String) -> NexusResult<crate::win_security::WinPermissions> {
    let p = windows_path(&state, &provider_id, &path).await?;
    off_main(move || crate::win_security::permissions(&p)).await
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WinAttributes {
    readonly: bool,
    hidden: bool,
}

#[tauri::command]
pub async fn set_win_attributes(state: State<'_, AppState>, provider_id: String, path: String, readonly: Option<bool>, hidden: Option<bool>) -> NexusResult<WinAttributes> {
    let p = windows_path(&state, &provider_id, &path).await?;
    off_main(move || crate::win_security::set_attributes(&p, readonly, hidden).map(|(readonly, hidden)| WinAttributes { readonly, hidden })).await
}

#[tauri::command]
pub async fn provider_space(state: State<'_, AppState>, provider_id: String, path: String) -> NexusResult<Option<crate::providers::Space>> {
    state.registry.get(&provider_id)?.space(&path).await
}

#[tauri::command]
pub async fn unix_permissions(state: State<'_, AppState>, provider_id: String, path: String) -> NexusResult<Option<crate::providers::UnixPermissions>> {
    state.registry.get(&provider_id)?.unix_permissions(&path).await
}

#[tauri::command]
pub async fn set_unix_mode(state: State<'_, AppState>, provider_id: String, path: String, mode: u32) -> NexusResult<crate::providers::UnixPermissions> {
    state.registry.get(&provider_id)?.set_unix_mode(&path, mode).await
}

// ---- Folder monitoring -------------------------------------------------------

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchStarted {
    id: u64,
    mode: crate::watch::WatchMode,
}

#[tauri::command]
pub async fn watch_start(transfers: State<'_, crate::transfer::TransferManager>, watch: State<'_, Arc<crate::watch::WatchManager>>, provider_id: String, path: String) -> NexusResult<WatchStarted> {
    let fs = transfers.vfs(&provider_id)?;
    let w = watch.inner().clone();
    off_main(move || w.start(&provider_id, fs, &path).map(|(id, mode)| WatchStarted { id, mode })).await
}

#[tauri::command]
pub fn watch_stop(watch: State<'_, Arc<crate::watch::WatchManager>>, id: u64) {
    watch.stop(id)
}

// ---- Folder comparison -------------------------------------------------------

type CompareState<'a> = State<'a, Arc<crate::compare::CompareManager>>;

#[tauri::command]
pub async fn compare_start(
    transfers: State<'_, crate::transfer::TransferManager>,
    compare: CompareState<'_>,
    left_provider: String,
    left_path: String,
    right_provider: String,
    right_path: String,
    options: crate::compare::CompareOptions,
) -> NexusResult<u64> {
    let (l, r) = (transfers.vfs(&left_provider)?, transfers.vfs(&right_provider)?);
    let c = compare.inner().clone();
    off_main(move || c.start(l, left_path, r, right_path, options)).await
}

#[tauri::command]
pub async fn compare_update(compare: CompareState<'_>, id: u64, from: usize) -> NexusResult<crate::compare::CompareUpdate> {
    let c = compare.inner().clone();
    off_main(move || c.update(id, from)).await
}

#[tauri::command]
pub fn compare_cancel(compare: CompareState<'_>, id: u64) -> NexusResult<()> {
    compare.cancel(id)
}

#[tauri::command]
pub fn compare_close(compare: CompareState<'_>, id: u64) {
    compare.close(id)
}

// ---- Search ----------------------------------------------------------------

type SearchState<'a> = State<'a, Arc<crate::search::SearchManager>>;

#[tauri::command]
pub async fn search_start(transfers: State<'_, crate::transfer::TransferManager>, search: SearchState<'_>, provider_id: String, path: String, options: crate::search::SearchOptions) -> NexusResult<u64> {
    let fs = transfers.vfs(&provider_id)?;
    let s = search.inner().clone();
    off_main(move || s.start(fs, path, options)).await
}

#[tauri::command]
pub async fn search_update(search: SearchState<'_>, id: u64, from: usize) -> NexusResult<crate::search::SearchUpdate> {
    let s = search.inner().clone();
    off_main(move || s.update(id, from)).await
}

#[tauri::command]
pub fn search_cancel(search: SearchState<'_>, id: u64) -> NexusResult<()> {
    search.cancel(id)
}

#[tauri::command]
pub fn search_close(search: SearchState<'_>, id: u64) {
    search.close(id)
}

#[tauri::command]
pub fn search_forget(search: SearchState<'_>, id: u64, paths: Vec<String>) -> NexusResult<()> {
    search.forget(id, &paths)
}
