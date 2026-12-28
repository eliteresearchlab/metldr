// MIT License
//
// Copyright (c) 2026 Context.dev
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! Tablextract's HTML grid reader. Only visible cell text and structural hints cross the page boundary.
mod assemble;
mod features;
mod model;
mod text;

use serde::Deserialize;
use std::borrow::Cow;
use text::Kind;

const MAX_ROWS: usize = 5000;
const MAX_COLS: usize = 100;
const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Style {
    th: bool,
    in_thead: bool,
    in_tfoot: bool,
    bold: bool,
    italic: bool,
    link: bool,
    shaded: bool,
    align: Option<char>,
    indent: f64,
    font_scale: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cell {
    row: usize,
    col: usize,
    row_span: usize,
    col_span: usize,
    text: String,
    #[serde(default)]
    style: Style,
    #[serde(default)]
    refs: Vec<String>,
    #[serde(default)]
    nested: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Attrs {
    class: String,
    id: String,
    role: String,
    dir: String,
    border: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grid {
    n_rows: usize,
    n_cols: usize,
    cells: Vec<Cell>,
    #[serde(default)]
    full: bool,
    #[serde(default)]
    caption: Option<String>,
    #[serde(default)]
    attrs: Attrs,
    #[serde(default)]
    depth: usize,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Row {
    Header,
    Data,
    Section,
    Total,
    Note,
    Spacer,
    Continuation,
}
impl Row {
    fn body(self) -> bool {
        matches!(self, Self::Data | Self::Total)
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Col {
    Stub,
    Data,
    Spacer,
}
struct Roles {
    layout: bool,
    transposed: bool,
    rows: Vec<Row>,
    cols: Vec<Col>,
}

struct Value<'a> {
    cell: &'a Cell,
    col: usize,
    kind: Kind,
    number: Option<f64>,
}
impl std::ops::Deref for Value<'_> {
    type Target = Cell;
    fn deref(&self) -> &Cell {
        self.cell
    }
}
struct Matrix<'a> {
    grid: &'a Grid,
    values: Vec<Value<'a>>,
    slots: Vec<usize>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
/// In rising order: a readable table without the asked columns says more than a layout table.
pub enum CollectError {
    Rejected,
    Mismatch,
    Limit,
    Ambiguous,
    Choose(Vec<usize>),
}

use CollectError::*;

impl Grid {
    /// A short local label. The position distinguishes identical captions.
    pub fn label(&self, position: usize) -> String {
        let caption = self.caption.as_deref().unwrap_or_default().trim();
        if caption.is_empty() {
            format!("Table {position}, {} rows, {} columns", self.n_rows, self.n_cols)
        } else {
            format!("Table {position}, {caption:.80}")
        }
    }

    fn expand(&self) -> Result<Matrix<'_>, CollectError> {
        let (n, w) = (self.n_rows, self.n_cols);
        if n > MAX_ROWS + 1 || w > MAX_COLS {
            return Err(Limit);
        }
        if n == 0 || w == 0 || self.cells.len() > n * w {
            return Err(Rejected);
        }
        let mut slots = vec![usize::MAX; n * w];
        let mut values = Vec::with_capacity(self.cells.len());
        let mut remaining = MAX_BYTES;
        let a = &self.attrs;
        for s in [&a.class, &a.id, &a.role, &a.dir, &a.border].into_iter().chain(&self.caption) {
            remaining = remaining.checked_sub(s.len()).ok_or(Limit)?;
        }
        for c in &self.cells {
            let right = c.col.checked_add(c.col_span).ok_or(Rejected)?;
            let bottom = c.row.checked_add(c.row_span).ok_or(Rejected)?.min(n);
            if right > w || bottom <= c.row || c.col_span == 0 {
                return Err(Rejected);
            }
            // HTML cells arrive in reading order. A visual RTL grid needs to be mirrored first.
            let col = if self.attrs.dir == "rtl" { w - right } else { c.col };
            remaining = remaining.checked_sub(c.text.len()).ok_or(Limit)?;
            for r in c.row..bottom {
                for slot in &mut slots[r * w + col..r * w + col + c.col_span] {
                    if *slot != usize::MAX {
                        return Err(Rejected);
                    }
                    *slot = values.len();
                }
            }
            let (kind, number) = text::classify(&c.text);
            values.push(Value { cell: c, col, kind, number });
        }
        Ok(Matrix { grid: self, slots, values })
    }
}
impl<'a> Matrix<'a> {
    fn get(&self, r: usize, k: usize) -> Option<&Value<'a>> {
        self.values.get(self.slots[r * self.grid.n_cols + k])
    }
    fn origin(&self, r: usize, k: usize) -> Option<&Value<'a>> {
        self.get(r, k).filter(|c| c.row == r && c.col == k)
    }
    fn own(&self, r: usize) -> impl Iterator<Item = &Value<'a>> {
        (0..self.grid.n_cols).filter_map(move |k| self.origin(r, k)).filter(|c| c.kind != Kind::Empty)
    }
}

