pub mod commands;
pub mod error;
pub mod path_safety;
pub mod providers;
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
        .invoke_handler(tauri::generate_handler![
            commands::list_providers,
            commands::list_volumes,
            commands::list_directory,
            commands::stat_entry,
            commands::get_capabilities,
            commands::known_folders,
            commands::open_with_system,
            commands::reveal_in_explorer,
        ])
        .run(tauri::generate_context!())
        .expect("error while running NEXUS");
}
