pub mod commands;
pub mod db;
pub mod error;
pub mod ops;
pub mod path_safety;
pub mod providers;
pub mod transfer;
pub mod volumes;

use providers::{local::LocalProvider, ProviderRegistry};
use std::sync::Arc;

pub fn build_registry() -> ProviderRegistry {
    let mut registry = ProviderRegistry::default();
    registry.register(Arc::new(LocalProvider));
    registry
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(commands::AppState { registry: build_registry() })
        .setup(|app| {
            use tauri::{Emitter, Manager};
            let handle = app.handle().clone();
            let emitter: transfer::Emitter = std::sync::Arc::new(move |snap| {
                let _ = handle.emit("transfer://update", snap);
            });
            app.manage(transfer::TransferManager::new(emitter, 2));

            let store = match app.path().app_data_dir() {
                Ok(dir) => db::Store::open(&dir.join("nexus.db")).unwrap_or_else(|e| {
                    eprintln!("NEXUS: settings database unavailable, using temporary storage: {e} {:?}", e.detail);
                    db::Store::in_memory()
                }),
                Err(_) => db::Store::in_memory(),
            };
            let _ = store.seed_default_bookmarks(&commands::default_bookmarks());
            app.manage(store);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_providers,
            commands::list_volumes,
            commands::list_directory,
            commands::stat_entry,
            commands::get_capabilities,
            commands::known_folders,
            commands::open_with_system,
            commands::reveal_in_explorer,
            commands::create_folder,
            commands::rename_entry,
            commands::delete_entries,
            commands::transfer_start,
            commands::transfer_list,
            commands::transfer_cancel,
            commands::transfer_pause,
            commands::transfer_resolve_conflict,
            commands::transfer_retry,
            commands::transfer_clear_finished,
            commands::bookmarks_list,
            commands::bookmark_add,
            commands::bookmark_remove,
            commands::bookmark_rename,
            commands::bookmark_move,
            commands::bookmarks_restore_defaults,
            commands::storage_status,
        ])
        .run(tauri::generate_context!())
        .expect("error while running NEXUS");
}