struct Record<'a> {
    path: Vec<Cow<'a, str>>,
    cells: Vec<Cow<'a, str>>,
    total: bool,
}
struct Table<'a> {
    columns: Vec<Vec<Cow<'a, str>>>,
    records: Vec<Record<'a>>,
}

/// One bounded, projected result. The digest always covers the unprojected table.
#[derive(Default)]
pub struct Collected {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub digest: u32,
    pub full: bool,
}

/// How a heading path matches a requested column name: 0 for the whole path, 1 for its
/// lowest heading, 2 for any heading above it, else None. Names and paths are lowercased.
pub fn heading_match(path: &str, name: &str) -> Option<u8> {
    let path = text::lower(path);
    let name = text::lower(name);
    heading_match_lower(path.as_ref(), name.as_ref())
}

fn heading_match_lower(path: &str, name: &str) -> Option<u8> {
    if path == name {
        Some(0)
    } else {
        let (parents, leaf) = path.rsplit_once(" > ")?;
        if leaf == name { Some(1) } else { parents.split(" > ").any(|part| part == name).then_some(2) }
    }
}

impl Matrix<'_> {
    fn width(&self, r: usize) -> usize {
        let w = self.grid.n_cols;
        self.slots[r * w..(r + 1) * w].iter().rposition(|&i| i != usize::MAX).map_or(0, |i| i + 1)
    }
    fn digest(&self, header: bool) -> u32 {
        let mut hash = 2166136261u32;
        let mut mix = |v: u32| hash = (hash ^ v).wrapping_mul(16777619);
        for r in 0..self.grid.n_rows {
            let width = self.width(r);
            if !header || r > 0 {
                mix(width as u32)
            }
            for k in 0..width {
                let value = self.origin(r, k).map_or("", |c| c.text.as_str());
                mix(value.encode_utf16().count() as u32);
                for u in value.encode_utf16() {
                    mix(u.into())
                }
            }
        }
        hash
    }

    fn read(&self, fields: &[&str], continuing: bool, best: usize) -> Result<(Collected, usize), CollectError> {
        let g = self.grid;
        if matches!(g.attrs.role.as_str(), "presentation" | "none")
            || g.attrs.class.split_whitespace().any(|s| matches!(s, "layout" | "navbox" | "navigation" | "menu"))
        {
            return Err(Rejected);
        }
        let header = (0..g.n_cols).filter_map(|k| self.origin(0, k)).any(|c| {
            c.style.in_thead
                || c.style.th
                || continuing && fields.iter().any(|f| text::lower(f) == text::lower(&c.text))
        });
        // An explicit, single header fixes the columns even for a one-row page, a blank
        // projection or repeated labels. Only infer structure where the markup leaves it open.
        let plain = self.values.iter().all(|c| {
            if c.row == 0 {
                return c.col_span == 1 && c.row_span == 1;
            }
            !c.style.in_thead && !c.style.in_tfoot && c.col_span == 1 && c.kind != Kind::Symbol
        });
        let numbered = !header && self.own(0).any(|c| c.number.is_some());
        let repeated = |r| {
            r != 0
                && header
                && self.own(r).all(|c| c.style.th)
                && self.own(r).map(|c| (c.col, &c.text)).eq(self.own(0).map(|c| (c.col, &c.text)))
        };
        // A second heading row: every cell, blank ones too, is a heading above ordinary cells.
        let second = || self.values.iter().filter(|c| c.cell.row == 1);
        let stacked = header
            && second().count() > 1
            && second().all(|c| c.style.th)
            && !repeated(1)
            && self.values.iter().any(|c| c.cell.row > 1 && !c.style.th);
        let mut table = if plain && !stacked && (header || numbered) {
            // A calendar can have a complete header. A single named column is also
            // a valid list, even when all its values happen to be numbers.
            if g.n_cols > 1 && model::get().ok_or(Rejected)?.kind.class(&self.table_features().0) == 1 {
                return Err(Rejected);
            }
            let w = g.n_cols;
            let mut records = Vec::with_capacity(g.n_rows - usize::from(header));
            for r in usize::from(header)..g.n_rows {
                if repeated(r) {
                    continue;
                }
                let cells: Vec<_> =
                    (0..w).map(|k| Cow::Borrowed(self.get(r, k).map_or("", |c| c.cell.text.as_str()))).collect();
                let total =
                    r + 1 == g.n_rows && cells.iter().find(|s| !s.is_empty()).is_some_and(|s| text::only_total(s));
                records.push(Record { path: Vec::new(), cells, total })
            }
            let columns = (0..w)
                .map(|k| {
                    self.origin(0, k)
                        .filter(|_| header)
                        .map(|c| Cow::Borrowed(c.cell.text.as_str()))
                        .into_iter()
                        .collect()
                })
                .collect();
            Table { columns, records }
        } else {
            let mut roles = self.predict().ok_or(Rejected)?;
            if roles.layout {
                return Err(Rejected);
            }
            for (r, role) in roles.rows.iter_mut().enumerate() {
                let mut own = self.own(r);
                let Some(first) = own.next() else { continue };
                if repeated(r) {
                    *role = Row::Spacer;
                    continue;
                }
                if first.style.in_tfoot
                    && first.col_span < g.n_cols
                    && (*role == Row::Note || first.number.is_some() || own.any(|c| c.number.is_some()))
                {
                    *role = Row::Total
                }
                if first.col_span == g.n_cols && g.n_cols > 1 {
                    let label = text::lower(&first.text);
                    if text::note(&label)
                        || text::units(&label)
                        || r == 0 && g.n_rows > 1 && self.own(1).any(|c| c.style.th || c.style.in_thead)
                    {
                        *role = Row::Note
                    }
                }
            }
            self.assemble(&roles)?
        };
        let section = table.records.iter().any(|r| !r.path.is_empty());
        if section {
            table.columns.insert(0, vec![Cow::Borrowed("Section")]);
        }
        let mut names: Vec<_> = table.columns.iter().map(|p| p.join(" > ")).collect();
        if names.is_empty() {
            return Err(Rejected);
        }
        if fields.is_empty() || continuing {
            for (i, name) in names.iter_mut().enumerate() {
                if name.is_empty() {
                    *name = format!("Column {}", i + 1);
                }
            }
        }
        let mut result = Collected::default();
        let mut indices = Vec::new();
        if fields.is_empty() {
            indices.extend((0..names.len()).map(Some));
            result.columns = names;
        } else {
            let keys: Vec<_> = names.iter().map(|s| text::lower(s)).collect();
            let requested: Vec<_> = fields.iter().map(|s| text::lower(s)).collect();
            for (n, key) in requested.iter().enumerate() {
                let key = key.as_ref();
                let (mut best, mut count, mut index) = (u8::MAX, 0, None);
                for (i, candidate) in keys.iter().enumerate() {
                    let Some(rank) = heading_match_lower(candidate, key) else { continue };
                    if rank > best { continue }
                    if rank < best {
                        (best, count, index) = (rank, 0, None);
                    }
                    count += 1;
                    if index.is_none() && !indices.contains(&Some(i)) {
                        index = Some(i);
                    }
                }
                if count > 0 && count != requested.iter().filter(|k| k.as_ref() == key).count() {
                    return Err(Ambiguous);
                }
                if let Some(i) = index {
                    result.columns.push(names[i].clone());
                } else if count != 0 {
                    return Err(Ambiguous);
                } else if continuing {
                    result.columns.push(fields[n].to_string())
                } else {
                    return Err(Mismatch);
                }
                indices.push(index);
            }
        }
        let matched = indices.iter().flatten().count();
        if matched == 0 {
            return Err(Mismatch);
        }
        // Asking for all columns gives every readable table the same rank.
        let matched = if fields.is_empty() { 1 } else { matched };
        if matched <= best {
            return Ok((result, matched));
        }
        if result.columns.len() > 12 || result.columns.iter().any(|c| c.encode_utf16().count() > 200) {
            result.columns.clear();
            result.full = true;
        } else {
            result.digest = self.digest(header);
            result.rows.reserve(table.records.len());
            let mut budget = MAX_BYTES;
            for record in table.records {
                // Without its label a total would read as one more item. Any other row stays.
                if record.total && !fields.is_empty() {
                    let label = record.cells.iter().position(|s| !s.is_empty());
                    if label.is_some_and(|i| {
                        text::only_total(&record.cells[i]) && !indices.contains(&Some(i + usize::from(section)))
                    }) {
                        continue;
                    }
                }
                let mut row = Vec::with_capacity(indices.len());
                for &i in &indices {
                    let s = match i {
                        None => String::new(),
                        Some(0) if section => record.path.join(" > "),
                        Some(k) => record.cells[k - usize::from(section)].as_ref().to_owned(),
                    };
                    let Some(left) = budget.checked_sub(s.len()) else {
                        result.full = true;
                        break;
                    };
                    budget = left;
                    row.push(s);
                }
                if result.full {
                    break;
                }
                if record.total && fields.is_empty() || row.iter().any(|s| !s.is_empty()) {
                    result.rows.push(row)
                }
            }
        }
        result.full |= g.full;
        Ok((result, matched))
    }
}

