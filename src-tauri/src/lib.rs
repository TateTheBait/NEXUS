pub mod automation;
pub mod checksum;
pub mod clipboard;
pub mod commands;
pub mod db;
pub mod error;
pub mod instance;
pub mod ops;
pub mod path_safety;
pub mod providers;
pub mod analyzer;
pub mod archive;
pub mod preview;
pub mod shell_icon;
pub mod search;
pub mod compare;
pub mod watch;
pub mod win_security;
pub mod media;
pub mod edit;
pub mod office;
pub mod sftp;
pub mod smb;
pub mod server;
mod webdav;
mod ftp;
mod cloud;
mod dropbox;
mod google_drive;
#[cfg(all(test, windows))]
mod live_tests;
mod oauth;
mod onedrive;
mod s3;
mod web;
pub mod drag;
pub mod recycle_bin;
pub mod rename;
pub mod transfer;
pub mod undo;
pub mod update;
pub mod vault;
pub mod windows;
pub mod volumes;

use providers::{local::LocalProvider, ProviderRegistry};
use std::sync::Arc;

pub fn build_registry() -> Arc<ProviderRegistry> {
    let registry = ProviderRegistry::default();
    registry.register(Arc::new(LocalProvider));
    Arc::new(registry)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let Some(instance) = instance::claim("com.nexus.workstation.running") else { return };
    let registry = build_registry();
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(commands::AppState { registry: registry.clone() })
        .manage(media::MediaToken::new())
        .manage(std::sync::Arc::new(checksum::Checksums::default()))
        // PDF / video / audio previews stream through here (see media.rs).
        .register_asynchronous_uri_scheme_protocol(media::SCHEME, |ctx, request, responder| {
            use tauri::Manager;
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let token = app.state::<media::MediaToken>().0.clone();
                let transfers = app.state::<transfer::TransferManager>();
                responder.respond(media::handle(&token, &request, |id| transfers.vfs(id).ok()));
            });
        })
        // Tab windows can't do anything without the main window: closing it closes them too (and so the app).
        .on_window_event(|window, event| {
            use tauri::Manager;
            if window.label() == "main" && matches!(event, tauri::WindowEvent::Destroyed) {
                for (label, w) in window.app_handle().webview_windows() {
                    if label.starts_with("tab-") {
                        let _ = w.destroy();
                    }
                }
            }
        })
        .setup(move |app| {
            use tauri::{Emitter, Manager};
            let first = app.handle().clone();
            instance.on_second_start(move || {
                if let Some(w) = first.get_webview_window("main") {
                    let _ = w.unminimize();
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            });
            let drops = Arc::new(drag::Drops::default());
            app.manage(drops.clone());
            if let Some(w) = app.get_webview_window("main") {
                drag::accept_drops(&w, drops);
            }
            let store = match app.path().app_data_dir() {
                Ok(dir) => db::Store::open(&dir.join("nexus.db")).unwrap_or_else(|e| {
                    eprintln!("NEXUS: settings database unavailable, using temporary storage: {e} {:?}", e.detail);
                    db::Store::in_memory()
                }),
                Err(_) => db::Store::in_memory(),
            };
            let _ = store.seed_default_bookmarks(&commands::default_bookmarks());
            let store = Arc::new(store);
            let sftp = Arc::new(sftp::SftpManager::new(store.clone(), registry.clone()));
            archive::ArchiveManager::clean_stale_cache();
            let archives = Arc::new(archive::ArchiveManager::new(registry.clone()));
            app.manage(archives.clone());
            app.manage(store);
            app.manage(sftp.clone());

            // Connection states reach the sidebar as they change; dropped sessions reconnect by themselves.
            let conn_app = app.handle().clone();
            sftp.on_change(Arc::new(move || {
                let _ = conn_app.emit("connections://changed", ());
            }));
            let prompt_app = app.handle().clone();
            sftp.on_prompt(Arc::new(move |req| {
                let _ = prompt_app.emit("connections://prompt", req);
            }));
            let watch = sftp.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    watch.reconnect_dropped().await;
                }
            });

            let handle = app.handle().clone();
            // Finished jobs go to the transfer history. Job ids restart each run, so the key includes the run.
            let history = app.state::<Arc<db::Store>>().inner().clone();
            let run = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
            let emitter: transfer::Emitter = Arc::new(move |snap| {
                if snap.status.is_finished() {
                    if let Err(e) = history.record_transfer(&format!("{run}-{}", snap.id), snap) {
                        eprintln!("NEXUS: transfer history not saved: {}", e.message);
                    }
                }
                let _ = handle.emit("transfer://update", snap);
            });
            let resolver: transfer::Resolver = Arc::new(move |id: &str| -> error::NexusResult<Arc<dyn transfer::vfs::Vfs>> {
                if id == providers::local::LOCAL_PROVIDER_ID {
                    Ok(Arc::new(transfer::vfs::LocalFs))
                } else if id.starts_with("archive:") {
                    archives.vfs(id)
                } else {
                    sftp.vfs(id)
                }
            });
            let edit_resolver = resolver.clone();
            let transfers = transfer::TransferManager::new(emitter, 2, resolver);
            if let Some(mode) = app.state::<Arc<db::Store>>().get_setting(commands::VERIFY_MODE).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()) {
                transfers.set_verify_mode(mode);
            }
            if let Some(limit) = app.state::<Arc<db::Store>>().get_setting(commands::SPEED_LIMIT).ok().flatten().and_then(|s| s.parse().ok()) {
                transfers.set_speed_limit(limit);
            }
            let undo_app = app.handle().clone();
            transfers.undo_log().on_change(move |state| {
                let _ = undo_app.emit("undo://changed", state);
            });
            app.manage(transfers.clone());

            // Folder rules run on their schedule while NEXUS is open.
            let (rules_store, rules_app) = (app.state::<Arc<db::Store>>().inner().clone(), app.handle().clone());
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    let (s, t) = (rules_store.clone(), transfers.clone());
                    let ran = tauri::async_runtime::spawn_blocking(move || automation::run_due(&s, &t)).await.unwrap_or(0);
                    if ran > 0 {
                        let _ = rules_app.emit("automation://ran", ran);
                    }
                }
            });
            let handle = app.handle().clone();
            let edit_emit: edit::EditEmitter = Arc::new(move |s| {
                let _ = handle.emit("edit://update", s);
            });
            // Not in %TEMP%: Windows may clean that up, and these can hold edits that were never uploaded.
            let old = std::env::temp_dir().join("nexus-edit");
            let edits = app.path().app_local_data_dir().map(|d| d.join("edit")).unwrap_or_else(|_| old.clone());
            if !edits.exists() && old.exists() {
                let _ = edits.parent().map(std::fs::create_dir_all);
                let _ = std::fs::rename(&old, &edits);
            }
            app.manage(edit::EditManager::new(edits, edit_emit, edit_resolver));

            let handle = app.handle().clone();
            let progress: analyzer::ProgressEmitter = Arc::new(move |p| {
                let _ = handle.emit("analyzer://progress", p);
            });
            app.manage(Arc::new(analyzer::Analyzer::new(progress)));
            app.manage(Arc::new(search::SearchManager::new()));
            app.manage(Arc::new(compare::CompareManager::new()));
            // Folder monitoring: a pane's folder changed (by NEXUS or anything else).
            let watch_app = app.handle().clone();
            app.manage(Arc::new(watch::WatchManager::new(Arc::new(move |id| {
                let _ = watch_app.emit("folder://changed", id);
            }))));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            windows::open_tab_window,
            drag::drag_out,
            drag::dropped_files,
            commands::undo_state,
            commands::undo_last,
            commands::redo_last,
            commands::archive_open,
            commands::archives_list,
            commands::preview_file,
            commands::system_icon,
            commands::read_image,
            commands::connection_prompt_answer,
            commands::win_permissions,
            commands::set_win_attributes,
            commands::provider_space,
            commands::unix_permissions,
            commands::set_unix_mode,
            commands::watch_start,
            commands::watch_stop,
            commands::compare_start,
            commands::compare_update,
            commands::compare_cancel,
            commands::compare_close,
            commands::search_start,
            commands::search_update,
            commands::search_cancel,
            commands::search_close,
            commands::search_forget,
            commands::analyzer_forget,
            commands::analyzer_renamed,
            windows::send_to_main,
            windows::request_dock,
            commands::analyzer_start,
            commands::analyzer_progress,
            commands::analyzer_cancel,
            commands::analyzer_close,
            commands::analyzer_tree,
            commands::analyzer_largest,
            commands::analyzer_categories,
            commands::analyzer_duplicates_start,
            commands::analyzer_duplicates_cancel,
            commands::analyzer_duplicates,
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
            commands::rename_many,
            commands::delete_entries,
            commands::transfer_start,
            commands::transfer_list,
            commands::transfer_cancel,
            commands::transfer_pause,
            commands::transfer_resolve_conflict,
            commands::transfer_retry,
            commands::transfer_reorder,
            commands::transfer_speed_limit,
            commands::transfer_set_speed_limit,
            commands::transfer_clear_finished,
            commands::clipboard_write_files,
            commands::clipboard_read_files,
            commands::clipboard_clear,
            commands::transfer_verify_mode,
            commands::transfer_set_verify_mode,
            commands::bookmarks_list,
            commands::transfer_history,
            commands::editors_list,
            commands::editor_add,
            commands::editor_remove,
            commands::editor_set_default,
            commands::file_open,
            commands::open_vscode_website,
            commands::edit_sessions,
            commands::edit_upload_now,
            commands::edit_resolve,
            commands::edit_close,
            commands::transfer_history_clear,
            commands::automation_list,
            commands::automation_save,
            commands::automation_delete,
            commands::automation_preview,
            commands::automation_run,
            commands::archive_unlock,
            commands::archive_lock,
            commands::checksum_file,
            commands::checksum_cancel,
            commands::app_info,
            commands::update_check,
            commands::update_open_page,
            commands::saved_searches_list,
            commands::saved_search_add,
            commands::saved_search_delete,
            commands::layouts_list,
            commands::layout_get,
            commands::layout_save,
            commands::layout_delete,
            commands::bookmark_add,
            commands::bookmark_remove,
            commands::bookmark_rename,
            commands::bookmark_move,
            commands::bookmarks_restore_defaults,
            commands::storage_status,
            commands::connections_list,
            commands::connection_save,
            commands::connection_delete,
            commands::connection_test,
            commands::cloud_services,
            commands::connection_sign_in,
            commands::connection_sign_in_cancel,
            commands::connection_connect,
            commands::connection_disconnect,
            commands::host_key_trust,
            commands::host_key_forget,
        ])
        .run(tauri::generate_context!())
        .expect("error while running NEXUS");
}
