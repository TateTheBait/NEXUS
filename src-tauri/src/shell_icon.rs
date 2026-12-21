//! Windows shell icons: the same icons Explorer shows.
//!
//! Programs, shortcuts and icon files carry their own icon, read from the file
//! itself (this PC and SMB shares only). Everything else gets the icon of its
//! type (from the app registered for the extension), which needs no file access,
//! so it also works for SFTP servers and archives.
//!
//! All shell calls run on one worker thread with COM initialized once; results
//! are cached as PNG bytes.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

/// Extensions whose icon is stored in (or resolved through) the file itself.
const PER_FILE: &[&str] = &["exe", "lnk", "ico", "url", "cpl", "msc", "scr", "appref-ms", "cur", "ani"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconSize {
    Small,  // 16 px
    Large,  // 32 px
    Jumbo,  // up to 256 px
}

impl IconSize {
    pub fn from_px(px: u32) -> Self {
        match px {
            0..=16 => Self::Small,
            17..=32 => Self::Large,
            _ => Self::Jumbo,
        }
    }
}

/// What to look up: a real file (path) or just a type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IconKey {
    File(String),
    Ext(String),
    Folder,
    /// A real folder on this PC (special folders such as Documents have their own icon).
    LocalFolder(String),
}

fn ext_of(name: &str) -> String {
    let n = name.rsplit(['\\', '/']).next().unwrap_or(name);
    n.rsplit_once('.').filter(|(s, _)| !s.is_empty()).map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

/// Decide how an entry's icon is looked up. `real_path` is true when `path` is a
/// path Windows can open (this PC or an SMB share); `local` when it is on this PC.
pub fn key_for(path: &str, is_dir: bool, real_path: bool, local: bool) -> IconKey {
    if is_dir {
        return if local { IconKey::LocalFolder(path.to_string()) } else { IconKey::Folder };
    }
    let ext = ext_of(path);
    if real_path && PER_FILE.contains(&ext.as_str()) {
        IconKey::File(path.to_string())
    } else {
        IconKey::Ext(ext)
    }
}

type Reply = Sender<Option<Vec<u8>>>;

struct Worker {
    tx: Mutex<Sender<(IconKey, IconSize, Reply)>>,
    cache: Mutex<HashMap<(IconKey, IconSize), Option<Vec<u8>>>>,
}

fn worker() -> &'static Worker {
    static W: OnceLock<Worker> = OnceLock::new();
    W.get_or_init(|| {
        let (tx, rx) = channel::<(IconKey, IconSize, Reply)>();
        std::thread::Builder::new()
            .name("nexus-shell-icons".into())
            .spawn(move || {
                #[cfg(windows)]
                unsafe {
                    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
                    CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
                }
                for (key, size, reply) in rx {
                    let _ = reply.send(imp::icon_png(&key, size));
                }
            })
            .expect("spawn icon thread");
        Worker { tx: Mutex::new(tx), cache: Mutex::new(HashMap::new()) }
    })
}

/// PNG bytes of the icon, or None if Windows has none. Blocking; call off the main thread.
pub fn icon(key: IconKey, size: IconSize) -> Option<Vec<u8>> {
    let w = worker();
    if let Some(hit) = w.cache.lock().unwrap().get(&(key.clone(), size)) {
        return hit.clone();
    }
    let (rtx, rrx) = channel();
    w.tx.lock().unwrap().send((key.clone(), size, rtx)).ok()?;
    let png = rrx.recv().ok().flatten();
    let mut cache = w.cache.lock().unwrap();
    // Per-file icons can be many; keep the cache bounded.
    if cache.len() > 4000 {
        cache.retain(|(k, _), _| matches!(k, IconKey::Ext(_) | IconKey::Folder));
    }
    cache.insert((key, size), png.clone());
    png
}

fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().ok()?;
        wr.write_image_data(rgba).ok()?;
    }
    Some(out)
}

