//! Narrow copy support for simple, formula-free workbooks.
use super::super::Cell as Address;
use super::*;
use metldr_conversation::MAX_QUESTION_BYTES as ROOM;
use serde_json::Value as Json;

pub(crate) mod documents;
mod metadata;
mod package;
mod strings;
use package::Layout;
use strings::{SST, Strings};

const MANIFEST: &str = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
const MIME: &str = "application/vnd.oasis.opendocument.spreadsheet";
const TYPES: &str = "http://schemas.openxmlformats.org/package/2006/content-types";

pub struct Preview<'a> {
    format: &'static str,
    source: &'a [u8],
    sheet: &'a str,
    range: Range,
    values: &'a [Vec<String>],
    before: Json,
    parts: Vec<(String, String)>,
}

impl Preview<'_> {
    pub fn format(&self) -> &'static str {
        self.format
    }

    /// The caller owns review, consent and destination identity. This only returns bytes.
    pub fn render_copy(self, current: &[u8]) -> Result<Vec<u8>> {
        if current != self.source {
            return Err("source changed since preview");
        }
        let mut copy = std::borrow::Cow::Borrowed(current);
        for (path, xml) in self.parts {
            let mut book = Book::open(&copy)?;
            let layout = Layout::inspect(&mut book, &copy, &path)?;
            drop(book);
            copy = std::borrow::Cow::Owned(layout.splice(&copy, &xml)?);
        }
        let mut expected = self.before;
        for (r, row) in self.values.iter().enumerate() {
            for (c, value) in row.iter().enumerate() {
                if !expected["rows"][r][c].is_null() {
                    expected["rows"][r][c]["value"] = Json::String(value.clone());
                }
            }
        }
        if readback(&copy, self.sheet, self.range)? != expected {
            return Err("edited rectangle failed readback");
        }
        Ok(copy.into_owned())
    }
}

fn readback(input: &[u8], sheet: &str, range: Range) -> Result<Json> {
    serde_json::from_str(&select(input, sheet, range, ROOM)?).map_err(|_| BAD)
}

pub fn preview<'a>(source: &'a [u8], sheet: &'a str, range: Range, values: &'a [Vec<String>]) -> Result<Preview<'a>> {
    range.cell_count(ROOM / 4)?;
    if source.len() > MAX_INPUT
        || values.len() != range.end.row - range.start.row + 1
        || values.iter().any(|r| r.len() != range.end.col - range.start.col + 1)
        || values.iter().flatten().any(|v| v.len() > ROOM)
    {
        return Err(BAD);
    }
    serde_json::to_writer(Output(Vec::new(), ROOM), values).map_err(|_| OVER)?;
    let mut book = Book::open(source)?;
    let parts = metadata::parts(&mut book, sheet)?;
    let before = readback(source, sheet, range)?;
    let format = book.format()?;
    let mut plan = Preview { format, source, sheet, range, values, before, parts: Vec::new() };
    let mut strings = Strings::default();
    for (path, selected) in parts {
        let layout = Layout::inspect(&mut book, source, &path)?;
        let raw = layout.xml(&mut book)?;
        if let Some(xml) = replace(&mut book, &path, &raw, &plan, selected, &mut strings)? {
            plan.parts.push((path, xml));
        }
    }
    if strings.needed() && !book.has(SST) {
        return Err(BAD);
    }
    if book.has(SST) {
        let raw = Layout::inspect(&mut book, source, SST)?.xml(&mut book)?;
        if let Some(xml) = strings.replace(&mut book, &raw)? {
            plan.parts.push((SST.to_owned(), xml));
        }
    }
    Ok(plan)
}

fn simple(text: &str, numeric: bool) -> bool {
    if numeric {
        let unsigned = text.strip_prefix('-').unwrap_or(text);
        let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, "0"));
        return !whole.is_empty()
            && !fraction.is_empty()
            && unsigned.len() <= 15
            && whole.bytes().chain(fraction.bytes()).all(|c| c.is_ascii_digit());
    }
    !text.is_empty()
        && text.trim() == text
        && !text.contains("  ")
        && !text.chars().any(char::is_control)
        && !text.starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
        && !text.as_bytes().windows(7).any(|w| {
            w[0] == b'_'
                && w[1].eq_ignore_ascii_case(&b'x')
                && w[6] == b'_'
                && w[2..6].iter().all(u8::is_ascii_hexdigit)
        })
}

