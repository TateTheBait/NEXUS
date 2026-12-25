//! Folder listings: MLSD, which is made for programs, and the output of LIST, which is made
//! for people and comes in the style of `ls -l` or of the Windows command line.

use crate::archive::civil_ms;
use crate::transfer::vfs::VKind;

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub name: String,
    pub kind: VKind,
    pub size: Option<u64>,
    pub modified: Option<i64>,
}

const DAY: i64 = 86_400_000;

/// Year, month, day, hour, minute, second of a time in milliseconds since 1970 (UTC).
fn civil(ms: i64) -> (i64, i64, i64, i64, i64, i64) {
    let (days, s) = (ms.div_euclid(DAY), ms.rem_euclid(DAY) / 1000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, doy - (153 * mp + 2) / 5 + 1, s / 3600, s / 60 % 60, s % 60)
}

/// `YYYYMMDDHHMMSS`, as MFMT wants it.
pub fn stamp(ms: i64) -> String {
    let (y, mo, d, h, mi, s) = civil(ms);
    format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}")
}

/// `YYYYMMDDHHMMSS[.sss]` (UTC), from MDTM and MLST.
pub fn from_stamp(t: &str) -> Option<i64> {
    let t = t.trim().split('.').next()?;
    if t.len() != 14 || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = |a: usize, b: usize| t[a..b].parse::<i64>().ok();
    civil_ms(n(0, 4)?, n(4, 6)?, n(6, 8)?, n(8, 10)?, n(10, 12)?, n(12, 14)?)
}

/// One line of MLSD or MLST: `type=file;size=12;modify=20240131101500; name`. `None` for the
/// folder itself and its parent.
pub fn facts(line: &str) -> Result<Option<Item>, ()> {
    let (facts, name) = line.split_once(' ').ok_or(())?;
    let mut item = Item { name: name.to_string(), kind: VKind::Other, size: None, modified: None };
    let mut typed = false;
    for f in facts.split(';').filter(|f| !f.is_empty()) {
        let (k, v) = f.split_once('=').ok_or(())?;
        match k.to_ascii_lowercase().as_str() {
            "type" => {
                typed = true;
                let v = v.to_ascii_lowercase();
                item.kind = match v.as_str() {
                    "file" => VKind::File,
                    "dir" => VKind::Dir,
                    "cdir" | "pdir" => return Ok(None),
                    _ if v.contains("link") => VKind::Link,
                    _ => VKind::Other,
                };
            }
            "size" => item.size = v.parse().ok(),
            "modify" => item.modified = from_stamp(v),
            _ => {}
        }
    }
    if !typed {
        return Err(());
    }
    Ok(Some(item))
}

/// The kind of the item MLST was asked about; there `cdir` is a possible answer.
pub fn own_facts(line: &str) -> Option<Item> {
    let line = line.trim_start();
    let lower = line.to_ascii_lowercase();
    if !lower.contains("type=") {
        return None;
    }
    let line = if line.contains("; ") { line.to_string() } else { format!("{line} ") };
    match facts(&line) {
        Ok(Some(i)) => Some(i),
        // "cdir" or "pdir": a folder.
        Ok(None) => Some(Item { name: String::new(), kind: VKind::Dir, size: None, modified: None }),
        Err(()) => None,
    }
}

fn month(s: &str) -> Option<i64> {
    ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].iter().position(|m| s.eq_ignore_ascii_case(m)).map(|i| i as i64 + 1)
}

