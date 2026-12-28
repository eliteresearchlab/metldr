//! Read one named sheet and one inclusive, one-based rectangle. No files are extracted.
pub(crate) mod copy;
pub(crate) use copy::documents;
use super::{MAX_INPUT, OVER, Output, Range};
use serde::Serialize;
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    io::{self, BufReader, Cursor, Read},
};
use unicode_normalization::UnicodeNormalization;
use xml::{
    attribute::OwnedAttribute,
    reader::{ParserConfig2, XmlEvent as Event},
};
use zip::{CompressionMethod, ZipArchive};

type Result<T> = std::result::Result<T, &'static str>;
const BAD: &str = "invalid or unsupported workbook";
const LIMIT: &str = "workbook structure exceeds reader limits";
const MAX_ROWS: usize = 1_048_576;
const MAX_COLS: usize = 16_384;
const XML_TEXT: usize = 128 << 10;
const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const SHEET: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const TABLE: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const TEXT: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";

/// Numeric values stay lexical to preserve precision. Formulas and their caches are distinct.
#[derive(Clone, Default, Serialize)]
struct Value {
    #[serde(rename = "type")]
    kind: &'static str,
    value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    formula: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shared_from: Option<[usize; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    serial: Option<String>,
}

struct Grid {
    range: Range,
    rows: Vec<Vec<Option<Value>>>,
    room: usize,
}

impl Grid {
    fn intersects(&self, first: (usize, usize), last: (usize, usize)) -> bool {
        first.0 <= self.range.end.row
            && last.0 >= self.range.start.row
            && first.1 <= self.range.end.col
            && last.1 >= self.range.start.col
    }

    // Intersect row and column runs before iterating, including ODS empty padding.
    fn put(&mut self, first: (usize, usize), last: (usize, usize), mut cell: Value) -> Result<()> {
        let start = self.range.start;
        let end = (last.0.min(self.range.end.row), last.1.min(self.range.end.col));
        let bytes = cell.value.len() + cell.serial.as_ref().map_or(0, String::len);
        for r in first.0.max(start.row)..=end.0 {
            for c in first.1.max(start.col)..=end.1 {
                // A repeated ODS formula can contain relative references. Only the first
                // coordinate owns its literal expression, just as for an XLSX shared group.
                if (r, c) != first && cell.formula.take().is_some() {
                    cell.shared_from = Some([first.0, first.1]);
                }
                let cost = bytes + cell.formula.as_ref().map_or(0, String::len);
                self.room = self.room.checked_sub(cost).ok_or(OVER)?;
                let slot = &mut self.rows[r - start.row][c - start.col];
                if (r, c) == end {
                    *slot = Some(cell);
                    return Ok(());
                }
                *slot = Some(cell.clone());
            }
        }
        Ok(())
    }
}

pub fn select(input: &[u8], sheet: &str, range: Range, budget: usize) -> Result<String> {
    if sheet.is_empty() || range.end.row > MAX_ROWS || range.end.col > MAX_COLS {
        return Err(BAD);
    }
    // Even an empty cell costs four JSON bytes (null). Never size from a workbook dimension.
    let budget = budget.min(metldr_conversation::MAX_QUESTION_BYTES);
    range.cell_count(budget / 4)?;
    if sheet.len() > budget {
        return Err(OVER);
    }
    let height = range.end.row - range.start.row + 1;
    let width = range.end.col - range.start.col + 1;
    let mut grid = Grid { range, rows: vec![vec![None; width]; height], room: budget };
    scan(input, Some((sheet, &mut grid)))?;
    #[derive(Serialize)]
    struct Block<'a> {
        sheet: &'a str,
        range: [[usize; 2]; 2],
        rows: &'a [Vec<Option<Value>>],
    }
    let range = [[range.start.row, range.start.col], [range.end.row, range.end.col]];
    let mut out = Output(Vec::new(), budget);
    serde_json::to_writer(&mut out, &Block { sheet, range, rows: &grid.rows }).map_err(|_| OVER)?;
    String::from_utf8(out.0).map_err(|_| BAD)
}

/// Enumerate labels in workbook order without selecting any cells.
pub fn sheet_names(input: &[u8], expected: &str) -> Result<Vec<String>> {
    let (format, names) = scan(input, None)?;
    if format != expected { return Err("wrong workbook format"); }
    Ok(names)
}

#[derive(Default)]
struct Names {
    ordered: Vec<String>,
    seen: HashSet<String>,
    bytes: usize,
}

