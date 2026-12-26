//! An answer's Markdown as elements: CommonMark with tables and strikethrough, in one pass over
//! Rune's Markdown events. A half-streamed answer is fine: an open fence is a code block that
//! grows. Links open through Rune's checked `open_url`; HTML shows as the text it is and images
//! as their description, so an answer never loads anything.
use super::State;
use super::preferences::{Palette, Typography};
use ::rune::{El, Link, LinkPaint, Span, Tx, col, row};
use rune_markdown::{Alignment, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

const BODY: f32 = 13.0;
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
}

struct Builder<'a> {
    palette: &'a Palette,
    typography: Typography,
    blocks: Vec<Block>,
    inline: Inline,
    code: bool,
    align: Vec<Alignment>,
    rows: Vec<Vec<Inline>>,
}

pub(super) fn view(source: &str, typography: Typography, palette: &Palette) -> El {
    let mut b = Builder {
        palette,
        typography,
        blocks: vec![Block::default()],
        inline: Inline::default(),
        code: false,
        align: Vec::new(),
        rows: Vec::new(),
    };
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext_with_max_block_depth(source, options, DEPTH) {
        b.event(event);
    }
    b.paragraph();
    let blocks = b.blocks.swap_remove(0).children;
    col().w_full().gap(10.0).selection_group(true).children(blocks)
}

impl Builder<'_> {
    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => self.inline.text.push_str(&text),
            Event::Code(text) => {
                let start = self.inline.text.len();
                self.inline.text.push_str(&text);
                self.inline.spans.push(Span::new(start, self.inline.text.len()).mono().bg(self.palette.hover, 3.0));
            }
            Event::SoftBreak => self.inline.text.push(' '),
            Event::HardBreak => self.inline.text.push('\n'),
            Event::Rule => self.push(col().w_full().h(1.0).fill(self.palette.line)),
            Event::TaskListMarker(done) => self.inline.text.push_str(if done { "\u{2611} " } else { "\u{2610} " }),
            _ => (),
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
            Tag::CodeBlock(_) => {
                self.paragraph();
                self.code = true;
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
                    _ => self.inline.links.push((start, end, url)),
                }
            }
            TagEnd::Paragraph | TagEnd::HtmlBlock => self.paragraph(),
            TagEnd::Heading(level) => self.heading(level),
            TagEnd::CodeBlock => {
                self.code = false;
                self.fence();
            }
            TagEnd::Item => {
                self.paragraph();
                let item = self.close(6.0);
                let marker = match self.blocks.last_mut().and_then(|list| list.number.as_mut()) {
                    Some(Some(number)) => {
                        *number += 1;
                        format!("{}.", *number - 1)
                    }
                    _ => "\u{2022}".to_owned(),
                };
                let marker = self.typography.text(marker).font(self.body()).color(self.palette.ink_3).min_w(14.0);
                self.push(row().w_full().gap(6.0).child(marker).child(item.grow(1.0).shrink().min_w(0.0)));
            }
            TagEnd::List(_) => {
                let list = self.close(4.0);
                self.push(list);
            }
            TagEnd::BlockQuote(_) => {
                self.paragraph();
                let quote = self.close(8.0).color(self.palette.ink_2).grow(1.0).shrink().min_w(0.0);
                let bar = col().w(2.0).radius(1.0).fill(self.palette.line_strong);
                self.push(row().w_full().gap(10.0).items_stretch().child(bar).child(quote));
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
        self.typography.font(BODY, 400.0).lh(BODY * 1.625 * self.typography.scale)
    }

    fn push(&mut self, el: El) {
        if let Some(block) = self.blocks.last_mut() {
            block.children.push(el);
        }
    }

    /// The innermost open container, finished as a column.
    fn close(&mut self, gap: f32) -> El {
        let block = self.blocks.pop().unwrap_or_default();
        col().w_full().gap(gap).children(block.children)
    }

    /// The collected inline text as one selectable element.
    fn text(&self, mut inline: Inline, font: ::rune::TextStyle) -> El {
        let accent = self.palette.accent;
        inline.spans.extend(inline.links.iter().map(|(start, end, _)| Span::new(*start, *end).color(accent).underline(accent)));
        let mut el = self.typography.text(inline.text).font(font).wrap_anywhere().selectable(true).selection_color(self.palette.selection);
        el = el.spans(inline.spans).strikes(inline.strikes.into_iter().map(|(start, end)| (start, end, None)));
        if inline.links.is_empty() {
            return el;
        }
        for (start, end, url) in inline.links {
            el = el.link(Link::new(start..end, url).hover(LinkPaint::new().bg(self.palette.hover)));
        }
        // Rune opens web and mail addresses only; any other link does nothing.
        el.on_link(|_: &mut State, url, tx: &mut Tx| {
            let _ = tx.open_url(url);
        })
    }

    fn paragraph(&mut self) {
        if self.code {
            return self.fence();
        }
        let inline = std::mem::take(&mut self.inline);
        if !inline.text.trim().is_empty() {
            let el = self.text(inline, self.body());
            self.push(el);
        }
    }

    fn heading(&mut self, level: HeadingLevel) {
        let (size, level) = match level {
            HeadingLevel::H1 => (18.0, 1),
            HeadingLevel::H2 => (16.0, 2),
            HeadingLevel::H3 => (14.0, 3),
            _ => (BODY, 4),
        };
        let inline = std::mem::take(&mut self.inline);
        let font = self.typography.font(size, 600.0).lh(size * 1.35 * self.typography.scale);
        let el = self.text(inline, font).role("heading").level(level);
        self.push(el.pt(4.0));
    }

    fn fence(&mut self) {
        let mut inline = std::mem::take(&mut self.inline);
        inline.text.truncate(inline.text.trim_end().len());
        if inline.text.is_empty() {
            return;
        }
        inline.spans = vec![Span::new(0, inline.text.len()).mono()];
        let code = self.text(inline, self.typography.font(12.0, 400.0).lh(18.0 * self.typography.scale));
        self.push(col().w_full().px(12.0).py(10.0).radius(8.0).fill(self.palette.field).border(1.0, self.palette.line).child(code));
    }

    /// Rows of equal height cells; each column is as wide as its longest cell asks, within bounds.
    fn table(&mut self) {
        let rows = std::mem::take(&mut self.rows);
        // A column is at least as wide as its longest word, so a narrow panel wraps between words,
        // and shares the rest by how much it holds. Many long words scale down to fit 300 px.
        let mut columns: Vec<(f32, f32)> = (0..self.align.len()).map(|n| {
            let cells = || rows.iter().filter_map(|row| row.get(n));
            let widest = cells().map(|cell| cell.text.chars().count()).max().unwrap_or(0);
            let word = cells().flat_map(|cell| cell.text.split_whitespace()).map(|word| word.chars().count()).max().unwrap_or(0);
            (word.min(16) as f32 * 8.0 * self.typography.scale + 16.0, widest.clamp(1, 28) as f32)
        }).collect();
        let fit = (300.0 / columns.iter().map(|(width, _)| width).sum::<f32>()).min(1.0);
        columns.iter_mut().for_each(|(width, _)| *width *= fit);
        let mut table = col().w_full().radius(8.0).clip_rounded(8.0).border(1.0, self.palette.line);
        for (at, cells) in rows.into_iter().enumerate() {
            let mut line = row().w_full().items_stretch();
            if at == 0 {
                line = line.fill(self.palette.field);
            } else {
                table = table.child(col().w_full().h(1.0).fill(self.palette.line));
            }
            for (n, cell) in cells.into_iter().enumerate() {
                let font = self.typography.font(12.0, if at == 0 { 600.0 } else { 400.0 }).features("'tnum' 1").lh(18.0 * self.typography.scale);
                let text = self.text(cell, font);
                let (width, weight) = columns.get(n).copied().unwrap_or((0.0, 1.0));
                let cell = col().w(0.0).grow(weight).min_w(width).px(8.0).py(6.0).child(text);
                line = line.child(if self.align.get(n) == Some(&Alignment::Right) { cell.items_end() } else { cell });
            }
            table = table.child(line);
        }
        self.push(table);
    }
}

