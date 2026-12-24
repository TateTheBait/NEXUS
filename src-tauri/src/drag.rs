//! Dragging files between NEXUS and other programs.
//!
//! Out: Windows' own drag is started with the shell's data object for the files, the same
//! one Explorer uses, so every program that takes files from Explorer takes them from NEXUS.
//! NEXUS never deletes anything afterwards, whatever the target reports: a program that
//! moves files does that itself.
//!
//! In: a page can't see where a dropped file is. It hands the dropped files to its host
//! (`postMessageWithAdditionalObjects`), and WebView2 tells the host their paths. The page
//! then asks for them by the id it sent along.

use crate::error::{ErrorKind, NexusError, NexusResult};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{Manager, State, WebviewWindow};
use tokio::sync::Notify;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Dropped {
    pub paths: Vec<String>,
    /// Dropped things that aren't files on a drive (a picture from a web page, a mail attachment).
    pub without_path: u32,
}

#[derive(Default)]
pub struct Drops {
    waiting: Mutex<HashMap<String, Dropped>>,
    arrived: Notify,
}

impl Drops {
    fn put(&self, id: String, d: Dropped) {
        let mut w = self.waiting.lock().unwrap();
        if w.len() >= 16 {
            w.clear(); // never asked for: the page was reloaded meanwhile
        }
        w.insert(id, d);
        drop(w);
        self.arrived.notify_waiters();
    }

    async fn take(&self, id: &str) -> Option<Dropped> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let arrived = self.arrived.notified();
                tokio::pin!(arrived);
                // Listen first, so a drop arriving between the look and the wait isn't missed.
                arrived.as_mut().enable();
                if let Some(d) = self.waiting.lock().unwrap().remove(id) {
                    return d;
                }
                arrived.await;
            }
        })
        .await
        .ok()
    }
}

/// `{"nexusDrop":"<id>"}`; every other message belongs to someone else.
fn drop_id(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let id = v.get("nexusDrop")?.as_str()?;
    (!id.is_empty() && id.len() <= 64).then(|| id.to_string())
}

/// Paths of the files a page was handed with message `id`.
#[tauri::command]
pub async fn dropped_files(drops: State<'_, Arc<Drops>>, id: String) -> NexusResult<Dropped> {
    drops.take(&id).await.ok_or_else(|| NexusError::new(ErrorKind::Unavailable, "Windows didn't say where the dropped files are.").op("drop").hint("Copy them there and paste them here instead."))
}

/// Drag files to any program. Returns when they are dropped or the drag is cancelled.
#[tauri::command]
pub async fn drag_out(window: WebviewWindow, paths: Vec<String>) -> NexusResult<()> {
    crate::clipboard::check(&paths)?;
    // Looking the files up may wait for a drive or a share, so not on the window's thread.
    let items = crate::providers::local::run_blocking(move || win::Items::find(&paths)).await?;
    let hwnd = window.hwnd().map(|h| h.0 as isize).unwrap_or(0);
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .app_handle()
        .run_on_main_thread(move || {
            let _ = tx.send(win::drag(hwnd, items));
        })
        .map_err(|e| failed().with_detail(e.to_string()))?;
    rx.await.unwrap_or_else(|_| Err(failed()))
}

fn failed() -> NexusError {
    NexusError::new(ErrorKind::Io, "Windows couldn't start dragging these files.").op("drag")
}

/// Let a window's page find out where dropped files are.
pub fn accept_drops(window: &WebviewWindow, drops: Arc<Drops>) {
    let r = window.with_webview(move |w| {
        if let Err(e) = win::listen(&w.controller(), drops) {
            eprintln!("NEXUS: files from other programs can't be dropped here: {e}");
        }
    });
    if let Err(e) = r {
        eprintln!("NEXUS: files from other programs can't be dropped here: {e}");
    }
}