impl Names {
    fn add(&mut self, label: &str) -> Result<()> {
        self.bytes += label.len();
        if self.bytes > XML_TEXT || self.ordered.len() >= 4096 {
            return Err(LIMIT);
        }
        if label.trim().is_empty()
            || label.chars().any(char::is_control)
            || !self.seen.insert(label.trim().to_uppercase().nfc().collect())
        {
            return Err("missing or ambiguous sheet name");
        }
        self.ordered.push(label.to_owned());
        Ok(())
    }
}

fn scan(input: &[u8], selection: Option<(&str, &mut Grid)>) -> Result<(&'static str, Vec<String>)> {
    if input.len() > MAX_INPUT {
        return Err("input exceeds 64 MiB");
    }
    let mut book = Book::open(input)?;
    let mut names = Names::default();
    let format = book.format()?;
    if format == "xlsx" {
        xlsx(&mut book, &mut names, selection)?;
    } else {
        ods(&mut book, &mut names, selection)?;
    }
    if names.ordered.is_empty() {
        return Err("sheet not found");
    }
    book.finish()?;
    Ok((format, names.ordered))
}

struct Book<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    read: Vec<bool>,
    events: usize,
}

impl<'a> Book<'a> {
    fn open(input: &'a [u8]) -> Result<Self> {
        // Bound metadata before the ZIP library allocates its central directory.
        // Accept a single classic directory, no ZIP64 locator or comment.
        let end = input.len().checked_sub(22).ok_or(BAD)?;
        let tail = &input[end..];
        if !tail.starts_with(b"PK\x05\x06\0\0\0\0")
            || tail[20..] != [0, 0]
            || tail[8..10] != tail[10..12]
            || (end >= 20 && &input[end - 20..end - 16] == b"PK\x06\x07")
        {
            return Err(BAD);
        }
        let count = u16::from_le_bytes([tail[10], tail[11]]) as usize;
        let size = u32::from_le_bytes(tail[12..16].try_into().map_err(|_| BAD)?) as usize;
        let offset = u32::from_le_bytes(tail[16..20].try_into().map_err(|_| BAD)?) as usize;
        if count > 4096 || size > 4 << 20 || offset.checked_add(size) != Some(end) {
            return Err(LIMIT);
        }
        let mut zip = ZipArchive::new(Cursor::new(input)).map_err(|_| BAD)?;
        if zip.len() != count || zip.offset() != 0 {
            return Err(BAD);
        }
        zip.validate_header_consistency().map_err(|_| BAD)?;
        let mut left = 256u64 << 20;
        for i in 0..count {
            let file = zip.by_index_data(i).map_err(|_| BAD)?;
            let name = std::str::from_utf8(file.name_raw()).map_err(|_| BAD)?;
            if file.encrypted()
                || file.is_symlink()
                || name.len() > 1024
                || name.contains(['\\', ':', '\0'])
                || !safe_path(name.strip_suffix('/').unwrap_or(name))
                || !matches!(file.compression(), CompressionMethod::Stored | CompressionMethod::Deflated)
            {
                return Err(BAD);
            }
            left = left.checked_sub(file.size()).ok_or("workbook exceeds 256 MiB decompressed")?;
        }
        Ok(Self { zip, read: vec![false; count], events: 4_000_000 })
    }

