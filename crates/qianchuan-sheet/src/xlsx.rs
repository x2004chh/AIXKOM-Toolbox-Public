use qianchuan_domain::{
    excel::{XmlCell, XmlRow, excel_rows_partial},
    products::{Book, Sheet},
};
use quick_xml::{Reader, events::Event};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
};
const ERROR: &str = "ValueError: 无法读取 XLSX 工作簿，请重新导出。";
#[derive(Default)]
struct Node {
    name: String,
    attrs: BTreeMap<String, String>,
    text: String,
    children: Vec<Node>,
}
impl Node {
    fn attr(&self, k: &str, default: &str) -> String {
        self.attrs
            .get(k)
            .map(String::as_str)
            .unwrap_or(default)
            .into()
    }
    fn children(&self, k: &str) -> impl Iterator<Item = &Node> {
        self.children.iter().filter(move |n| n.name == k)
    }
    fn child(&self, k: &str) -> Option<&Node> {
        self.children(k).next()
    }
    fn texts(&self, k: &str, out: &mut Vec<String>) {
        let mut pending = vec![self];
        while let Some(n) = pending.pop() {
            if n.name == k {
                out.push(n.text.clone());
            }
            pending.extend(n.children.iter().rev());
        }
    }
}
impl Drop for Node {
    fn drop(&mut self) {
        let mut pending = std::mem::take(&mut self.children);
        while let Some(mut n) = pending.pop() {
            pending.append(&mut n.children);
        }
    }
}
fn local(b: &str) -> String {
    b.rsplit(':').next().unwrap_or("").into()
}
fn xml(data: &[u8]) -> Result<Node, String> {
    // ElementTree accepts BOMs and UTF-16 autodetection before parsing the declaration.
    let decoded;
    let utf16 = data.starts_with(&[0xff, 0xfe])
        || data.starts_with(&[0xfe, 0xff])
        || data.starts_with(b"<\0")
        || data.starts_with(b"\0<");
    let data = if data.starts_with(&[0xff, 0xfe]) || data.starts_with(b"<\0") {
        let bytes = data.strip_prefix(&[0xff, 0xfe]).unwrap_or(data);
        if !bytes.len().is_multiple_of(2) {
            return Err(ERROR.into());
        }
        decoded = String::from_utf16(
            &bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>(),
        )
        .map_err(|_| ERROR)?;
        decoded.as_bytes()
    } else if data.starts_with(&[0xfe, 0xff]) || data.starts_with(b"\0<") {
        let bytes = data.strip_prefix(&[0xfe, 0xff]).unwrap_or(data);
        if !bytes.len().is_multiple_of(2) {
            return Err(ERROR.into());
        }
        decoded = String::from_utf16(
            &bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_be_bytes([b[0], b[1]]))
                .collect::<Vec<_>>(),
        )
        .map_err(|_| ERROR)?;
        decoded.as_bytes()
    } else {
        data
    };
    let head = String::from_utf8_lossy(&data[..data.len().min(200)]);
    let declaration = head
        .trim_start_matches('\u{feff}')
        .strip_prefix("<?xml")
        .and_then(|s| s.split_once("?>").map(|v| v.0))
        .and_then(|s| s.split_once("encoding"))
        .and_then(|(_, s)| s.split_once('='))
        .and_then(|(_, s)| {
            let s = s.trim_start();
            let q = s.chars().next()?;
            s.get(1..)?.split_once(q).map(|v| v.0)
        });
    let transcoded;
    let data = match declaration.map(str::to_ascii_lowercase).as_deref() {
        Some("utf-16" | "utf-16le" | "utf-16be") if !utf16 => return Err(ERROR.into()),
        Some("utf-8" | "us-ascii" | "ascii") if utf16 => return Err(ERROR.into()),
        Some("us-ascii" | "ascii") if !data.is_ascii() => return Err(ERROR.into()),
        Some("iso-8859-1" | "iso8859-1") if !utf16 => {
            transcoded = data.iter().map(|b| char::from(*b)).collect::<String>();
            transcoded.as_bytes()
        }
        Some("utf-8" | "utf-16" | "utf-16le" | "utf-16be" | "us-ascii" | "ascii") | None => data,
        Some(_) => {
            return Err(format!(
                "LookupError: unknown encoding: {}",
                declaration.unwrap()
            ));
        }
    };
    std::str::from_utf8(data).map_err(|_| ERROR)?;
    let mut reader = Reader::from_reader(data);
    let mut stack = vec![Node::default()];
    let mut entities = BTreeMap::<String, String>::new();
    let mut expansion_bytes = 0usize;
    loop {
        let event = reader.read_event().map_err(|_| ERROR)?;
        // A UTF-8 BOM shifts raw byte offsets relative to the XML reader.
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                let mut n = Node {
                    name: local(e.name().as_ref()),
                    attrs: BTreeMap::new(),
                    text: String::new(),
                    children: Vec::new(),
                };
                for a in e.attributes() {
                    let a = a.map_err(|_| ERROR)?;
                    n.attrs.insert(
                        local(a.key.as_ref()),
                        a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            .map_err(|_| ERROR)?
                            .into_owned(),
                    );
                }
                if empty {
                    stack.last_mut().ok_or(ERROR)?.children.push(n);
                } else {
                    stack.push(n);
                }
            }
            Event::End(_) => {
                if stack.len() < 2 {
                    return Err(ERROR.into());
                }
                let n = stack.pop().unwrap();
                stack.last_mut().unwrap().children.push(n);
            }
            Event::Text(e) => {
                stack.last_mut().unwrap().text.push_str(&e.xml10_content());
            }
            Event::CData(e) => stack.last_mut().unwrap().text.push_str(&e.xml10_content()),
            Event::GeneralRef(e) => {
                let name = e.xml10_content();
                let value = expand_entity(&format!("&{name};"), &entities, 0)?;
                expansion_bytes = expansion_bytes.saturating_add(value.len());
                if expansion_bytes > 8 * 1024 * 1024 {
                    return Err(ERROR.into());
                }
                stack.last_mut().unwrap().text.push_str(&value);
            }
            Event::DocType(e) => {
                let text = e.xml10_content();
                let mut rest = text.as_ref();
                while let Some((_, declaration)) = rest.split_once("<!ENTITY") {
                    let declaration = declaration.trim_start();
                    let end = declaration.find(char::is_whitespace).ok_or(ERROR)?;
                    let name = &declaration[..end];
                    let value = declaration[end..].trim_start();
                    let quote = value.chars().next().ok_or(ERROR)?;
                    if matches!(quote, '\'' | '"') {
                        let (value, tail) = value[1..].split_once(quote).ok_or(ERROR)?;
                        entities.entry(name.into()).or_insert_with(|| value.into());
                        rest = tail;
                    } else {
                        // External entities are never fetched (ElementTree also rejects their use).
                        rest = value.split_once('>').ok_or(ERROR)?.1;
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.len() != 1 || stack[0].children.len() != 1 {
        return Err(ERROR.into());
    }
    Ok(stack.pop().unwrap().children.remove(0))
}
fn expand_entity(
    raw: &str,
    entities: &BTreeMap<String, String>,
    depth: usize,
) -> Result<String, String> {
    if depth > 20 || raw.len() > 8 * 1024 * 1024 {
        return Err(ERROR.into());
    }
    let mut resolved = BTreeMap::new();
    let mut expanded_size = raw.len();
    for part in raw.split('&').skip(1) {
        let name = part.split(';').next().ok_or(ERROR)?;
        if let Some(value) = entities.get(name) {
            if !resolved.contains_key(name) {
                resolved.insert(name, expand_entity(value, entities, depth + 1)?);
            }
            expanded_size = expanded_size.saturating_add(resolved[name].len());
            if expanded_size > 8 * 1024 * 1024 {
                return Err(ERROR.into());
            }
        }
    }
    let value = quick_xml::escape::unescape_with(raw, |name| {
        quick_xml::escape::resolve_predefined_entity(name)
            .or_else(|| resolved.get(name).map(String::as_str))
    })
    .map_err(|_| ERROR)?
    .into_owned();
    if value.len() > 8 * 1024 * 1024 {
        return Err(ERROR.into());
    }
    Ok(value)
}
pub fn read(bytes: &[u8]) -> Result<Book, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| ERROR)?;
    if zip.len()>16384 {return Err(ERROR.into())}
    let mut total = 0u64;
    for i in 0..zip.len() {
        total = total.saturating_add(zip.by_index(i).map_err(|_| ERROR)?.size());
    }
    if total > 256 * 1024 * 1024 {
        return Err("ValueError: 表格解压后过大，请把在售商品单独导出为 CSV。".into());
    }
    let mut member = |name: &str| -> Result<Node, String> {
        let mut buf = Vec::new();
        zip.by_name(name)
            .map_err(|_| ERROR)?
            .take(256 * 1024 * 1024 + 1)
            .read_to_end(&mut buf)
            .map_err(|_| ERROR)?;
        if buf.len()>256*1024*1024 {return Err(ERROR.into())}
        xml(&buf)
    };
    let workbook = member("xl/workbook.xml")?;
    let rels = member("xl/_rels/workbook.xml.rels")?;
    let mut strings = Vec::new();
    // Optional files must distinguish absence from malformed content.
    let mut formats = Vec::new();
    let names: Vec<String> = zip.file_names().map(|n|n.map(|s|s.into_owned())).collect::<Result<_,_>>().map_err(|_|ERROR)?;
    let mut member = |name: &str| -> Result<Node, String> {
        let mut buf = Vec::new();
        zip.by_name(name)
            .map_err(|_| ERROR)?
            .take(256 * 1024 * 1024 + 1)
            .read_to_end(&mut buf)
            .map_err(|_| ERROR)?;
        if buf.len()>256*1024*1024 {return Err(ERROR.into())}
        xml(&buf)
    };
    if names.iter().any(|n| n == "xl/sharedStrings.xml") {
        let root = member("xl/sharedStrings.xml")?;
        for si in root.children("si") {
            let mut t = Vec::new();
            si.texts("t", &mut t);
            strings.push(t.join(""));
        }
    }
    if names.iter().any(|n| n == "xl/styles.xml") {
        let root = member("xl/styles.xml")?;
        let mut fmts: BTreeMap<String, String> = [("0", "General"), ("1", "0"), ("49", "@")]
            .into_iter()
            .map(|(a, b)| (a.into(), b.into()))
            .collect();
        if let Some(n) = root.child("numFmts") {
            for f in n.children("numFmt") {
                fmts.insert(f.attr("numFmtId", ""), f.attr("formatCode", ""));
            }
        }
        if let Some(n) = root.child("cellXfs") {
            for f in n.children("xf") {
                formats.push(fmts.get(&f.attr("numFmtId", "0")).cloned());
            }
        }
    }
    let mut sheets = Vec::new();
    if let Some(list) = workbook.child("sheets") {
        for sheet in list.children("sheet") {
            if sheet.attr("state", "visible") != "visible" {
                continue;
            }
            let next = (|| -> Result<Sheet, String> {
                let rid = sheet.attr("id", "");
                let rel = rels
                    .children
                    .iter()
                    .find(|r| r.attr("Id", "") == rid && r.attr("TargetMode", "") != "External")
                    .ok_or(ERROR)?;
                let target = rel.attr("Target", "");
                let full = if target.starts_with('/') {
                    target.trim_start_matches('/').to_owned()
                } else {
                    format!("xl/{target}")
                };
                let mut parts = Vec::new();
                for p in full.split('/') {
                    match p {
                        "." | "" => {}
                        ".." => {
                            if parts.last().is_some_and(|p| *p != "..") {
                                parts.pop();
                            } else {
                                parts.push("..");
                            }
                        }
                        _ => parts.push(p),
                    }
                }
                let content = member(&parts.join("/"))?;
                let mut rows = Vec::new();
                if let Some(data) = content.child("sheetData") {
                    for row in data.children("row") {
                        let mut cells = Vec::new();
                        for c in row.children("c") {
                            let mut inline = Vec::new();
                            c.texts("t", &mut inline);
                            cells.push(XmlCell {
                                reference: c.attr("r", ""),
                                storage: c.attr("t", "n"),
                                value: c.child("v").map(|v| v.text.clone()).unwrap_or_default(),
                                formula: c.child("f").map(|f| f.text.clone()),
                                inline,
                                style: c.attrs.get("s").cloned(),
                            });
                        }
                        rows.push(XmlRow {
                            line: row.attr("r", "?"),
                            cells,
                        });
                    }
                }
                let (rows, error) = excel_rows_partial(&rows, &strings, &formats);
                Ok(Sheet {
                    error,
                    label: format!("{} ", sheet.attr("name", "工作表")),
                    rows,
                })
            })();
            match next {
                Ok(sheet) => {
                    let failed = sheet.error.is_some();
                    sheets.push(sheet);
                    if failed {
                        break;
                    }
                }
                Err(error) => {
                    return Ok(Book {
                        sheets,
                        error: Some(error),
                    });
                }
            }
        }
    }
    Ok(Book {
        sheets,
        error: None,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed() {
        assert!(read(b"invalid").is_err());
        assert!(xml(b"<x>").is_err());
    }
    fn archive(entries: &[(&str, &str)]) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }
    #[test]
    fn archive_errors_have_distinct_iteration_positions() {
        let wb = "<workbook xmlns:r='rel'><sheets><sheet r:id='1'/><sheet r:id='2'/></sheets></workbook>";
        let rels = "<Relationships><Relationship Id='1' Target='../sheet.xml'/><Relationship Id='2' Target='missing.xml'/></Relationships>";
        let valid = "<worksheet><sheetData><row r='1'><c r='A1'><v>123</v></c></row></sheetData></worksheet>";
        let data = archive(&[
            ("xl/workbook.xml", wb),
            ("xl/_rels/workbook.xml.rels", rels),
            ("sheet.xml", valid),
        ]);
        let book = read(&data).unwrap();
        assert_eq!(book.sheets.len(), 1);
        assert_eq!(book.error.as_deref(), Some(ERROR));
        assert!(book.sheets[0].error.is_none());
        let invalid = valid.replace("r='A1'", "");
        let data = archive(&[
            ("xl/workbook.xml", wb),
            ("xl/_rels/workbook.xml.rels", rels),
            ("sheet.xml", &invalid),
        ]);
        let book = read(&data).unwrap();
        assert_eq!(book.sheets.len(), 1);
        assert!(book.sheets[0].error.is_some());
        assert!(book.error.is_none());
        assert!(read(&archive(&[("xl/workbook.xml", "<broken")])).is_err());
    }
    #[test]
    fn entities() {
        assert_eq!(xml(b"<x>a&amp;b</x>").unwrap().text, "a&b");
        assert_eq!(
            xml(b"<!DOCTYPE x [<!ENTITY a '12'><!ENTITY b '&a;3'>]><x>&b;</x>")
                .unwrap()
                .text,
            "123"
        );
        assert!(xml(b"<!DOCTYPE x [<!ENTITY a '&a;'>]><x>&a;</x>").is_err());
        assert!(xml(b"<!DOCTYPE x [<!ENTITY a SYSTEM 'file:///absent'>]><x>&a;</x>").is_err());
    }
    #[test]
    fn encodings_namespaces_and_deep_tree() {
        let bytes: Vec<_> = "<x>text</x>"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(xml(&bytes).unwrap().text, "text");
        assert_eq!(
            xml(b"<s:x xmlns:s='urn:test'>text</s:x>").unwrap().name,
            "x"
        );
        assert_eq!(xml(b"<x xmlns='urn:test'>text</x>").unwrap().name, "x");
        let deep = format!("{}text{}", "<x>".repeat(10000), "</x>".repeat(10000));
        let n = xml(deep.as_bytes()).unwrap();
        let mut text = Vec::new();
        n.texts("x", &mut text);
        assert_eq!(text.last().unwrap(), "text");
        assert!(xml(&[0xff, 0xfe, 0]).is_err());
        assert!(xml(b"<?xml version='1.0' encoding='UTF-16'?><x/>").is_err());
        assert!(
            xml(b"<?xml version='1.0' encoding='invalid'?><x/>")
                .err()
                .unwrap()
                .starts_with("LookupError:")
        );
        assert_eq!(
            xml(b"<?xml version='1.0' encoding='ISO-8859-1'?><x>caf\xe9</x>")
                .unwrap()
                .text,
            "café"
        );
    }
}
