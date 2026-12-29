//! Local references. Sharing and updating a file require separate actions.
use super::*;
use super::theme::{chat, settings as d};
use metldr_ui::menu;
use ::rune::el::icon;
use crate::interaction_audio::Cue;
use crate::pins::{self as storage, Pin, files};
use std::sync::Arc;
mod cells;
mod documents;
mod edit;
mod recovery;
mod json;
pub(super) mod pages;
use storage::sheets::reader::{Reader, Request};

/// A text file (Lucide file-text).
const FILE: ::rune::Icon = ::rune::Icon {
    name: "metldr-pins-file",
    view: 24.0,
    body: r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/><path d="M14 2v4a2 2 0 0 0 2 2h4M10 9H8M16 13H8M16 17H8" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(super) enum Chat {
    Browser(Rc<gateway::Gateway>, u64),
    Companion(Rc<Core>),
}

impl Chat {
    pub(super) fn current(&self, state: &State) -> bool {
        match self {
            Self::Browser(g, generation) => state.gateway().is_some_and(|active| {
                Rc::ptr_eq(g, active) && g.generation() == Some(*generation)
            }),
            Self::Companion(core) => state.core().is_some_and(|active| {
                Rc::ptr_eq(core, active) && core.ensure_current().is_ok()
            }),
        }
    }

    pub(super) async fn owner(&self, create: bool) -> Result<String, JsValue> {
        match self {
            Self::Browser(g, generation) => g.pin_owner(*generation, create).await,
            Self::Companion(core) => {
                core.ensure_current().map_err(|_| JsValue::NULL)?;
                Ok(core.chat_owner())
            }
        }
    }
}

struct Preview {
    id: String,
    selected: JsValue,
    name: String,
    text: String,
    formatted: Option<Formatted>,
    cells: Option<cells::Grid>,
    pdf: Option<web_sys::Blob>,
    notice: Option<&'static str>,
}

pub(super) struct Formatted {
    // JSON changes whitespace only. Markdown can hide destinations and comments.
    json: Option<String>,
    pub(super) source: bool,
}

impl Formatted {
    pub(super) fn new(name: &str, text: &str, source: bool) -> Option<Self> {
        if text.len() > metldr_conversation::MAX_QUESTION_BYTES || text.trim().is_empty() { return None; }
        let suffix = name.rsplit_once('.')?.1;
        let json = match suffix.to_ascii_lowercase().as_str() {
            "json" => Some(json::pretty(text)?),
            "md" | "markdown" => None,
            _ => return None,
        };
        Some(Self { json, source })
    }

    pub(super) fn view(&self, state: &State, text: &str) -> El {
        if self.source { return plain(state, text, true); }
        match &self.json {
            Some(json) => plain(state, json, true),
            None => markdown::view(text, state.preferences.typography(), state.preferences.palette(), None),
        }
    }

    fn toggle(&self, state: &State) -> El {
        let label = if !self.source { "Show source" } else if self.json.is_some() { "Format JSON" } else { "Show preview" };
        rows::action(state, "pin-source", label, false, true, Cue::Press, |s, tx| {
            let Some(panel) = s.pins.as_mut() else { return };
            let Some(preview) = &mut panel.preview else { return };
            let Some(format) = &mut preview.formatted else { return };
            format.source = !format.source;
            tx.focus("pin-source");
        }).ml(0.0).radius(chat::ROW)
    }
}

pub(super) struct Panel {
    chat: Rc<Chat>,
    alive: Arc<()>,
    pins: Vec<Pin>,
    menu: Option<String>,
    preview: Option<Preview>,
    workbook: Option<cells::Workbook>,
    document: Option<Box<documents::View>>,
    saved: Option<String>,
    recovery: Option<recovery::List>,
    reader: Reader,
    viewer: Option<pages::Viewer>,
    pdf: Rc<crate::flow::PdfRead>,
    busy: bool,
    error: String,
}

pub(super) fn available(state: &State) -> bool {
    projects::idle(state) && !state.conversations.busy && state.draft.preedit.is_none()
        && (state.core().is_some_and(|core| core.ensure_current().is_ok())
            || state.gateway().is_some_and(|g| !g.key.borrow().is_empty() && !g.summarizing()))
}

impl Chat {
    pub(super) fn selected(state: &State) -> Option<Self> {
        if let Some(core) = state.core() {
            core.ensure_current().ok()?;
            return Some(Self::Companion(core.clone()));
        }
        let g = state.gateway()?;
        if g.key.borrow().is_empty() { return None; }
        Some(Self::Browser(g.clone(), g.generation()?))
    }

    pub(super) fn open(state: &mut State) -> Option<Self> {
        if !available(state) { return None; }
        let chat = Self::selected(state)?;
        state.dictation.cancel();
        state.menu = None;
        state.source_engaged = false;
        Some(chat)
    }
}

pub(super) fn open(state: &mut State, tx: &mut Tx) {
    let Some(chat) = Chat::open(state) else { return };
    state.pins = Some(Panel {
        chat: Rc::new(chat), alive: Arc::new(()), pins: vec![], preview: None, menu: None,
        reader: Reader::default(), workbook: None, saved: None, recovery: None, viewer: None, pdf: Rc::default(),
        document: None, busy: false, error: String::new(),
    });
    tx.focus("pins-back");
    run(state, Action::List);
}

pub(super) fn close(state: &mut State, tx: &mut Tx) {
    state.pins = None;
    tx.focus("rune-source-trigger");
}

#[derive(Clone)]
enum Action {
    List,
    Recovery(recovery::Action),
    Pin(bool),
    Remove(String),
    Enable(String, bool),
    Confirm(String),
    Preview(String, std::rc::Weak<crate::flow::PdfRead>),
    Page(String, JsValue, pages::Request),
    Print(String, JsValue, String),
    Cells(cells::Document, String, Option<String>, usize),
    Prepare(Box<edit::Draft>),
    Document(documents::Task),
    Save(Box<edit::Save>),
    Insert(String, JsValue),
}

enum Outcome {
    List(Vec<Pin>),
    Recovery(recovery::List),
    Preview(Preview),
    Page(pages::Page),
    Opened,
    Workbook(cells::Workbook),
    Prepared(edit::Review),
    Document(Box<documents::View>),
    DocumentCopy(String, web_sys::Blob),
    Saved(String),
    Applied,
}

// Never keep the chat lock while the reader navigates a folder or a PDF decodes.
async fn access(chat: Rc<Chat>, id: String) -> Result<JsValue, JsValue> {
    gateway::locked(async move {
        storage::handle(&chat.owner(false).await?, &id).await
    }).await
}

const ACCESS_CHANGED: &str = "Access changed. Select Allow read to preview the file again.";

async fn check_file(chat: &Rc<Chat>, id: &str, file: &JsValue) -> Result<(), String> {
    let root = access(chat.clone(), id.to_owned()).await.map_err(|_| ACCESS_CHANGED)?;
    if files::current(&root, file).await { Ok(()) } else { Err(ACCESS_CHANGED.into()) }
}

async fn perform(chat: Rc<Chat>, alive: std::sync::Weak<()>, version: u64, action: Action, request: Request) -> Result<Outcome, String> {
    let changed = ACCESS_CHANGED;
    let check = || alive.upgrade().ok_or(JsValue::NULL).map(|_| ());
    let cancelled = |error: JsValue| {
        if crate::string_property(&error, "name").as_deref() == Ok("AbortError") {
            String::new()
        } else { "Could not open the selection. Choose a file inside the pinned folder.".into() }
    };
    if let Action::Recovery(action) = action {
        return action.run(alive).await;
    }
    if let Action::Document(task) = action {
        return task.perform(&chat, request).await;
    }
    if let Action::Preview(id, owner) = action {
        let root = access(chat.clone(), id.clone()).await.map_err(|_| changed)?;
        check().map_err(|_| changed)?;
        let selected = files::select(&root).await.map_err(cancelled)?;
        let name = crate::string_property(&selected, "name").map_err(|_| changed)?;
        let root = access(chat.clone(), id.clone()).await.map_err(|_| changed)?;
        if !files::contains(&root, &selected).await {
            return Err("Choose a file inside the pinned folder.".into());
        }
        check().map_err(|_| changed)?;
        if let Some(format) = name.rsplit_once('.').map(|(_, suffix)| suffix.to_ascii_lowercase())
            && matches!(format.as_str(), "docx" | "odt") {
            return documents::open(id, name, selected, format, &chat, request).await;
        }
        if let Some(format) = cells::format(&name) {
            let book = cells::Document::open(id.clone(), name, selected, format, request).await?;
            let root = access(chat, id).await.map_err(|_| changed)?;
            if !book.document.current(&root).await { return Err(changed.into()); }
            return Ok(Outcome::Workbook(book));
        }
        let reading = files::read(&selected, owner).await;
        check().map_err(|_| changed)?;
        if matches!(&reading, Err(e) if e == files::PERMISSION || e == files::READ_ERROR) {
            let _ = storage::invalidate(&id).await;
        }
        let files::Reading { text, pdf, notice } = reading?;
        check_file(&chat, &id, &selected).await?;
        let formatted = if pdf.is_none() { Formatted::new(&name, &text, false) } else { None };
        return Ok(Outcome::Preview(Preview { id, selected, name, text, formatted, cells: None, pdf, notice }));
    }
    if let Action::Page(id, selected, request) = action {
        check_file(&chat, &id, &selected).await?;
        check().map_err(|_| changed)?;
        let page = request.render().await?;
        check_file(&chat, &id, &selected).await?;
        return Ok(Outcome::Page(page));
    }
    if let Action::Print(id, selected, url) = action {
        check_file(&chat, &id, &selected).await?;
        check().map_err(|_| changed)?;
        let failed = "Chrome could not open this page.";
        let tab = crate::open_tab(&url, true).and_then(crate::promise).map_err(|_| failed)?;
        tab.await.map_err(|_| failed)?;
        return Ok(Outcome::Opened);
    }
    if let Action::Cells(document, sheet, address, room) = action {
        let root = access(chat.clone(), document.id.clone()).await.map_err(|_| changed)?;
        if !document.current(&root).await { return Err(changed.into()); }
        check().map_err(|_| changed)?;
        let result = document.preview(request, &sheet, address.as_deref(), room).await?;
        let root = access(chat, document.id.clone()).await.map_err(|_| changed)?;
        if !document.current(&root).await { return Err(changed.into()); }
        return Ok(Outcome::Preview(result));
    }
    if let Action::Prepare(draft) = action {
        return draft.prepare(chat, request).await.map(Outcome::Prepared);
    }
    if let Action::Save(edit) = action {
        return edit.write(chat, alive).await.map(Outcome::Saved);
    }
    if let Action::Insert(id, selected) = action {
        gateway::locked(async move {
            let root = storage::handle(&chat.owner(false).await?, &id).await?;
            if !files::current(&root, &selected).await { return Err(JsValue::NULL); }
            apply_edit(move |s, tx| {
                if alive.upgrade().is_none() || !s.pins.as_ref().is_some_and(|p| p.current(s)) { return; }
                let Some(panel) = s.pins.as_mut() else { return };
                panel.busy = false;
                if s.draft_version != version {
                    panel.error = "The prompt changed. Check it before adding this file.".into();
                    return;
                }
                let room = crate::prompt_room(&s.draft.text);
                let text = if let Some(view) = &panel.document {
                    (view.selection().len() <= room).then(|| view.selection().to_owned())
                } else if let Some(file) = &mut panel.preview {
                    (file.text.len() <= room).then(|| std::mem::take(&mut file.text))
                } else { return };
                let Some(text) = text else {
                    panel.error = "Make room in the prompt before adding this selection.".into();
                    return;
                };
                let (suffix, _) = crate::prompt_suffix(&s.draft.text, text);
                s.append_suffix(suffix);
                s.pins = None;
                tx.focus("rune-composer-field");
            }).await
        }).await.map_err(|_| changed)?;
        return Ok(Outcome::Applied);
    }
    let picked = match &action {
        Action::Pin(folder) => Some(files::pick(*folder).await.map_err(|e| {
            if crate::string_property(&e, "name").as_deref() == Ok("AbortError") {
                String::new()
            } else { "Chrome could not open the picker. Try again.".into() }
        })?),
        Action::Confirm(id) => {
            let (target, id) = (chat.clone(), id.clone());
            let handle = gateway::locked(async move {
                storage::candidate(&target.owner(false).await?, &id).await
            }).await.map_err(|_| changed)?;
            check().map_err(|_| changed)?;
            storage::request(&handle).await.map_err(|_| "Chrome did not allow reading. You can try again or unpin this item.")?;
            Some(handle)
        }
        _ => None,
    };
    gateway::locked(async move {
        if alive.upgrade().is_none() { return Err(JsValue::NULL); }
        let owner = chat.owner(matches!(action, Action::Pin(_))).await?;
        if alive.upgrade().is_none() { return Err(JsValue::NULL); }
        match action {
            Action::Remove(id) => storage::remove(&owner, &id).await?,
            Action::Enable(id, on) => storage::enable(&owner, &id, on).await?,
            Action::Confirm(id) => storage::confirm(&owner, &id, &picked.ok_or(JsValue::NULL)?).await?,
            Action::Pin(_) => storage::add(&owner, &picked.ok_or(JsValue::NULL)?).await?,
            _ => {}
        }
        storage::list(&owner).await.map(Outcome::List)
    }).await.map_err(|_| "Could not access pinned files. Check Chrome permissions and reopen this chat.".into())
}

fn run(state: &mut State, action: Action) {
    let Some(panel) = state.pins.as_mut() else { return };
    if panel.busy { return; }
    panel.busy = true;
    panel.saved = None;
    panel.error.clear();
    let version = state.draft_version;
    let chat = panel.chat.clone();
    let focus = match &action {
        Action::List => None,
        Action::Recovery(_) => Some("recovery-back".into()),
        Action::Pin(true) => Some("pin-folder".into()),
        Action::Pin(false) | Action::Remove(_) => Some("pin-file".into()),
        Action::Enable(id, _) => Some(format!("pin-more-{id}")),
        Action::Preview(id, _) | Action::Confirm(id) | Action::Insert(id, _) => Some(format!("pin-read-{id}")),
        Action::Cells(..) => Some("sheet-range".into()),
        Action::Page(..) => Some("pdf-zoom".into()),
        Action::Print(..) => Some("pdf-open".into()),
        Action::Prepare(_) => Some("sheet-review".into()),
        Action::Document(_) => Some("pin-cancel".into()),
        Action::Save(_) if panel.document.is_some() => Some("doc-save".into()),
        Action::Save(_) => Some("sheet-save".into()),
    };
    let alive = Arc::downgrade(&panel.alive);
    let request = panel.reader.request();
    spawn_local(async move {
        let result = perform(chat.clone(), alive.clone(), version, action, request).await;
        let refreshed = if result.as_ref().is_err_and(|e| !e.is_empty()) {
            gateway::locked(async move { storage::list(&chat.owner(false).await?).await }).await.ok()
        } else { None };
        if matches!(result, Ok(Outcome::Applied)) { return; }
        HOST.with(|host| {
            if let Some(host) = host.borrow().as_ref() {
                host.update(move |s, tx| {
                    if alive.upgrade().is_none() || !s.pins.as_ref().is_some_and(|p| p.current(s)) { return; }
                    let Some(panel) = s.pins.as_mut() else { return };
                    panel.busy = false;
                    match result {
                        Err(e) if e.is_empty() && panel.viewer.is_some() => {
                            tx.focus("pdf-save");
                            return;
                        }
                        Err(e) => {
                            panel.viewer = None;
                            if let Some(list) = refreshed { panel.pins = list; }
                            if panel.workbook.as_ref().is_some_and(|w| !panel.pins.iter().any(|p| p.id == w.document.id && p.confirmed)) {
                                panel.workbook = None;
                            }
                            if panel.document.as_ref().is_some_and(|w| !panel.pins.iter().any(|p| p.id == w.document.id && p.confirmed)) {
                                panel.document = None;
                            }
                            if panel.workbook.is_none() && panel.document.is_none() { panel.preview = None; }
                            panel.error = e;
                        }
                        Ok(Outcome::Prepared(review)) => edit::ready(panel, review),
                        Ok(Outcome::Document(view)) => {
                            panel.document = Some(view);
                            tx.focus("pin-cancel");
                            return;
                        }
                        Ok(Outcome::DocumentCopy(after, bytes)) => {
                            if let Some(view) = &mut panel.document { view.prepared(after, bytes); }
                            tx.focus("doc-save");
                            return;
                        }
                        Ok(Outcome::Saved(name)) => {
                            panel.document = None;
                            panel.saved = Some(name);
                            panel.viewer = None;
                            panel.workbook = None;
                            panel.preview = None;
                            tx.focus("pin-file");
                            return;
                        }
                        Ok(Outcome::List(pins)) => panel.pins = pins,
                        Ok(Outcome::Recovery(list)) => panel.recovery = Some(list),
                        Ok(Outcome::Preview(file)) => panel.preview = Some(file),
                        Ok(Outcome::Page(page)) => {
                            if let Some(pdf) = panel.viewer.as_mut() {
                                tx.focus(if page.previewing() { "pdf-save" } else { "pdf-zoom" });
                                pdf.page = Some(page);
                            }
                            return;
                        }
                        Ok(Outcome::Opened) => {
                            tx.focus("pdf-open");
                            return;
                        }
                        Ok(Outcome::Workbook(book)) => panel.workbook = Some(book),
                        Ok(Outcome::Applied) => {}
                    }
                    if let Some(key) = focus && tx.focused() != Some("pins-back") {
                        tx.focus(if panel.preview.is_some() || panel.workbook.is_some() { "pin-cancel".into() } else { key });
                    }
                });
            }
        });
    });
}

impl Panel {
    pub(super) fn current(&self, state: &State) -> bool {
        self.chat.current(state) && available(state)
    }

    pub(super) fn view(&self, state: &State) -> El {
        let mut body = col().w_full().gap(d::INSET);
        if !self.error.is_empty() {
            body = body.child(rows::status(state, &self.error, true));
        }
        if let Some(name) = &self.saved {
            body = body.child(rows::status(state, format!("Saved {name}"), false));
        }
        if self.busy {
            body = body.child(rows::status(state, "Waiting for Chrome…", false));
        } else if let Some(view) = &self.document {
            body = body.child(view.view(state));
        } else if let Some(list) = &self.recovery {
            body = body.child(list.view(state));
        } else if let Some(file) = &self.preview {
            body = body.child(match self.viewer.as_ref().and_then(|pdf| pdf.page.as_ref()) {
                Some(page) => page.view(state, &file.name),
                None => preview(state, file),
            });
        } else if let Some(book) = &self.workbook {
            body = body.child(book.view(state));
        } else {
            let add = |folder| {
                let (key, label, glyph) = if folder {
                    ("pin-folder", "Pin folder", &projects::FOLDER)
                } else {
                    ("pin-file", "Pin file", &FILE)
                };
                let (p, t) = (state.preferences.palette(), state.preferences.typography());
                let face = row().key(key).label(label).grow(1.0).w(0.0).min_h(d::TARGET)
                    .center().gap(d::PAD).radius(chat::FRAME).border(d::RULE, p.line)
                    .fill(chat::prompt(p))
                    .child(icon(glyph, d::GLYPH).color(p.ink_2))
                    .child(t.legend(label).font(d::action(t)).shrink().wrap());
                rows::button(state, face, true, Cue::Press, move |s, _| run(s, Action::Pin(folder)))
            };
            body = body.child(row().w_full().gap(d::GAP).child(add(false)).child(add(true)));
            if !self.pins.is_empty() {
                body = body.child(col().w_full().children(self.pins.iter().map(|pin| self.entry(state, pin))));
            }
            body = body.child(rows::hint(state, "Pins stay in this chat. After a restart, allow reading again."));
            body = body.child(rows::action(state, "pin-recovery", "Recovery copies", false, true, Cue::Page,
                |s, _| run(s, Action::Recovery(recovery::Action::List))).self_start());
        }
        let page = screen(state, "Pinned files", "pins", body, close);
        // Keep the modal above the entire list, outside its scroll clip and focus order.
        let active = self.menu.as_ref().and_then(|id| self.pins.iter().find(|pin| pin.id == *id));
        page.children(active.map(|pin| options(state, pin)))
    }

    fn entry(&self, state: &State, pin: &Pin) -> El {
        let (p, t) = (state.preferences.palette(), state.preferences.typography());
        let (title, action) = if !pin.enabled {
            ("Enable", Action::Enable(pin.id.clone(), true))
        } else if !pin.confirmed {
            ("Allow read", Action::Confirm(pin.id.clone()))
        } else {
            (if pin.folder { "Choose file" } else { "Preview" }, Action::Preview(pin.id.clone(), Rc::downgrade(&self.pdf)))
        };
        let glyph = if pin.folder { &projects::FOLDER } else { &FILE };
        let tile = row().size(d::TARGET, d::TARGET).center().radius(chat::FRAME)
            .fill(p.hover).child(icon(glyph, d::ICON).color(p.ink_2));
        let label = col().grow(1.0).shrink().min_w(0.0)
            .child(t.text(&pin.name).font(d::action(t)).wrap_anywhere())
            .child(t.legend(title).font(d::hint(t)).color(p.ink_2).wrap());
        let open = row().key(format!("pin-read-{}", pin.id)).label(format!("{title} {}", pin.name))
            .min_h(d::LIST_ROW).grow(1.0).shrink().min_w(0.0).items_center()
            .radius(chat::FRAME).gap(d::EDGE).child(tile).child(label);
        let open = rows::button(state, open, true, Cue::Press, move |s, _| run(s, action.clone()));
        let key = format!("pin-more-{}", pin.id);
        let shown = self.menu.as_ref() == Some(&pin.id);
        let id = pin.id.clone();
        let more = conversations::icon_button(&MORE, d::ICON, d::TARGET, chat::ROW, p)
            .key(&key).label(format!("Options for {}", pin.name));
        let trigger = menu::trigger(more, "pin-options", shown, |_| ("pin-toggle".into(), "pin-remove".into()),
            move |s: &mut State, open, tx| {
                if let Some(panel) = &mut s.pins {
                    panel.menu = open.map(|_| id.clone());
                    if open == Some(menu::Open::First) { tx.focus("pin-toggle"); }
                }
            });
        row().w_full().items_center().gap(d::HINT).child(open).child(trigger)
    }
}

fn options(state: &State, pin: &Pin) -> El {
    let (p, t) = (state.preferences.palette(), state.preferences.typography());
    let key = format!("pin-more-{}", pin.id);
    let option = |key: &str, title: &str, color, action: Action| {
        let face = row().key(key).label(title).w_full().px(d::EDGE).min_h(d::TARGET)
            .radius(chat::ROW).items_center().hover(p.hover).press(p.press)
            .child(t.legend(title).font(d::label(t)).color(color).wrap());
        menu::item(face, false, move |s: &mut State, _| run(s, action.clone()), dismiss)
    };
    let toggle = if pin.enabled { "Disable" } else { "Enable" };
    let options = composer::menu_panel(p).key("pin-options").w(d::MENU)
        .child(option("pin-toggle", toggle, p.ink, Action::Enable(pin.id.clone(), !pin.enabled)))
        .child(option("pin-remove", "Unpin", p.red, Action::Remove(pin.id.clone())));
    menu::popup(options, format!("Options for {}", pin.name), &key, ::rune::Side::Bottom, chat::row_menu(p), dismiss)
        .anchored_fit(key, ::rune::Side::Bottom, ::rune::Align::End, d::MENU_PAD)
}

const MORE: ::rune::Icon = ::rune::Icon {
    name: "metldr-pin-more", view: 24.0,
    body: r#"<path d="M5 12h.01M12 12h.01M19 12h.01" stroke="currentColor" stroke-width="3" stroke-linecap="round"/>"#,
};

fn dismiss(state: &mut State) {
    if let Some(panel) = &mut state.pins { panel.menu = None; }
}

pub(super) fn back(state: &mut State, tx: &mut Tx) {
    if let Some(panel) = &mut state.pins {
        if panel.busy { return close(state, tx); }
        if let Some(doc) = &mut panel.document {
            panel.error.clear();
            if doc.back(tx) { return; }
            if panel.preview.is_some() { tx.focus("doc-text"); }
            else { tx.focus(format!("pin-read-{}", doc.document.id)); }
            panel.document = None;
            return;
        }
        if panel.recovery.take().is_some() {
            panel.error.clear();
            tx.focus("pin-recovery");
            return;
        }
        if let Some(id) = panel.menu.take() {
            tx.focus(format!("pin-more-{id}"));
            return;
        }
        if let Some(grid) = panel.preview.as_mut().and_then(|p| p.cells.as_mut())
            && let Some(editor) = grid.editor.as_mut() {
            panel.error.clear();
            if editor.back() { tx.focus("cell-0"); }
            else { grid.editor = None; tx.focus("sheet-edit"); }
            return;
        }
        if panel.viewer.as_mut().and_then(|v| v.page.as_mut()).is_some_and(pages::Page::leave_preview) {
            panel.error.clear();
            tx.focus("pdf-print");
            return;
        }
        if panel.viewer.take().is_some() {
            tx.focus("pdf-view");
            return;
        }
        if let Some(file) = panel.preview.take() {
            panel.error.clear();
            if panel.workbook.is_some() { tx.focus("sheet-range"); }
            else { tx.focus(format!("pin-read-{}", file.id)); }
            return;
        }
        if let Some(book) = &mut panel.workbook {
            panel.error.clear();
            if book.back(tx) { return; }
            tx.focus(format!("pin-read-{}", book.document.id));
            panel.workbook = None;
            return;
        }
    }
    close(state, tx);
}

fn header(state: &State, name: &str) -> El {
    rows::file_header(state, "pin-cancel", "Cancel", name, back)
}

pub(super) fn plain(state: &State, text: &str, mono: bool) -> El {
    let (p, t) = (state.preferences.palette(), state.preferences.typography());
    let mut body = t.text(text).font(d::label(t)).wrap_anywhere().selectable(true);
    if mono { body = body.spans(vec![::rune::Span::new(0, text.len()).mono()]); }
    col().w_full().padding(d::INSET).radius(chat::MENU).fill(chat::prompt(p)).border(d::RULE, p.line).child(body)
}

fn preview(state: &State, file: &Preview) -> El {
    if let Some(grid) = &file.cells && let Some(edit) = &grid.editor {
        return edit.view(state, file, grid);
    }
    let (p, t) = (state.preferences.palette(), state.preferences.typography());
    let header = header(state, &file.name);
    if let Some(notice) = file.notice {
        return col().w_full().gap(d::EDGE).child(header)
            .child(rows::hint(state, notice))
            .child(pages::launch(state));
    }
    let raw = || plain(state, &file.text, false);
    if let Some(format) = &file.formatted && !format.source && format.json.is_none() {
        return col().key("pin-markdown").w_full().gap(d::EDGE).child(header)
            .child(rows::hint(state, "Check the source before adding it to the prompt."))
            .child(row().w_full().child(format.toggle(state)))
            .child(format.view(state, &file.text));
    }
    let id = file.id.clone();
    let selected = file.selected.clone();
    let add = row().key("pin-insert").label("Add to prompt").min_h(d::TARGET).px(d::INSET)
        .gap(d::HINT).items_center().radius(p.action_radius()).fill(p.ink)
        .child(icon(&composer::PLUS, d::GLYPH).color(p.page))
        .child(t.legend("Add to prompt").font(d::action(t)).color(p.page).wrap());
    let add = rows::button(state, add, true, Cue::Press, move |s, _| {
        run(s, Action::Insert(id.clone(), selected.clone()));
    })
        .hover(p.ink_2).press(p.ink_3);
    let (actions, content) = if let Some(grid) = &file.cells && let Some(toggle) = grid.toggle(state) {
        (rows::actions(toggle, add), grid.view(state, raw))
    } else if let Some(format) = &file.formatted {
        (rows::actions(format.toggle(state), add), format.view(state, &file.text))
    } else if file.pdf.is_some() {
        // The page toolbar sits lower. Keep the preview buttons still when returning from it.
        (rows::actions(pages::launch(state), add).key("pdf-preview-actions"), raw())
    } else {
        (row().w_full().justify_end().child(add), raw())
    };
    let body = col().key("pin-preview").w_full().gap(d::EDGE).child(header)
        .child(rows::hint(state, "Check for private information before sending."))
        .child(actions).child(content);
    if file.cells.as_ref().is_some_and(|grid| !grid.editable.is_empty()) {
        body.child(conversations::entry(p, t, "Edit cells", "sheet-edit".into(), &conversations::COMPOSE,
            true, true, edit::begin).px(d::EDGE).radius(chat::ROW))
    } else if file.pdf.is_none() && file.cells.is_none() && file.name.rsplit_once('.')
        .is_some_and(|(_, ext)| matches!(ext.to_ascii_lowercase().as_str(), "txt" | "md" | "markdown")) {
        body.child(rows::action(state, "doc-text", "Edit text", false, true, Cue::Press, |s, _| {
            let Some(file) = s.pins.as_ref().and_then(|p| p.preview.as_ref()) else { return };
            let task = documents::Task::Text(file.id.clone(), file.name.clone(), file.selected.clone(), file.text.clone());
            run(s, Action::Document(task));
        }))
    } else { body }
}
