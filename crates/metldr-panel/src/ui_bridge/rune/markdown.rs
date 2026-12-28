//! An answer's Markdown as elements: CommonMark with tables and strikethrough, in one pass over
//! Rune's Markdown events. A half-streamed answer is fine: an open fence is a code block that
//! grows, and one fenced as a chart draws each finished line. Links open through Rune's checked `open_url`; HTML shows as the text it is and images
//! as their description, so an answer never loads anything.
use super::{State, copy::{self, Target}};
use super::theme::chat::BODY;
use super::preferences::{Palette, Typography};
use ::rune::{El, Link, LinkPaint, Span, Tx, col, row};
use rune_markdown::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

pub(super) mod export;

/// One message's controls, including the table whose save menu is open.
#[derive(Clone, Copy)]
pub(super) struct Tables<'a> {
    pub id: &'a str,
    pub open: Option<usize>,
    pub feedback: Option<(Target, bool)>,
    pub table: Target,
}

pub(super) fn body_font(t: Typography) -> ::rune::TextStyle {
    t.font(BODY, 400.0).lh(24.0 * t.scale)
}
/// Lists and quotes nested deeper than this show as the text they are, so a hostile answer
/// cannot exhaust the stack.
const DEPTH: usize = 24;

/// One run of wrapped text with its styled ranges.
#[derive(Default)]
struct Inline {
    text: String,
    spans: Vec<Span>,
    links: Vec<(usize, usize, String)>,
    strikes: Vec<(usize, usize)>,
    /// Where each open emphasis, strong, strike or link began.
    open: Vec<(usize, String)>,
}

/// A container still open: its finished blocks, and for a list the next number or none.
#[derive(Default)]
struct Block {
    children: Vec<El>,
    number: Option<Option<u64>>,
    /// Its first text reads right to left, so its bullet or bar stands on the right.
    rtl: bool,
}

impl Block {
    /// `mark` before `body` in reading order.
    fn beside(rtl: bool, gap: f32, mark: El, body: El) -> El {
        let body = body.grow(1.0).shrink().min_w(0.0);
        let (first, second) = if rtl { (body, mark) } else { (mark, body) };
        row().w_full().gap(gap).items_stretch().child(first).child(second)
    }
}

/// Keep list markers, quotes and table cells on the same side as Rune's paragraph.
fn rtl(text: &str) -> bool {
    if ::rune::text::mixed_arabic_latin(text) { return false; }
    text.chars().find(|c| c.is_alphabetic())
        .is_some_and(|c| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}'))
}

struct Builder<'a> {
    palette: &'a Palette,
    typography: Typography,
    blocks: Vec<Block>,
    inline: Inline,
    /// The open code block's info line.
    code: Option<String>,
    block_end: usize,
    align: Vec<Alignment>,
    rows: Vec<Vec<Inline>>,
    tables: Option<Tables<'a>>,
    table_index: usize,
}

/// File previews have no chat actions or live links.
pub(super) fn view<'a>(source: &str, typography: Typography, palette: &Palette, tables: impl Into<Option<Tables<'a>>>) -> El {
    let mut b = Builder {
        palette,
        typography,
        blocks: vec![Block::default()],
        inline: Inline::default(),
        code: None,
        block_end: 0,
        align: Vec::new(),
        rows: Vec::new(),
        tables: tables.into(),
        table_index: 0,
    };
    for (event, span) in events(source).into_offset_iter() {
        if b.tables.is_some() && matches!(event, Event::Start(Tag::CodeBlock(_) | Tag::Table(_))) {
            b.block_end = block_end(source, &span);
        }
        b.event(event);
    }
    b.paragraph();
    let blocks = b.blocks.swap_remove(0).children;
    col().w_full().gap(10.0).selection_group(true).children(blocks)
}

fn events(source: &str) -> Parser<'_> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    Parser::new_ext_with_max_block_depth(source, options, DEPTH)
}

fn plain<'a>(event: &'a Event<'_>) -> &'a str {
    match event {
        Event::Text(s) | Event::Html(s) | Event::InlineHtml(s) | Event::Code(s) => s,
        Event::SoftBreak => " ",
        Event::HardBreak => "\n",
        Event::TaskListMarker(true) => "\u{2611} ",
        Event::TaskListMarker(false) => "\u{2610} ",
        _ => "",
    }
}

