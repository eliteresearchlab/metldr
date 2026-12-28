//! Read-only local references. A preview stays in this panel until the reader
//! explicitly copies its text into the draft.
use super::*;
use super::theme::settings as d;
use crate::interaction_audio::Cue;
use crate::pins::{self as storage, Pin, files};
use std::sync::Arc;

/// A text file (Lucide file-text).
const FILE: ::rune::Icon = ::rune::Icon {
    name: "metldr-pins-file",
    view: 24.0,
    body: r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/><path d="M14 2v4a2 2 0 0 0 2 2h4M10 9H8M16 13H8M16 17H8" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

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
        let enabled = !self.busy;
        let secondary = |title: &str, key: String, action: Action| {
            conversations::sheet_button(p, font, title, key, enabled, move |s, _| run(s, action.clone()))
        };
        let primary = |title: &str, key: String, icon: &'static ::rune::Icon, action: Action| {
            let face = row().key(key).label(title).min_h(d::TARGET).px(d::EDGE)
                .gap(d::HINT).items_center().radius(p.action_radius()).fill(p.ink)
                .child(::rune::el::icon(icon, d::GLYPH).color(p.page))
                .child(font.legend(title).font(d::action(font)).color(p.page).wrap());
            rows::button(state, face, enabled, Cue::Press, move |s, _| run(s, action.clone()))
                .hover(p.ink_2).press(p.ink_3)
        };
        let mut body = col().w_full().gap(d::INSET);
        if !self.error.is_empty() {
            body = body.child(rows::status(state, &self.error, true));
        }
        if self.busy {
            body = body.child(rows::status(state, "Waiting for Chrome…", false));
        } else if let Some(file) = &self.preview {
            let header = row()
                .w_full()
                .gap(d::GAP)
                .items_center()
                .child(::rune::el::icon(&FILE, d::ICON).color(p.ink_2))
                .child(
                    font.text(&file.name)
                        .font(d::group(font))
                        .wrap_anywhere()
                        .role("heading")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                );
            let actions = row()
                .w_full()
                .flex_wrap()
                .gap(d::GAP)
                .items_center()
                .child(conversations::sheet_button(p, font, "Cancel", "pin-cancel".into(), true, |s, tx| {
                    if let Some(panel) = &mut s.pins {
                        panel.preview = None;
                        panel.error.clear();
                    }
                    tx.focus("pin-file");
                }))
                .child(primary("Add to prompt", "pin-insert".into(), &composer::PLUS, Action::Insert(file.id.clone())));
            let warning = rows::hint(state, "Check for private information before sending.");
            let content = col()
                .w_full()
                .padding(d::EDGE)
                .radius(d::MENU_RADIUS)
                .fill(p.field)
                .child(
                    font.text(&file.text)
                        .font(d::label(font))
                        .wrap_anywhere()
                        .selectable(true),
                );
            body = body
                .child(col().w_full().gap(d::GAP).child(header).child(actions).child(warning))
                .child(content);
        } else {
            let actions = row()
                .w_full()
                .flex_wrap()
                .gap(d::GAP)
                .items_center()
                .child(primary("Pin file", "pin-file".into(), &composer::PLUS, Action::Pin(false)))
                .child(secondary("Pin folder", "pin-folder".into(), Action::Pin(true)));
            let hint = rows::hint(state, "Pins stay in this chat. After a browser restart, allow reading again to preview text or PDFs.");
            body = body.child(col().w_full().gap(d::GAP).child(actions).child(hint));
            if !self.pins.is_empty() {
                let list = self.pins.iter().map(|pin| {
                    let id = pin.id.clone();
                    let control = |title: &str, key: String, action: Action| {
                        secondary(title, key, action).label(format!("{title} {}", pin.name))
                    };
                    let icon = if pin.folder { &projects::FOLDER } else { &FILE };
                    let name = row()
                        .w_full()
                        .gap(d::GAP)
                        .items_center()
                        .child(::rune::el::icon(icon, d::GLYPH).color(if pin.enabled { p.ink_2 } else { p.ink_3 }))
                        .child(
                            font.text(&pin.name)
                                .font(d::action(font))
                                .color(if pin.enabled { p.ink } else { p.ink_2 })
                                .wrap_anywhere()
                                .role("heading")
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0),
                        );
                    let mut controls = row().w_full().flex_wrap().gap(d::GAP).items_center();
                    if pin.enabled {
                        let (title, action) = if !pin.confirmed {
                            ("Allow read", Action::Confirm(id.clone()))
                        } else {
                            (
                                if pin.folder { "Choose file" } else { "Preview" },
                                Action::Preview(id.clone()),
                            )
                        };
                        controls = controls.child(control(title, format!("pin-read-{id}"), action));
                    }
                    controls = controls
                        .child(control(
                            if pin.enabled { "Disable" } else { "Enable" },
                            format!("pin-toggle-{id}"),
                            Action::Enable(id.clone(), !pin.enabled),
                        ))
                        .child(
                            rows::danger(state, format!("pin-remove-{id}"), "Unpin", enabled, move |s, _| {
                                run(s, Action::Remove(id.clone()))
                            })
                            .label(format!("Unpin {}", pin.name)),
                        );
                    col().w_full().gap(d::HINT).py(d::PAD).child(name).child(controls)
                });
                body = body.child(rows::list(state, list));
            }
        }
        screen(state, "Pinned files and folders", "pins", body, close)
    }
}
