//! Address editable literals in the document body. Edits splice one text node in a copy.
use super::*;
use std::ops::Range as Span;

mod docx;
mod odt;

const UNSUPPORTED: &str = "unsupported document or selection";
const PAGE: usize = 256;

#[derive(Serialize)]
pub struct Run {
    pub paragraph: usize,
    pub run: usize,
    pub text: String,
}

#[derive(Serialize)]
pub struct List {
    pub runs: Vec<Run>,
    pub truncated: bool,
}

pub fn list(source: &[u8], format: &str) -> Result<List> {
    list_after(source, format, 0, 0)
}

/// Continue after the last returned address on the same snapshot. Never split a literal.
pub fn list_after(source: &[u8], format: &str, paragraph: usize, run: usize) -> Result<List> {
    let mut search = Search::new(Query::After(paragraph, run));
    scan(source, format, &mut search)?;
    Ok(List { runs: search.hits.into_iter().map(|(run, _)| run).collect(), truncated: search.truncated })
}

pub struct Selection<'a> {
    source: &'a [u8],
    format: &'static str,
    layout: Layout,
    raw: String,
    span: Span<usize>,
    selected: Run,
}

/// Coordinates count direct body paragraphs and direct runs from one.
/// For ODT, zero denotes a plain paragraph and positive runs denote styled spans.
pub fn read<'a>(source: &'a [u8], format: &str, paragraph: usize, run: usize) -> Result<Selection<'a>> {
    let mut search = Search::new(Query::At(paragraph, run));
    let (format, layout, raw) = scan(source, format, &mut search)?;
    let (selected, span) = search.hits.pop().ok_or(UNSUPPORTED)?;
    Ok(Selection { source, format, layout, raw, selected, span })
}

impl Selection<'_> {
    pub fn text(&self) -> &str {
        &self.selected.text
    }

    pub fn copy(self, current: &[u8], new: &str) -> Result<Vec<u8>> {
        if current != self.source {
            return Err("source changed");
        }
        if new == self.text() {
            return Ok(current.to_vec());
        }
        if new.is_empty()
            || new.len() > ROOM
            || new.trim() != new
            || new.chars().any(char::is_control)
            || (self.format == "odt" && new.contains("  "))
        {
            return Err(UNSUPPORTED);
        }
        let escaped = xml::escape::escape_str_pcdata(new).into_owned();
        let xml = rewrite(&self.raw, vec![(self.span, escaped)])?.ok_or(BAD)?;
        let copy = self.layout.splice(current, &xml)?;
        let check = read(&copy, self.format, self.selected.paragraph, self.selected.run)?;
        if check.text() != new || check.raw != xml {
            return Err("document copy failed readback");
        }
        Ok(copy)
    }
}

fn scan(source: &[u8], format: &str, search: &mut Search) -> Result<(&'static str, Layout, String)> {
    if source.len() > MAX_INPUT {
        return Err(LIMIT);
    }
    let (format, part) = match format {
        "docx" => ("docx", docx::MAIN),
        "odt" => ("odt", odt::CONTENT),
        _ => return Err(UNSUPPORTED),
    };
    let mut book = Book::open(source)?;
    let layout = Layout::inspect(&mut book, source, part)?;
    let raw = layout.xml(&mut book)?;
    match format {
        "docx" => docx::scan(&mut book, &raw, search)?,
        _ => odt::scan(&mut book, &raw, search)?,
    }
    // Reach EOF and verify even the unselected members before returning any text.
    book.finish()?;
    Ok((format, layout, raw))
}

enum Query {
    At(usize, usize),
    After(usize, usize),
}

struct Search {
    query: Query,
    hits: Vec<(Run, Span<usize>)>,
    remaining: usize,
    truncated: bool,
    paragraph: usize,
    start: usize,
    skip: bool,
}

impl Search {
    fn new(query: Query) -> Self {
        Self { query, hits: Vec::new(), remaining: ROOM, truncated: false, paragraph: 0, start: 0, skip: false }
    }

    fn begin(&mut self) {
        self.paragraph += 1;
        self.start = self.hits.len();
        self.skip = self.truncated;
    }

    // A field or revision later in this paragraph invalidates even its earlier runs.
    fn exclude(&mut self) {
        if !self.skip {
            for (run, _) in self.hits.drain(self.start..) {
                self.remaining += run.text.len();
            }
            self.truncated = false;
            self.skip = true;
        }
    }

    fn wants(&self, run: usize) -> bool {
        !self.skip
            && !self.truncated
            && match self.query {
                Query::At(p, r) => (self.paragraph, run) == (p, r),
                Query::After(p, r) => (self.paragraph, run) > (p, r),
            }
    }

    fn push(&mut self, run: usize, literal: Literal) {
        let Literal { span, text } = literal;
        if !self.wants(run) || text.trim().is_empty() || text.len() > ROOM || text.chars().any(char::is_control) {
            return;
        }
        if self.hits.len() == PAGE || text.len() > self.remaining {
            self.truncated = true;
            return;
        }
        self.remaining -= text.len();
        self.hits.push((Run { paragraph: self.paragraph, run, text }, span));
    }
}

#[derive(Default)]
struct Tags(usize);

impl Tags {
    fn open(&mut self, raw: &str) -> Result<()> {
        let open = tag(raw, &mut self.0)?;
        if raw[open].starts_with("<?") {
            return Err(BAD);
        }
        Ok(())
    }

    // Only a nonempty literal immediately followed by its closing tag can be replaced.
    fn literal(&self, raw: &str) -> Option<Literal> {
        if raw[..self.0].ends_with("/>") {
            return None;
        }
        let end = self.0 + raw[self.0..].find('<')?;
        (end > self.0 && raw[end..].starts_with("</")).then(|| Literal { span: self.0..end, text: String::new() })
    }
}

struct Literal {
    span: Span<usize>,
    text: String,
}