// Ignore a line ending streamed after the closing fence or last table row.
fn block_end(source: &str, span: &std::ops::Range<usize>) -> usize {
    span.start + source[span.clone()].trim_end_matches(['\r', '\n']).len()
}

// Block ends distinguish identical siblings and change as an unfinished block grows.
pub(super) fn block(source: &str, target: Target) -> Option<(std::ops::Range<usize>, impl Iterator<Item = Event<'_>>)> {
    let mut events = events(source).into_offset_iter();
    let (_, mut span) = events.find(|(e, span)| match (target, e) {
        (Target::Code(end) | Target::FencedChart(end), Event::Start(Tag::CodeBlock(_)))
        | (Target::Table(end), Event::Start(Tag::Table(_))) => block_end(source, span) == end,
        _ => false,
    })?;
    span.end = block_end(source, &span);
    Some((span, events.map(|(event, _)| event)))
}

pub(super) fn code<'a>(events: impl Iterator<Item = Event<'a>>) -> Option<String> {
    let mut text = String::new();
    for event in events {
        if matches!(event, Event::End(TagEnd::CodeBlock)) {
            return Some(text);
        }
        text.push_str(plain(&event));
    }
    None
}

impl Builder<'_> {
    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Html(text) | Event::InlineHtml(text) if self.tables.is_none() => {
                let start = self.inline.text.len();
                self.inline.text.push_str(&text);
                self.inline.spans.push(Span::new(start, self.inline.text.len()).mono());
            }
            Event::Code(text) => {
                let start = self.inline.text.len();
                self.inline.text.push_str(&text);
                self.inline.spans.push(Span::new(start, self.inline.text.len()).mono().bg(self.palette.hover, 3.0));
            }
            Event::Rule => self.push(col().w_full().h(1.0).fill(self.palette.line)),
            event => self.inline.text.push_str(plain(&event)),
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::List(first) => {
                self.paragraph();
                self.blocks.push(Block { number: Some(first), ..Block::default() });
            }
            Tag::Item | Tag::BlockQuote(_) => {
                self.paragraph();
                self.blocks.push(Block::default());
            }
            Tag::CodeBlock(kind) => {
                self.paragraph();
                self.code = Some(match kind {
                    CodeBlockKind::Fenced(info) => info.into_owned(),
                    CodeBlockKind::Indented => String::new(),
                });
            }
            Tag::Table(align) => {
                self.paragraph();
                self.align = align;
            }
            Tag::TableHead | Tag::TableRow => self.rows.push(Vec::new()),
            Tag::Emphasis | Tag::Strong | Tag::Strikethrough => self.inline.open.push((self.inline.text.len(), String::new())),
            Tag::Link { dest_url, .. } => self.inline.open.push((self.inline.text.len(), dest_url.into_owned())),
            _ => (),
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link => {
                let Some((start, url)) = self.inline.open.pop() else { return };
                let end = self.inline.text.len();
                match tag {
                    TagEnd::Emphasis => self.inline.spans.push(Span::new(start, end).italic()),
                    TagEnd::Strong => self.inline.spans.push(Span::new(start, end).bold()),
                    TagEnd::Strikethrough => self.inline.strikes.push((start, end)),
                    _ if self.tables.is_some() => self.inline.links.push((start, end, url)),
                    _ => (),
                }
            }
            TagEnd::Paragraph | TagEnd::HtmlBlock => self.paragraph(),
            TagEnd::Heading(level) => self.heading(level),
            TagEnd::CodeBlock => self.fence(),
            TagEnd::Item => {
                self.paragraph();
                let (item, rtl) = self.close(6.0);
                let marker = match self.blocks.last_mut().and_then(|list| list.number.as_mut()) {
                    Some(Some(number)) => {
                        *number += 1;
                        format!("{}.", *number - 1)
                    }
                    _ => "\u{2022}".to_owned(),
                };
                let marker = self.typography.text(marker).font(self.body()).color(self.palette.ink_3).min_w(14.0);
                self.push(Block::beside(rtl, 6.0, marker, item));
            }
            TagEnd::List(_) => {
                let (list, _) = self.close(4.0);
                self.push(list);
            }
            TagEnd::BlockQuote(_) => {
                self.paragraph();
                let (quote, rtl) = self.close(8.0);
                let bar = col().w(2.0).radius(1.0).fill(self.palette.line_strong);
                self.push(Block::beside(rtl, 10.0, bar, quote.color(self.palette.ink_2)));
            }
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.inline);
                if let Some(row) = self.rows.last_mut() {
                    row.push(cell);
                }
            }
            TagEnd::Table => self.table(),
            _ => (),
        }
    }

    fn body(&self) -> ::rune::TextStyle {
        body_font(self.typography)
    }

    fn push(&mut self, el: El) {
        if let Some(block) = self.blocks.last_mut() {
            block.children.push(el);
        }
    }

    /// The innermost open container, finished as a column, and whether it reads right to left.
    fn close(&mut self, gap: f32) -> (El, bool) {
        let block = self.blocks.pop().unwrap_or_default();
        (col().w_full().gap(gap).children(block.children), block.rtl)
    }

    fn text(&self, inline: Inline, font: ::rune::TextStyle) -> El {
        text(inline, font, self.typography, self.palette)
    }

    fn paragraph(&mut self) {
        if self.code.is_some() {
            return self.fence();
        }
        let inline = std::mem::take(&mut self.inline);
        if !inline.text.trim().is_empty() {
            if let Some(block) = self.blocks.last_mut().filter(|block| block.children.is_empty()) {
                block.rtl = rtl(&inline.text);
            }
            let el = self.text(inline, self.body()).wrap_anywhere();
            self.push(el);
        }
    }

    fn heading(&mut self, level: HeadingLevel) {
        let (size, level) = match level {
            HeadingLevel::H1 => (21.0, 1),
            HeadingLevel::H2 => (18.0, 2),
            HeadingLevel::H3 => (16.0, 3),
            _ => (BODY, 4),
        };
        let inline = std::mem::take(&mut self.inline);
        let font = self.typography.font(size, 600.0).lh(size * 1.35 * self.typography.scale);
        let el = self.text(inline, font).wrap_anywhere().role("heading").level(level);
        self.push(el.pt(4.0));
    }

    fn fence(&mut self) {
        let mut inline = std::mem::take(&mut self.inline);
        let info = self.code.take().unwrap_or_default();
        if let Some(tables) = self.tables
            && let Some(chart) = super::chart::written(&info, &inline.text, self.typography, self.palette) {
            let copy = copy::button(tables, Target::FencedChart(self.block_end), self.palette);
            return self.push(chart.child(row().w_full().justify_end().child(copy)));
        }
        inline.text.truncate(inline.text.trim_end().len());
        if inline.text.is_empty() {
            return;
        }
        inline.spans = vec![Span::new(0, inline.text.len()).mono()];
        let code = self.text(inline, self.typography.font(12.0, 400.0).lh(18.0 * self.typography.scale)).wrap_anywhere();
        let copy = self.tables.map(|tables| copy::button(tables, Target::Code(self.block_end), self.palette));
        self.push(row().w_full().pl(12.0).radius(8.0).fill(self.palette.field).border(1.0, self.palette.line)
            .child(code.grow(1.0).shrink().py(10.0))
            .children(copy));
    }

    fn table(&mut self) {
        let rows = std::mem::take(&mut self.rows);
        let controls = self.tables.map(|tables| (Tables { table: Target::Table(self.block_end), ..tables }, self.table_index));
        self.push(grid("Table", rows, &self.align, self.typography, self.palette, controls));
        self.table_index += 1;
    }
}

