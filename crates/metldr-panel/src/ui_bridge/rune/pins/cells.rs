//! A selection belongs to a single permitted file snapshot. The draft receives only its preview.
use super::*;
use crate::pins::sheets::{Range, reader::Request};

const PAGE: usize = 8;

#[derive(Clone)]
pub(super) struct Document {
    pub id: String,
    pub(super) name: String,
    pub(super) selected: JsValue,
    pub(super) blob: web_sys::Blob,
    pub(super) format: String,
}

pub(super) struct Workbook {
    pub document: Document,
    labels: Vec<String>,
    choice: Option<usize>,
    address: TextEdit,
    search: TextEdit,
    offset: usize,
}

pub(super) fn format(name: &str) -> Option<String> {
    let suffix = name.rsplit_once('.')?.1.to_ascii_lowercase();
    matches!(suffix.as_str(), "xlsx" | "ods" | "csv" | "tsv").then_some(suffix)
}

impl Document {
    pub(super) async fn open(id: String, name: String, selected: JsValue, format: String, request: Request) -> Result<Workbook, String> {
        let blob = files::file(&selected).await?;
        if blob.size() > storage::sheets::MAX_INPUT as f64 {
            return Err("Choose a spreadsheet of 64 MiB or less.".into());
        }
        let labels: Vec<String> = if matches!(format.as_str(), "csv" | "tsv") {
            vec![name.clone()]
        } else {
            let response = request.run(&blob, &format, "", "", 0).await?;
            serde_json::from_str(&response).map_err(|_| files::READ_ERROR)?
        };
        Ok(Workbook {
            document: Self { id, name, selected, blob, format },
            choice: (labels.len() == 1).then_some(0),
            labels, address: TextEdit::default(), search: TextEdit::default(), offset: 0,
        })
    }

    pub(super) async fn current(&self, root: &JsValue) -> bool {
        files::current(root, &self.selected).await
    }

    pub(super) async fn preview(&self, request: Request, sheet: &str, address: Option<&str>, room: usize) -> Result<Preview, String> {
        let (name, text) = match address {
            Some(address) => (format!("{sheet} · {address}"), request.run(&self.blob, &self.format, sheet, address, room).await?),
            None if matches!(self.format.as_str(), "csv" | "tsv") => (self.name.clone(), files::text(&self.blob).await?),
            None => return Err("Choose a cell range first.".into()),
        };
        let cells = address.and_then(|a| Grid::parse(sheet, a, &text));
        Ok(Preview { name, id: self.id.clone(), selected: self.selected.clone(), text, cells, pdf: None, notice: None, formatted: None })
    }
}

/// Keep the actual prompt available. Never hide extra data such as cached
/// formulas or date serials behind a formatted cell value.
pub(super) struct Grid {
    pub(super) editable: Vec<usize>,
    pub(super) sheet: String,
    pub(super) address: String,
    pub(super) columns: Vec<String>,
    pub(super) rows: Vec<Vec<String>>,
    pub(super) editor: Option<edit::Editor>,
    raw: bool,
}

fn column(mut index: usize) -> String {
    let mut name = String::new();
    while index != 0 {
        index -= 1;
        name.insert(0, (b'A' + (index % 26) as u8) as char);
        index /= 26;
    }
    name
}

impl Grid {
    fn parse(sheet: &str, address: &str, text: &str) -> Option<Self> {
        let range = Range::parse(address).ok()?;
        #[derive(serde::Deserialize)]
        struct Block { rows: Vec<Vec<serde_json::Value>> }
        let block: Block = serde_json::from_str(text).ok()?;
        let mut columns = vec![String::new()];
        columns.extend((range.start.col..=range.end.col).map(column));
        let mut editable = Vec::new();
        for (index, cell) in block.rows.iter().flatten().enumerate() {
            if cell.is_null() { continue; }
            if cell.is_string() || matches!(cell["type"].as_str(), Some("text" | "number"))
                && cell.as_object().is_some_and(|v| v.len() == 2)
                && cell["value"].is_string() {
                editable.push(index);
            } else {
                editable.clear();
                break;
            }
        }
        let rows = block.rows.into_iter().enumerate().map(|(i, row)| {
            let mut line = vec![(range.start.row + i).to_string()];
            line.extend(row.into_iter().map(|cell| match cell {
                serde_json::Value::Null => String::new(),
                serde_json::Value::String(text) => text,
                serde_json::Value::Object(mut value) if value.len() == 2 && value.contains_key("type") => {
                    value.remove("value").and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
                }
                other => other.to_string(),
            }));
            line
        }).collect();
        Some(Self { editable, sheet: sheet.to_owned(), address: address.to_owned(), columns, rows, raw: false, editor: None })
    }

