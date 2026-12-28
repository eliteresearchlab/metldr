//! Read-only local references. A preview stays in this panel until the reader
//! explicitly copies its text into the draft.
use super::*;
use crate::pins::{self as storage, Pin, files};
use std::sync::Arc;

enum Chat {
    Browser(Rc<gateway::Gateway>, u64),
    Companion(Rc<Core>),
}

impl Chat {
    fn current(&self, state: &State) -> bool {
        match self {
            Self::Browser(g, generation) => state.gateway().is_some_and(|active| {
                Rc::ptr_eq(g, active) && g.generation() == Some(*generation)
            }),
            Self::Companion(core) => state.core().is_some_and(|active| {
                Rc::ptr_eq(core, active) && core.ensure_current().is_ok()
            }),
        }
    }

    async fn owner(&self, create: bool) -> Result<String, JsValue> {
        match self {
            Self::Browser(g, generation) => g.pin_owner(*generation, create).await,
            Self::Companion(core) => {
                core.ensure_current().map_err(|_| JsValue::NULL)?;
                let scope = &core.scope;
                Ok(format!("companion:{}:{}{}", scope.store.len(), scope.store, scope.conversation))
            }
        }
    }
}

struct Preview {
    id: String,
    name: String,
    text: String,
}

pub(super) struct Panel {
    chat: Rc<Chat>,
    alive: Arc<()>,
    pins: Vec<Pin>,
    preview: Option<Preview>,
    busy: bool,
    error: String,
}

pub(super) fn available(state: &State) -> bool {
    projects::idle(state) && !state.conversations.busy && state.draft.preedit.is_none()
        && (state.core().is_some_and(|core| core.ensure_current().is_ok())
            || state.gateway().is_some_and(|g| !g.key.borrow().is_empty() && !g.summarizing()))
}