mod win {
    use super::*;
    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Controller, ICoreWebView2File, ICoreWebView2WebMessageReceivedEventArgs2};
    use webview2_com::{take_pwstr, WebMessageReceivedEventHandler};
    use windows::core::{Interface, HSTRING, PWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, IBindCtx, IDataObject, COINIT_MULTITHREADED};
    use windows::Win32::System::Ole::{IDropSource, OleInitialize, OleUninitialize, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows::Win32::UI::Shell::{BHID_DataObject, Common::ITEMIDLIST, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop, SHParseDisplayName};
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};

    /// The shell's names for some files. Plain memory, usable from any thread.
    pub struct Items(Vec<*const ITEMIDLIST>);
    unsafe impl Send for Items {}
    impl Drop for Items {
        fn drop(&mut self) {
            self.0.iter().for_each(|p| unsafe { ILFree(Some(*p)) });
        }
    }

    impl Items {
        pub fn find(paths: &[String]) -> NexusResult<Self> {
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            let mut items = Items(vec![]);
            let mut result = Ok(());
            for p in paths {
                let mut id = std::ptr::null_mut();
                if let Err(e) = unsafe { SHParseDisplayName(&HSTRING::from(p.as_str()), None::<&IBindCtx>, &mut id, 0, None) } {
                    result = Err(NexusError::new(ErrorKind::NotFound, format!("Windows can't find \"{p}\" to drag it.")).with_detail(e.message()).op("drag"));
                    break;
                }
                items.0.push(id);
            }
            if com {
                unsafe { CoUninitialize() };
            }
            result.map(|()| items)
        }

        pub fn data(&self) -> windows::core::Result<IDataObject> {
            unsafe { SHCreateShellItemArrayFromIDLists(&self.0)?.BindToHandler(None::<&IBindCtx>, &BHID_DataObject) }
        }
    }

    fn button_down() -> bool {
        unsafe {
            // Asked about the physical button; left-handed users press the other one.
            let key = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
            GetAsyncKeyState(key.0 as i32) < 0
        }
    }

    /// Runs on the window's thread; Windows keeps handling its messages meanwhile.
    pub fn drag(hwnd: isize, items: Items) -> NexusResult<()> {
        // Let go before it started: Windows would drop the files right where the mouse is.
        if !button_down() {
            return Ok(());
        }
        unsafe {
            let ole = OleInitialize(None).is_ok();
            let done = items.data().and_then(|data| {
                let hwnd = (hwnd != 0).then_some(HWND(hwnd as _));
                SHDoDragDrop(hwnd, &data, None::<&IDropSource>, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK)
            });
            if ole {
                OleUninitialize();
            }
            done.map(|_| ()).map_err(|e| failed().with_detail(e.message()))
        }
    }

    pub fn listen(controller: &ICoreWebView2Controller, drops: Arc<Drops>) -> windows::core::Result<()> {
        let handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            unsafe {
                let mut json = PWSTR::null();
                args.WebMessageAsJson(&mut json)?;
                let Some(id) = drop_id(&take_pwstr(json)) else { return Ok(()) };
                let objects = args.cast::<ICoreWebView2WebMessageReceivedEventArgs2>()?.AdditionalObjects()?;
                let mut n = 0;
                objects.Count(&mut n)?;
                let mut d = Dropped::default();
                for i in 0..n {
                    let mut path = PWSTR::null();
                    let got = objects.GetValueAtIndex(i).and_then(|o| o.cast::<ICoreWebView2File>()).and_then(|f| f.Path(&mut path));
                    match got.map(|()| take_pwstr(path)) {
                        Ok(p) if !p.is_empty() => d.paths.push(p),
                        _ => d.without_path += 1,
                    }
                }
                drops.put(id, d);
            }
            Ok(())
        }));
        let mut token = Default::default();
        unsafe { controller.CoreWebView2()?.add_WebMessageReceived(&handler, &mut token) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragged_files_are_offered_as_files() {
        use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
        use windows::Win32::System::Ole::{OleInitialize, OleUninitialize, ReleaseStgMedium};
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("sub")).unwrap();
        // Two folders at once, as from a search.
        let paths: Vec<String> = ["Résumé 📄.txt", "sub\\b.txt", "sub"].iter().map(|n| d.path().join(n).to_string_lossy().into_owned()).collect();
        std::fs::write(&paths[0], "a").unwrap();
        std::fs::write(&paths[1], "b").unwrap();
        unsafe {
            let _ = OleInitialize(None);
            {
                let data = win::Items::find(&paths).unwrap().data().unwrap();
                let format = FORMATETC { cfFormat: 15, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
                let mut medium = data.GetData(&format).unwrap();
                let got = crate::clipboard::paths_in(medium.u.hGlobal.0 as _);
                ReleaseStgMedium(&mut medium);
                let long = |p: &String| std::fs::canonicalize(p).unwrap();
                assert_eq!(got.iter().map(long).collect::<Vec<_>>(), paths.iter().map(long).collect::<Vec<_>>());
            }
            OleUninitialize();
        }
        assert!(win::Items::find(&[d.path().join("gone").to_string_lossy().into_owned()]).is_err());
    }

    #[tokio::test]
    async fn a_page_gets_the_drop_it_asked_for() {
        assert_eq!(drop_id(r#"{"nexusDrop":"a1"}"#).as_deref(), Some("a1"));
        for other in [r#""{\"cmd\":\"x\"}""#, r#"{"nexusDrop":""}"#, r#"{"nexusDrop":5}"#, "nonsense"] {
            assert_eq!(drop_id(other), None);
        }
        let drops = Arc::new(Drops::default());
        let d = Dropped { paths: vec!["C:\\a".into()], without_path: 1 };
        let (later, sent) = (drops.clone(), d.clone());
        tokio::spawn(async move {
            later.put("other".into(), Dropped::default());
            tokio::time::sleep(Duration::from_millis(30)).await;
            later.put("mine".into(), sent);
        });
        assert_eq!(drops.take("mine").await, Some(d));
        assert_eq!(drops.take("other").await, Some(Dropped::default()));
    }
}