    fn format(&self) -> Result<&'static str> {
        match (self.has("xl/workbook.xml"), self.has("content.xml")) {
            (true, false) => Ok("xlsx"),
            (false, true) => Ok("ods"),
            _ => Err(BAD),
        }
    }

    fn has(&self, path: &str) -> bool {
        self.zip.index_for_name_raw(path.as_bytes()).is_some()
    }

    fn consume(&mut self, i: usize, parse: impl FnOnce(&mut dyn Read) -> Result<()>) -> Result<()> {
        if std::mem::replace(&mut self.read[i], true) {
            return Err(BAD);
        }
        let file = self.zip.by_index(i).map_err(|_| BAD)?;
        let size = file.size();
        let mut input = file.take(size + 1);
        parse(&mut input)?;
        io::copy(&mut input, &mut io::sink()).map_err(|_| BAD)?;
        if input.limit() != 1 {
            return Err(BAD);
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        // Unselected entries also count. Reach EOF for exact length and CRC before returning data.
        for i in 0..self.read.len() {
            if !self.read[i] {
                self.consume(i, |_| Ok(()))?;
            }
        }
        Ok(())
    }

    fn xml(&mut self, path: &str, mut visit: impl FnMut(&[&str], &Event) -> Result<()>) -> Result<()> {
        let i = self.zip.index_for_name_raw(path.as_bytes()).ok_or(BAD)?;
        let mut left = self.events;
        self.consume(i, |input| {
            let allowance = Cell::new(XML_TEXT);
            let mut parser = ParserConfig2::new()
                .allow_multiple_root_elements(false)
                .max_entity_expansion_length(0)
                .max_entity_expansion_depth(0)
                .max_attributes(128)
                .max_name_length(256)
                .max_attribute_length(XML_TEXT)
                .max_data_length(XML_TEXT)
                .whitespace_to_characters(true)
                .cdata_to_characters(true)
                .coalesce_characters(false)
                .ignore_comments(false)
                .create_reader(BufReader::new(XmlInput { input, prefix: 0, allowance: &allowance }));
            let mut stack = Vec::new();
            loop {
                left = left.checked_sub(1).ok_or(LIMIT)?;
                allowance.set(XML_TEXT);
                let event = parser.next().map_err(|_| BAD)?;
                if parser.doctype().is_some() {
                    return Err(BAD);
                }
                match &event {
                    Event::StartDocument { encoding, .. } if !encoding.eq_ignore_ascii_case("UTF-8") => {
                        return Err(BAD);
                    }
                    Event::StartElement { name, namespace, .. } => {
                        if stack.len() >= 64
                            || namespace.0.len() > 128
                            || namespace.0.values().any(|uri| uri.len() > 512)
                        {
                            return Err(LIMIT);
                        }
                        stack.push(symbol(name.namespace.as_deref().unwrap_or(""), &name.local_name));
                    }
                    Event::EndDocument => break,
                    _ => {}
                }
                visit(&stack, &event)?;
                if matches!(event, Event::EndElement { .. }) {
                    stack.pop().ok_or(BAD)?;
                }
            }
            Ok(())
        })?;
        self.events = left;
        Ok(())
    }
}

fn safe_path(path: &str) -> bool {
    !path.split('/').any(|s| matches!(s, "" | "." | ".."))
}

// Bound each parser step, including the CDATA and namespace declaration paths.
// A step can also use the bytes already in the fixed-size read buffer.
struct XmlInput<'a, 'b> {
    input: &'a mut dyn Read,
    prefix: u16,
    allowance: &'b Cell<usize>,
}
impl Read for XmlInput<'_, '_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(bytes)?;
        self.allowance.set(self.allowance.get().checked_sub(n).ok_or(io::ErrorKind::InvalidData)?);
        for &b in &bytes[..n] {
            if b == 0 || (self.prefix == u16::from_be_bytes(*b"<!") && b == b'D') {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.prefix = (self.prefix << 8) | u16::from(b);
        }
        Ok(n)
    }
}

fn symbol(ns: &str, local: &str) -> &'static str {
    let known: &[&'static str] = match ns {
        WORD => return match local {
            "p" => "w:p",
            "r" => "w:r",
            "t" => "w:t",
            "instrText" => "w:instrText",
            _ => "?",
        },
        SHEET => &[
            "workbook",
            "workbookPr",
            "styleSheet",
            "numFmts",
            "numFmt",
            "cellXfs",
            "xf",
            "sheets",
            "sheet",
            "worksheet",
            "sheetData",
            "row",
            "c",
            "v",
            "f",
            "is",
            "r",
            "t",
            "sst",
            "si",
        ],
        PKG => &["Relationships", "Relationship"],
        OFFICE => &["document-content", "body", "spreadsheet", "annotation"],
        TABLE => &[
            "table",
            "table-rows",
            "table-header-rows",
            "table-row-group",
            "table-row",
            "table-cell",
            "covered-table-cell",
        ],
        TEXT => &["p", "s", "tab", "line-break", "span", "a", "sequence-decls"],
        _ => &[],
    };
    known.iter().copied().find(|&s| s == local).unwrap_or("?")
}

fn attr<'a>(attrs: &'a [OwnedAttribute], ns: &str, key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|a| a.name.namespace.as_deref().unwrap_or("") == ns && a.name.local_name == key)
        .map(|a| a.value.as_str())
}

fn number(raw: &str) -> Result<usize> {
    if raw.is_empty() || !raw.bytes().all(|c| c.is_ascii_digit()) {
        return Err(BAD);
    }
    raw.parse().map_err(|_| BAD)
}

