//! Read-only file previews for any provider (this PC, shares, SFTP, archives).
//!
//! Only a bounded amount is read: the first 256 KiB of a text file, or an image
//! of up to 20 MB. Nothing is written and no program is run. SVG is returned as
//! an image (shown through `<img>`, where scripts in it do not run).

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::transfer::vfs::{VKind, Vfs};
use base64::Engine;
use serde::Serialize;
use std::io::Read;

pub const TEXT_LIMIT: usize = 256 * 1024;
pub const IMAGE_LIMIT: u64 = 20 * 1024 * 1024;

#[derive(Debug, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Preview {
    Text {
        text: String,
        /// The file is longer than what was read.
        truncated: bool,
        /// "json", "markdown", "code" or "plain".
        format: String,
    },
    Image {
        mime: String,
        /// Base64 file contents.
        data: String,
    },
    /// PDF, video or audio, streamed through the media scheme.
    Media {
        /// "pdf", "video" or "audio".
        media: String,
        mime: String,
        url: String,
    },
    /// A worksheet from an Excel workbook.
    Table {
        sheets: Vec<String>,
        sheet: String,
        rows: Vec<Vec<String>>,
        /// More rows or columns than shown.
        truncated: bool,
    },
    Unsupported {
        reason: String,
    },
}

fn image_mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "png" => "image/png",
        "jpg" | "jpeg" | "jfif" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

const CODE: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "c", "h", "cpp", "hpp", "cc", "cs", "java", "kt", "go", "rb", "php", "swift", "lua", "sh", "bash", "ps1", "bat", "cmd", "sql", "css", "scss", "html", "htm", "xml", "toml",
    "yaml", "yml", "ini", "cfg", "conf", "gradle", "cmake", "vue", "svelte", "dart", "r", "pl", "zig",
];
const PLAIN: &[&str] = &["txt", "log", "csv", "tsv", "env", "gitignore", "editorconfig", "properties", "srt", "nfo", "rtf"];

fn text_format(ext: &str) -> Option<&'static str> {
    match ext {
        "json" | "jsonc" | "json5" | "geojson" => Some("json"),
        "md" | "markdown" => Some("markdown"),
        e if CODE.contains(&e) => Some("code"),
        e if PLAIN.contains(&e) => Some("plain"),
        _ => None,
    }
}