fn clock(s: &str) -> Option<(i64, i64)> {
    let (h, m) = s.split_once(':')?;
    let (h, m) = (h.parse().ok()?, m.get(..2)?.parse().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// Words with where each ends.
fn words(line: &str) -> Vec<(&str, usize)> {
    let mut v = vec![];
    let mut start = None;
    for (i, c) in line.char_indices().chain([(line.len(), ' ')]) {
        match (c.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                v.push((&line[s..i], i));
                start = None;
            }
            _ => {}
        }
    }
    v
}

/// `-rw-r--r--  1 user group  1234 Dec 24 10:20 name`. The time zone is the server's and
/// isn't told, so the times are taken as they are.
fn unix(line: &str, now: i64) -> Option<Item> {
    let kind = match line.as_bytes().first()? {
        b'-' => VKind::File,
        b'd' => VKind::Dir,
        b'l' => VKind::Link,
        b'b' | b'c' | b'p' | b's' => VKind::Other,
        _ => return None,
    };
    let w = words(line);
    if w.first()?.0.len() < 10 {
        return None;
    }
    // The owner's names may contain spaces or be missing: look for "size month day".
    for i in 2..w.len().saturating_sub(2) {
        let Ok(size) = w[i - 1].0.parse::<u64>() else { continue };
        let Some(mo) = month(w[i].0) else { continue };
        let Some(d) = w[i + 1].0.parse::<i64>().ok().filter(|d| (1..=31).contains(d)) else { continue };
        let (when, end) = w[i + 2];
        let modified = match clock(when) {
            // Without a year it is within the last months.
            Some((h, m)) => {
                let year = civil(now).0;
                civil_ms(year, mo, d, h, m, 0).filter(|t| *t <= now + DAY).or_else(|| civil_ms(year - 1, mo, d, h, m, 0))
            }
            None => match when.parse::<i64>() {
                Ok(y) if (1970..10_000).contains(&y) => civil_ms(y, mo, d, 0, 0, 0),
                _ => continue,
            },
        };
        let mut name = line.get(end + 1..)?;
        if kind == VKind::Link {
            name = name.split_once(" -> ").map_or(name, |x| x.0);
        }
        return Some(Item { name: name.into(), kind, size: (kind == VKind::File).then_some(size), modified });
    }
    None
}

/// `12-24-23  10:20AM       <DIR>          name`
fn dos(line: &str) -> Option<Item> {
    let w = words(line);
    let date: Vec<i64> = w.first()?.0.split(['-', '/']).map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let [mo, d, y] = date[..] else { return None };
    let y = if y < 70 { y + 2000 } else if y < 100 { y + 1900 } else { y };
    let t = w.get(1)?.0.to_ascii_uppercase();
    let (mut h, m) = clock(&t)?;
    if t.ends_with("PM") && h < 12 {
        h += 12;
    } else if t.ends_with("AM") && h == 12 {
        h = 0;
    }
    let (what, end) = *w.get(2)?;
    let (kind, size) = match what.to_ascii_uppercase().as_str() {
        "<DIR>" => (VKind::Dir, None),
        "<JUNCTION>" | "<SYMLINK>" | "<SYMLINKD>" => (VKind::Link, None),
        n => (VKind::File, Some(n.replace(',', "").parse().ok()?)),
    };
    // IIS pads "<DIR>" with ten spaces; a size is followed by one.
    let rest = &line[end..];
    let name = if kind == VKind::File { rest.get(1..)? } else { rest.trim_start() };
    let name = if kind == VKind::Link { name.split_once(" [").map_or(name, |x| x.0) } else { name };
    Some(Item { name: name.into(), kind, size, modified: civil_ms(y, mo, d, h, m, 0) })
}

/// A whole listing. The second value counts lines that made no sense.
pub fn parse(text: &str, mlsd: bool, now: i64) -> (Vec<Item>, u32) {
    let (mut items, mut skipped) = (vec![], 0);
    for line in text.split('\n').map(|l| l.trim_end_matches('\r')).filter(|l| !l.trim().is_empty()) {
        if mlsd {
            match facts(line) {
                Ok(i) => items.extend(i),
                Err(()) => skipped += 1,
            }
        } else if let Some(i) = unix(line, now).or_else(|| dos(line)) {
            if i.name != "." && i.name != ".." {
                items.push(i);
            }
        } else if !line.to_ascii_lowercase().starts_with("total") {
            skipped += 1;
        }
    }
    (items, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_798_160_000_000; // 2026-12-25

    #[test]
    fn dates() {
        assert_eq!(from_stamp("19980112092556.123"), Some(884_597_156_000));
        assert_eq!(from_stamp("1998"), None);
        assert_eq!(from_stamp("1998011209255é"), None);
        for t in [0, 884_597_156_000, 951_782_400_000, 1_709_164_800_000, NOW] {
            assert_eq!(from_stamp(&stamp(t)), Some(t));
        }
    }

    #[test]
    fn listings_for_programs() {
        let (i, skipped) = parse("type=cdir;modify=20240101000000; .\r\nType=file;Size=5;Modify=19980112092556;UNIX.mode=0644;  a b;c.txt\r\ntype=dir; d\r\ntype=OS.unix=slink:/x; l\r\nnonsense\r\n", true, NOW);
        assert_eq!((i.len(), skipped), (3, 1));
        assert_eq!(i[0], Item { name: " a b;c.txt".into(), kind: VKind::File, size: Some(5), modified: Some(884_597_156_000) });
        assert_eq!((i[1].kind, i[2].kind), (VKind::Dir, VKind::Link));
        assert_eq!(own_facts(" type=file;size=3; /a/b c").unwrap().size, Some(3));
        assert_eq!(own_facts(" type=cdir; /a").unwrap().kind, VKind::Dir);
        assert!(own_facts("250 End").is_none());
    }

    #[test]
    fn listings_for_people() {
        let text = "total 12\r\n\
            drwxr-xr-x   2 www-data www data     4096 Dec 24 10:20 Büro & Co\r\n\
            -rw-r--r--   1 1000     1000     5000000000 Jan  2  2023  two  spaces.txt\r\n\
            -rw-r--r--   1 me 12 Dec 30 23:59 last year\r\n\
            lrwxrwxrwx   1 me me 7 May  1 2020 link -> /etc/a b\r\n\
            crw-rw-rw-   1 root root 1, 3 May  1 2020 null\r\n\
            drwxr-xr-x   2 me me 4096 Dec 24 10:20 ..\r\n\
            garbage here\r\n";
        let (i, skipped) = parse(text, false, NOW);
        assert_eq!(skipped, 1);
        let names: Vec<_> = i.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["Büro & Co", " two  spaces.txt", "last year", "link", "null"]);
        assert_eq!((i[1].size, i[1].modified), (Some(5_000_000_000), civil_ms(2023, 1, 2, 0, 0, 0)));
        assert_eq!(i[0].modified, civil_ms(2026, 12, 24, 10, 20, 0));
        assert_eq!(i[2].modified, civil_ms(2025, 12, 30, 23, 59, 0));
        assert_eq!((i[3].kind, i[4].kind), (VKind::Link, VKind::Other));

        let (i, skipped) = parse("12-24-23  10:20PM       <DIR>          My folder\r\n02-29-2024  12:05AM                 1234 a  b.txt\r\n", false, NOW);
        assert_eq!((i.len(), skipped), (2, 0));
        assert_eq!((i[0].name.as_str(), i[0].kind, i[0].modified), ("My folder", VKind::Dir, civil_ms(2023, 12, 24, 22, 20, 0)));
        assert_eq!((i[1].name.as_str(), i[1].size, i[1].modified), ("a  b.txt", Some(1234), civil_ms(2024, 2, 29, 0, 5, 0)));
    }
}
