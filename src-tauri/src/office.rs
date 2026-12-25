//! Text from Office Open XML files (.docx, .xlsx, .pptx) for previews and
//! content search. These are ZIP archives of XML; nothing is executed (macros,
//! links and embedded objects are ignored). Older binary formats (.doc, .xls,
//! .ppt) are not read.

use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;
use std::io::{Cursor, Read};

/// Largest Office file read into memory for a preview or search.
pub const FILE_LIMIT: u64 = 50 * 1024 * 1024;
/// Largest single XML part unpacked (guards against zip bombs).
const PART_LIMIT: u64 = 64 * 1024 * 1024;
/// Excel previews show at most this much of the first sheet.
pub const MAX_ROWS: usize = 200;
pub const MAX_COLS: usize = 40;

pub fn is_office(ext: &str) -> bool {
    matches!(ext, "docx" | "docm" | "dotx" | "xlsx" | "xlsm" | "pptx" | "pptm")
}

pub fn is_legacy_office(ext: &str) -> bool {
    matches!(ext, "doc" | "xls" | "ppt")
}

type Zip<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

fn open(bytes: &[u8]) -> Option<Zip<'_>> {
    zip::ZipArchive::new(Cursor::new(bytes)).ok()
}

fn part(z: &mut Zip<'_>, name: &str) -> Option<String> {
    let f = z.by_name(name).ok()?;
    let mut s = String::new();
    f.take(PART_LIMIT).read_to_string(&mut s).ok()?;
    Some(s)
}

pub(crate) fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => return None,
    })
}