fn ext_of(name: &str) -> String {
    name.rsplit_once('.').filter(|(s, _)| !s.is_empty()).map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

fn read_up_to(fs: &dyn Vfs, path: &str, limit: usize) -> NexusResult<Vec<u8>> {
    let r = fs.open_read(path).map_err(|e| NexusError::from_io(&e, path).op("preview"))?;
    let mut buf = Vec::with_capacity(limit.min(1 << 20));
    r.take(limit as u64).read_to_end(&mut buf).map_err(|e| NexusError::from_io(&e, path).op("preview"))?;
    Ok(buf)
}

/// Decode text: UTF-8 (with or without BOM), UTF-16 with BOM; anything else is
/// shown with replacement characters. `None` if it looks binary.
pub(crate) fn decode(bytes: &[u8]) -> Option<String> {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return Some(String::from_utf16_lossy(&units));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return Some(String::from_utf16_lossy(&units));
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if bytes.iter().take(8192).any(|&b| b == 0) {
        return None;
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// Raw bytes of an image file for thumbnails: image types only, up to the image limit.
pub fn image_bytes(fs: &dyn Vfs, path: &str) -> NexusResult<Vec<u8>> {
    let name = fs.file_name(path).unwrap_or_default();
    if image_mime(&ext_of(&name)).is_none() {
        return Err(NexusError::new(ErrorKind::Unsupported, "Not an image type NEXUS can show.").op("thumbnail"));
    }
    let st = fs
        .lstat(path)
        .map_err(|e| NexusError::from_io(&e, path).op("thumbnail"))?
        .ok_or_else(|| NexusError::new(ErrorKind::NotFound, "This file no longer exists.").op("thumbnail"))?;
    if st.kind != VKind::File || st.size > IMAGE_LIMIT {
        return Err(NexusError::new(ErrorKind::Unsupported, "Too large for a thumbnail.").op("thumbnail"));
    }
    read_up_to(fs, path, IMAGE_LIMIT as usize)
}

pub fn preview(fs: &dyn Vfs, path: &str) -> NexusResult<Preview> {
    preview_sheet(fs, path, None)
}

/// Like `preview`; for workbooks, `sheet` picks the worksheet (default: the first).
pub fn preview_sheet(fs: &dyn Vfs, path: &str, sheet: Option<&str>) -> NexusResult<Preview> {
    let st = fs
        .lstat(path)
        .map_err(|e| NexusError::from_io(&e, path).op("preview"))?
        .ok_or_else(|| NexusError::new(ErrorKind::NotFound, "This file no longer exists.").op("preview"))?;
    if st.kind != VKind::File {
        return Ok(Preview::Unsupported { reason: "Only files have previews.".into() });
    }
    let name = fs.file_name(path).unwrap_or_default();
    let ext = ext_of(&name);
    if let Some(mime) = image_mime(&ext) {
        if st.size > IMAGE_LIMIT {
            return Ok(Preview::Unsupported { reason: format!("This image is larger than {} MB, too large to preview.", IMAGE_LIMIT / 1_048_576) });
        }
        let bytes = read_up_to(fs, path, IMAGE_LIMIT as usize)?;
        return Ok(Preview::Image { mime: mime.into(), data: base64::engine::general_purpose::STANDARD.encode(bytes) });
    }
    if crate::office::is_legacy_office(&ext) {
        return Ok(Preview::Unsupported { reason: format!("Older .{ext} files can't be previewed (only the .docx/.xlsx/.pptx formats). Open it with its app instead.") });
    }
    if crate::office::is_office(&ext) {
        if st.size > crate::office::FILE_LIMIT {
            return Ok(Preview::Unsupported { reason: format!("This file is larger than {} MB, too large to preview.", crate::office::FILE_LIMIT / 1_048_576) });
        }
        let bytes = read_up_to(fs, path, crate::office::FILE_LIMIT as usize)?;
        let broken = || Preview::Unsupported { reason: "This file couldn't be read as an Office document. It may be damaged or password-protected.".into() };
        if ext.starts_with("xls") {
            return Ok(match crate::office::workbook(&bytes, sheet) {
                Some(s) => Preview::Table { sheets: s.names, sheet: s.name, rows: s.rows, truncated: s.truncated },
                None => broken(),
            });
        }
        return Ok(match crate::office::text(&bytes, &ext) {
            Some(text) => {
                let truncated = text.len() > TEXT_LIMIT;
                let mut text = text;
                if truncated {
                    let mut cut = TEXT_LIMIT;
                    while !text.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    text.truncate(cut);
                }
                Preview::Text { text, truncated, format: "document".into() }
            }
            None => broken(),
        });
    }
    // Known text types, and unknown types that turn out to be text.
    let bytes = read_up_to(fs, path, TEXT_LIMIT)?;
    let format = text_format(&ext);
    match decode(&bytes) {
        Some(text) => Ok(Preview::Text { text, truncated: st.size > bytes.len() as u64, format: format.unwrap_or("plain").into() }),
        None => Ok(Preview::Unsupported { reason: "This looks like a binary file, so there is no text preview.".into() }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::vfs::LocalFs;
    use std::fs;

    fn p(d: &std::path::Path, n: &str) -> String {
        d.join(n).to_string_lossy().into_owned()
    }

    #[test]
    fn previews_text_images_and_refuses_binaries() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a.json"), "\u{FEFF}{\"x\": 1}").unwrap();
        fs::write(d.path().join("noext"), "just text").unwrap();
        fs::write(d.path().join("blob.bin"), [1u8, 0, 2, 3]).unwrap();
        fs::write(d.path().join("big.log"), "x".repeat(TEXT_LIMIT + 10)).unwrap();
        fs::write(d.path().join("pic.png"), [0x89, b'P', b'N', b'G']).unwrap();
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain("hé".encode_utf16().flat_map(|u| u.to_le_bytes())).collect();
        fs::write(d.path().join("w.txt"), utf16).unwrap();
        fs::create_dir(d.path().join("dir")).unwrap();
        let fs_ = LocalFs;
        assert_eq!(preview(&fs_, &p(d.path(), "a.json")).unwrap(), Preview::Text { text: "{\"x\": 1}".into(), truncated: false, format: "json".into() });
        assert!(matches!(preview(&fs_, &p(d.path(), "noext")).unwrap(), Preview::Text { format, .. } if format == "plain"));
        assert!(matches!(preview(&fs_, &p(d.path(), "blob.bin")).unwrap(), Preview::Unsupported { .. }));
        assert!(matches!(preview(&fs_, &p(d.path(), "big.log")).unwrap(), Preview::Text { truncated: true, text, .. } if text.len() == TEXT_LIMIT));
        assert_eq!(preview(&fs_, &p(d.path(), "pic.png")).unwrap(), Preview::Image { mime: "image/png".into(), data: "iVBORw==".into() });
        assert!(matches!(preview(&fs_, &p(d.path(), "w.txt")).unwrap(), Preview::Text { text, .. } if text == "hé"));
        fs::write(d.path().join("r.docx"), crate::office::tests::sample_docx("Hi")).unwrap();
        assert!(matches!(preview(&fs_, &p(d.path(), "r.docx")).unwrap(), Preview::Text { format, text, .. } if format == "document" && text.starts_with("Quarterly report")));
        fs::write(d.path().join("b.xlsx"), crate::office::tests::sample_xlsx()).unwrap();
        assert!(matches!(preview_sheet(&fs_, &p(d.path(), "b.xlsx"), Some("Notes")).unwrap(), Preview::Table { sheet, rows, .. } if sheet == "Notes" && rows[0][0] == "hello"));
        fs::write(d.path().join("bad.pptx"), "nope").unwrap();
        assert!(matches!(preview(&fs_, &p(d.path(), "bad.pptx")).unwrap(), Preview::Unsupported { .. }));
        fs::write(d.path().join("old.doc"), "x").unwrap();
        assert!(matches!(preview(&fs_, &p(d.path(), "old.doc")).unwrap(), Preview::Unsupported { .. }));
        assert!(matches!(preview(&fs_, &p(d.path(), "dir")).unwrap(), Preview::Unsupported { .. }));
        assert_eq!(preview(&fs_, &p(d.path(), "gone.txt")).unwrap_err().kind, ErrorKind::NotFound);
    }
}