fn only(a: &[OwnedAttribute], keys: &[(&str, &str)]) -> bool {
    a.iter().all(|v| keys.contains(&(v.name.namespace.as_deref().unwrap_or(""), v.name.local_name.as_str())))
}

// Traverse start tags in lockstep with the validating reader. No comments, CDATA,
// declarations besides the XML prolog, or processing instructions can hide tags.
fn tag(raw: &str, at: &mut usize) -> Result<std::ops::Range<usize>> {
    loop {
        let start = *at + raw[*at..].find('<').ok_or(BAD)?;
        let mut quote = None;
        for (i, b) in raw.as_bytes()[start..].iter().copied().enumerate() {
            match (quote, b) {
                (Some(q), b) if q == b => quote = None,
                (None, b'\'' | b'"') => quote = Some(b),
                (None, b'>') => {
                    *at = start + i + 1;
                    if !raw[start..].starts_with("</") && !raw[start..].starts_with("<?xml ") {
                        return Ok(start..*at);
                    }
                    break;
                }
                _ => {}
            }
        }
        if *at <= start {
            return Err(BAD);
        }
    }
}

fn replace(
    book: &mut Book<'_>,
    path: &str,
    raw: &str,
    plan: &Preview<'_>,
    selected: bool,
    strings: &mut Strings,
) -> Result<Option<String>> {
    let mut pos = 0;
    let mut cell = Address { row: 0, col: 0 };
    let (start, end) = (plan.range.start, plan.range.end);
    let (mut numeric, mut leaf, mut tables) = (false, false, 0);
    let mut value_attr = None;
    let mut spans = Vec::new();
    // Every changed value must map to one distinct, editable XML cell.
    let mut pending = 0usize;
    if selected {
        for (r, row) in plan.values.iter().enumerate() {
            for (c, new) in row.iter().enumerate() {
                let old = &plan.before["rows"][r][c];
                if old.is_null() {
                    if !new.is_empty() {
                        return Err(BAD);
                    }
                } else if old["value"].as_str() != Some(new) {
                    pending += 1;
                }
            }
        }
    }
    let (mut repeated_row, mut writable) = (false, true);
    let ods = path == "content.xml";
    let mut active = selected;
    let mut shared = false;
    let mut inline_seen = false;
    const EXT: &str = "urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0";
    const STYLE: &str = "urn:oasis:names:tc:opendocument:xmlns:style:1.0";
    book.xml(path, |stack, event| {
        let Event::StartElement { name, attributes: a, .. } = event else {
            return match event {
                Event::ProcessingInstruction { .. } => Err(BAD),
                Event::EndElement { .. } if matches!(stack.last(), Some(&"table-cell" | &"c")) && !leaf => Err(BAD),
                Event::Characters(s)
                    if !matches!(stack.last(), Some(&"p" | &"v" | &"t"))
                        && !s.trim().is_empty()
                        && !(stack.len() == 3 && stack.last() == Some(&"?")) =>
                {
                    Err(BAD)
                }
                _ => Ok(()),
            };
        };
        let open = tag(raw, &mut pos)?;
        let in_cell = if ods {
            match stack {
                ["document-content"] if only(a, &[(OFFICE, "version")]) => false,
                ["document-content", "body"] | ["document-content", "body", "spreadsheet"] if a.is_empty() => false,
                ["document-content", "body", "spreadsheet", "table"]
                    if only(a, &[(TABLE, "name"), (TABLE, "style-name")]) =>
                {
                    active = attr(a, TABLE, "name") == Some(plan.sheet);
                    if active {
                        tables += 1;
                    }
                    cell = Address { row: 0, col: 0 };
                    false
                }
                ["document-content", "?"]
                    if name.namespace.as_deref() == Some(OFFICE)
                        && matches!(name.local_name.as_str(), "scripts" | "font-face-decls" | "automatic-styles")
                        && a.is_empty() =>
                {
                    false
                }
                ["document-content", "?", ..]
                    if name.namespace.as_deref() == Some(STYLE)
                        && matches!(
                            name.local_name.as_str(),
                            "font-face"
                                | "style"
                                | "table-column-properties"
                                | "table-row-properties"
                                | "table-properties"
                        )
                        && !a
                            .iter()
                            .any(|x| matches!(x.name.local_name.as_str(), "href" | "formula" | "condition")) =>
                {
                    false
                }
                [.., "spreadsheet", "?"]
                    if name.namespace.as_deref() == Some(TABLE)
                        && name.local_name == "named-expressions"
                        && a.is_empty() =>
                {
                    false
                }
                [.., "table", "?"]
                    if name.namespace.as_deref() == Some(TABLE)
                        && name.local_name == "table-column"
                        && only(
                            a,
                            &[
                                (TABLE, "style-name"),
                                (TABLE, "number-columns-repeated"),
                                (TABLE, "default-cell-style-name"),
                            ],
                        )
                        && attr(a, TABLE, "default-cell-style-name").unwrap_or("Default") == "Default" =>
                {
                    run_end(0, attr(a, TABLE, "number-columns-repeated"), MAX_COLS)?;
                    false
                }
                [.., "table", "table-row"] if only(a, &[(TABLE, "style-name"), (TABLE, "number-rows-repeated")]) => {
                    let last = run_end(cell.row, attr(a, TABLE, "number-rows-repeated"), MAX_ROWS)?;
                    repeated_row = last != cell.row + 1;
                    cell.row = last;
                    cell.col = 0;
                    false
                }
                [.., "table-row", "table-cell"] => {
                    if raw[open.clone()].ends_with("/>") && only(a, &[(TABLE, "number-columns-repeated")]) {
                        cell.col = run_end(cell.col, attr(a, TABLE, "number-columns-repeated"), MAX_COLS)?;
                        leaf = true;
                        return Ok(());
                    }
                    let last = run_end(cell.col, attr(a, TABLE, "number-columns-repeated"), MAX_COLS)?;
                    writable = !repeated_row && last == cell.col + 1;
                    cell.col = last;
                    leaf = false;
                    if !only(
                        a,
                        &[
                            (OFFICE, "value-type"),
                            (OFFICE, "value"),
                            (EXT, "value-type"),
                            (TABLE, "number-columns-repeated"),
                        ],
                    ) || attr(a, EXT, "value-type").is_some_and(|v| Some(v) != attr(a, OFFICE, "value-type"))
                    {
                        return Err(BAD);
                    }
                    numeric = match attr(a, OFFICE, "value-type") {
                        Some("string") if attr(a, OFFICE, "value").is_none() => false,
                        Some("float") => true,
                        _ => return Err(BAD),
                    };
                    value_attr = None;
                    if numeric {
                        let old = attr(a, OFFICE, "value").filter(|s| simple(s, true)).ok_or(BAD)?;
                        let mark = format!(" office:value=\"{old}\"");
                        let tag = &raw[open.clone()];
                        if tag.contains("xmlns") {
                            return Err(BAD);
                        }
                        let at = open.start + tag.find(&mark).ok_or(BAD)? + " office:value=\"".len();
                        value_attr = Some(at..at + old.len());
                    }
                    false
                }
                [.., "table-cell", "p"] if a.is_empty() => true,
                _ => return Err(BAD),
            }
        } else {
            match stack {
                ["worksheet"] if a.is_empty() => false,
                ["worksheet", "sheetData"] if a.is_empty() => {
                    tables += 1;
                    false
                }
                ["worksheet", "sheetData", "row"]
                    if only(
                        a,
                        &[
                            ("", "r"),
                            ("", "customFormat"),
                            ("", "ht"),
                            ("", "hidden"),
                            ("", "customHeight"),
                            ("", "outlineLevel"),
                            ("", "collapsed"),
                        ],
                    ) && matches!(attr(a, "", "hidden"), None | Some("false" | "0")) =>
                {
                    let next = number(attr(a, "", "r").ok_or(BAD)?)?;
                    if next <= cell.row || next > MAX_ROWS {
                        return Err(BAD);
                    }
                    cell.row = next;
                    cell.col = 0;
                    false
                }
                [.., "row", "c"] if only(a, &[("", "r"), ("", "t"), ("", "s")]) => {
                    writable = number(attr(a, "", "s").unwrap_or("0"))? == 0;
                    let raw_address = attr(a, "", "r").ok_or(BAD)?;
                    if raw_address.contains([':', '$']) {
                        return Err(BAD);
                    }
                    let address = Range::parse(raw_address)?.start;
                    if address.col > MAX_COLS {
                        return Err(BAD);
                    }
                    shared = attr(a, "", "t") == Some("s");
                    inline_seen = false;
                    if address.row != cell.row || address.col <= cell.col {
                        return Err(BAD);
                    }
                    cell = address;
                    leaf = false;
                    numeric = match attr(a, "", "t") {
                        Some("inlineStr" | "s") => false,
                        None | Some("n") => true,
                        _ => return Err(BAD),
                    };
                    if numeric && raw[open.clone()].ends_with("/>") {
                        leaf = true;
                    }
                    false
                }
                [.., "c", "is"] if !shared && !numeric && a.is_empty() && !inline_seen => {
                    inline_seen = true;
                    false
                }
                [.., "c", "is", "t"] if !numeric && a.is_empty() => true,
                [.., "c", "v"] if (numeric || shared) && a.is_empty() => true,
                ["worksheet", "?"]
                    if name.namespace.as_deref() == Some(SHEET)
                        && matches!(
                            name.local_name.as_str(),
                            "sheetPr"
                                | "dimension"
                                | "sheetViews"
                                | "sheetFormatPr"
                                | "printOptions"
                                | "pageMargins"
                                | "pageSetup"
                                | "headerFooter"
                        )
                        && !a.iter().any(|x| x.name.namespace.is_some()) =>
                {
                    false
                }
                ["worksheet", "?", "?", ..]
                    if name.namespace.as_deref() == Some(SHEET)
                        && matches!(
                            name.local_name.as_str(),
                            "pageSetUpPr" | "sheetView" | "selection" | "oddHeader" | "oddFooter"
                        )
                        && !a.iter().any(|x| x.name.namespace.is_some()) =>
                {
                    false
                }
                _ => return Err(BAD),
            }
        };
        if !in_cell {
            return Ok(());
        }
        if std::mem::replace(&mut leaf, true) || raw[open].ends_with("/>") {
            return Err(BAD);
        }
        let stop = pos + raw[pos..].find('<').ok_or(BAD)?;
        if !raw[stop..].starts_with("</") || stop == pos {
            return Err(BAD);
        }
        if numeric && (!simple(&raw[pos..stop], true) || value_attr.clone().is_some_and(|v| raw[v] != raw[pos..stop])) {
            return Err(BAD);
        }
        if shared {
            strings.reference(number(&raw[pos..stop])?)?;
        }
        if !active
            || !writable
            || !(start.row..=end.row).contains(&cell.row)
            || !(start.col..=end.col).contains(&cell.col)
        {
            return Ok(());
        }
        let (r, c) = (cell.row - start.row, cell.col - start.col);
        let before = &plan.before["rows"][r][c];
        let old = before["value"].as_str().ok_or(BAD)?;
        let new = &plan.values[r][c];
        if old != new {
            if before["type"] != if numeric { "number" } else { "text" }
                || !simple(old, numeric)
                || !simple(new, numeric)
            {
                return Err(BAD);
            }
            pending = pending.checked_sub(1).ok_or(BAD)?;
            if shared {
                return strings.edit(number(&raw[pos..stop])?, old, new);
            }
            if let Some(span) = value_attr.take() {
                spans.push((span, new.clone()));
            }
            spans.push((pos..stop, xml::escape::escape_str_pcdata(new).into_owned()));
        }
        Ok(())
    })?;
    if tables != 1 || pending != 0 {
        return Err(BAD);
    }
    rewrite(raw, spans)
}

fn rewrite(raw: &str, spans: Vec<(std::ops::Range<usize>, String)>) -> Result<Option<String>> {
    if spans.is_empty() {
        return Ok(None);
    }
    let mut out = String::with_capacity(raw.len());
    let mut from = 0;
    for (span, new) in spans {
        out.push_str(raw.get(from..span.start).ok_or(BAD)?);
        out.push_str(&new);
        from = span.end;
    }
    out.push_str(&raw[from..]);
    if out.len() > package::PART {
        return Err(LIMIT);
    }
    Ok(Some(out))
}