/// Bounding box (width, height from the top-left) of the visible pixels.
fn content_extent(w: usize, h: usize, rgba: &[u8]) -> (usize, usize) {
    let (mut mx, mut my) = (0, 0);
    for y in 0..h {
        for x in 0..w {
            if rgba[(y * w + x) * 4 + 3] != 0 {
                mx = mx.max(x + 1);
                my = my.max(y + 1);
            }
        }
    }
    (mx, my)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::core::GUID;
    use windows_sys::Win32::Graphics::Gdi::{DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS};
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
    use windows_sys::Win32::UI::Controls::{ImageList_GetIcon, HIMAGELIST, ILD_TRANSPARENT};
    use windows_sys::Win32::UI::Shell::{SHGetFileInfoW, SHGetImageList, SHFILEINFOW, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES};
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

    const IID_IIMAGELIST: GUID = GUID { data1: 0x46EB5926, data2: 0x582E, data3: 0x4017, data4: [0x9F, 0xDF, 0xE8, 0x99, 0x8D, 0xAA, 0x09, 0x50] };
    const SHIL_LARGE: i32 = 0;
    const SHIL_SMALL: i32 = 1;
    const SHIL_EXTRALARGE: i32 = 2;
    const SHIL_JUMBO: i32 = 4;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Index of the icon in the system image list.
    fn icon_index(key: &IconKey) -> Option<i32> {
        let (path, attrs, flags) = match key {
            IconKey::File(p) | IconKey::LocalFolder(p) => (p.clone(), 0, SHGFI_SYSICONINDEX),
            IconKey::Ext(e) => (if e.is_empty() { "file".to_string() } else { format!("file.{e}") }, FILE_ATTRIBUTE_NORMAL, SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES),
            IconKey::Folder => ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY, SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES),
        };
        let w = wide(&path);
        let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
        let r = unsafe { SHGetFileInfoW(w.as_ptr(), attrs, &mut info, std::mem::size_of::<SHFILEINFOW>() as u32, flags) };
        (r != 0).then_some(info.iIcon)
    }

    fn list_icon(list: i32, index: i32) -> Option<(usize, usize, Vec<u8>)> {
        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        if unsafe { SHGetImageList(list, &IID_IIMAGELIST, &mut ptr) } < 0 || ptr.is_null() {
            return None;
        }
        // An IImageList pointer can be used as an HIMAGELIST.
        let hicon = unsafe { ImageList_GetIcon(ptr as HIMAGELIST, index, ILD_TRANSPARENT) };
        if hicon.is_null() {
            return None;
        }
        let px = hicon_rgba(hicon);
        unsafe { DestroyIcon(hicon) };
        px
    }

    fn hicon_rgba(hicon: HICON) -> Option<(usize, usize, Vec<u8>)> {
        unsafe {
            let mut ii: ICONINFO = std::mem::zeroed();
            if GetIconInfo(hicon, &mut ii) == 0 {
                return None;
            }
            let result = (|| {
                if ii.hbmColor.is_null() {
                    return None; // monochrome icon: not worth showing
                }
                let mut bm: BITMAP = std::mem::zeroed();
                if GetObjectW(ii.hbmColor, std::mem::size_of::<BITMAP>() as i32, &mut bm as *mut _ as *mut _) == 0 {
                    return None;
                }
                let (w, h) = (bm.bmWidth as usize, bm.bmHeight as usize);
                if w == 0 || h == 0 || w > 512 || h > 512 {
                    return None;
                }
                let mut bmi: BITMAPINFO = std::mem::zeroed();
                bmi.bmiHeader = BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..std::mem::zeroed()
                };
                let mut buf = vec![0u8; w * h * 4];
                let dc = GetDC(std::ptr::null_mut());
                let got = GetDIBits(dc, ii.hbmColor, 0, h as u32, buf.as_mut_ptr() as *mut _, &mut bmi, DIB_RGB_COLORS);
                ReleaseDC(std::ptr::null_mut(), dc);
                if got == 0 {
                    return None;
                }
                // BGRA -> RGBA. Old icons without alpha: treat every pixel as opaque.
                let has_alpha = buf.chunks_exact(4).any(|p| p[3] != 0);
                for p in buf.chunks_exact_mut(4) {
                    p.swap(0, 2);
                    if !has_alpha {
                        p[3] = 255;
                    }
                }
                Some((w, h, buf))
            })();
            if !ii.hbmColor.is_null() {
                DeleteObject(ii.hbmColor);
            }
            if !ii.hbmMask.is_null() {
                DeleteObject(ii.hbmMask);
            }
            result
        }
    }

    pub fn icon_png(key: &IconKey, size: IconSize) -> Option<Vec<u8>> {
        let index = icon_index(key)?;
        let (w, h, px) = match size {
            IconSize::Small => list_icon(SHIL_SMALL, index)?,
            IconSize::Large => list_icon(SHIL_LARGE, index)?,
            IconSize::Jumbo => {
                let j = list_icon(SHIL_JUMBO, index);
                match j {
                    // Types with no large artwork come back as a small icon in the
                    // corner of a 256 px square; the 48 px version looks better.
                    Some((w, h, px)) if { let (cx, cy) = content_extent(w, h, &px); cx <= 48 && cy <= 48 } => list_icon(SHIL_EXTRALARGE, index)?,
                    Some(t) => t,
                    None => list_icon(SHIL_EXTRALARGE, index)?,
                }
            }
        };
        encode_png(w as u32, h as u32, &px)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn icon_png(_: &IconKey, _: IconSize) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_choose_file_or_type() {
        assert_eq!(key_for(r"C:\a\b.EXE", false, true, true), IconKey::File(r"C:\a\b.EXE".into()));
        assert_eq!(key_for(r"C:\a\b.EXE", false, false, false), IconKey::Ext("exe".into()));
        assert_eq!(key_for("/srv/x.tar.gz", false, false, false), IconKey::Ext("gz".into()));
        assert_eq!(key_for(r"C:\a\.gitignore", false, true, true), IconKey::Ext(String::new()));
        assert_eq!(key_for(r"C:\Users", true, true, true), IconKey::LocalFolder(r"C:\Users".into()));
        assert_eq!(key_for(r"\\nas\share\dir", true, true, false), IconKey::Folder);
    }

    #[cfg(windows)]
    #[test]
    fn reads_real_windows_icons() {
        let png_sig = [0x89u8, b'P', b'N', b'G'];
        let txt = icon(IconKey::Ext("txt".into()), IconSize::Small).expect("txt icon");
        assert_eq!(&txt[..4], png_sig);
        let folder = icon(IconKey::Folder, IconSize::Jumbo).expect("folder icon");
        assert_eq!(&folder[..4], png_sig);
        let exe = std::env::var("WINDIR").map(|w| format!(r"{w}\explorer.exe")).unwrap();
        let e = icon(IconKey::File(exe), IconSize::Large).expect("explorer.exe icon");
        assert_eq!(&e[..4], png_sig);
        // Cached the second time.
        assert_eq!(icon(IconKey::Ext("txt".into()), IconSize::Small).unwrap(), txt);
    }
}