pub(super) fn open(state: &mut State, tx: &mut Tx) {
    if !available(state) { return; }
    let chat = if let Some(core) = state.core() {
        Chat::Companion(core.clone())
    } else if let Some(g) = state.gateway() && let Some(generation) = g.generation() {
        Chat::Browser(g.clone(), generation)
    } else { return };
    state.dictation.cancel();
    state.menu = None;
    state.source_engaged = false;
    state.pins = Some(Panel {
        chat: Rc::new(chat), alive: Arc::new(()), pins: vec![], preview: None,
        busy: false, error: String::new(),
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
    Pin(bool),
    Remove(String),
    Enable(String, bool),
    Confirm(String),
    Preview(String),
    Insert(String),
}

enum Outcome {
    List(Vec<Pin>),
    Preview(Preview),
    Applied,
}

// Never keep the chat lock while the reader navigates a folder or a PDF decodes.
async fn access(chat: Rc<Chat>, id: String) -> Result<JsValue, JsValue> {
    gateway::locked(async move {
        storage::handle(&chat.owner(false).await?, &id).await
    }).await
}

async fn perform(chat: Rc<Chat>, alive: std::sync::Weak<()>, version: u64, action: Action) -> Result<Outcome, String> {
    let changed = "Access changed. Select Allow read to preview the file again.";
    let check = || alive.upgrade().ok_or(JsValue::NULL).map(|_| ());
    let cancelled = |error: JsValue| {
        if crate::string_property(&error, "name").as_deref() == Ok("AbortError") {
            String::new()
        } else { "Could not open the selection. Choose a file inside the pinned folder.".into() }
    };
    if let Action::Preview(id) = action {
        let root = access(chat.clone(), id.clone()).await.map_err(|_| changed)?;
        check().map_err(|_| changed)?;
        let selected = files::select(&root).await.map_err(cancelled)?;
        let name = crate::string_property(&selected, "name").map_err(|_| changed)?;
        access(chat.clone(), id.clone()).await.map_err(|_| changed)?;
        check().map_err(|_| changed)?;
        let text = files::read(&selected).await;
        if matches!(text.as_deref(), Err(e) if e == files::PERMISSION || e == files::READ_ERROR) {
            let _ = storage::invalidate(&id).await;
        }
        let text = text?;
        access(chat, id.clone()).await.map_err(|_| changed)?;
        return Ok(Outcome::Preview(Preview { id, name, text }));
    }
    if let Action::Insert(id) = action {
        gateway::locked(async move {
            storage::handle(&chat.owner(false).await?, &id).await?;
            apply_edit(move |s, tx| {
                if alive.upgrade().is_none() || !s.pins.as_ref().is_some_and(|p| p.current(s)) { return; }
                let Some(panel) = s.pins.as_mut() else { return };
                panel.busy = false;
                if s.draft_version != version {
                    panel.error = "The prompt changed. Check it before adding this file.".into();
                    return;
                }
                let Some(file) = panel.preview.as_mut() else { return };
                if file.text.len() > crate::prompt_room(&s.draft.text) {
                    panel.error = "Make room in the prompt for the full file first.".into();
                    return;
                }
                let (suffix, _) = crate::prompt_suffix(&s.draft.text, std::mem::take(&mut file.text));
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
    panel.error.clear();
    let version = state.draft_version;
    let chat = panel.chat.clone();
    let alive = Arc::downgrade(&panel.alive);
    spawn_local(async move {
        let result = perform(chat.clone(), alive.clone(), version, action).await;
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
                        Err(e) => {
                            if let Some(list) = refreshed {
                                panel.pins = list;
                                panel.preview = None;
                            }
                            panel.error = e;
                        }
                        Ok(Outcome::List(pins)) => panel.pins = pins,
                        Ok(Outcome::Preview(file)) => {
                            panel.preview = Some(file);
                            tx.focus("pin-cancel");
                        }
                        Ok(Outcome::Applied) => {}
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
        let (p, font) = (state.preferences.palette(), state.preferences.typography());
        let button = |title: &str, key: String, action: Action| {
            conversations::sheet_button(p, font, title, key, !self.busy, move |s, _| run(s, action.clone()))
        };
        let mut body = col().w_full().gap(12.0);
        if !self.error.is_empty() {
            body = body.child(font.text(&self.error).wrap_anywhere().role("alert").color(p.red));
        }
        if self.busy {
            body = body.child(font.text("Waiting for Chrome…").role("status"));
        } else if let Some(file) = &self.preview {
            body = body.child(font.text(&file.name).wrap_anywhere().role("heading"))
                .child(row().gap(8.0)
                    .child(conversations::sheet_button(p, font, "Cancel", "pin-cancel".into(), true, |s, tx| {
                        if let Some(panel) = &mut s.pins { panel.preview = None; panel.error.clear(); }
                        tx.focus("pin-file");
                    }))
                    .child(button("Add to prompt", "pin-insert".into(), Action::Insert(file.id.clone()))))
                .child(font.text("Check for private information before sending.").color(p.ink_2).wrap_anywhere())
                .child(font.text(&file.text).wrap_anywhere());
        } else {
            body = body.child(row().gap(8.0)
                .child(button("Pin file", "pin-file".into(), Action::Pin(false)))
                .child(button("Pin folder", "pin-folder".into(), Action::Pin(true))))
                .child(font.text("Pins stay in this chat. Choose a text file or PDF to preview. After a browser restart, allow reading again.").wrap_anywhere().color(p.ink_2));
            for pin in &self.pins {
                let id = &pin.id;
                let control = |title: &str, key: String, action: Action| {
                    button(title, key, action).label(format!("{title} {}", pin.name))
                };
                body = body.child(font.text(&pin.name).wrap_anywhere().role("heading"));
                let mut controls = row().w_full().flex_wrap().gap(8.0);
                if pin.enabled {
                    let (title, action) = if !pin.confirmed {
                        ("Allow read", Action::Confirm(id.clone()))
                    } else {
                        (if pin.folder { "Choose file" } else { "Preview" }, Action::Preview(id.clone()))
                    };
                    controls = controls.child(control(title, format!("pin-read-{id}"), action));
                }
                body = body.child(controls
                    .child(control(if pin.enabled { "Disable" } else { "Enable" }, format!("pin-toggle-{id}"), Action::Enable(id.clone(), !pin.enabled)))
                    .child(control("Unpin", format!("pin-remove-{id}"), Action::Remove(id.clone()))));
            }
        }
        screen(state, "Pinned files and folders", "pins", body, close)
    }
}
