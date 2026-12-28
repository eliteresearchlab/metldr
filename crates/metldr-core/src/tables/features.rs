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

//! Numeric feature order and inference rules for the packaged HTML reader.
use super::*;
use std::collections::{HashMap, HashSet};

fn bit(x: bool) -> f64 {
    u8::from(x).into()
}
fn frac(n: usize, d: usize) -> f64 {
    n as f64 / d.max(1) as f64
}
fn value_kind(t: Kind) -> usize {
    match t.legacy() {
        Kind::Num => 1,
        Kind::Null => 2,
        Kind::Year => 3,
        Kind::Date => 4,
        Kind::Symbol => 5,
        _ => 6,
    }
}

#[derive(Default)]
struct Column<'a> {
    texts: HashMap<&'a str, usize>,
    body: Option<Kind>,
}

struct Base<'a> {
    features: [f64; 46],
    label: &'a str,
    first: &'a str,
    count: usize,
    numbers: usize,
    single: bool,
    wide: bool,
    bools: f64,
    join: f64,
    explicit: bool,
}

impl<'a> Matrix<'a> {
    fn column(&self, k: usize) -> Column<'a> {
        let mut col = Column::default();
        let mut counts = Vec::with_capacity(4);
        for r in 0..self.grid.n_rows {
            let Some(c) = self.origin(r, k).filter(|c| !c.text.is_empty()) else { continue };
            *col.texts.entry(&c.cell.text).or_default() += 1;
            if r < self.grid.n_rows * 3 / 10 || c.col_span > 1 {
                continue;
            }
            let kind = c.kind.body();
            if let Some((_, n)) = counts.iter_mut().find(|(t, _)| *t == kind) {
                *n += 1
            } else {
                counts.push((kind, 1usize))
            }
        }
        col.body = counts.into_iter().rev().max_by_key(|x| x.1).map(|x| x.0);
        col
    }

    fn base(&self, r: usize, cols: &[Column]) -> Base<'a> {
        // Density and types, styling, spans, lengths, label words, alignment, column agreement.
        let mut x = [0f64; 46];
        let (mut n, mut origins, mut compared, mut numbers) = (0, 0, 0, 0);
        let (mut bools, mut join) = (0, 0);
        let (mut first, mut label) = ("", "");
        let (mut wide, mut inherited) = (false, false);
        x[22] = -1.;
        for (k, col) in cols.iter().enumerate() {
            let Some(c) = self.get(r, k) else {
                x[17] += 1.;
                continue;
            };
            x[18] += bit(c.col == k);
            if c.row != r {
                x[15] += 1.;
                inherited |= c.kind != Kind::Empty;
                continue;
            }
            if c.col != k {
                x[16] += 1.;
                continue;
            }
            origins += 1;
            let st = &c.style;
            x[7] += bit(st.th);
            x[8] += bit(st.in_thead);
            x[9] += bit(st.in_tfoot);
            x[12] += bit(st.shaded);
            x[19] = x[19].max(c.col_span as f64);
            x[20] += bit(c.col_span > 1);
            x[21] += bit(c.row_span > 1);
            x[38] += st.font_scale.unwrap_or(1.);
            x[45] = x[45].max(bit(c.nested));
            if c.kind == Kind::Empty {
                continue;
            }
            let s = c.cell.text.as_str();
            if n == 0 {
                first = s;
                x[22] = frac(k, cols.len());
                x[35] = st.indent;
                wide = k == 0 && c.col_span >= 2.max(cols.len() - 1);
            }
            if c.number.is_some() {
                numbers += 1
            } else if label.is_empty() {
                label = s.trim()
            }
            n += 1;
            bools += usize::from(c.kind == Kind::Bool);
            if r > 0
                && let Some(up) = self.origin(r - 1, k).filter(|c| c.kind != Kind::Empty)
            {
                join += usize::from(text::join(up.text.trim(), s.trim()));
            }
            x[value_kind(c.kind)] += 1.;
            x[10] += bit(st.bold);
            x[11] += bit(st.italic);
            x[13] += bit(st.link);
            x[14] += bit(!c.refs.is_empty());
            let len = s.encode_utf16().count() as f64;
            x[25] += len;
            x[26] = x[26].max(len);
            x[27] += bit(len > 80.);
            x[28] += bit(s.as_bytes().windows(2).any(|p| p.iter().all(u8::is_ascii_uppercase))
                && !s.chars().any(char::is_lowercase));
            x[29] += bit(matches!(s.as_bytes(), [b'A'..=b'Z', b'a'..=b'z', ..])
                && !s.split_whitespace().any(|w| w.len() > 3 && w.as_bytes()[0].is_ascii_lowercase()));
            x[30] += bit(text::header(s));
            x[36] += bit(st.align == Some('r'));
            x[37] += bit(st.align == Some('c'));
            if let Some(body) = col.body
                && c.col_span == 1
            {
                compared += 1;
                x[40] += bit(c.kind.body() == body);
                x[41] += bit(c.kind.numeric() != body.numeric());
            }
            x[42] += bit(col.texts.get(s).is_some_and(|&n| n > 1));
            x[44] += bit(r > 0 && self.origin(0, k).is_some_and(|t| t.text == s));
        }
        x[0] = frac(n, cols.len());
        x[23] = bit(n == 1 && x[22] <= frac(1, cols.len()));
        x[24] = bit(x[18] == 1.);
        let low = text::lower(first);
        x[31] = bit(first.trim_end().ends_with(':'));
        x[32] = bit(text::total_word(&low));
        x[33] = bit(text::note(&low));
        x[34] = bit(first.encode_utf16().count() < 60 && text::units(&low));
        x[43] = n as f64 - x[42];
        for i in [1, 2, 3, 4, 5, 6, 10, 11, 13, 14, 25, 27, 28, 29, 30, 36, 37, 42, 43, 44] {
            x[i] /= n.max(1) as f64
        }
        for i in [7, 8, 9, 12, 20, 21, 38] {
            x[i] /= origins.max(1) as f64
        }
        for v in &mut x[15..=19] {
            *v /= cols.len() as f64
        }
        for v in &mut x[40..=41] {
            *v = if compared > 0 { *v / compared as f64 } else { -1. }
        }
        let single = n == 1 && numbers == 0 && label.chars().any(char::is_alphabetic) && !inherited;
        Base {
            features: x,
            label,
            first,
            count: n,
            numbers,
            single,
            wide: single && wide,
            bools: frac(bools, n),
            join: frac(join, n),
            explicit: text::total(&text::lower(label)),
        }
    }

    pub(super) fn table_features(&self) -> ([f64; 35], usize) {
        let g = self.grid;
        // Shape, content, first column and row, markup and layout hints.
        let mut x = [0f64; 35];
        x[..4].copy_from_slice(&[g.n_rows as f64, g.n_cols as f64, g.cells.len() as f64, g.depth as f64]);
        x[5] = bit(g.caption.as_ref().is_some_and(|s| !s.is_empty()));
        let mut col0 = HashSet::new();
        let (mut n, mut nr, mut nc) = (0, 0, 0);
        for c in &self.values {
            let st = &c.style;
            x[4] = x[4].max(bit(c.nested));
            x[6] = x[6].max(bit(st.th));
            x[7] = x[7].max(bit(st.in_thead));
            x[15] += bit(st.shaded);
            x[28] += bit(c.col_span > 1 || c.row_span > 1);
            x[30] += bit(c.col_span >= g.n_cols);
            if c.row == 0 {
                nr += 1;
                x[22] += bit(st.th);
                x[23] += bit(st.bold)
            }
            if c.text.is_empty() {
                continue;
            }
            n += 1;
            let len = c.text.encode_utf16().count();
            x[8] += bit(c.kind.numeric());
            x[9] += bit(c.kind.legacy() == Kind::Text);
            x[11] += bit(st.link);
            x[12] += bit(len > 120);
            x[13] += len as f64;
            x[14] += bit(st.bold);
            if c.col == 0 {
                col0.insert(&c.text);
                nc += 1;
                x[18] += bit(c.kind.legacy() == Kind::Text);
                x[20] += bit(st.bold);
                x[21] += bit(st.th);
            }
        }
        for v in &mut x[8..15] {
            *v /= n.max(1) as f64
        }
        x[10] = 1. - frac(n, g.cells.len());
        x[15] /= g.cells.len().max(1) as f64;

        x[19] = col0.len() as f64;
        for v in &mut x[18..22] {
            *v /= nc.max(1) as f64
        }
        for v in &mut x[22..24] {
            *v /= nr.max(1) as f64
        }
        let cls = format!("{} {}", g.attrs.class, g.attrs.id).to_lowercase();
        let words = cls.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        x[24] = bit(words.clone().any(|w| {
            matches!(
                w,
                "wikitable"
                    | "sortable"
                    | "data"
                    | "stat"
                    | "stats"
                    | "result"
                    | "results"
                    | "financ"
                    | "pric"
                    | "spec"
                    | "compar"
                    | "schedule"
                    | "grid"
            )
        }) || cls.contains("table-striped")
            || cls.contains("table-bordered"));
        x[25] = bit(words.clone().any(|w| {
            matches!(
                w,
                "layout"
                    | "nav"
                    | "menu"
                    | "footer"
                    | "header"
                    | "container"
                    | "wrapper"
                    | "form"
                    | "toolbar"
                    | "infobox"
                    | "navbox"
                    | "sidebar"
                    | "mbox"
                    | "ambox"
            )
        }));
        x[26] = bit(!matches!(g.attrs.border.as_str(), "" | "0"));
        x[27] = bit(g.attrs.role.contains("presentation") || g.attrs.role.contains("none"));
        x[28] /= g.cells.len().max(1) as f64;
        x[29] = bit(g.n_cols == 2);
        x[30] /= g.n_rows as f64;
        for k in (0..g.n_cols).rev() {
            let (mut n, mut pages, mut last, mut increasing) = (0, 0, 0, true);
            for r in 0..g.n_rows {
                if let Some(c) = self.origin(r, k).filter(|c| c.kind != Kind::Empty) {
                    n += 1;
                    if c.text.len() <= 3
                        && let Ok(v) = c.text.parse::<u16>()
                    {
                        pages += 1;
                        increasing &= v >= last;
                        last = v
                    }
                }
            }
            if n >= 3 {
                x[31] = bit(pages >= 3 && increasing && frac(pages, n) >= 0.7);
                break;
            }
        }
        let (mut toc, mut live, mut first, mut numeric) = (0, 0, g.n_rows, 0);
        for r in 0..g.n_rows {
            let Some(label) = self.own(r).next() else { continue };
            live += 1;
            let (n, nums) = self.own(r).fold((0, 0), |(n, m), v| (n + 1, m + usize::from(v.kind.numeric())));
            if nums * 2 >= n {
                first = first.min(r);
                numeric += 1
            }
            let s = text::lower(label.text.trim());
            let mut parts = s.split_whitespace();
            if matches!(
                parts.next(),
                Some("item" | "part" | "note" | "chapter" | "section" | "article" | "schedule" | "exhibit")
            ) && parts
                .next()
                .is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit() || "ivxlc".contains(c)))
                || s.len() <= 4 && s.ends_with('.') && s.starts_with(|c: char| c.is_ascii_digit())
            {
                toc += 1
            }
        }
        x[16] = frac(numeric, g.n_rows);
        x[17] = frac(first, g.n_rows);
        x[32] = frac(toc, live);
        let (mut steps, mut nums) = (0, 0);
        for c in &self.values {
            if c.col > 0
                && c.text.len() <= 2
                && let Ok(v) = c.text.parse::<u8>()
            {
                nums += 1;
                if self.origin(c.row, c.col - 1).is_some_and(|p| p.number.unwrap_or(0.) + 1. == f64::from(v)) {
                    steps += 1
                }
            }
        }
        x[33] = if cls.contains("calendar") || cls.contains("datepicker") || words.clone().any(|w| w == "cal") {
            1.
        } else if nums >= 14 && frac(steps, nums) >= 0.6 {
            0.5
        } else {
            0.
        };
        (x, first)
    }
}

