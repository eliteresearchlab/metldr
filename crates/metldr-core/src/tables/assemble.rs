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

//! Turn labelled cells into records. Keep the original strings until a join needs new text.
use super::*;
use Row::*;
use std::collections::HashMap;

fn prefix(s: &str) -> bool {
    let t = s.trim_start_matches('(').trim().trim_end_matches('(').trim();
    t.is_empty()
        || t.strip_suffix(text::currency)
            .is_some_and(|code| code.len() <= 3 && code.bytes().all(|c| c.is_ascii_uppercase()))
}
fn suffix(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| ")%‰".contains(c) || c.is_whitespace())
}
fn marker(s: &str) -> bool {
    let short = |s: &str, n| !s.is_empty() && s.len() <= n && s.bytes().all(|c| c.is_ascii_alphanumeric());
    s.len() == 1 && s.starts_with(|c: char| c.is_ascii_alphabetic())
        || s.chars().all(|c| "*†‡§#".contains(c))
        || s.strip_suffix(')').is_some_and(|t| short(t.trim_start_matches('('), 2))
        || s.strip_prefix('[').and_then(|t| t.strip_suffix(']')).is_some_and(|t| short(t, 3))
}
fn units(s: &str) -> bool {
    let t = text::lower(s);
    t.starts_with('(') && t.ends_with(')')
        || text::note(&t)
        || t.starts_with('§')
        || [
            "in thousands",
            "in millions",
            "in billions",
            "thousands of",
            "millions of",
            "billions of",
            "unaudited",
            "amounts are in",
            "amount are in",
        ]
        .iter()
        .any(|w| t.contains(w))
}

fn push<'a>(path: &mut Vec<Cow<'a, str>>, s: Cow<'a, str>) {
    if !s.is_empty() && path.last() != Some(&s) {
        path.push(s)
    }
}

impl<'a> Matrix<'a> {
    fn repaired(&self, roles: &Roles) -> Vec<Col> {
        let mut cols = roles.cols.clone();
        for k in 0..cols.len() {
            let (mut first, mut real, mut symbol, mut header) = (None, false, None, false);
            for (r, &role) in roles.rows.iter().enumerate() {
                let Some(c) = self.get(r, k).filter(|c| c.kind != Kind::Empty) else { continue };
                header |= role == Header && c.col_span == 1;
                if !role.body() {
                    continue;
                }
                first.get_or_insert(c.kind);
                if c.row == r && c.col == k && c.col_span == 1 {
                    let t = c.text.trim();
                    let sym = prefix(t) || suffix(t);
                    *symbol.get_or_insert(true) &= sym;
                    real |= !sym && !marker(t);
                }
            }
            // Unlike Tablextract, keep a named empty measure so a currency sign cannot cross it.
            if cols[k] == Col::Spacer && (real || header && first.is_none()) {
                cols[k] = if !cols.contains(&Col::Stub)
                    && cols[..k].iter().all(|&c| c == Col::Spacer)
                    && first.is_some_and(|t| matches!(t, Kind::Text | Kind::Year | Kind::Date))
                {
                    Col::Stub
                } else {
                    Col::Data
                }
            }
            if symbol == Some(true) && !header {
                cols[k] = Col::Spacer
            }
        }
        cols
    }

