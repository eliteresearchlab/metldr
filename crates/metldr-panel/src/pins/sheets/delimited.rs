//! Strict UTF-8 CSV and TSV range selection.
pub(crate) mod edit;
use super::{MAX_INPUT, OVER, Output, Range};
use std::borrow::Cow;
use std::io::Write;

/// Selects a 1-based rectangular range as JSON rows of strings.
/// The complete JSON output, including brackets, quotes and escaping, fits within `budget`.
pub fn select(input: &str, delimiter: u8, range: Range, budget: usize) -> Result<String, &'static str> {
    scan(input, delimiter, range, budget, |_, _, _| {})
}

// A preview needs the exact byte span of each decoded value. Keep parsing after
// the rectangle so a malformed trailing record still cancels the whole edit.
fn scan<'a>(
    input: &'a str,
    delimiter: u8,
    range: Range,
    budget: usize,
    mut visit: impl FnMut(super::Cell, std::ops::Range<usize>, Cow<'a, str>),
) -> Result<String, &'static str> {
    if input.len() > MAX_INPUT {
        return Err("input exceeds 64 MiB");
    }
    if !matches!(delimiter, b',' | b'\t') {
        return Err("invalid delimiter");
    }
    range.cell_count(usize::MAX)?;
    let mut out = Output(Vec::new(), budget.min(metldr_conversation::MAX_QUESTION_BYTES));
    let mut pos = if input.starts_with('\u{feff}') { 3 } else { 0 };
    let (mut row, mut width) = (0, None);
    out.write_all(b"[").map_err(|_| OVER)?;
    while pos < input.len() {
        row += 1;
        let selected_row = (range.start.row..=range.end.row).contains(&row);
        let mut col = 0;
        loop {
            col += 1;
            let selected = selected_row && (range.start.col..=range.end.col).contains(&col);
            let start = pos;
            let (value, end) = field(input, &mut pos, delimiter, selected, out.1 - out.0.len())?;
            if let Some(value) = value {
                let prefix: &[u8] = if col != range.start.col { b"," }
                    else if row == range.start.row { b"[" } else { b",[" };
                out.write_all(prefix).map_err(|_| OVER)?;
                serde_json::to_writer(&mut out, value.as_ref()).map_err(|_| OVER)?;
                let stop = match end {
                    End::Eof => pos,
                    End::Record if input[..pos].ends_with("\r\n") => pos - 2,
                    _ => pos - 1,
                };
                visit(super::Cell { row, col }, start..stop, value);
            }
            if end != End::Delimiter { break; }
        }
        if *width.get_or_insert(col) != col { return Err("uneven record"); }
        if selected_row { out.write_all(b"]").map_err(|_| OVER)?; }
    }
    if row < range.end.row || width.unwrap_or(0) < range.end.col {
        return Err("range is outside the file");
    }
    out.write_all(b"]").map_err(|_| OVER)?;
    String::from_utf8(out.0).map_err(|_| "could not encode JSON")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Delimiter,
    Record,
    Eof,
}

