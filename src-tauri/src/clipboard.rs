//! Files on the Windows clipboard, so Copy, Cut and Paste work between NEXUS and
//! Explorer (and every other program that copies files). Only paths are exchanged;
//! NEXUS pastes through its own transfer queue.

use crate::error::{ErrorKind, NexusError, NexusResult};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardFiles {
    pub paths: Vec<String>,
    /// Cut: pasting moves them.
    pub cut: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardState {
    /// Changes whenever any program changes the clipboard.
    pub sequence: u32,
    pub files: Option<ClipboardFiles>,
}

/// `DROPFILES` header, then the paths, each ending in NUL, and one more NUL.
fn drop_files(paths: &[String]) -> Vec<u8> {
    const HEADER: u32 = 20;
    let mut b = Vec::new();
    b.extend(HEADER.to_le_bytes());
    b.extend([0u8; 12]); // drop point and "outside the window" flag: unused here
    b.extend(1u32.to_le_bytes()); // UTF-16 names
    for p in paths {
        b.extend(p.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes));
    }
    b.extend([0, 0]);
    b
}

/// What NEXUS puts on the clipboard for other programs must be complete paths.
pub(crate) fn check(paths: &[String]) -> NexusResult<()> {
    if paths.is_empty() || paths.iter().any(|p| p.contains('\0') || !std::path::Path::new(p).is_absolute()) {
        return Err(NexusError::new(ErrorKind::InvalidPath, "These items can't be shared with other programs.").op("clipboard"));
    }
    Ok(())
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL, HWND};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
    use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

    const CF_HDROP: u32 = 15;
    const EFFECT_COPY: u32 = 1;
    const EFFECT_MOVE: u32 = 2;
    const EFFECT_LINK: u32 = 4;

    struct Open;
    impl Open {
        fn new(owner: HWND) -> NexusResult<Self> {
            // Another program may hold the clipboard for a moment.
            for _ in 0..10 {
                if unsafe { OpenClipboard(owner) } != 0 {
                    return Ok(Open);
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(NexusError::new(ErrorKind::Unavailable, "Another program is using the clipboard. Try again.").op("clipboard"))
        }
    }
    impl Drop for Open {
        fn drop(&mut self) {
            unsafe { CloseClipboard() };
        }
    }

    fn effect_format() -> u32 {
        let name: Vec<u16> = "Preferred DropEffect\0".encode_utf16().collect();
        unsafe { RegisterClipboardFormatW(name.as_ptr()) }
    }

    pub(super) fn global(bytes: &[u8]) -> Option<HGLOBAL> {
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if h.is_null() {
                return None;
            }
            let p = GlobalLock(h) as *mut u8;
            if p.is_null() {
                GlobalFree(h);
                return None;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            GlobalUnlock(h);
            Some(h)
        }
    }

    fn put(format: u32, bytes: &[u8]) -> bool {
        let Some(h) = global(bytes) else { return false };
        // On success the clipboard owns the memory.
        if unsafe { SetClipboardData(format, h) }.is_null() {
            unsafe { GlobalFree(h) };
            return false;
        }
        true
    }

    pub(crate) fn paths_in(h: HGLOBAL) -> Vec<String> {
        unsafe {
            let drop = h as HDROP;
            let n = DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0);
            (0..n)
                .map(|i| {
                    let len = DragQueryFileW(drop, i, std::ptr::null_mut(), 0) as usize;
                    let mut buf = vec![0u16; len + 1];
                    let got = DragQueryFileW(drop, i, buf.as_mut_ptr(), buf.len() as u32) as usize;
                    String::from_utf16_lossy(&buf[..got])
                })
                .collect()
        }
    }

    pub fn sequence() -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    pub fn write(owner: isize, paths: &[String], cut: bool) -> NexusResult<u32> {
        check(paths)?;
        {
            let _open = Open::new(owner as HWND)?;
            unsafe { EmptyClipboard() };
            if !put(CF_HDROP, &drop_files(paths)) {
                return Err(NexusError::new(ErrorKind::Io, "Windows didn't accept the files on its clipboard.").op("clipboard"));
            }
            let effect = if cut { EFFECT_MOVE } else { EFFECT_COPY | EFFECT_LINK };
            put(effect_format(), &effect.to_le_bytes());
        }
        Ok(sequence())
    }

    pub fn read(owner: isize) -> NexusResult<ClipboardState> {
        if unsafe { IsClipboardFormatAvailable(CF_HDROP) } == 0 {
            return Ok(ClipboardState { sequence: sequence(), files: None });
        }
        let _open = Open::new(owner as HWND)?;
        let h = unsafe { GetClipboardData(CF_HDROP) };
        let paths = if h.is_null() { vec![] } else { paths_in(h) };
        let mut cut = false;
        let e = unsafe { GetClipboardData(effect_format()) };
        if !e.is_null() && unsafe { GlobalSize(e) } >= 4 {
            unsafe {
                let p = GlobalLock(e) as *const u32;
                if !p.is_null() {
                    cut = p.read_unaligned() & (EFFECT_MOVE | EFFECT_COPY) == EFFECT_MOVE;
                    GlobalUnlock(e);
                }
            }
        }
        Ok(ClipboardState { sequence: sequence(), files: (!paths.is_empty()).then_some(ClipboardFiles { paths, cut }) })
    }

    /// Empty the clipboard if nothing else changed it: cut files that were pasted are gone from there.
    pub fn clear(owner: isize, expected: u32) -> NexusResult<()> {
        let _open = Open::new(owner as HWND)?;
        if sequence() == expected {
            unsafe { EmptyClipboard() };
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use win::{clear, read, write};
#[cfg(all(test, windows))]
pub(crate) use win::paths_in;

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    // Only the format is tested: tests must not replace what is on the user's clipboard.
    #[test]
    fn windows_reads_back_the_paths() {
        let paths: Vec<String> = [r"C:\Users\Me\Résumé 📄.docx", r"\\nas\media\a b.txt"].map(String::from).into();
        let h = win::global(&drop_files(&paths)).unwrap();
        assert_eq!(win::paths_in(h), paths);
        unsafe { windows_sys::Win32::Foundation::GlobalFree(h) };
    }

    #[test]
    fn only_complete_windows_paths_are_shared() {
        assert!(check(&[r"C:\a.txt".into()]).is_ok());
        for bad in ["a.txt", "/var/www", "C:\\a\0b"] {
            assert!(check(&[bad.into()]).is_err(), "{bad:?}");
        }
        assert!(check(&[]).is_err());
    }
}