// Walk nearby cells for partial sums. Cache whole numeric runs in both directions so long
// columns never require a fresh scan from each row.
#[derive(Clone, Copy, Default)]
struct Run {
    boundary: usize,
    sum: f64,
    n: usize,
}
impl Run {
    fn hit(self, v: f64, unit: f64, strict: bool) -> bool {
        self.n >= 2 && (self.sum - v).abs() <= (self.n as f64 * unit).max(if strict { 0. } else { v.abs() * 0.01 })
    }
}

impl Matrix<'_> {
    fn runs(&self, below: bool) -> Vec<Run> {
        let g = self.grid;
        let mut runs = vec![Run::default(); self.values.len()];
        for k in 0..g.n_cols {
            let mut acc = Run::default();
            for i in 0..g.n_rows {
                let r = if below { g.n_rows - 1 - i } else { i };
                let Some(c) = self.origin(r, k).filter(|c| c.kind != Kind::Empty) else { continue };
                runs[self.slots[r * g.n_cols + k]] = acc;
                if let Some(v) = c.number {
                    acc.sum += v;
                    acc.n += 1
                } else {
                    acc = Run { boundary: r + 1, ..Run::default() }
                }
            }
        }
        runs
    }
    fn block(&self, r: usize, runs: &[Run], stops: &[usize], strict: bool) -> bool {
        let (mut n, mut hits, mut big) = (0, 0, false);
        for c in self.own(r) {
            let Some(v) = c.number else { continue };
            n += 1;
            big |= v.abs() >= 100.;
            if v.abs() < 10. {
                continue;
            }
            let unit = match c.text.trim_end_matches([')', '%']).rsplit_once(['.', ',']) {
                Some((_, s)) if s.bytes().all(|b| b.is_ascii_digit()) && s.len() == 1 => 0.051,
                Some((_, s)) if s.bytes().all(|b| b.is_ascii_digit()) && s.len() == 2 => 0.0051,
                _ => 0.51,
            };
            let run = runs[self.slots[r * self.grid.n_cols + c.col]];
            if run.n < 2 {
                continue;
            }
            let mut hit = run.hit(v, unit, strict);
            if !hit {
                for &j in stops {
                    if j.abs_diff(r) < 3 {
                        continue;
                    }
                    let Some(t) = self.origin(j, c.col).and_then(|v| v.number) else { continue };
                    let prev = runs[self.slots[j * self.grid.n_cols + c.col]];
                    if prev.boundary != run.boundary || prev.n + 2 >= run.n {
                        continue;
                    }
                    let diff = Run { boundary: run.boundary, n: run.n - prev.n - 1, sum: run.sum - prev.sum - t };
                    if diff.hit(v, unit, strict) {
                        hit = true;
                        break;
                    }
                }
            }
            hits += usize::from(hit);
        }
        (n > 1 || big) && hits >= 2.min(n) && 2 * hits >= n
    }
    fn partial(&self, r: usize, dir: isize) -> [f64; 2] {
        let (mut n, mut hits) = (0, 0);
        for c in self.own(r) {
            let Some(v) = c.number else { continue };
            n += 1;
            if v == 0. {
                continue;
            }
            let tol = if v.abs() >= 100. { 1f64.max(v.abs() * 0.001) } else { 1e-6 };
            let mut sum = Run::default();
            for d in 1..=80 {
                let q = r.wrapping_add_signed(dir * d);
                if q >= self.grid.n_rows {
                    break;
                }
                let Some(t) = self.origin(q, c.col).filter(|c| c.kind != Kind::Empty) else { continue };
                if let Some(x) = t.number {
                    sum.sum += x;
                    sum.n += 1;
                    if sum.n >= 2 && (sum.sum - v).abs() <= tol {
                        hits += 1;
                        break;
                    }
                } else if !t.kind.numeric() {
                    break;
                }
            }
        }
        [frac(hits, n), frac(hits.min(5), 5)]
    }

    fn row_roles(&self, model: &model::Model, base: &[Base], ctx: &[f64; 8], first: usize) -> Vec<Row> {
        use Row::*;
        const NEAR: [usize; 9] = [0, 1, 7, 10, 12, 40, 23, 35, 18];
        const REL: [usize; 11] = [0, 1, 6, 7, 10, 12, 25, 40, 35, 38, 18];
        let n = base.len();
        let means = REL.map(|i| base.iter().map(|b| b.features[i]).sum::<f64>() / n as f64);
        let maxima = REL.map(|i| base.iter().map(|b| b.features[i]).fold(f64::NEG_INFINITY, f64::max));
        let first_content = base.iter().position(|b| b.count > 0);
        let last_multi = base[..first].iter().rposition(|b| b.count >= 2);
        let above = self.runs(false);
        let below = self.runs(true);
        let mut headerish = true;
        let mut roles = Vec::with_capacity(n);
        for (r, b) in base.iter().enumerate() {
            let prev = r.checked_sub(1).map(|i| &base[i]);
            let f = &b.features;
            // Base, three neighbours, position, table context, relative values, totals and labels.
            let mut x = [0.; 130];
            x[..46].copy_from_slice(f);
            for (p, q) in [r.wrapping_sub(1), r + 1, r.wrapping_sub(2)].into_iter().enumerate() {
                for (i, k) in NEAR.into_iter().enumerate() {
                    x[46 + 9 * p + i] = base.get(q).map_or(-1., |v| v.features[k]);
                }
            }
            let same =
                prev.is_some_and(|v| (v.features[0] - f[0]).abs() < 0.01 && (v.features[1] - f[1]).abs() < 0.2);
            x[73..79].copy_from_slice(&[
                r as f64,
                (n - 1 - r) as f64,
                frac(r, n - 1),
                r as f64 - first as f64,
                bit(headerish),
                bit(same),
            ]);
            x[79..87].copy_from_slice(ctx);
            for (i, k) in REL.into_iter().enumerate() {
                x[87 + i] = f[k] - means[i];
                x[98 + i] = f[k] - maxima[i];
            }
            x[109..111].copy_from_slice(&self.partial(r, -1));
            let first_text = text::lower(b.first);
            x[111] = bit(text::subtotal(&first_text));
            x[112..114].copy_from_slice(&self.partial(r, 1));
            x[114..].copy_from_slice(&[
                bit(self.block(r, &above, &[], true)),
                bit(self.block(r, &below, &[], true)),
                bit(b.explicit),
                bit(text::election(&text::lower(b.label))),
                bit(b.single),
                bit(b.wide),
                bit(b.single && text::narrative(b.label)),
                bit(b.wide && (first_content == Some(r) || last_multi.is_some_and(|i| i > r))),
                0.,
                bit(b.first.starts_with(char::is_lowercase)),
                bit(b.count > 0 && prev.is_some_and(|v| v.count > b.count)),
                bit(b.count > 0 && b.numbers == 0 && prev.is_some_and(|v| v.numbers > 0)),
                b.bools,
                -1.,
                b.join,
                bit(text::caption(&first_text)),
            ]);
            roles.push([Header, Data, Section, Total, Note, Spacer, Continuation][model.row.class(&x)]);
            if f[1] >= 0.5 && f[7] < 0.5 {
                headerish = false
            }
        }
        // Apply the two enabled corrections: isolated full-width labels and totals.
        let start = roles.iter().position(|r| r.body()).unwrap_or(n);
        for r in start + 1..n {
            if !base[r].single || roles[r] != Header {
                continue;
            }
            if roles[..r].iter().rev().find(|&&x| x != Spacer) == Some(&Header)
                || roles[r + 1..].iter().find(|&&x| x != Spacer) == Some(&Header)
            {
                continue;
            }
            roles[r] = if text::narrative(base[r].label) { Note } else { Section };
        }
        let stops: Vec<_> =
            roles.iter().enumerate().filter_map(|(r, v)| matches!(v, Header | Total).then_some(r)).collect();
        let mut past = Vec::new();
        for r in 0..n {
            let ro = roles[r];
            let b = &base[r];
            if r >= start && b.numbers > 0 && !matches!(ro, Header | Spacer) {
                let after = &stops[stops.partition_point(|&j| j <= r)..];
                if ro == Total {
                    if !b.explicit && !self.block(r, &above, &past, false) && !self.block(r, &below, after, false)
                    {
                        roles[r] = Data
                    }
                } else if b.explicit || self.block(r, &above, &past, true) {
                    roles[r] = Total
                }
            }
            if matches!(roles[r], Header | Total) {
                past.push(r)
            }
        }
        roles
    }
}