    fn levels(&self, rows: &[Row]) -> Vec<usize> {
        struct Group<'a> {
            section: bool,
            indent: f64,
            strength: f64,
            name: &'a str,
        }
        let mut stack: Vec<Group> = Vec::new();
        let mut levels = vec![0; rows.len()];
        let mut seen = false;
        for (r, &role) in rows.iter().enumerate() {
            if role == Header {
                seen = true;
                continue;
            }
            if matches!(role, Spacer | Continuation) {
                continue;
            }
            let first = self.own(r).next();
            let name = first.map_or("", |c| c.text.trim());
            let indent = first.map_or(0., |c| c.style.indent);
            let section = role == Section
                || role == Note
                    && seen
                    && name.encode_utf16().count() <= 60
                    && name.split_whitespace().count() < 8
                    && !units(name)
                    && rows[r + 1..].iter().find(|&&r| r != Spacer) == Some(&Data);
            let mut strength = 0.;
            if section && first.is_some() {
                if name.chars().filter(|c| c.is_uppercase()).count() >= 2 && !name.chars().any(char::is_lowercase)
                {
                    strength += 2.
                }
                if self.own(r).all(|c| c.style.bold) {
                    strength += 1.
                }
                if self.own(r).all(|c| c.style.th) {
                    strength += 0.5
                }
                if first.is_some_and(|c| c.col_span >= 2.max(self.grid.n_cols - 1)) {
                    strength += 0.25
                }
            }
            while stack.last().is_some_and(|top| {
                if top.section {
                    top.indent > indent + 0.01
                        || section && (top.indent - indent).abs() <= 0.01 && top.strength <= strength
                } else {
                    role == Total || top.indent >= indent - 0.01
                }
            }) {
                stack.pop();
            }
            levels[r] = stack.len();
            if section || role == Data && !name.is_empty() {
                stack.push(Group { section, indent, strength, name })
            } else if role == Total
                && let Some(top) = stack.last().filter(|t| t.section)
            {
                let low = text::lower(name);
                let key = low
                    .trim_start_matches("sub")
                    .trim_start_matches('-')
                    .trim_start()
                    .trim_start_matches("total")
                    .trim_start()
                    .trim_start_matches("for")
                    .trim_start_matches("of")
                    .trim()
                    .trim_end_matches([':', '.']);
                if !key.is_empty() && key == text::lower(top.name.trim_end_matches([':', '.'])) {
                    stack.pop();
                }
            }
            seen = true;
        }
        levels
    }

    fn merged(&self, rows: &[Row], cols: &[Col]) -> Vec<Cow<'a, str>> {
        let mut text: Vec<_> = self.values.iter().map(|c| Cow::Borrowed(c.cell.text.trim())).collect();
        let mut target = None;
        let w = cols.len();
        for (r, &role) in rows.iter().enumerate() {
            if role == Continuation {
                if let Some(j) = target {
                    for c in self.own(r) {
                        let i: usize = self.slots[j * w + c.col];
                        if let Some(dest) = text.get_mut(i) {
                            if !dest.is_empty() {
                                dest.to_mut().push(' ')
                            }
                            dest.to_mut().push_str(c.text.trim());
                        }
                    }
                }
            } else if role != Spacer {
                target = Some(r)
            }
        }
        for r in 0..rows.len() {
            for before in [true, false] {
                for p in 0..w {
                    let k = if before { w - p - 1 } else { p };
                    if cols[k] != Col::Spacer {
                        continue;
                    }
                    let Some(c) = self.origin(r, k) else { continue };
                    let i = self.slots[r * w + k];
                    let t = &text[i];
                    if t.is_empty() || !cols[k..k + c.col_span].iter().all(|&x| x == Col::Spacer) {
                        continue;
                    }
                    let next = if before {
                        if !prefix(t) || suffix(t) {
                            continue;
                        }
                        (k + c.col_span..w).find(|&j| cols[j] != Col::Spacer)
                    } else {
                        if !suffix(t) {
                            continue;
                        }
                        (0..k).rev().find(|&j| cols[j] != Col::Spacer)
                    };
                    if let Some(j) = next
                        && self.get(r, j).is_some_and(|v| v.row == r)
                    {
                        let to = self.slots[r * w + j];
                        if !text[to].is_empty() {
                            text[to] = Cow::Owned(if before {
                                format!("{t}{}", text[to])
                            } else {
                                format!("{}{t}", text[to])
                            });
                            text[i] = Cow::Borrowed("");
                        }
                    }
                }
            }
        }
        text
    }

    pub(super) fn assemble(&self, roles: &Roles) -> Result<Table<'a>, CollectError> {
        if roles.layout {
            return Err(Rejected);
        }
        let rows = &roles.rows;
        let cols = self.repaired(roles);
        let w = cols.len();
        let levels = self.levels(rows);
        let text = self.merged(rows, &cols);
        // Charge repeated text before expanding spans into header paths or records.
        let mut remaining = MAX_BYTES;
        for (c, value) in self.values.iter().zip(&text) {
            let rows = c.row_span.min(self.grid.n_rows - c.row);
            remaining =
                remaining.checked_sub(value.len().checked_mul(rows * c.col_span).ok_or(Limit)?).ok_or(Limit)?;
        }
        let at = |r: usize, k: usize| text.get(self.slots[r * w + k]).cloned().unwrap_or_default();
        let first_body = rows.iter().position(|r| r.body() || *r == Section).unwrap_or(rows.len());
        let mut headers: Vec<_> = (0..first_body).filter(|&r| rows[r] == Header).collect();
        if headers.is_empty()
            && let Some(start) = rows.iter().position(|&r| r == Header)
        {
            headers.extend(
                (start..rows.len())
                    .take_while(|&r| matches!(rows[r], Header | Spacer | Note))
                    .filter(|&r| rows[r] == Header),
            );
        }
        let out: Vec<_> = (0..w).filter(|&k| cols[k] != Col::Spacer).collect();
        if out.is_empty() {
            return Err(Rejected);
        }
        let stub: Vec<_> = out.iter().copied().filter(|&k| cols[k] == Col::Stub).collect();
        let header = |k: usize| {
            let mut path = Vec::new();
            for &r in &headers {
                let mut label = at(r, k);
                let spacer = |j: usize| {
                    let c = self.get(r, j)?;
                    let t = at(r, j);
                    (!t.is_empty()
                        && !prefix(&t)
                        && !suffix(&t)
                        && cols[c.col..c.col + c.col_span].iter().all(|&c| c == Col::Spacer))
                    .then_some(t)
                };
                if label.is_empty() {
                    if let Some(left) = (0..k).rev().take_while(|&j| cols[j] == Col::Spacer).find_map(spacer) {
                        label = left
                    } else if cols[k] != Col::Stub {
                        let next = (k + 1..w).find(|&j| cols[j] != Col::Spacer).unwrap_or(w);
                        if next == w || !at(r, next).is_empty() {
                            label = (k + 1..next).find_map(spacer).unwrap_or_default()
                        }
                    }
                }
                push(&mut path, label);
            }
            path
        };
        let value = |r: usize, k: usize, across: bool| {
            if let Some(c) = self.get(r, k)
                && (c.row == r || !across && rows[c.row].body())
                && (across || cols[c.col..k].iter().all(|&x| x == Col::Spacer))
            {
                at(r, k)
            } else {
                Cow::Borrowed("")
            }
        };
        let mut body = Vec::new();
        let mut stack: Vec<(usize, Cow<'a, str>)> = Vec::new();
        let mut budget = MAX_BYTES;
        for (r, &role) in rows.iter().enumerate() {
            if matches!(role, Header | Spacer | Continuation) {
                continue;
            }
            let lv = levels[r];
            if role == Note && r <= first_body && !headers.last().is_some_and(|&h| r > h) {
                continue;
            }
            while stack.last().is_some_and(|s| s.0 >= lv) {
                stack.pop();
            }
            if role == Note || role == Section {
                if role == Note
                    && !(r + 1..rows.len())
                        .find(|&j| !matches!(rows[j], Spacer | Continuation))
                        .is_some_and(|j| rows[j].body() && levels[j] > lv)
                {
                    continue;
                }
                let mut parts = Vec::new();
                for c in self.own(r) {
                    let t = at(r, c.col);
                    if !t.is_empty() && !parts.contains(&t) {
                        parts.push(t)
                    }
                }
                let name = parts.join(" ");
                if !name.is_empty() {
                    stack.push((lv, Cow::Owned(name.trim_end_matches(':').trim_end().into())))
                }
                continue;
            }
            let mut path = Vec::with_capacity(stack.len());
            for (_, s) in &stack {
                budget = budget.checked_sub(s.len() + std::mem::size_of::<Cow<str>>()).ok_or(Limit)?;
                path.push(s.clone())
            }
            body.push((r, path));
            let next = (r + 1..rows.len()).find(|&i| !matches!(rows[i], Spacer | Continuation));
            if role != Total && next.is_some_and(|i| levels[i] > lv) {
                let mut label = Vec::new();
                for &k in if stub.is_empty() { &out } else { &stub } {
                    push(&mut label, value(r, k, false));
                    if stub.is_empty() && !label.is_empty() {
                        break;
                    }
                }
                if !label.is_empty() {
                    stack.push((lv, Cow::Owned(label.join(" "))))
                }
            }
        }
        let mut records = Vec::new();
        if roles.transposed {
            let attr = if stub.is_empty() { &out[..1] } else { &stub };
            let mut index = HashMap::new();
            let mut columns = Vec::new();
            let mut positions = Vec::with_capacity(body.len());
            for (r, path) in &body {
                let mut key = path.clone();
                for &k in attr {
                    push(&mut key, value(*r, k, false))
                }
                positions.push(*index.entry(key.join("\0")).or_insert_with(|| {
                    columns.push(key);
                    columns.len() - 1
                }));
            }
            for &k in out.iter().filter(|k| !attr.contains(k)) {
                let mut cells = vec![Cow::Borrowed(""); columns.len()];
                for ((r, _), &i) in body.iter().zip(&positions) {
                    let s = value(*r, k, true);
                    if !s.is_empty() {
                        if cells[i].is_empty() {
                            cells[i] = s
                        } else {
                            cells[i].to_mut().push(' ');
                            cells[i].to_mut().push_str(&s)
                        }
                    }
                }
                if cells.iter().any(|s| !s.is_empty()) {
                    records.push(Record { path: header(k), cells, total: false })
                }
            }
            return Ok(Table { columns, records });
        }
        let mut columns: Vec<_> = out.iter().copied().map(header).collect();
        let keys: Vec<_> = columns.iter().map(|c| c.join(" > ").to_lowercase()).collect();
        let mut period = out.len();
        for p in 1..=out.len() / 2 {
            if !out.len().is_multiple_of(p)
                || !keys[..p].iter().any(|k| !k.is_empty())
                || !(p..keys.len()).all(|k| keys[k] == keys[k % p])
            {
                continue;
            }
            let kinds: Vec<_> = out
                .iter()
                .map(|&k| {
                    let mut num = 0;
                    let mut n = 0;
                    for &(r, _) in &body {
                        let s = value(r, k, false);
                        if !s.is_empty() {
                            n += 1;
                            num += usize::from(text::classify(&s).0.numeric())
                        }
                    }
                    (n > 0).then_some(2 * num <= n)
                })
                .collect();
            if kinds[..p].contains(&Some(true))
                && (p..keys.len())
                    .all(|k| kinds[k].is_none() || kinds[k % p].is_none() || kinds[k] == kinds[k % p])
            {
                period = p;
                break;
            }
        }
        columns.truncate(period);
        for block in out.chunks(period) {
            for (r, path) in &body {
                let cells: Vec<_> = block.iter().map(|&k| value(*r, k, false)).collect();
                if cells.iter().any(|s| !s.is_empty()) {
                    if records.len() >= MAX_ROWS {
                        return Err(Limit);
                    }
                    if period < out.len() {
                        for s in path {
                            budget = budget.checked_sub(s.len() + 1).ok_or(Limit)?
                        }
                    }
                    records.push(Record { path: path.clone(), cells, total: rows[*r] == Total })
                }
            }
        }
        Ok(Table { columns, records })
    }
}