#[cfg(test)]
mod tests {
    use super::super::preferences::{Palette, Typography};
    use ::rune::{Cx, El, Env, Runtime};

    fn drawn(source: &str) -> String {
        fn view(source: &String, _: &mut Cx<String>) -> El {
            let palette = Palette::for_theme("light");
            super::view(source, Typography::new(1.0, &palette), &palette)
        }
        let mut rt = Runtime::new(source.to_owned(), view, (325.0, 800.0), Env::default());
        rt.frame(0.0);
        rt.accessibility_json().to_string()
    }

    #[test]
    fn marks_become_styles_and_nesting_is_bounded() {
        let text = drawn("## Title\n\n**17 units** and `code`\n\n| a | b |\n| - | -: |\n| x | 1 |\n\n1. one\n2. two");
        assert!(text.contains("17 units and code") && text.contains("Title") && text.contains("2."), "{text}");
        assert!(!text.contains("**") && !text.contains("##") && !text.contains("| x"), "{text}");
        // Every heading of a table in a narrow panel stays on one 18 px line.
        let table = drawn("| Region | Units | Change | Notes |\n| - | -: | -: | - |\n| North | 17 | +4% | Strong retail demand through the season |");
        assert!(["Region", "Units", "Change", "Notes"].iter().all(|name| table.contains(&format!(",18.0],\"name\":\"{name}\""))), "{table}");
        assert!(drawn(&format!("{}deep", "> ".repeat(20_000))).contains("deep"));
    }
}