// The first distinct text column identifies a row. A spanning label can have sublabels.
#[derive(Default)]
struct Labels {
    live: bool,
    symbols: bool,
    text: bool,
    label: bool,
    unique: bool,
    spans: bool,
    stub: bool,
}
impl Matrix<'_> {
    fn labels(&self, body: &[usize]) -> Vec<Labels> {
        let mut labels = Vec::with_capacity(self.grid.n_cols);
        let mut live = Vec::new();
        let mut unique = HashSet::new();
        for k in 0..self.grid.n_cols {
            let mut l = Labels::default();
            let (mut n, mut text, mut names, mut symbols) = (0, 0, 0, 0);
            let mut prev = None;
            unique.clear();
            for &r in body {
                let Some(c) = self.get(r, k).filter(|v| v.kind != Kind::Empty) else { continue };
                l.live = true;
                if c.col != k || prev == Some(c.row) {
                    continue;
                }
                prev = Some(c.row);
                n += 1;
                symbols += usize::from(c.kind == Kind::Symbol);
                text += usize::from(c.kind.legacy() == Kind::Text);
                names += usize::from(c.kind.label());
                l.spans |= c.row_span > 1;
                if live.len() < 3 && c.kind.label() {
                    unique.insert(text::lower(c.text.trim()));
                }
            }
            l.symbols = n > 0 && symbols == n;
            if n > 0 && !l.symbols {
                l.label = frac(names, n) >= 0.6;
                l.text = frac(text, n) >= 0.6;
                l.unique = frac(unique.len(), n) >= 0.6;
                live.push(k);
            }
            labels.push(l)
        }
        let mut first = live.iter().take(3).copied().filter(|&k| labels[k].unique);
        if let Some(start) = first.clone().find(|&k| labels[k].text).or_else(|| first.find(|&k| labels[k].label)) {
            for k in live.into_iter().skip_while(|&k| k != start) {
                if !labels[k].label {
                    break;
                }
                labels[k].stub = true;
                if !labels[k].spans {
                    break;
                }
            }
        }
        labels
    }
    fn column_roles(&self, model: &model::Model, rows: &[Row], ctx: &[f64; 8], first: usize) -> Vec<Col> {
        let (w, n) = (self.grid.n_cols, self.grid.n_rows);
        let start = first.min(n * 3 / 10);
        let body: Vec<_> = (start..n).collect();
        let hints = self.labels(&body);
        // Body cells, adjacent columns, table context, stub and span hints.
        let mut features = vec![[0f64; 42]; w];
        let mut live = 0;
        let mut found = false;
        let mut texts = HashSet::new();
        for (k, x) in features.iter_mut().enumerate() {
            let mut ne = 0;
            texts.clear();
            for &r in &body {
                let Some(c) = self.get(r, k) else { continue };
                if c.row != r {
                    x[13] += 1.;
                    continue;
                }
                if c.col != k {
                    x[12] += 1.;
                    continue;
                }
                if c.kind == Kind::Empty {
                    continue;
                }
                ne += 1;
                texts.insert(&c.text);
                let i = value_kind(c.kind);
                x[if i >= 4 { i - 1 } else { i }] += 1.;
                x[6] += bit(c.style.th);
                x[7] += bit(c.style.bold);
                x[8] += bit(c.style.link);
                x[9] += bit(c.style.align == Some('r'));
                x[10] += c.text.encode_utf16().count() as f64;
                x[18] = x[18].max(c.style.indent);
                x[19] += bit(c.style.shaded);
                x[38] += bit(c.row_span > 1);
                x[41] += bit(c.kind == Kind::Bool);
            }
            x[0] = frac(ne, body.len());
            x[11] = texts.len() as f64;
            for i in (1..12).chain([19, 38, 41]) {
                x[i] /= ne.max(1) as f64
            }
            x[12] /= body.len() as f64;
            x[13] /= body.len() as f64;
            x[14] = k as f64;
            x[15] = (w - 1 - k) as f64;
            x[16] = frac(k, w - 1);
            if !found && x[0] > 0.3 && x[5] > 0.5 {
                x[17] = 1.;
                found = true
            }
            x[28..36].copy_from_slice(ctx);
            x[36] = bit(hints[k].stub);
            if hints[k].live {
                x[37] = live as f64;
                live += 1
            } else {
                x[37] = -1.;
                x[39] = 1.
            }
        }
        let body: Vec<_> = (0..n).filter(|&r| rows[r].body()).collect();
        let rules = (body.len() >= 2).then(|| self.labels(&body));
        (0..w)
            .map(|k| {
                let mut x = features[k];
                for (side, j) in [k.wrapping_sub(1), k + 1].into_iter().enumerate() {
                    for (i, idx) in [0, 1, 4, 5].into_iter().enumerate() {
                        x[20 + side * 4 + i] = features.get(j).map_or(-1., |f| f[idx]);
                    }
                }
                let role = [Col::Stub, Col::Data, Col::Spacer][model.col.class(&x)];
                if let Some(ref rules) = rules {
                    let l = &rules[k];
                    if !l.live || l.symbols || role == Col::Spacer {
                        Col::Spacer
                    } else if l.stub {
                        Col::Stub
                    } else {
                        Col::Data
                    }
                } else {
                    role
                }
            })
            .collect()
    }
    pub(super) fn predict(&self) -> Option<Roles> {
        let model = model::get()?;
        let cols: Vec<_> = (0..self.grid.n_cols).map(|k| self.column(k)).collect();
        let base: Vec<_> = (0..self.grid.n_rows).map(|r| self.base(r, &cols)).collect();
        let (tf, first) = self.table_features();
        let mean = |i: usize| base.iter().map(|b| b.features[i]).sum::<f64>() / base.len() as f64;
        let ctx = [tf[0], tf[1], first as f64, mean(1) + mean(2) + mean(5), tf[6], tf[7], mean(10), mean(12)];
        let rows = self.row_roles(model, &base, &ctx, first);
        let cols = self.column_roles(model, &rows, &ctx, first);
        Some(Roles {
            layout: model.kind.class(&tf) == 1,
            transposed: model.orientation.class(&tf) == 1,
            rows,
            cols,
        })
    }
}