    pub(super) fn toggle(&self, s: &State) -> Option<El> {
        // Large rectangles open directly in the complete text preview.
        if self.rows.len() * (self.columns.len() - 1) > 128 { return None; }
        let label = if self.raw { "Show cells" } else { "Show prompt text" };
        Some(rows::action(s, "sheet-view", label, false, true, Cue::Press, |s, _| {
            if let Some(grid) = s.pins.as_mut().and_then(|p| p.preview.as_mut()).and_then(|f| f.cells.as_mut()) {
                grid.raw = !grid.raw;
            }
        }).radius(theme::chat::ROW))
    }

    pub(super) fn view(&self, s: &State, raw: impl FnOnce() -> El) -> El {
        if self.raw { raw() } else {
            markdown::table("Selected cells", &self.columns, &self.rows, s.preferences.typography(), s.preferences.palette(), None)
        }
    }
}

fn active(s: &mut State) -> &mut Workbook {
    s.pins.as_mut().unwrap().workbook.as_mut().unwrap()
}

impl Workbook {
    pub(super) fn view(&self, s: &State) -> El {
        let t = s.preferences.typography();
        let mut body = col().w_full().gap(d::EDGE).child(header(s, &self.document.name));
        let Some(index) = self.choice else {
            let query = self.search.text.trim().to_lowercase();
            if self.labels.len() > PAGE {
                let input = rows::input(s, "sheet-search", &self.search, d::TARGET, |s| {
                    let book = active(s);
                    book.offset = 0;
                    &mut book.search
                });
                body = body.child(rows::field(s, "Find a sheet", input, d::TARGET, None, None));
            } else {
                body = body.child(rows::hint(s, "Choose a sheet"));
            }
            let mut results = self.labels.iter().enumerate()
                .filter(|(_, label)| query.is_empty() || label.to_lowercase().contains(&query))
                .skip(self.offset);
            let mut found = false;
            for (index, label) in results.by_ref().take(PAGE) {
                found = true;
                let row = conversations::entry(s.preferences.palette(), t, label, format!("sheet-{index}"),
                    &composer::TABLE, true, true, move |s, tx| {
                    active(s).choice = Some(index);
                    tx.focus("sheet-range");
                });
                body = body.child(row.px(d::EDGE).radius(chat::ROW));
            }
            if !found { body = body.child(rows::hint(s, "No matching sheets.")); }
            let more = results.next().is_some();
            if self.offset > 0 || more {
                let page = |key, label, enabled, offset| rows::action(s, key, label, false, enabled, Cue::Press, move |s, tx| {
                    active(s).offset = offset;
                    tx.focus("sheet-search");
                });
                body = body.child(rows::actions(
                    page("sheet-prev", "Previous", self.offset > 0, self.offset.saturating_sub(PAGE)),
                    page("sheet-next", "Next", more, self.offset + PAGE),
                ));
            }
            return body;
        };
        if self.labels.len() > 1 {
            body = body.child(rows::value(s, "sheet-name", "Sheet", &self.labels[index], false, move |s, tx| {
                active(s).choice = None;
                tx.focus(format!("sheet-{index}"));
            }).mx(0.0).radius(chat::ROW));
        } else if matches!(self.document.format.as_str(), "xlsx" | "ods") {
            body = body.child(t.text(&self.labels[index]).font(d::action(t)).wrap_anywhere());
        }
        let address = self.address.text.trim();
        let range = Range::parse(address);
        let valid = self.address.preedit.is_none() && range.is_ok();
        let input = rows::input(s, "sheet-range", &self.address, d::TARGET, |s| &mut active(s).address);
        let field = rows::field(s, "Cell range", input, d::TARGET, None, None);
        let preview = rows::action(s, "sheet-preview", "Preview cells", true, valid, Cue::Press, |s, _| select(s, false));
        let hint = match range.and_then(|r| r.cell_count(usize::MAX)) {
            Ok(1) => "1 cell".to_owned(),
            Ok(n) => format!("{n} cells"),
            Err(_) => "Enter a cell or range, such as B2 or B2:D5.".into(),
        };
        body = body.child(field).child(rows::hint(s, &hint)).child(preview);
        if matches!(self.document.format.as_str(), "csv" | "tsv") {
            body = body.child(rows::action(s, "sheet-whole", "Preview full text", false, true, Cue::Press, |s, _| select(s, true)));
        }
        body
    }

    pub(super) fn back(&mut self, tx: &mut Tx) -> bool {
        if self.labels.len() > 1 && let Some(index) = self.choice.take() {
            tx.focus(format!("sheet-{index}"));
            return true;
        }
        false
    }
}

fn select(s: &mut State, full_text: bool) {
    let book = active(s);
    let Some(index) = book.choice else { return };
    let address = if full_text { None } else {
        let text = book.address.text.trim();
        if book.address.preedit.is_some() || Range::parse(text).is_err() { return; }
        Some(text.to_owned())
    };
    let document = book.document.clone();
    let sheet = book.labels[index].clone();
    run(s, Action::Cells(document, sheet, address, crate::prompt_room(&s.draft.text)));
}
