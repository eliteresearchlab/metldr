//! Saving a copy is the default. Updating the original takes a second confirmation.
use super::*;
use crate::pins::{files::save::Original, sheets::delimited::edit::formula_like};
use metldr_conversation::MAX_QUESTION_BYTES;

pub(super) struct Editor {
    fields: Vec<TextEdit>,
    first: usize,
    review: Option<Review>,
}

pub(super) struct Review {
    values: String,
    bytes: web_sys::Blob,
    replace: bool,
}

#[derive(Clone)]
pub(super) struct Draft {
    document: cells::Document,
    sheet: String,
    range: String,
    values: String,
    formulas: bool,
}

impl Draft {
    pub(super) async fn prepare(self, chat: Rc<Chat>, request: Request) -> Result<Review, String> {
        let doc = &self.document;
        let changed = "Access changed. Choose the file again.";
        let allowed = || async {
            let Ok(root) = access(chat.clone(), doc.id.clone()).await else { return false };
            doc.current(&root).await
        };
        if !allowed().await { return Err(changed.into()); }
        // Validate and reopen the in-memory document before asking for a destination.
        let bytes = request.copy(&doc.blob, &doc.format, &self.sheet, &self.range, &self.values, self.formulas).await?;
        if !allowed().await { return Err(changed.into()); }
        Ok(Review { values: self.values, bytes, replace: false })
    }
}

#[derive(Clone)]
pub(super) struct Save {
    id: String,
    selected: JsValue,
    original: Original,
    bytes: web_sys::Blob,
    destination: Destination,
}

#[derive(Clone)]
enum Destination {
    Copy(JsValue),
    Original { permission: JsValue, name: String },
}

impl Save {
    pub(super) fn copy(doc: cells::Document, bytes: web_sys::Blob, picker: JsValue) -> Self {
        let original = Original::Sheet { format: doc.format, snapshot: doc.blob };
        Self { id: doc.id, selected: doc.selected, original, bytes, destination: Destination::Copy(picker) }
    }

    pub(super) fn pdf(
        id: String, selected: JsValue, snapshot: web_sys::Blob, bytes: web_sys::Blob, destination: JsValue,
    ) -> Self {
        Self { id, selected, original: Original::Pdf(snapshot), bytes, destination: Destination::Copy(destination) }
    }

    pub(super) async fn write(self, chat: Rc<Chat>, alive: std::sync::Weak<()>) -> Result<String, String> {
        if let Destination::Original { permission, .. } = &self.destination {
            let denied = "Allow editing this file to update the original.";
            let access = crate::promise(permission.clone()).map_err(|_| denied)?.await.map_err(|_| denied)?;
            if access.as_string().as_deref() != Some("granted") { return Err(denied.into()); }
            return files::backup::locked(self.commit(chat, alive)).await;
        }
        self.commit(chat, alive).await
    }

    async fn commit(self, chat: Rc<Chat>, alive: std::sync::Weak<()>) -> Result<String, String> {
        let current = || async {
            if alive.upgrade().is_none() || !store::accepted().await { return false; }
            let Ok(root) = access(chat.clone(), self.id.clone()).await else { return false };
            files::current(&root, &self.selected).await
                && self.original.metadata_current(&self.selected).await
                && alive.upgrade().is_some()
        };
        match self.destination {
            Destination::Copy(picker) => self.original.save(picker, &self.selected, &self.bytes, current).await,
            Destination::Original { name, .. } => self.original.update(&self.selected, &name, &self.bytes, current).await,
        }
    }
}

fn grid(s: &mut State) -> &mut cells::Grid {
    s.pins.as_mut().unwrap().preview.as_mut().unwrap().cells.as_mut().unwrap()
}

fn editor(s: &mut State) -> &mut Editor {
    grid(s).editor.as_mut().unwrap()
}

pub(super) fn begin(s: &mut State, tx: &mut Tx) {
    let table = grid(s);
    let width = table.columns.len() - 1;
    let fields = table.editable.iter().map(|&i| TextEdit::new(&table.rows[i / width][i % width + 1])).collect();
    table.editor = Some(Editor { fields, first: 0, review: None });
    tx.focus("cell-0");
}

fn review(s: &mut State, _: &mut Tx) {
    let Some(panel) = s.pins.as_ref().filter(|p| !p.busy) else { return };
    let Some(book) = &panel.workbook else { return };
    let Some(table) = panel.preview.as_ref().and_then(|p| p.cells.as_ref()) else { return };
    let Some((values, formulas)) = table.editor.as_ref().and_then(|edit| edit.replacements(table)) else { return };
    let draft = Draft {
        document: book.document.clone(), sheet: table.sheet.clone(), range: table.address.clone(), values, formulas,
    };
    run(s, Action::Prepare(Box::new(draft)));
}

pub(super) fn ready(panel: &mut Panel, review: Review) {
    if let Some(grid) = panel.preview.as_mut().and_then(|p| p.cells.as_mut())
        && let Some(editor) = &mut grid.editor {
        editor.review = Some(review);
    }
}

