//! A document edit always produces a reviewed copy. The source pin stays read only.
use super::*;
use cells::Document;
use metldr_conversation::MAX_QUESTION_BYTES;

#[derive(serde::Deserialize)]
struct Section {
    paragraph: usize,
    run: usize,
    text: String,
}

#[derive(serde::Deserialize)]
struct Sections {
    runs: Vec<Section>,
    truncated: bool,
}

#[derive(Clone)]
pub(super) enum Task {
    Browse(Document, Vec<(usize, usize)>, bool),
    Text(String, String, JsValue, String),
    Prepare(Document, usize, usize, String, String),
}

pub(super) struct View {
    pub document: Document,
    sections: Sections,
    cursors: Vec<(usize, usize)>,
    index: usize,
    editor: Option<TextEdit>,
    prepared: Option<(String, web_sys::Blob)>,
}

const CHANGED: &str = "The document changed. Preview it again.";

pub(super) async fn open(id: String, name: String, selected: JsValue, format: String, chat: &Rc<Chat>, request: Request) -> Result<Outcome, String> {
    let blob = files::file(&selected).await?;
    Task::Browse(Document { id, name, selected, blob, format }, vec![], false).perform(chat, request).await
}

impl Task {
    pub(super) async fn perform(self, chat: &Rc<Chat>, request: Request) -> Result<Outcome, String> {
        match self {
            Self::Text(id, name, selected, expected) => {
                check_file(chat, &id, &selected).await?;
                let blob = files::file(&selected).await?;
                if files::text(&blob).await? != expected { return Err(CHANGED.into()); }
                check_file(chat, &id, &selected).await?;
                let format = name.rsplit_once('.').ok_or(CHANGED)?.1.to_ascii_lowercase();
                let editor = Some(TextEdit::new(&expected));
                let runs = vec![Section { paragraph: 0, run: 0, text: expected }];
                Ok(Outcome::Document(Box::new(View {
                    document: Document { id, name, selected, blob, format },
                    sections: Sections { runs, truncated: false }, cursors: vec![], index: 0, editor, prepared: None,
                })))
            }
            Self::Browse(doc, cursors, last) => {
                check_file(chat, &doc.id, &doc.selected).await?;
                let (p, r) = cursors.last().copied().unwrap_or_default();
                let page = request.run(&doc.blob, &doc.format, &p.to_string(), &r.to_string(), 0).await?;
                let sections: Sections = serde_json::from_str(&page).map_err(|_| files::READ_ERROR)?;
                if sections.runs.is_empty() { return Err("No editable text found in the document body.".into()); }
                check_file(chat, &doc.id, &doc.selected).await?;
                let index = if last { sections.runs.len() - 1 } else { 0 };
                Ok(Outcome::Document(Box::new(View {
                    document: doc, index, sections, cursors, editor: None, prepared: None,
                })))
            }
            Self::Prepare(doc, p, r, before, after) => {
                check_file(chat, &doc.id, &doc.selected).await?;
                let edited = if p == 0 {
                    if files::text(&doc.blob).await? != before { return Err(CHANGED.into()); }
                    web_sys::Blob::new_with_u8_array_sequence(&js_sys::Array::of1(&js_sys::Uint8Array::from(after.as_bytes())))
                        .map_err(|_| files::READ_ERROR)?
                } else {
                    let edits = serde_json::to_string(&(&before, &after)).map_err(|_| files::READ_ERROR)?;
                    request.copy(&doc.blob, &doc.format, &p.to_string(), &r.to_string(), &edits, false).await?
                };
                check_file(chat, &doc.id, &doc.selected).await?;
                Ok(Outcome::DocumentCopy(after, edited))
            }
        }
    }
}

fn active(s: &mut State) -> &mut View {
    s.pins.as_mut().unwrap().document.as_deref_mut().unwrap()
}

fn respond(s: &mut State, _: &mut Tx) {
    let view = active(s);
    let Some(field) = &view.editor else { return };
    let old = &view.sections.runs[view.index];
    if !view.valid(field) { return; }
    let doc = view.document.clone();
    if let Some((reviewed, bytes)) = &view.prepared {
        if reviewed != &field.text { return; }
        let Ok(picker) = files::save::choose(&doc.name) else {
            s.pins.as_mut().unwrap().error = "Chrome could not open the save dialog.".into();
            return;
        };
        let save = edit::Save::copy(doc, bytes.clone(), picker);
        run(s, Action::Save(Box::new(save)));
    } else {
        let task = Task::Prepare(doc, old.paragraph, old.run, old.text.clone(), field.text.clone());
        run(s, Action::Document(task));
    }
}