/// Only a unique best match can be collected without asking the reader.
pub fn collect(grids: &[Grid], fields: &[&str], continuing: bool) -> Result<Collected, CollectError> {
    if fields.len() > 12 || fields.iter().any(|f| f.encode_utf16().count() > 200) {
        return Err(Limit);
    }
    let mut best = Err(if grids.is_empty() { Mismatch } else { Rejected });
    let mut score = 0;
    let mut first = 0;
    let mut tied = Vec::new();
    for (index, grid) in grids.iter().enumerate() {
        match grid.expand().and_then(|m| m.read(fields, continuing, score)) {
            Ok((page, matched)) if matched > score => {
                best = Ok(page);
                score = matched;
                first = index;
                tied.clear();
            }
            Ok((_, matched)) if matched == score => {
                if tied.is_empty() { tied.push(first); }
                tied.push(index);
            }
            Ok(_) => {}
            Err(issue) => best = best.map_err(|previous| previous.max(issue)),
        }
    }
    if tied.is_empty() { best } else { Err(Choose(tied)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(rows: &[&[&str]]) -> Grid {
        let mut grid = Grid {
            n_rows: rows.len(),
            n_cols: 0,
            cells: vec![],
            full: false,
            caption: None,
            attrs: Attrs::default(),
            depth: 0,
        };
        for (row, values) in rows.iter().enumerate() {
            let mut col = 0;
            for &s in *values {
                let text = s.trim_start_matches('#');
                let col_span = s.len() - text.len() + 1;
                grid.cells.push(Cell {
                    row,
                    col,
                    col_span,
                    row_span: 1,
                    text: text.into(),
                    nested: false,
                    refs: vec![],
                    style: Style { th: row == 0, in_thead: row == 0, ..Style::default() },
                });
                col += col_span;
            }
            grid.n_cols = grid.n_cols.max(col);
        }
        grid
    }

    #[test]
    fn a_tie_needs_a_choice_unless_a_better_match_follows() {
        let partial = || grid(&[&["Item", "Price"], &["Soap", "5"], &["Rice", "7"]]);
        let mut tables = vec![partial(), partial()];
        assert_eq!(collect(&tables, &["Price"], false).err(), Some(Choose(vec![0, 1])));
        assert_eq!(collect(&tables, &[], false).err(), Some(Choose(vec![0, 1])));
        tables.push(grid(&[&["Price", "Tax"], &["8", "2"], &["4", "1"]]));
        assert_eq!(collect(&tables, &["Price", "Tax"], true).unwrap().rows, [["8", "2"], ["4", "1"]]);
    }

    #[test]
    fn duplicate_headings_keep_their_positions() {
        let g = grid(&[&["Team", "Pts", "Pts"], &["Y", "3", "4"]]);
        let page = collect(&[g], &["Team", "Pts", "Pts"], true).unwrap();
        assert_eq!(page.rows, [["Y", "3", "4"]]);
    }

    #[test]
    fn match_only_unambiguous_paths() {
        let mut g = grid(&[
            &["#Home", "#Away"],
            &["Team", "Points", "Team", "Goals"],
            &["A", "3", "B", "4"],
            &["C", "5", "D", "6"],
        ]);
        for c in &mut g.cells[2..6] {
            c.style.in_thead = true;
            c.style.th = true;
        }
        assert!(matches!(collect(std::slice::from_ref(&g), &["team"], false), Err(Ambiguous)));
        let page = collect(&[g], &["away > team", "goals"], false).unwrap();
        assert_eq!(page.columns, ["Away > Team", "Away > Goals"]);
        assert_eq!(page.rows, [["B", "4"], ["D", "6"]]);
    }

    #[test]
    fn an_upper_heading_names_its_only_column() {
        let mut g = grid(&[&["Product", "Price", "#Size"], &["Item", "USD", "Width", "Height"], &["Soap", "5", "2", "3"], &["Rice", "7", "4", "6"]]);
        g.cells.iter_mut().for_each(|c| c.style = Style { th: c.row < 2, ..Style::default() });
        let page = collect(std::slice::from_ref(&g), &["product", "price"], false).unwrap();
        assert_eq!(page.rows, [["Soap", "5"], ["Rice", "7"]]);
        assert_eq!(collect(&[g], &["size"], false).err(), Some(Ambiguous));
        assert_eq!(heading_match("Price > USD", "price"), Some(2));
        assert_eq!(heading_match("Price > USD", "usd"), Some(1));
        assert_eq!(heading_match("Price > USD", "Price > USD"), Some(0));
        assert_eq!(heading_match("Price > USD", "other"), None);
    }

    #[test]
    fn a_price_without_its_label_is_never_a_total() {
        let g = grid(&[&["Product", "Price"], &["Total Care", "9"], &["Soap", "5"], &["Total", "14"]]);
        assert_eq!(collect(std::slice::from_ref(&g), &["price"], false).unwrap().rows, [["9"], ["5"]]);
        assert_eq!(collect(std::slice::from_ref(&g), &[], false).unwrap().rows.len(), 3);
        let mut menu = grid(&[&["Home", "Shop"], &["1", "2"]]);
        menu.attrs.class = "menu".into();
        assert_eq!(collect(std::slice::from_ref(&menu), &["team"], false).err(), Some(Rejected));
        assert_eq!(collect(&[menu, g], &["team"], false).err(), Some(Mismatch));
    }

    #[test]
    fn a_second_heading_row_is_never_a_value() {
        let mut g = grid(&[&["Product", "Price"], &["Item", "USD"], &["Soap", "5"], &["Rice", "7"]]);
        g.cells.iter_mut().for_each(|c| c.style = Style { th: c.row < 2, ..Style::default() });
        let page = collect(&[g], &[], false).unwrap();
        assert_eq!((page.columns.len(), page.rows), (2, vec![vec!["Soap".into(), "5".into()], vec!["Rice".into(), "7".into()]]));
    }

    #[test]
    fn a_row_of_labels_with_a_blank_value_stays_a_row() {
        let mut g = grid(&[&["Product", "Region", "Price"], &["Soap", "UK", ""], &["Rice", "US", "7"]]);
        g.cells.iter_mut().for_each(|c| c.style = Style { th: c.row == 0 || c.row == 1 && c.col < 2, ..Style::default() });
        assert_eq!(collect(&[g], &["product"], false).unwrap().rows, [["Soap"], ["Rice"]]);
    }

    #[test]
    fn rejects_invalid_spans_before_expansion() {
        let mut g = grid(&[&["Name", "Price"]]);
        g.cells[1].col_span = usize::MAX;
        assert!(matches!(g.expand(), Err(Rejected)));
    }
}