fn approve(s: &mut State, replace: bool) {
    let Some(panel) = s.pins.as_mut() else { return };
    let Some(book) = &panel.workbook else { return };
    let Some(table) = panel.preview.as_ref().and_then(|p| p.cells.as_ref()) else { return };
    let Some(edit) = &table.editor else { return };
    let Some(review) = &edit.review else { return };
    if panel.busy || review.replace != replace
        || !edit.replacements(table).is_some_and(|(values, _)| values == review.values) { return; }
    let document = book.document.clone();
    let bytes = review.bytes.clone();
    let target = if replace {
        files::save::request_write(&document.selected)
            .map(|permission| Destination::Original { permission, name: document.name })
    } else {
        files::save::choose(&document.name).map(Destination::Copy)
    };
    let Ok(destination) = target else {
        panel.error = "Chrome could not open the file dialog.".into();
        return;
    };
    let original = Original::Sheet { format: document.format, snapshot: document.blob };
    let save = Save { id: document.id, selected: document.selected, original, bytes, destination };
    run(s, Action::Save(Box::new(save)));
}

impl Editor {
    pub(super) fn back(&mut self) -> bool {
        self.first = 0;
        self.review.take().is_some()
    }

    fn replacements(&self, table: &cells::Grid) -> Option<(String, bool)> {
        let mut room = MAX_QUESTION_BYTES;
        let mut changed = false;
        let mut formulas = false;
        let width = table.columns.len() - 1;
        let mut values = vec![vec![""; width]; table.rows.len()];
        for (&index, entry) in table.editable.iter().zip(&self.fields) {
            let (r, c) = (index / width, index % width);
            let old = &table.rows[r][c + 1];
            let new = &entry.text;
            if entry.preedit.is_some() || new.contains('\0') { return None; }
            room = room.checked_sub(new.len())?;
            if new != old {
                changed = true;
                formulas |= formula_like(old) || formula_like(new);
            }
            values[r][c] = new;
        }
        if !changed { return None; }
        let json = serde_json::to_string(&values).ok()?;
        (json.len() <= MAX_QUESTION_BYTES).then_some((json, formulas))
    }

    pub(super) fn view(&self, s: &State, file: &Preview, table: &cells::Grid) -> El {
        let back_label = if self.review.is_some() { "Back to editing" } else { "Back to cells" };
        let top = rows::file_header(s, "pin-cancel", back_label, &file.name, back);
        let mut body = col().w_full().gap(d::EDGE).child(top);
        let width = table.columns.len() - 1;
        let mut changed = false;
        const PAGE: usize = 8;
        if self.review.is_none() && self.fields.len() < width * table.rows.len() {
            body = body.child(rows::hint(s, "Blank workbook cells stay empty."));
        }
        for (i, (&index, field)) in table.editable.iter().zip(&self.fields).enumerate() {
            let row = &table.rows[index / width];
            let col = index % width + 1;
            let old = &row[col];
            changed |= &field.text != old;
            if self.review.is_none() && !(self.first..self.first + PAGE).contains(&i) { continue; }
            let label = format!("{}{}", table.columns[col], row[0]);
            if self.review.is_some() {
                if &field.text == old { continue; }
                let change = format!("{label}  {old:?}  to  {:?}", field.text);
                body = body.child(s.preferences.typography().text(change).wrap_anywhere().selectable(true));
            } else {
                let key = format!("cell-{i}");
                let input = rows::input(s, key, field, d::TARGET, move |s| &mut editor(s).fields[i]);
                body = body.child(rows::field(s, &label, input, d::TARGET, None, None));
            }
        }
        let replacements = if changed { self.replacements(table) } else { None };
        if self.review.is_none() {
            if self.fields.len() > PAGE {
                let page = |key, label, enabled, first| rows::action(s, key, label, false, enabled, Cue::Press, move |s, tx| {
                    editor(s).first = first;
                    tx.focus(format!("cell-{first}"));
                });
                body = body.child(rows::actions(
                    page("cell-prev", "Previous", self.first > 0, self.first.saturating_sub(PAGE)),
                    page("cell-next", "Next", self.first + PAGE < self.fields.len(), self.first + PAGE),
                ));
            }
            if changed && replacements.is_none() {
                body = body.child(rows::hint(s, "Use shorter values and remove unsupported characters."));
            }
            let review = rows::action(s, "sheet-review", "Review changes", true, replacements.is_some(), Cue::Press, review);
            return body.child(review);
        }
        let warn = replacements.as_ref().is_some_and(|(_, formulas)| *formulas);
        let label = if warn {
            body = body.child(rows::status(s, "A spreadsheet app may run these values as formulas when you open the file.", true));
            "Save copy with formula text…"
        } else { "Save new copy…" };
        let enabled = replacements.is_some();
        let mode = |replace, key, label| rows::action(s, key, label, false, enabled, Cue::Press, move |s, tx| {
            if let Some(review) = &mut editor(s).review {
                review.replace = replace;
                tx.focus(if replace { "sheet-cancel" } else { "sheet-save" });
            }
        });
        let Some(book) = s.pins.as_ref().and_then(|p| p.workbook.as_ref()) else { return body };
        if self.review.as_ref().is_some_and(|r| r.replace) {
            let name = &book.document.name;
            let prompt = format!("Update {name}? metldr keeps one recovery copy in this browser until you remove it. This replaces any previous backup of this file.");
            let confirm = rows::danger(s, "sheet-replace", "Replace original", enabled, |s, _| approve(s, true));
            return body.child(rows::hint(s, prompt))
                .child(rows::actions(mode(false, "sheet-cancel", "Cancel"), confirm));
        }
        let save = rows::action(s, "sheet-save", label, true, enabled, Cue::Press, |s, _| approve(s, false));
        body.child(rows::hint(s, "Choose a new name for the copy. Choosing an existing file can erase it."))
            .child(rows::actions(save, mode(true, "sheet-update", "Update original…")))
    }
}