impl View {
    pub(super) fn prepared(&mut self, text: String, bytes: web_sys::Blob) {
        if self.editor.as_ref().is_some_and(|field| field.text == text) {
            self.prepared = Some((text, bytes));
        }
    }

    pub(super) fn back(&mut self, tx: &mut Tx) -> bool {
        if self.prepared.take().is_some() {
            tx.focus("doc-input");
            return true;
        }
        if self.editor.take().is_some() && self.sections.runs[self.index].paragraph != 0 {
            tx.focus("doc-edit");
            return true;
        }
        false
    }

    fn valid(&self, field: &TextEdit) -> bool {
        let old = &self.sections.runs[self.index];
        field.preedit.is_none() && old.text != field.text && !field.text.contains('\0')
            && field.text.len() <= MAX_QUESTION_BYTES && (old.paragraph == 0 || !field.text.is_empty())
    }

    pub(super) fn view(&self, s: &State) -> El {
        let section = &self.sections.runs[self.index];
        let mut body = col().w_full().gap(d::EDGE).child(header(s, &self.document.name));
        if section.paragraph != 0 {
            let label = format!("Paragraph {} · text {}", section.paragraph, section.run.max(1));
            body = body.child(rows::hint(s, label));
        }
        if let Some(field) = &self.editor {
            let enabled = self.valid(field);
            if let Some((after, _)) = &self.prepared {
                return body.child(rows::hint(s, "Before")).child(plain(s, &section.text, false))
                    .child(rows::hint(s, "After")).child(plain(s, after, false))
                    .child(rows::hint(s, "Choose a new name. Choosing an existing file can erase it."))
                    .child(rows::action(s, "doc-save", "Save new copy…", true, enabled, Cue::Press, respond));
            }
            let input = rows::input(s, "doc-input", field, d::PROMPT, |s| active(s).editor.as_mut().unwrap());
            body = body.child(rows::field(s, "Replacement text", input, d::PROMPT, None, None));
            if field.text.len() > MAX_QUESTION_BYTES {
                body = body.child(rows::hint(s, "Use a shorter replacement."));
            }
            return body.child(rows::action(s, "doc-review", "Review changes", true, enabled, Cue::Press, respond));
        }
        let go = |key: &'static str, label: &str, forward: bool, enabled| rows::action(s, key, label, false, enabled, Cue::Page, move |s, tx| {
            let view = active(s);
            let next = view.index.checked_add_signed(if forward { 1 } else { -1 });
            if let Some(i) = next.filter(|i| *i < view.sections.runs.len()) {
                view.index = i;
                tx.focus(key);
                return;
            }
            let mut cursors = view.cursors.clone();
            if forward && view.sections.truncated {
                let last = &view.sections.runs[view.index];
                cursors.push((last.paragraph, last.run));
            } else if forward || cursors.pop().is_none() { return; }
            let task = Task::Browse(view.document.clone(), cursors, !forward);
            run(s, Action::Document(task));
        });
        body = body.child(rows::actions(
            go("doc-prev", "Previous", false, self.index > 0 || !self.cursors.is_empty()),
            go("doc-next", "Next", true, self.index + 1 < self.sections.runs.len() || self.sections.truncated),
        ));
        let edit = rows::action(s, "doc-edit", "Edit text", false, true, Cue::Press, |s, tx| {
            let view = active(s);
            view.editor = Some(TextEdit::new(&view.sections.runs[view.index].text));
            tx.focus("doc-input");
        });
        let insert = rows::action(s, "doc-add", "Add to prompt", true, true, Cue::Press, |s, _| {
            let doc = &active(s).document;
            let action = Action::Insert(doc.id.clone(), doc.selected.clone());
            run(s, action);
        });
        body.child(rows::actions(edit, insert))
            .child(plain(s, &section.text, false))
            .child(rows::hint(s, "Only editable text in the document body is shown."))
    }

    pub(super) fn selection(&self) -> &str {
        &self.sections.runs[self.index].text
    }
}
