//! Path validation shared by every provider and by archive extraction.

use crate::error::{ErrorKind, NexusError, NexusResult};
use std::path::{Component, Path, PathBuf};

const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Validate a single file or folder name typed by the user (rename, new folder)
/// or read from an untrusted source (archive entry, remote listing).
pub fn validate_entry_name(name: &str) -> NexusResult<()> {
    let bad = |why: &str| Err(NexusError::new(ErrorKind::InvalidPath, format!("\"{name}\" can't be used as a name: {why}.")));
    if name.is_empty() {
        return bad("the name is empty");
    }
    if name == "." || name == ".." {
        return bad("it refers to a folder location rather than a name");
    }
    if let Some(c) = name.chars().find(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (*c as u32) < 32) {
        return bad(&format!("it contains the character {c:?}"));
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return bad("Windows doesn't allow names ending in a space or period");
    }
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        return bad("it is a reserved Windows device name");
    }
    if name.chars().count() > 255 {
        return bad("it is longer than 255 characters");
    }
    Ok(())
}

/// Join an untrusted relative path onto `root`, rejecting anything that would
/// land outside `root` (absolute paths, drive prefixes, `..` escapes).
/// The result is lexically normalised; no filesystem access is performed.
pub fn safe_join(root: &Path, untrusted: &str) -> NexusResult<PathBuf> {
    let escape = || {
        NexusError::new(ErrorKind::PathTraversal, "This path points outside the folder it belongs to, so NEXUS blocked it.")
            .with_detail(format!("rejected relative path: {untrusted}"))
    };
    let normalized = untrusted.replace('\\', "/");
    let rel = Path::new(&normalized);
    let mut out = root.to_path_buf();
    let mut depth: usize = 0;
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                let part = part.to_str().ok_or_else(escape)?;
                validate_entry_name(part)?;
                out.push(part);
                depth += 1;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return Err(escape());
                }
                out.pop();
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => return Err(escape()),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_ordinary_names() {
        for n in ["report.pdf", "My Folder", ".gitignore", "a.b.c", "日本語.txt"] {
            validate_entry_name(n).unwrap();
        }
    }

    #[test]
    fn rejects_bad_names() {
        for n in ["", ".", "..", "a/b", "a\\b", "x:y", "what?", "star*", "trail.", "trail ", "CON", "con.txt", "LPT1.log", "nul "] {
            assert!(validate_entry_name(n).is_err(), "should reject {n:?}");
        }
    }

    #[test]
    fn safe_join_keeps_inside_root() {
        let root = Path::new(r"C:\dest");
        assert_eq!(safe_join(root, "a/b.txt").unwrap(), Path::new(r"C:\dest\a\b.txt"));
        assert_eq!(safe_join(root, "a/../b.txt").unwrap(), Path::new(r"C:\dest\b.txt"));
        assert_eq!(safe_join(root, "./a").unwrap(), Path::new(r"C:\dest\a"));
    }

    #[test]
    fn safe_join_blocks_traversal() {
        let root = Path::new(r"C:\dest");
        for bad in ["../evil", "a/../../evil", r"..\evil", "/etc/passwd", r"C:\Windows\x", r"\\server\share\x", "a/CON"] {
            assert!(safe_join(root, bad).is_err(), "should block {bad:?}");
        }
        assert_eq!(safe_join(root, "../x").unwrap_err().kind, ErrorKind::PathTraversal);
    }
}
