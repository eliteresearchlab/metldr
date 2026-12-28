//! Build a local preview against a single immutable CSV or TSV snapshot.
use super::super::Cell;
use super::{MAX_INPUT, OVER, Output, Range, scan};
use metldr_conversation::MAX_QUESTION_BYTES;

pub struct Change {
    pub formula_like: bool,
    span: std::ops::Range<usize>,
    encoded: String,
}

pub struct Preview<'a> {
    source: &'a str,
    changes: Vec<Change>,
    size: usize,
}

pub enum Approval {
    PlainOnly,
    IncludingFormulaText,
}

impl Preview<'_> {
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }

    /// Return a new document in memory only. Check destination consent separately.
    pub fn apply(self, current: &str, approval: Approval) -> Result<String, &'static str> {
        if current != self.source {
            return Err("source changed since preview");
        }
        if matches!(approval, Approval::PlainOnly) && self.changes.iter().any(|c| c.formula_like) {
            return Err("formula text needs explicit approval");
        }
        let mut result = String::with_capacity(self.size);
        let mut start = 0;
        for change in self.changes {
            result.push_str(&current[start..change.span.start]);
            result.push_str(&change.encoded);
            start = change.span.end;
        }
        result.push_str(&current[start..]);
        Ok(result)
    }
}

pub(crate) fn formula_like(text: &str) -> bool {
    for ch in text.chars() {
        if matches!(ch, '=' | '+' | '-' | '@' | '＝' | '＋' | '－' | '＠' | '\t' | '\r' | '\n') {
            return true;
        }
        if !ch.is_whitespace()
            && !ch.is_control()
            && !matches!(ch, '\u{feff}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}')
        {
            break;
        }
    }
    false
}

fn encode(value: &str, delimiter: u8, quoted: bool) -> String {
    // An unquoted final empty record would disappear. A leading BOM could be consumed.
    if quoted
        || value.is_empty()
        || value.starts_with('\u{feff}')
        || value.bytes().any(|b| b == delimiter || matches!(b, b'"' | b'\r' | b'\n'))
    {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

fn directive(text: &str) -> bool {
    let text = text.trim_start();
    text.strip_prefix('"').unwrap_or(text).get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case("sep="))
}

pub fn preview<'a>(
    input: &'a str,
    delimiter: u8,
    range: Range,
    values: &[Vec<String>],
) -> Result<Preview<'a>, &'static str> {
    range.cell_count(MAX_QUESTION_BYTES)?;
    if values.len() != range.end.row - range.start.row + 1
        || values.iter().any(|row| row.len() != range.end.col - range.start.col + 1)
    {
        return Err("replacement must match the rectangle");
    }
    if input.len() > MAX_INPUT {
        return Err("input exceeds 64 MiB");
    }
    let mut remaining = MAX_QUESTION_BYTES;
    for value in values.iter().flatten() {
        remaining = remaining.checked_sub(value.len()).ok_or(OVER)?;
        if value.contains('\0') {
            return Err("invalid replacement value");
        }
    }
    let body = input.strip_prefix('\u{feff}').unwrap_or(input);
    if body.starts_with('\u{feff}')
        || directive(body)
        || input.contains('\0')
        || (range.start == (Cell { row: 1, col: 1 }) && directive(&values[0][0]))
    {
        return Err("ambiguous file header or content");
    }
    serde_json::to_writer(Output(Vec::new(), MAX_QUESTION_BYTES), values).map_err(|_| OVER)?;
    let mut preview = Preview { source: input, changes: Vec::new(), size: input.len() };
    scan(input, delimiter, range, MAX_QUESTION_BYTES, |cell, span, before| {
        let after = &values[cell.row - range.start.row][cell.col - range.start.col];
        if before.as_ref() != after {
            let encoded = encode(after, delimiter, input[span.clone()].starts_with('"'));
            preview.size = preview.size - span.len() + encoded.len();
            preview.changes.push(Change {
                formula_like: formula_like(&before) || formula_like(after),
                span,
                encoded,
            });
        }
    })?;
    if preview.size > MAX_INPUT {
        return Err("edited file exceeds 64 MiB");
    }
    Ok(preview)
}