fn append(text: &mut String, more: &str) -> Result<()> {
    if more.len() > XML_TEXT.saturating_sub(text.len()) {
        return Err(LIMIT);
    }
    text.push_str(more);
    Ok(())
}

fn validate(value: &Value) -> Result<()> {
    match value.kind {
        "number" | "currency" | "percentage" if !value.value.parse::<f64>().is_ok_and(f64::is_finite) => Err(BAD),
        "boolean" if !matches!(value.value.as_str(), "true" | "false" | "0" | "1") => Err(BAD),
        _ => Ok(()),
    }
}

#[derive(Clone, Copy)]
enum DateFormat {
    Date,
    DateTime,
    Time,
    Elapsed,
}

impl DateFormat {
    // Only infer an unambiguous format. Skip literal text, escapes, colours and locale codes.
    fn custom(code: &str) -> Option<Self> {
        let (mut date, mut time, mut month, mut elapsed) = (false, false, false, false);
        let mut chars = code.chars();
        while let Some(c) = chars.next() {
            match c.to_ascii_lowercase() {
                '"' => {
                    chars.find(|&c| c == '"')?;
                }
                '\\' | '_' | '*' => {
                    chars.next()?;
                }
                '[' => {
                    let rest = chars.as_str();
                    let (group, tail) = rest.split_once(']')?;
                    if group.contains(['<', '=', '>']) {
                        return None;
                    }
                    if matches!(group.to_ascii_lowercase().as_str(), "h" | "hh" | "m" | "mm" | "s" | "ss") {
                        elapsed = true;
                    }
                    chars = tail.chars();
                }
                ';' if chars.as_str() == "@" => break,
                ';' => return None,
                'd' | 'y' => date = true,
                'h' | 's' => time = true,
                'm' => month = true,
                _ => {}
            }
        }
        if elapsed {
            return Some(Self::Elapsed);
        }
        match (date, time) {
            (true, true) => Some(Self::DateTime),
            (_, true) => Some(Self::Time),
            _ if date || month => Some(Self::Date),
            _ => None,
        }
    }

    fn apply(self, cell: &mut Value, epoch_1904: bool) -> Result<()> {
        let serial = cell.value.parse::<f64>().map_err(|_| BAD)?;
        if !(0.0..2_958_466.0).contains(&serial) {
            return Err(BAD);
        }
        let ms = (serial * 86_400_000.0).round() as i64;
        let days = ms / 86_400_000;
        let hours = if matches!(self, Self::Elapsed) { ms / 3_600_000 } else { ms / 3_600_000 % 24 };
        let mut clock = format!("{hours:02}:{:02}:{:02}", ms / 60_000 % 60, ms / 1000 % 60);
        if ms % 1000 != 0 {
            clock.push_str(&format!(".{:03}", ms % 1000));
        }
        cell.serial = Some(std::mem::take(&mut cell.value));
        if matches!(self, Self::Time | Self::Elapsed) {
            cell.kind = if matches!(self, Self::Elapsed) { "duration" } else { "time" };
            cell.value = clock;
            return Ok(());
        }
        // Excel's 1900 calendar includes one fictional day. Never silently shift it to March.
        if !epoch_1904 && days == 60 {
            cell.kind = "excel-date";
            cell.value = "1900-02-29".into();
        } else {
            let day = days
                - if epoch_1904 {
                    24_107
                } else if days < 60 {
                    25_568
                } else {
                    25_569
                };
            let (y, m, d) = crate::schedule::civil(day);
            if y > 9999 {
                return Err(BAD);
            }
            cell.kind = "date";
            cell.value = format!("{y:04}-{m:02}-{d:02}");
        }
        if matches!(self, Self::DateTime) || ms % 86_400_000 != 0 {
            cell.value.push('T');
            cell.value.push_str(&clock);
        }
        Ok(())
    }
}

