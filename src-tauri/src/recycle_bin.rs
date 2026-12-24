//! Putting items back from the Windows Recycle Bin.
//!
//! Every drive keeps `$Recycle.Bin\<user SID>\`, where a deleted item is stored as
//! `$R<random>.<ext>` next to `$I<random>.<ext>`: a small record of its original path,
//! size and deletion time. Restoring renames the item back and removes the record.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::volumes::volume_root;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The record's time and ours come from the same clock, read a moment apart.
const SLACK_MS: i64 = 2_000;
/// A record is a header and one path (at most 32,767 UTF-16 units).
const MAX_RECORD: u64 = 28 + 2 * 32_768;

#[derive(Debug, PartialEq)]
struct Record {
    path: String,
    deleted_ms: i64,
}

fn parse(b: &[u8]) -> Option<Record> {
    let u64_at = |i: usize| b.get(i..i + 8).map(|x| u64::from_le_bytes(x.try_into().unwrap()));
    let name = match u64_at(0)? {
        1 => b.get(24..)?, // Windows Vista to 8.1: a fixed 260 characters
        2 => {
            let chars = u32::from_le_bytes(b.get(24..28)?.try_into().unwrap()) as usize;
            b.get(28..28 + chars.checked_mul(2)?)?
        }
        _ => return None,
    };
    let units: Vec<u16> = name.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    // 100 ns steps since 1601.
    let deleted_ms = (u64_at(16)? / 10_000) as i64 - 11_644_473_600_000;
    Some(Record { path: String::from_utf16(&units).ok()?, deleted_ms })
}

/// The records in one drive's bin that belong to `from..=to`: (record file, record).
fn records(bin: &Path, from: i64, to: i64) -> Vec<(PathBuf, Record)> {
    let mut found = vec![];
    // One folder per user; those of other users can't be opened.
    for user in fs::read_dir(bin).into_iter().flatten().flatten() {
        for f in fs::read_dir(user.path()).into_iter().flatten().flatten() {
            if !f.file_name().to_string_lossy().starts_with("$I") {
                continue;
            }
            let mut b = vec![];
            let read = fs::File::open(f.path()).and_then(|r| r.take(MAX_RECORD).read_to_end(&mut b));
            if let (Ok(_), Some(r)) = (read, parse(&b)) {
                if (from - SLACK_MS..=to + SLACK_MS).contains(&r.deleted_ms) {
                    found.push((f.path(), r));
                }
            }
        }
    }
    found
}

fn restore_one(records: &[(PathBuf, Record)], path: &str) -> NexusResult<()> {
    let wanted = path.to_lowercase();
    let record = records.iter().filter(|(_, r)| r.path.to_lowercase() == wanted).max_by_key(|(_, r)| r.deleted_ms).map(|(f, _)| f);
    let item = record.and_then(|f| {
        let name = f.file_name()?.to_str()?.strip_prefix("$I")?;
        Some((f, f.with_file_name(format!("$R{name}"))))
    });
    let Some((record, item)) = item.filter(|(_, i)| fs::symlink_metadata(i).is_ok()) else {
        return Err(NexusError::new(ErrorKind::NotFound, format!("\"{path}\" is no longer in the Recycle Bin.")));
    };
    let to = Path::new(path);
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|e| NexusError::from_io(&e, &parent.to_string_lossy()))?;
    }
    crate::transfer::vfs::rename_new(&item, to).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => {
            NexusError::new(ErrorKind::AlreadyExists, format!("\"{path}\" exists again, so the deleted one stays in the Recycle Bin.")).hint("Rename or move the new one, then undo again.")
        }
        _ => NexusError::from_io(&e, path),
    })?;
    // The item is back; a record left behind would only be an empty entry in the bin.
    let _ = fs::remove_file(record);
    Ok(())
}

/// Restore items deleted between two times (ms). One result per path.
pub fn restore(paths: &[String], from: i64, to: i64) -> Vec<(String, NexusResult<()>)> {
    let mut bins: Vec<(PathBuf, Vec<(PathBuf, Record)>)> = vec![];
    paths
        .iter()
        .map(|p| {
            let Some(bin) = volume_root(Path::new(p)).map(|r| r.join("$Recycle.Bin")) else {
                return (p.clone(), Err(NexusError::new(ErrorKind::NotFound, format!("\"{p}\" has no Recycle Bin."))));
            };
            if !bins.iter().any(|(b, _)| *b == bin) {
                let r = records(&bin, from, to);
                bins.push((bin.clone(), r));
            }
            let found = &bins.iter().find(|(b, _)| *b == bin).unwrap().1;
            (p.clone(), restore_one(found, p))
        })
        .collect()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn record(path: &Path, ms: i64) -> Vec<u8> {
        let name: Vec<u16> = path.to_str().unwrap().encode_utf16().chain(Some(0)).collect();
        let mut b = 2u64.to_le_bytes().to_vec();
        b.extend(5u64.to_le_bytes());
        b.extend((((ms + 11_644_473_600_000) * 10_000) as u64).to_le_bytes());
        b.extend((name.len() as u32).to_le_bytes());
        b.extend(name.iter().flat_map(|c| c.to_le_bytes()));
        b
    }

    #[test]
    fn restores_the_entry_deleted_last_and_never_replaces() {
        let d = tempfile::tempdir().unwrap();
        let user = d.path().join("bin").join("S-1-5-21-1");
        fs::create_dir_all(&user).unwrap();
        // The folder it was in is gone too.
        let path = d.path().join("Gone folder").join("Résumé.txt");
        let now = 1_790_000_000_000;
        for (id, ms, text) in [("AAAAAA", now - 60_000, "older"), ("BBBBBB", now, "latest")] {
            fs::write(user.join(format!("$I{id}.txt")), record(&path, ms)).unwrap();
            fs::write(user.join(format!("$R{id}.txt")), text).unwrap();
        }
        fs::write(user.join("$ICCCCCC.txt"), b"damaged").unwrap();
        let bin = d.path().join("bin");
        let p = path.to_str().unwrap().to_uppercase();

        let found = records(&bin, now - 5, now + 5);
        assert_eq!(found.len(), 1, "older deletions and damaged records are left out");
        restore_one(&found, &p).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "latest");
        assert!(!user.join("$IBBBBBB.txt").exists());

        let found = records(&bin, now - 60_000, now - 60_000);
        assert_eq!(restore_one(&found, &p).unwrap_err().kind, ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&path).unwrap(), "latest");
        assert!(user.join("$RAAAAAA.txt").exists(), "it stays in the bin");
        assert_eq!(restore_one(&found, "C:\\other.txt").unwrap_err().kind, ErrorKind::NotFound);
    }

    #[test]
    fn reads_the_older_record_format() {
        let mut b = 1u64.to_le_bytes().to_vec();
        b.extend([0; 16]);
        let mut name: Vec<u16> = "C:\\a.txt".encode_utf16().collect();
        name.resize(260, 0);
        b.extend(name.iter().flat_map(|c| c.to_le_bytes()));
        assert_eq!(parse(&b).unwrap().path, "C:\\a.txt");
        assert!(parse(&b[..20]).is_none());
        let mut lying = record(Path::new("C:\\a.txt"), 0);
        lying[24] = 200; // says the path is longer than the file
        assert!(parse(&lying).is_none());
    }
}