/// `inline` as one selectable element.
fn text(mut inline: Inline, font: ::rune::TextStyle, typography: Typography, palette: &Palette) -> El {
    let accent = palette.accent_ink;
    inline.spans.extend(inline.links.iter().map(|(start, end, _)| Span::new(*start, *end).color(accent).underline(accent)));
    let mut el = typography.text(inline.text).font(font).selectable(true).selection_color(palette.selection);
    el = el.spans(inline.spans).strikes(inline.strikes.into_iter().map(|(start, end)| (start, end, None)));
    if inline.links.is_empty() {
        return el;
    }
    for (start, end, url) in inline.links {
        el = el.link(Link::new(start..end, url).hover(LinkPaint::new().bg(palette.hover)));
    }
    // Rune opens web and mail addresses only; any other link does nothing.
    el.on_link(|_: &mut State, url, tx: &mut Tx| {
        let _ = tx.open_url(url);
    })
}

/// A table of plain text, drawn as an answer's own.
pub(super) fn table<'a>(
    name: &str, columns: &[String], rows: &[Vec<String>], typography: Typography, palette: &Palette, tables: impl Into<Option<Tables<'a>>>,
) -> El {
    let line = |cells: &[String]| cells.iter().map(|text| Inline { text: text.clone(), ..Inline::default() }).collect();
    let rows = std::iter::once(line(columns)).chain(rows.iter().map(|row| line(row))).collect();
    grid(name, rows, &vec![Alignment::None; columns.len()], typography, palette, tables.into().map(|t| (t, 0)))
}