fn field<'a>(
    input: &'a str,
    pos: &mut usize,
    delimiter: u8,
    selected: bool,
    limit: usize,
) -> Result<(Option<Cow<'a, str>>, End), &'static str> {
    let bytes = input.as_bytes();
    let end_after = |i: usize| -> Result<(End, usize), &'static str> {
        match bytes.get(i).copied() {
            None => Ok((End::Eof, i)),
            Some(byte) if byte == delimiter => Ok((End::Delimiter, i + 1)),
            Some(b'\n') => Ok((End::Record, i + 1)),
            Some(b'\r') => Ok((End::Record, if bytes.get(i + 1) == Some(&b'\n') { i + 2 } else { i + 1 })),
            Some(_) => Err("text after closing quote"),
        }
    };
    if bytes.get(*pos) == Some(&b'"') {
        let (start, mut i, mut escapes) = (*pos + 1, *pos + 1, 0usize);
        loop {
            let Some(&byte) = bytes.get(i) else { return Err("unterminated quote") };
            if byte == b'"' {
                if bytes.get(i + 1) == Some(&b'"') {
                    escapes += 1;
                    i += 2;
                    continue;
                }
                let content = &input[start..i];
                let (end, next) = end_after(i + 1)?;
                *pos = next;
                if !selected {
                    return Ok((None, end));
                }
                if content.len() - escapes > limit {
                    return Err(OVER);
                }
                let cell = if escapes == 0 {
                    Cow::Borrowed(content)
                } else {
                    Cow::Owned(unescape(content, content.len() - escapes))
                };
                return Ok((Some(cell), end));
            }
            i += 1;
        }
    }
    let start = *pos;
    let mut i = start;
    while let Some(&byte) = bytes.get(i) {
        if byte == delimiter {
            *pos = i + 1;
            return plain(&input[start..i], selected, limit, End::Delimiter);
        }
        if byte == b'\n' {
            *pos = i + 1;
            return plain(&input[start..i], selected, limit, End::Record);
        }
        if byte == b'\r' {
            *pos = if bytes.get(i + 1) == Some(&b'\n') { i + 2 } else { i + 1 };
            return plain(&input[start..i], selected, limit, End::Record);
        }
        if byte == b'"' {
            return Err("quote inside unquoted field");
        }
        i += 1;
    }
    *pos = i;
    plain(&input[start..i], selected, limit, End::Eof)
}

fn plain<'a>(
    text: &'a str,
    selected: bool,
    limit: usize,
    end: End,
) -> Result<(Option<Cow<'a, str>>, End), &'static str> {
    if !selected {
        return Ok((None, end));
    }
    if text.len() > limit {
        return Err(OVER);
    }
    Ok((Some(Cow::Borrowed(text)), end))
}

fn unescape(raw: &str, len: usize) -> String {
    let mut out = String::with_capacity(len);
    let bytes = raw.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'"' && bytes[i + 1] == b'"' {
            out.push_str(&raw[start..i]);
            out.push('"');
            i += 2;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&raw[start..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_preserves_outside_and_unchanged_bytes() {
        use edit::{Approval::*, preview};
        let input = "\u{feff}id,name,calc,note\r\n1,\"x\"\"y\nmore\",\"=A2+1\",\"untouched\"\r2,\"keep\",old,=SUM(A2:A3)\n3,z,,";
        let expected = "\u{feff}id,name,calc,note\r\n1,\"a,b\"\"\r\nث\",\"=A2+1\",\"untouched\"\r2,\"keep\",  =1+2,=SUM(A2:A3)\n3,z,,";
        let range = Range::parse("B2:C3").unwrap();
        let values =
            vec![vec!["a,b\"\r\nث".to_owned(), "=A2+1".to_owned()], vec!["keep".to_owned(), "  =1+2".to_owned()]];
        let plan = || preview(input, b',', range, &values).unwrap();
        let p = plan();
        assert_eq!(select(input, b',', range, 1024).unwrap(), r#"[["x\"y\nmore","=A2+1"],["keep","old"]]"#);
        assert_eq!(p.changes().len(), 2);
        assert!(p.changes()[1].formula_like);
        assert!(p.apply(input, PlainOnly).is_err());
        assert!(plan().apply(&format!("{input}x"), IncludingFormulaText).is_err());
        let output = plan().apply(input, IncludingFormulaText).unwrap();
        assert_eq!(output, expected);
        assert_eq!(select(&output, b',', range, 1024).unwrap(), r#"[["a,b\"\r\nث","=A2+1"],["keep","  =1+2"]]"#);
        assert_eq!(select(&output, b',', range, 1024).unwrap(), serde_json::to_string(&values).unwrap());
        let same = preview(&output, b',', range, &values).unwrap();
        assert!(same.changes().is_empty());
        assert_eq!(same.apply(&output, PlainOnly).unwrap(), output);
    }
}
