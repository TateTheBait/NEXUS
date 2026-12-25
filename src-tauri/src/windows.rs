//! Tab windows: a tab dragged out of the main window runs in its own native
//! window (label `tab-<n>`), loading the app with `?tab=<payload>`. The main
//! window stays the control panel; tabs come back through `tab://dock` events.
//!
//! The payload is opaque JSON produced by the frontend (component + params +
//! title); it never holds secrets, only a provider id and a path.

use crate::error::{ErrorKind, NexusError, NexusResult};
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder, Window};

static NEXT: AtomicU64 = AtomicU64::new(1);
const MAX_PAYLOAD: usize = 16 * 1024;

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn check(payload: &str) -> NexusResult<()> {
    if payload.len() > MAX_PAYLOAD || serde_json::from_str::<serde_json::Value>(payload).is_err() {
        return Err(NexusError::new(ErrorKind::Internal, "This tab could not be moved.").op("move_tab"));
    }
    Ok(())
}

/// Open a tab in a new window. Async: creating a window from a synchronous
/// command can deadlock on Windows.
#[tauri::command]
pub async fn open_tab_window(app: AppHandle, payload: String, title: String, x: Option<f64>, y: Option<f64>, width: Option<f64>, height: Option<f64>) -> NexusResult<String> {
    check(&payload)?;
    let label = format!("tab-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let url = WebviewUrl::App(format!("index.html?tab={}", percent_encode(&payload)).into());
    let mut b = WebviewWindowBuilder::new(&app, &label, url)
        .zoom_hotkeys_enabled(true)
        .title(format!("{title} — NEXUS"))
        .decorations(false)
        .inner_size(width.unwrap_or(900.0).clamp(480.0, 3000.0), height.unwrap_or(620.0).clamp(320.0, 2000.0))
        .min_inner_size(480.0, 320.0)
        .background_color(tauri::window::Color(15, 17, 20, 255))
        // HTML5 drag and drop inside the page (file panes, docking back) instead of OS file drops.
        .disable_drag_drop_handler();
    if let (Some(x), Some(y)) = (x, y) {
        b = b.position(x, y);
    }
    let w = b.build().map_err(|e| NexusError::new(ErrorKind::Internal, "Windows could not open a new window for this tab.").with_detail(e.to_string()).op("move_tab"))?;
    crate::drag::accept_drops(&w, app.state::<std::sync::Arc<crate::drag::Drops>>().inner().clone());
    Ok(label)
}

/// Send a tab (or a location to open) to the main window. With `close_source`,
/// the calling tab window closes once the main window has it.
#[tauri::command]
pub async fn send_to_main(app: AppHandle, window: Window, payload: String, close_source: bool) -> NexusResult<()> {
    check(&payload)?;
    let main = app.get_webview_window("main").ok_or_else(|| NexusError::new(ErrorKind::Unavailable, "The main NEXUS window is not open.").op("move_tab"))?;
    app.emit_to("main", "tab://dock", payload).map_err(|e| NexusError::new(ErrorKind::Internal, "The tab could not be moved back.").with_detail(e.to_string()))?;
    let _ = main.unminimize();
    let _ = main.set_focus();
    if close_source && window.label() != "main" {
        let _ = window.close();
    }
    Ok(())
}

/// Main window: a tab window's handle was dropped here; ask that window to dock.
#[tauri::command]
pub async fn request_dock(app: AppHandle, label: String) -> NexusResult<()> {
    if !label.starts_with("tab-") {
        return Err(NexusError::new(ErrorKind::InvalidPath, "Not a NEXUS tab window.").op("move_tab"));
    }
    app.emit_to(label.as_str(), "tab://request-dock", ()).map_err(|e| NexusError::new(ErrorKind::Internal, "The tab could not be moved back.").with_detail(e.to_string()))
}

#[cfg(test)]
mod tests {
    /// Tab windows listen for close requests (to end their analysis), and Tauri then
    /// finishes the close from the page with `destroy()`. Without this permission
    /// the window can't be closed or docked back.
    #[test]
    fn windows_may_finish_closing_themselves() {
        let caps: serde_json::Value = serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        let perms: Vec<&str> = caps["permissions"].as_array().unwrap().iter().filter_map(|p| p.as_str()).collect();
        assert!(perms.contains(&"core:window:allow-destroy"));
        assert!(perms.contains(&"core:window:allow-close"));
        let windows: Vec<&str> = caps["windows"].as_array().unwrap().iter().filter_map(|p| p.as_str()).collect();
        assert!(windows.contains(&"tab-*"));
    }

    #[test]
    fn encodes_query_safely() {
        assert_eq!(super::percent_encode(r#"{"a":"C:\\x y&z"}"#), "%7B%22a%22%3A%22C%3A%5C%5Cx%20y%26z%22%7D");
        assert!(super::check("{}").is_ok());
        assert!(super::check("not json").is_err());
    }
}