enum Item<'a, 'b> {
    /// Local element name, whether it's the end tag, and the start tag's attributes.
    Tag(&'a str, bool, &'a quick_xml::events::BytesStart<'b>),
    /// Text inside an element named `text_tag`.
    Text(&'a str),
}

/// Walk an XML part, reporting elements and the text inside `text_tag` elements.
fn walk(xml: &str, text_tag: &str, mut f: impl FnMut(Item<'_, '_>)) {
    let mut r = Reader::from_str(xml);
    let mut depth_in_text = 0u32;
    let empty = quick_xml::events::BytesStart::new("");
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                if e.local_name().into_inner() == text_tag {
                    depth_in_text += 1;
                }
                f(Item::Tag(e.local_name().into_inner(), false, &e));
            }
            Ok(Event::Empty(e)) => f(Item::Tag(e.local_name().into_inner(), false, &e)),
            Ok(Event::End(e)) => {
                if e.local_name().into_inner() == text_tag {
                    depth_in_text = depth_in_text.saturating_sub(1);
                }
                f(Item::Tag(e.local_name().into_inner(), true, &empty));
            }
            Ok(Event::Text(t)) if depth_in_text > 0 => f(Item::Text(&t.xml10_content())),
            Ok(Event::CData(t)) if depth_in_text > 0 => f(Item::Text(&t.into_inner())),
            Ok(Event::GeneralRef(g)) if depth_in_text > 0 => {
                let c = if g.is_char_ref() { g.resolve_char_ref().ok().flatten() } else { entity(&g.xml10_content()) };
                if let Some(c) = c {
                    f(Item::Text(c.encode_utf8(&mut [0; 4])));
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn attr(e: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes().flatten().find(|a| a.key.local_name().into_inner() == name).and_then(|a| a.normalized_value(quick_xml::XmlVersion::default()).ok().map(|v| v.into_owned()))
}

fn word_text(z: &mut Zip<'_>) -> Option<String> {
    let xml = part(z, "word/document.xml")?;
    let mut out = String::new();
    walk(&xml, "t", |it| match it {
        Item::Text(t) => out.push_str(t),
        Item::Tag("p", true, _) | Item::Tag("br", false, _) => out.push('\n'),
        Item::Tag("tab", false, _) | Item::Tag("tc", true, _) => out.push('\t'),
        _ => {}
    });
    Some(out)
}

fn slide_number(name: &str) -> Option<u32> {
    name.strip_prefix("ppt/slides/slide")?.strip_suffix(".xml")?.parse().ok()
}

fn slides_text(z: &mut Zip<'_>) -> Option<String> {
    let mut slides: Vec<(u32, String)> = z.file_names().filter_map(|n| slide_number(n).map(|k| (k, n.to_string()))).collect();
    if slides.is_empty() {
        return None;
    }
    slides.sort();
    let mut out = String::new();
    for (k, name) in slides {
        let Some(xml) = part(z, &name) else { continue };
        out.push_str(&format!("── Slide {k} ──\n"));
        let mut body = String::new();
        walk(&xml, "t", |it| match it {
            Item::Text(t) => body.push_str(t),
            Item::Tag("p", true, _) => body.push('\n'),
            _ => {}
        });
        let body = body.lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n");
        out.push_str(&body);
        out.push_str("\n\n");
    }
    Some(out)
}

/// One worksheet as rows of cell text.
pub struct Sheet {
    pub names: Vec<String>,
    pub name: String,
    pub rows: Vec<Vec<String>>,
    pub truncated: bool,
}

fn col_index(cell_ref: &str) -> Option<usize> {
    let letters: String = cell_ref.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    if letters.is_empty() {
        return None;
    }
    Some(letters.bytes().fold(0usize, |n, b| n * 26 + (b.to_ascii_uppercase() - b'A' + 1) as usize) - 1)
}

fn shared_strings(z: &mut Zip<'_>) -> Vec<String> {
    let Some(xml) = part(z, "xl/sharedStrings.xml") else { return vec![] };
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_rph = false;
    let mut r = Reader::from_str(&xml);
    let mut in_t = false;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => match e.local_name().into_inner() {
                "si" => cur.clear(),
                "t" => in_t = true,
                "rPh" => in_rph = true, // phonetic hints are not part of the text
                _ => {}
            },
            Ok(Event::Empty(e)) if e.local_name().into_inner() == "si" => out.push(String::new()),
            Ok(Event::End(e)) => match e.local_name().into_inner() {
                "si" => out.push(std::mem::take(&mut cur)),
                "t" => in_t = false,
                "rPh" => in_rph = false,
                _ => {}
            },
            Ok(Event::Text(t)) if in_t && !in_rph => cur.push_str(&t.xml10_content()),
            Ok(Event::GeneralRef(g)) if in_t && !in_rph => {
                let c = if g.is_char_ref() { g.resolve_char_ref().ok().flatten() } else { entity(&g.xml10_content()) };
                if let Some(c) = c {
                    cur.push(c);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// Sheet names in order and the part path of each.
fn sheet_parts(z: &mut Zip<'_>) -> Vec<(String, String)> {
    let mut rels = HashMap::new();
    if let Some(xml) = part(z, "xl/_rels/workbook.xml.rels") {
        walk(&xml, "", |it| {
            if let Item::Tag("Relationship", false, e) = it {
                if let (Some(id), Some(t)) = (attr(e, "Id"), attr(e, "Target")) {
                    let t = t.trim_start_matches('/').to_string();
                    rels.insert(id, if t.starts_with("xl/") { t } else { format!("xl/{t}") });
                }
            }
        });
    }
    let mut out = vec![];
    if let Some(xml) = part(z, "xl/workbook.xml") {
        walk(&xml, "", |it| {
            if let Item::Tag("sheet", false, e) = it {
                if let (Some(name), Some(id)) = (attr(e, "name"), attr(e, "id")) {
                    if let Some(p) = rels.get(&id) {
                        out.push((name, p.clone()));
                    }
                }
            }
        });
    }
    out
}

fn read_sheet(xml: &str, strings: &[String], max_rows: usize, max_cols: usize) -> (Vec<Vec<String>>, bool) {
    let mut rows: Vec<Vec<String>> = vec![];
    let mut truncated = false;
    let mut r = Reader::from_str(xml);
    let (mut row_idx, mut col, mut kind, mut val, mut in_v) = (0usize, 0usize, String::new(), String::new(), false);
    let mut next_row = 0usize;
    let mut next_col = 0usize;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) if e.local_name().into_inner() == "row" => {
                row_idx = attr(&e, "r").and_then(|v| v.parse::<usize>().ok()).map(|n| n - 1).unwrap_or(next_row);
                next_row = row_idx + 1;
                next_col = 0;
            }
            Ok(Event::Start(e)) if e.local_name().into_inner() == "c" => {
                col = attr(&e, "r").and_then(|v| col_index(&v)).unwrap_or(next_col);
                next_col = col + 1;
                kind = attr(&e, "t").unwrap_or_default();
                val.clear();
            }
            Ok(Event::Start(e)) if matches!(e.local_name().into_inner(), "v" | "t") => in_v = true,
            Ok(Event::End(e)) if matches!(e.local_name().into_inner(), "v" | "t") => in_v = false,
            Ok(Event::Text(t)) if in_v => val.push_str(&t.xml10_content()),
            Ok(Event::GeneralRef(g)) if in_v => {
                if let Some(c) = if g.is_char_ref() { g.resolve_char_ref().ok().flatten() } else { entity(&g.xml10_content()) } {
                    val.push(c);
                }
            }
            Ok(Event::End(e)) if e.local_name().into_inner() == "c" => {
                let text = match kind.as_str() {
                    "s" => val.trim().parse::<usize>().ok().and_then(|i| strings.get(i).cloned()).unwrap_or_default(),
                    "b" => (if val.trim() == "1" { "TRUE" } else { "FALSE" }).to_string(),
                    _ => val.clone(),
                };
                if text.is_empty() {
                    continue;
                }
                if row_idx >= max_rows || col >= max_cols {
                    truncated = true;
                    continue;
                }
                while rows.len() <= row_idx {
                    rows.push(vec![]);
                }
                let row = &mut rows[row_idx];
                while row.len() <= col {
                    row.push(String::new());
                }
                row[col] = text;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    let width = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    for r in &mut rows {
        r.resize(width, String::new());
    }
    (rows, truncated)
}

/// The first worksheet (or `sheet` by name) of a workbook.
pub fn workbook(bytes: &[u8], sheet: Option<&str>) -> Option<Sheet> {
    let mut z = open(bytes)?;
    let parts = sheet_parts(&mut z);
    let (name, path) = sheet.and_then(|s| parts.iter().find(|(n, _)| n == s)).or_else(|| parts.first())?.clone();
    let strings = shared_strings(&mut z);
    let xml = part(&mut z, &path)?;
    let (rows, truncated) = read_sheet(&xml, &strings, MAX_ROWS, MAX_COLS);
    Some(Sheet { names: parts.into_iter().map(|(n, _)| n).collect(), name, rows, truncated })
}

/// All the text of a document, slide deck or workbook (every sheet), for previews and search.
pub fn text(bytes: &[u8], ext: &str) -> Option<String> {
    let mut z = open(bytes)?;
    match ext {
        "docx" | "docm" | "dotx" => word_text(&mut z),
        "pptx" | "pptm" => slides_text(&mut z),
        "xlsx" | "xlsm" => {
            let strings = shared_strings(&mut z);
            let mut out = String::new();
            for (name, path) in sheet_parts(&mut z) {
                let Some(xml) = part(&mut z, &path) else { continue };
                let (rows, _) = read_sheet(&xml, &strings, usize::MAX, usize::MAX);
                out.push_str(&format!("── {name} ──\n"));
                for r in rows {
                    out.push_str(&r.join("\t"));
                    out.push('\n');
                }
            }
            Some(out)
        }
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    pub fn make_zip(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            for (name, body) in parts {
                w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                w.write_all(body.as_bytes()).unwrap();
            }
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    pub fn sample_docx(text: &str) -> Vec<u8> {
        make_zip(&[(
            "word/document.xml",
            &format!(
                r#"<?xml version="1.0"?><w:document xmlns:w="x"><w:body><w:p><w:r><w:t>Quarterly report</w:t></w:r></w:p><w:p><w:r><w:t xml:space="preserve">{text} &amp; more</w:t></w:r><w:r><w:tab/><w:t>tabbed</w:t></w:r></w:p></w:body></w:document>"#
            ),
        )])
    }

    #[test]
    fn reads_word_documents() {
        let t = text(&sample_docx("Revenue grew"), "docx").unwrap();
        assert_eq!(t, "Quarterly report\nRevenue grew & more\ttabbed\n");
    }

    #[test]
    fn reads_slides_in_order() {
        let z = make_zip(&[
            ("ppt/slides/slide10.xml", r#"<p:sld xmlns:a="a" xmlns:p="p"><a:p><a:r><a:t>Ten</a:t></a:r></a:p></p:sld>"#),
            ("ppt/slides/slide2.xml", r#"<p:sld xmlns:a="a" xmlns:p="p"><a:p><a:r><a:t>Two</a:t></a:r></a:p><a:p><a:r><a:t>Second line</a:t></a:r></a:p></p:sld>"#),
        ]);
        assert_eq!(text(&z, "pptx").unwrap(), "── Slide 2 ──\nTwo\nSecond line\n\n── Slide 10 ──\nTen\n\n");
    }

    pub fn sample_xlsx() -> Vec<u8> {
        make_zip(&[
            ("xl/workbook.xml", r#"<workbook xmlns:r="r"><sheets><sheet name="Budget" sheetId="1" r:id="rId1"/><sheet name="Notes" sheetId="2" r:id="rId2"/></sheets></workbook>"#),
            ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Target="/xl/worksheets/sheet2.xml"/></Relationships>"#),
            ("xl/sharedStrings.xml", r#"<sst><si><t>Item</t></si><si><t>Cost</t></si><si><r><t>Rent</t></r><r><t xml:space="preserve"> &amp; power</t></r></si></sst>"#),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="3"><c r="A3" t="s"><v>2</v></c><c r="C3"><v>1250.5</v></c><c r="D3" t="b"><v>1</v></c></row></sheetData></worksheet>"#,
            ),
            ("xl/worksheets/sheet2.xml", r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>hello</t></is></c></row></sheetData></worksheet>"#),
        ])
    }

    #[test]
    fn reads_workbooks() {
        let b = sample_xlsx();
        let s = workbook(&b, None).unwrap();
        assert_eq!(s.names, vec!["Budget", "Notes"]);
        assert_eq!(s.name, "Budget");
        assert_eq!(
            s.rows,
            vec![
                vec!["Item".to_string(), "Cost".into(), "".into(), "".into()],
                vec!["".into(), "".into(), "".into(), "".into()],
                vec!["Rent & power".into(), "".into(), "1250.5".into(), "TRUE".into()],
            ]
        );
        assert_eq!(workbook(&b, Some("Notes")).unwrap().rows, vec![vec!["hello".to_string()]]);
        let all = text(&b, "xlsx").unwrap();
        assert!(all.contains("Rent & power") && all.contains("── Notes ──\nhello"));
        assert_eq!(col_index("AA12"), Some(26));
    }

    #[test]
    fn garbage_is_not_a_document() {
        assert!(text(b"not a zip", "docx").is_none());
        assert!(text(&make_zip(&[("other.xml", "<x/>")]), "docx").is_none());
    }
}