fn date_formats(book: &mut Book<'_>, part: Option<&str>) -> Result<Vec<Option<DateFormat>>> {
    let Some(part) = part else {
        return Ok(vec![]);
    };
    let mut custom = HashMap::new();
    let mut styles = Vec::new();
    book.xml(part, |path, event| {
        let Event::StartElement { attributes: a, .. } = event else { return Ok(()) };
        match path {
            ["styleSheet", "numFmts", "numFmt"] => {
                let id = number(attr(a, "", "numFmtId").ok_or(BAD)?)?;
                let code = attr(a, "", "formatCode").ok_or(BAD)?;
                if id > 65_535 || custom.insert(id, DateFormat::custom(code)).is_some() {
                    return Err(BAD);
                }
            }
            ["styleSheet", "cellXfs", "xf"] => {
                if styles.len() >= 65_536 {
                    return Err(LIMIT);
                }
                let id = number(attr(a, "", "numFmtId").unwrap_or("0"))?;
                styles.push(if matches!(attr(a, "", "applyNumberFormat"), Some("0" | "false")) {
                    None
                } else {
                    custom.get(&id).copied().unwrap_or(match id {
                        14..=17 => Some(DateFormat::Date),
                        18..=21 | 45 | 47 => Some(DateFormat::Time),
                        22 => Some(DateFormat::DateTime),
                        46 => Some(DateFormat::Elapsed),
                        _ => None,
                    })
                });
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(styles)
}

fn xlsx_kind(attrs: &[OwnedAttribute]) -> Result<&'static str> {
    match attr(attrs, "", "t").unwrap_or("n") {
        "s" => Ok("shared"),
        "str" => Ok("text"),
        "inlineStr" => Ok("inline"),
        "n" => Ok("number"),
        "b" => Ok("boolean"),
        "d" => Ok("date"),
        "e" => Ok("error"),
        _ => Err(BAD),
    }
}

fn xlsx_value(mut cell: Value, has_value: bool, format: Option<DateFormat>, epoch_1904: bool) -> Result<Option<Value>> {
    if cell.formula.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return Err(BAD);
    }
    if !has_value || (cell.value.is_empty() && cell.kind == "number") {
        // Preserve formulas without a cached result. A styled empty number is a blank cell.
        if cell.formula.is_none() && cell.shared_from.is_none() {
            return if cell.kind == "number" { Ok(None) } else { Err(BAD) };
        }
        cell.kind = "blank";
    }
    if cell.kind == "inline" {
        cell.kind = "text";
    }
    validate(&cell)?;
    if cell.kind == "number" && let Some(format) = format {
        format.apply(&mut cell, epoch_1904)?;
    }
    Ok(Some(cell))
}

fn xlsx(book: &mut Book<'_>, names: &mut Names, selection: Option<(&str, &mut Grid)>) -> Result<()> {
    let mut root = false;
    book.xml("_rels/.rels", |path, event| {
        if let (["Relationships", "Relationship"], Event::StartElement { attributes: a, .. }) = (path, event)
            && attr(a, "", "Type").and_then(|s| s.strip_prefix(REL)) == Some("/officeDocument")
        {
            if root
                || !matches!(attr(a, "", "Target"), Some("xl/workbook.xml" | "/xl/workbook.xml"))
                || attr(a, "", "TargetMode").unwrap_or("Internal") != "Internal"
            {
                return Err(BAD);
            }
            root = true;
        }
        Ok(())
    })?;
    if !root {
        return Err(BAD);
    }
    let (mut strings, mut styles) = (None, None);
    let mut parts = HashMap::new();
    let mut room = XML_TEXT;
    book.xml("xl/_rels/workbook.xml.rels", |path, event| {
        if let (["Relationships", "Relationship"], Event::StartElement { attributes: a, .. }) = (path, event) {
            let kind = attr(a, "", "Type").ok_or(BAD)?.strip_prefix(REL);
            if !matches!(kind, Some("/worksheet" | "/chartsheet" | "/styles" | "/sharedStrings")) {
                return Ok(());
            }
            let raw = attr(a, "", "Target").ok_or(BAD)?;
            let local = raw.strip_prefix("/xl/").unwrap_or(raw);
            if attr(a, "", "TargetMode").unwrap_or("Internal") != "Internal"
                || !safe_path(local)
                || local.contains([':', '\\', '?', '#', '%'])
                || !local.ends_with(".xml")
            {
                return Err(BAD);
            }
            let target = format!("xl/{local}");
            match kind {
                Some("/styles") if styles.is_none() => styles = Some(target),
                Some("/sharedStrings") if strings.is_none() => strings = Some(target),
                Some("/worksheet" | "/chartsheet") => {
                    let id = attr(a, "", "Id").ok_or(BAD)?;
                    room = room.checked_sub(id.len() + target.len()).ok_or(LIMIT)?;
                    let path = (kind == Some("/worksheet")).then_some(target);
                    if id.is_empty() || parts.len() >= 4096 || parts.insert(id.to_owned(), path).is_some() {
                        return Err(BAD);
                    }
                }
                _ => return Err(BAD),
            }
        }
        Ok(())
    })?;
    if parts.values().flatten().any(|path| !book.has(path)) {
        return Err(BAD);
    }
    let mut part = None;
    let mut epoch = None;
    book.xml("xl/workbook.xml", |path, event| {
        if let (["workbook", "workbookPr"], Event::StartElement { attributes: a, .. }) = (path, event) {
            if epoch.is_some() {
                return Err(BAD);
            }
            epoch = Some(match attr(a, "", "date1904") {
                Some("true" | "1") => true,
                None | Some("false" | "0") => false,
                _ => return Err(BAD),
            });
        }
        if let (["workbook", "sheets", "sheet"], Event::StartElement { attributes: a, .. }) = (path, event) {
            let id = attr(a, REL, "id").ok_or(BAD)?;
            let Some(target) = parts.remove(id).ok_or(BAD)? else {
                return Ok(());
            };
            let name = attr(a, "", "name").ok_or(BAD)?;
            names.add(name)?;
            if selection.as_ref().is_some_and(|(wanted, _)| *wanted == name) {
                part = Some(target);
            }
        }
        Ok(())
    })?;
    let Some((_, grid)) = selection else { return Ok(()) };
    let part = part.ok_or("sheet not found")?;
    let formats = date_formats(book, styles.as_deref())?;
    let mut format = None;
    let mut groups = HashMap::new();
    let mut needs_expression = false;
    let (mut row, mut col, mut seen) = (0usize, 0usize, false);
    let mut cell: Option<Value> = None;
    let mut has_value = false;
    book.xml(&part, |path, event| {
        match (path, event) {
            (["worksheet", "sheetData"], Event::StartElement { .. }) => {
                if std::mem::replace(&mut seen, true) {
                    return Err(BAD);
                }
            }
            (["worksheet", "sheetData", "row"], Event::StartElement { attributes: a, .. }) => {
                let next = attr(a, "", "r").map(number).transpose()?.unwrap_or(row + 1);
                if next <= row || next > MAX_ROWS {
                    return Err(BAD);
                }
                row = next;
                col = 0;
            }
            (["worksheet", "sheetData", "row", "c"], Event::StartElement { attributes: a, .. }) => {
                let next = if let Some(r) = attr(a, "", "r") {
                    if r.contains([':', '$']) {
                        return Err(BAD);
                    }
                    let at = Range::parse(r)?.start;
                    if at.row != row {
                        return Err(BAD);
                    }
                    at.col
                } else {
                    col + 1
                };
                if next <= col || next > MAX_COLS {
                    return Err(BAD);
                }
                col = next;
                if grid.intersects((row, col), (row, col)) {
                    let kind = xlsx_kind(a)?;
                    let style = attr(a, "", "s").map(number).transpose()?.unwrap_or(0);
                    format = if style == 0 && formats.is_empty() { None } else { *formats.get(style).ok_or(BAD)? };
                    cell = Some(Value { kind, ..Value::default() });
                    has_value = false;
                }
            }
            (["worksheet", "sheetData", "row", "c"], Event::EndElement { .. }) => {
                if let Some(raw) = cell.take()
                    && let Some(value) = xlsx_value(raw, has_value, format, epoch.unwrap_or(false))?
                {
                    grid.put((row, col), (row, col), value)?;
                }
            }
            (["worksheet", "sheetData", .., "row" | "c"], Event::StartElement { .. }) => return Err(BAD),
            (["worksheet", "sheetData", "row", "c", "f"], Event::StartElement { attributes: a, .. }) => {
                let kind = attr(a, "", "t").unwrap_or("normal");
                let area = attr(a, "", "ref").map(Range::parse).transpose()?;
                if cell.is_none()
                    && !area.is_some_and(|r| grid.intersects((r.start.row, r.start.col), (r.end.row, r.end.col)))
                {
                    return Ok(());
                }
                if cell.as_ref().is_some_and(|v| v.formula.is_some() || v.shared_from.is_some()) {
                    return Err(BAD);
                }
                match (kind, area) {
                    ("normal", None) => cell.as_mut().ok_or(BAD)?.formula = Some(String::new()),
                    ("shared", Some(area)) => {
                        let id = number(attr(a, "", "si").ok_or(BAD)?)?;
                        if (area.start.row, area.start.col) != (row, col)
                            || area.end.row > MAX_ROWS || area.end.col > MAX_COLS
                            || groups.len() >= 4096 || groups.insert(id, area).is_some()
                        {
                            return Err(BAD);
                        }
                        needs_expression = true;
                        if let Some(v) = &mut cell {
                            v.formula = Some(String::new());
                        }
                    }
                    ("shared", None) => {
                        // Never disclose an unselected formula or reuse its unshifted references.
                        let id = number(attr(a, "", "si").ok_or(BAD)?)?;
                        let group = groups.get(&id).ok_or(BAD)?;
                        if row > group.end.row || !(group.start.col..=group.end.col).contains(&col) {
                            return Err(BAD);
                        }
                        cell.as_mut().ok_or(BAD)?.shared_from = Some([group.start.row, group.start.col]);
                    }
                    _ => return Err("unsupported formula range"),
                }
            }
            (["worksheet", "sheetData", "row", "c", "f"], Event::Characters(s)) => {
                if !s.trim().is_empty() {
                    needs_expression = false;
                }
                if let Some(v) = &mut cell {
                    append(v.formula.as_mut().ok_or(BAD)?, s)?;
                }
            }
            (["worksheet", "sheetData", "row", "c", "f"], Event::EndElement { .. }) if needs_expression => {
                return Err(BAD);
            }
            (["worksheet", "sheetData", "row", "c", rest @ ..], _) => {
                let Some(v) = &mut cell else {
                    return Ok(());
                };
                match (rest, event) {
                    (["v"] | ["is"], Event::StartElement { .. }) => {
                        if has_value || (rest[0] == "is") != (v.kind == "inline") {
                            return Err(BAD);
                        }
                        has_value = true;
                    }
                    (["v"] | ["is", "t"] | ["is", "r", "t"], Event::Characters(s)) => append(&mut v.value, s)?,
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    if !seen {
        return Err(BAD);
    }
    shared(book, strings.as_deref(), grid)
}

// Retain only referenced entries, never a vector sized from count, uniqueCount or a cell index.
fn shared(book: &mut Book<'_>, path: Option<&str>, grid: &mut Grid) -> Result<()> {
    let mut needed = HashMap::new();
    for v in grid.rows.iter().flatten().flatten().filter(|v| v.kind == "shared") {
        needed.insert(number(&v.value)?, None);
    }
    if needed.is_empty() {
        return Ok(());
    }
    let mut index = 0usize;
    let mut room = grid.room;
    book.xml(path.ok_or(BAD)?, |path, event| {
        match (path, event) {
            (["sst", "si"], Event::StartElement { .. }) => {
                if let Some(value) = needed.get_mut(&index) {
                    *value = Some(String::new());
                }
            }
            (["sst", "si", "t"] | ["sst", "si", "r", "t"], Event::Characters(text)) => {
                if let Some(Some(value)) = needed.get_mut(&index) {
                    room = room.checked_sub(text.len()).ok_or(OVER)?;
                    value.push_str(text);
                }
            }
            (["sst", "si"], Event::EndElement { .. }) => index += 1,
            _ => {}
        }
        Ok(())
    })?;
    for v in grid.rows.iter_mut().flatten().flatten().filter(|v| v.kind == "shared") {
        let value = needed.get(&number(&v.value)?).and_then(Option::as_ref).ok_or(BAD)?;
        grid.room = grid.room.checked_sub(value.len()).ok_or(OVER)?;
        v.value.clone_from(value);
        v.kind = "text";
    }
    Ok(())
}

fn run_end(previous: usize, repeat: Option<&str>, limit: usize) -> Result<usize> {
    let n = repeat.map(number).transpose()?.unwrap_or(1);
    if n == 0 {
        return Err(BAD);
    }
    previous.checked_add(n).filter(|&end| end <= limit).ok_or(LIMIT)
}

fn ods_value(a: &[OwnedAttribute]) -> Result<Value> {
    let (kind, key) = match attr(a, OFFICE, "value-type") {
        Some("string") | None => ("text", "string-value"),
        Some("float") => ("number", "value"),
        Some("percentage") => ("percentage", "value"),
        Some("currency") => ("currency", "value"),
        Some("date") => ("date", "date-value"),
        Some("time") => ("time", "time-value"),
        Some("boolean") => ("boolean", "boolean-value"),
        Some("void") => ("blank", ""),
        _ => return Err(BAD),
    };
    let value = match attr(a, OFFICE, key) {
        Some(raw) => raw,
        None if matches!(kind, "text" | "blank") => "",
        _ => return Err(BAD),
    };
    let formula = attr(a, TABLE, "formula").map(str::to_owned);
    if formula.as_deref() == Some("") {
        return Err(BAD);
    }
    let v = Value { kind, value: value.into(), formula, ..Value::default() };
    validate(&v)?;
    Ok(v)
}

fn ods(book: &mut Book<'_>, names: &mut Names, mut selection: Option<(&str, &mut Grid)>) -> Result<()> {
    const MIME: &[u8] = b"application/vnd.oasis.opendocument.spreadsheet";
    let i = book.zip.index_for_name_raw(b"mimetype").ok_or(BAD)?;
    if book.zip.by_index_data(i).map_err(|_| BAD)?.size() != MIME.len() as u64 {
        return Err(BAD);
    }
    book.consume(i, |file| {
        let mut bytes = [0; MIME.len()];
        file.read_exact(&mut bytes).map_err(|_| BAD)?;
        if &bytes[..] != MIME {
            return Err(BAD);
        }
        Ok(())
    })?;
    let (mut active, mut found) = (false, false);
    let (mut row, mut last_row, mut col, mut last_col) = (0, 0, 0, 0);
    let mut cell: Option<Value> = None;
    let (mut paragraphs, mut literal, mut typed) = (0, false, false);
    book.xml("content.xml", |path, event| {
        let ["document-content", "body", "spreadsheet", "table", tail @ ..] = path else {
            return Ok(());
        };
        if tail.is_empty() {
            if let Event::StartElement { attributes: a, .. } = event {
                let name = attr(a, TABLE, "name").ok_or(BAD)?;
                names.add(name)?;
                active = selection.as_ref().is_some_and(|(wanted, _)| *wanted == name);
                found |= active;
            }
            return Ok(());
        }
        if !active {
            return Ok(());
        }
        let (_, grid) = selection.as_mut().ok_or(BAD)?;
        let mut rest = tail;
        while let ["table-rows" | "table-header-rows" | "table-row-group", nested @ ..] = rest {
            rest = nested;
        }
        match (rest, event) {
            (["table-row"], Event::StartElement { attributes: a, .. }) => {
                row = last_row + 1;
                last_row = run_end(last_row, attr(a, TABLE, "number-rows-repeated"), MAX_ROWS)?;
                last_col = 0;
            }
            (["table-row", "table-cell" | "covered-table-cell"], Event::StartElement { attributes: a, .. }) => {
                col = last_col + 1;
                last_col = run_end(last_col, attr(a, TABLE, "number-columns-repeated"), MAX_COLS)?;
                if rest[1] == "table-cell" && grid.intersects((row, col), (last_row, last_col)) {
                    cell = Some(ods_value(a)?);
                    paragraphs = 0;
                    literal = attr(a, OFFICE, "string-value").is_some();
                    typed = attr(a, OFFICE, "value-type").is_some();
                }
            }
            (["table-row", "table-cell"], Event::EndElement { .. }) => {
                if let Some(mut v) = cell.take()
                    && (typed || literal || paragraphs > 0 || v.formula.is_some())
                {
                    if !typed && !literal && paragraphs == 0 {
                        v.kind = "blank";
                    }
                    grid.put((row, col), (last_row, last_col), v)?;
                }
            }
            ([.., "table-row" | "table-cell" | "covered-table-cell"], Event::StartElement { .. }) => return Err(BAD),
            (["table-row", "table-cell", "p", marks @ ..], _) => {
                let Some(v) = &mut cell else {
                    return Ok(());
                };
                if literal || v.kind != "text" || marks.contains(&"annotation") {
                    return Ok(());
                }
                match event {
                    Event::StartElement { attributes: a, .. } => match marks.last().copied() {
                        None => {
                            if paragraphs > 0 {
                                append(&mut v.value, "\n")?;
                            }
                            paragraphs += 1;
                        }
                        Some("s") => {
                            let end = run_end(v.value.len(), attr(a, TEXT, "c"), grid.room)?;
                            v.value.extend(std::iter::repeat_n(' ', end - v.value.len()));
                        }
                        Some("tab") => append(&mut v.value, "\t")?,
                        Some("line-break") => append(&mut v.value, "\n")?,
                        _ => {}
                    },
                    Event::Characters(s) => append(&mut v.value, s)?,
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    if selection.is_some() && !found {
        return Err("sheet not found");
    }
    Ok(())
}