/// Whether a cell holds a number, with a sign, a currency or a short unit.
fn numeric(cell: &Inline) -> bool {
    let bare = cell.text.trim_start_matches(|c: char| !c.is_alphanumeric());
    bare.starts_with(char::is_numeric) && bare.chars().filter(|c| c.is_alphabetic()).take(3).count() < 3
}

/// Rows of equal height cells, the first of them headings. A column is at least as wide as its
/// longest word, or its longest cell when it aligns right, so numbers stay whole; the rest is
/// shared by how much each holds. A column of numbers aligns right unless the answer says how.
/// Columns that cannot fit the narrowest panel scroll sideways.
fn grid(
    name: &str,
    rows: Vec<Vec<Inline>>,
    align: &[Alignment],
    typography: Typography,
    palette: &Palette,
    controls: Option<(Tables<'_>, usize)>,
) -> El {
    let right: Vec<bool> = align.iter().enumerate().map(|(n, align)| match align {
        Alignment::None => {
            let mut values = rows.iter().skip(1).filter_map(|row| row.get(n)).filter(|cell| !cell.text.trim().is_empty());
            values.next().is_some_and(numeric) && values.all(numeric)
        }
        align => *align == Alignment::Right,
    }).collect();
    let font = |at| {
        let weight = if at == 0 { 600.0 } else { 400.0 };
        typography.font(12.0, weight).features("'tnum' 1").lh(18.0 * typography.scale)
    };
    let measure = |at, cell: &Inline, width| ::rune::text::measure(&cell.text, &cell.spans, font(at), width).0;
    let mut columns: Vec<(f32, f32)> = right.iter().enumerate().map(|(n, right)| {
        let word = if *right { None } else { Some(0.0) };
        let cells = rows.iter().enumerate().filter_map(|(at, row)| Some((at, row.get(n)?)));
        cells.fold((0.0, 1.0), |(least, whole): (f32, f32), (at, cell)| {
            let minimum = measure(at, cell, word);
            let width = if *right { minimum } else { measure(at, cell, None) };
            (least.max(minimum), whole.max(width))
        })
    }).map(|(least, whole)| (least.min(140.0) + 17.0, whole.min(220.0))).collect();
    // A few long words scale down to fit the narrowest panel; more than that scrolls.
    let least: f32 = columns.iter().map(|(width, _)| width).sum();
    let scrolls = least > 420.0;
    let fit = if scrolls { 1.0 } else { (300.0 / least).min(1.0) };
    columns.iter_mut().for_each(|(width, _)| *width *= fit);
    let mut table = col().w_full().radius(8.0).clip_rounded(8.0).border(1.0, palette.line).role("table").label(name);
    for (at, cells) in rows.into_iter().enumerate() {
        let mut line = row().w_full().items_stretch().role("row");
        if at == 0 {
            line = line.fill(palette.field);
        } else {
            table = table.child(col().w_full().h(1.0).fill(palette.line));
        }
        for (n, cell) in cells.into_iter().enumerate() {
            let (width, weight) = columns.get(n).copied().unwrap_or((0.0, 1.0));
            // The weight cap exceeds every minimum width, so a column that fits
            // its weight and padding fits every cell without another measurement.
            let whole = weight + 17.0 <= width || measure(at, &cell, None) + 17.0 <= width;
            let end = right.get(n) == Some(&true) || (align.get(n) == Some(&Alignment::None) && rtl(&cell.text));
            let text = text(cell, font(at), typography, palette);
            let text = if whole { text } else { text.wrap_anywhere() };
            let role = if at == 0 { "columnheader" } else { "cell" };
            let cell = col().w(0.0).grow(weight).min_w(width).px(8.0).py(6.0).role(role).child(text);
            line = line.child(if end {
                cell.items_end()
            } else if align.get(n) == Some(&Alignment::Center) {
                cell.items_center()
            } else {
                cell
            });
        }
        table = table.child(line);
    }
    let table = if scrolls { row().w_full().scroll_x().child(table.min_w(least)) } else { table };
    let Some((tables, index)) = controls else { return table };
    let actions = export::actions(tables, index, typography, palette);
    // Keep the count, Continue and Save table together even when the chat follows its end.
    let table = if matches!(tables.table, Target::Collection(..)) {
        metldr_ui::scroll_area::viewport(col().w_full().max_h(320.0).child(table), name, false)
    } else {
        table
    };
    col().w_full().child(table).child(actions)
}

#[cfg(test)]
mod tests {
    use super::super::preferences::{Palette, Typography};
    use ::rune::{Cx, El, Env, Runtime};

    fn drawn(theme: &'static str, source: &str) -> String {
        fn view((theme, source): &(&'static str, String), _: &mut Cx<(&'static str, String)>) -> El {
            let palette = Palette::for_theme(theme);
            super::view(source, Typography::new(1.0, &palette), &palette, super::Tables { id: "answer", open: None, feedback: None, table: super::Target::Table(0) })
        }
        let mut rt = Runtime::new((theme, source.to_owned()), view, (325.0, 800.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt.accessibility_json().to_string()
    }

    #[test]
    fn marks_become_styles_and_nesting_is_bounded() {
        let text = drawn("light", "## Title\n\n**17 units** and `code`\n\n| a | b |\n| - | -: |\n| x | 1 |\n\n1. one\n2. two");
        assert!(text.contains("17 units and code") && text.contains("Title") && text.contains("2."), "{text}");
        assert!(!text.contains("**") && !text.contains("##") && !text.contains("| x"), "{text}");
        // Every heading of a table in a narrow panel stays on one 18 px line.
        for theme in ["light", "cyberpunk"] {
            let table = drawn(theme, "| Region | Units | Change | Notes |\n| - | -: | -: | - |\n| North | 17 | +4% | Strong retail demand through the season |");
            assert!(["Region", "Units", "17", "Change", "+4%", "Notes"].iter().all(|name| table.contains(&format!(",18.0],\"name\":\"{name}\""))), "{theme}: {table}");
        }
        // A chart draws each finished line; a fence that is no chart stays code.
        let chart = drawn("light", "```chart bar Units\nNorth | 17\nSouth | 2");
        assert!(chart.contains("Chart: Units") && chart.contains("North") && !chart.contains("South"), "{chart}");
        assert!(drawn("light", "```chart\nno\nnumbers\nhere\n```").contains("numbers"));
        for (kind, body) in [("line Sales", "Q1 | 720\nQ2 | 640\nQ3 | 1,100\n"), ("pie Fuel", "Electric | 46%\nDiesel | 38%\n"), ("bar", "Up | 5\nDown | -3\n")] {
            let chart = drawn("dark", &format!("```chart {kind}\n{body}```\n\nDone."));
            assert!(chart.contains("Done.") && chart.contains(body.split(' ').next().unwrap()), "{chart}");
        }
        let list = drawn("light", "- مرحبا\n- hello");
        let left = |name: &str| list.split_once(&format!("],\"name\":\"{name}\"")).and_then(|(before, _)| before.rsplit('[').next()?.split(',').next()?.parse::<f32>().ok()).expect(name);
        assert!(left("مرحبا") < left("hello"), "a right to left item keeps its bullet on the right: {list}");
        assert!(drawn("light", &format!("{}deep", "> ".repeat(20_000))).contains("deep"));
    }
}
