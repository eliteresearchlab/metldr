//! Small strict A1 range parser for one already selected sheet.
//! Coordinates are one-based and use only checked arithmetic.
pub(crate) mod delimited;
pub(crate) mod workbook;
pub(crate) mod reader;

use std::io::{self, Write};
const OVER: &str = "selection exceeds budget";
pub(crate) const MAX_INPUT: usize = 64 << 20;

struct Output(Vec<u8>, usize);
impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.1 - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub row: usize,
    pub col: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: Cell,
    pub end: Cell,
}

impl Range {
    pub fn parse(input: &str) -> Result<Self, &'static str> {
        if input.is_empty() {
            return Err("empty range");
        }
        let mut parts = input.split(':');
        let first = parts.next().ok_or("empty range")?;
        let second = parts.next();
        if parts.next().is_some() {
            return Err("multiple ranges are not supported");
        }
        let start = cell(first)?;
        let end = match second {
            Some(end) => cell(end)?,
            None => start,
        };
        if start.row > end.row || start.col > end.col {
            return Err("range is reversed");
        }
        Ok(Self { start, end })
    }

    /// Returns the cell count when it fits within `budget`; use `usize::MAX` for no caller cap.
    pub fn cell_count(&self, budget: usize) -> Result<usize, &'static str> {
        if self.start.row == 0 || self.start.col == 0 || self.end.row == 0 || self.end.col == 0 {
            return Err("coordinates are one-based");
        }
        let rows =
            self.end.row.checked_sub(self.start.row).and_then(|n| n.checked_add(1)).ok_or("range is reversed")?;
        let cols =
            self.end.col.checked_sub(self.start.col).and_then(|n| n.checked_add(1)).ok_or("range is reversed")?;
        let count = rows.checked_mul(cols).ok_or("cell count overflow")?;
        if count > budget {
            return Err("cell count exceeds budget");
        }
        Ok(count)
    }
}

fn cell(input: &str) -> Result<Cell, &'static str> {
    let bytes = input.as_bytes();
    let mut i = 0;
    if bytes.get(i) == Some(&b'$') {
        i += 1;
    }
    let col_start = i;
    let mut col = 0usize;
    while let Some(&byte) = bytes.get(i) {
        if !byte.is_ascii_alphabetic() {
            break;
        }
        let digit = usize::from(byte.to_ascii_uppercase() - b'A') + 1;
        col = col.checked_mul(26).and_then(|value| value.checked_add(digit)).ok_or("column overflow")?;
        i += 1;
    }
    if i == col_start {
        return Err("column is missing");
    }
    if bytes.get(i) == Some(&b'$') {
        i += 1;
    }
    let row_start = i;
    if bytes.get(i) == Some(&b'0') {
        return Err("row must be one or greater");
    }
    let mut row = 0usize;
    while let Some(&byte) = bytes.get(i) {
        if !byte.is_ascii_digit() {
            break;
        }
        row =
            row.checked_mul(10).and_then(|value| value.checked_add(usize::from(byte - b'0'))).ok_or("row overflow")?;
        i += 1;
    }
    if i == row_start {
        return Err("row is missing");
    }
    if i != bytes.len() {
        return Err("invalid cell reference");
    }
    Ok(Cell { row, col })
}
