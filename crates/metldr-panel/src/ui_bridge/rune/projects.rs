//! Projects link existing chats. Only an explicit edit of the prompt can share a brief.
use super::*;
use crate::projects::{Catalog, ChatLink, Project, is_project_key};
mod files;
pub(super) use files::preview;

pub(super) const KEY: &str = "metldr.projects";
const CHANGED: &str = "Projects changed in another panel. Reopen Projects to load the changes.";
const SAVE_ERROR: &str = "Chrome could not save the project. Your changes are still here.";
pub(super) const FOLDER: ::rune::Icon = ::rune::Icon {
    name: "metldr-projects",
    view: 24.0,
    body: r#"<path d="M2 7V5a2 2 0 0 1 2-2h5l3 3h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2ZM2 9h20" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linejoin="round"/>"#,
};

#[derive(Default)]
pub(super) struct Projects {
    pub(super) open: bool,
    busy: bool,
    loaded: bool,
    catalog: Catalog,
    raw: String,
    selected: Option<String>,
    editing: bool,
    deleting: bool,
    deleting_chat: Option<ChatDeletion>,
    pub(super) after_delete: Option<(String, bool)>,
    files: Option<files::View>,
    export: Option<files::Export>,
    preview: preview::Tab,
    name: TextEdit,
    brief: TextEdit,
    error: String,
    navigation: Option<crate::history::Change>,
    generation: Option<u64>,
}

struct ChatDeletion {
    link: ChatLink,
    number: u32,
    draft_version: u64,
    consent: u64,
}

impl Projects {
    fn selected(&self) -> Option<&Project> {
        self.catalog.projects.get(self.selected.as_deref()?)
    }

    fn show(&mut self, id: Option<String>) {
        self.selected = id;
        self.editing = false;
        self.deleting = false;
        self.deleting_chat = None;
        self.files = None;
        self.export = None;
        self.error.clear();
    }

    fn edit(&mut self, tx: &mut Tx) {
        let project = self.selected();
        let (name, brief) = project.map(|p| (p.name.clone(), p.brief.clone())).unwrap_or_default();
        self.name.replace_text(name);
        self.brief.replace_text(brief);
        self.editing = true;
        tx.focus("project-name");
    }
}

pub(super) fn draft_key(key: &str) -> (&str, &str) {
    if is_project_key(key) { ("browser", key) } else { draft::BROWSER }
}

fn in_browser_chat(state: &State) -> bool {
    state.gateway().is_some_and(|g| is_project_key(&g.key.borrow()))
}

pub(super) fn new_browser_chat(state: &mut State, tx: &mut Tx) {
    if !in_browser_chat(state) {
        if let (Some(g), Some(u)) = (state.gateway(), state.updates.as_ref()) {
            g.clear(u);
        }
        return;
    }
    let project = current(state).and_then(|link| state.projects.catalog.chat(&link)?.project.clone());
    if project.is_none() {
        open(state, tx);
        return;
    }
    state.projects.show(project);
    state.projects.open = true;
    state.projects.generation = state.gateway().and_then(|g| g.generation());
    add(state, false);
}

fn current(state: &State) -> Option<ChatLink> {
    if let Some(core) = state.core() {
        return Some(ChatLink::companion(&core.scope.store, &core.scope.conversation));
    }
    let key = state.gateway()?.key.borrow();
    is_project_key(&key).then(|| ChatLink::gateway(key.as_str()))
}

pub(super) fn idle(state: &State) -> bool {
    if state.gateway().is_some_and(|g| g.pictures.loading.get()) { return false; }
    state.next.is_none() && !state.running() && state.core().is_none_or(|core| {
        !matches!(*core.owner.borrow(), Owner::Capturing | Owner::Navigating(_))
            && !core.rune_has_native_requests() && core.rune_browser_action().is_none()
    })
}

pub(super) fn tool(state: &State) -> El {
    conversations::tool(state, chat_labels::projects(), "projects-open", &FOLDER, idle(state), open)
}

/// Only a reference to the project belongs on the chat screen. Its brief stays out of history.
pub(super) fn context(state: &State) -> Option<El> {
    let catalog = &state.projects.catalog;
    if catalog.chats.is_empty() { return None; }
    let chat = catalog.chat(&current(state)?)?;
    let project = catalog.projects.get(chat.project.as_ref()?)?;
    let title = format!("{} · Chat {}", project.name, chat.number);
    Some(conversations::chat_row(state.preferences.palette(), state.preferences.typography(),
        &title, None, "project-context".into(), idle(state), open))
}

fn update(f: impl FnOnce(&mut State, &mut Tx) + Send + 'static) {
    HOST.with(|host| {
        if let Some(host) = host.borrow().as_ref() {
            host.update(move |s, tx| {
                s.projects.busy = false;
                f(s, tx);
            });
        }
    });
}

pub(super) fn preview_failed() {
    HOST.with_borrow(|host| {
        if let Some(handle) = host {
            handle.update(|state, _| {
                if state.projects.open { state.projects.error = "Could not open the preview tab.".into(); }
            });
        }
    });
}

async fn stored() -> Result<String, JsValue> {
    let value = store::value(KEY).await?;
    if value.is_undefined() { return Ok(String::new()); }
    value.as_string().filter(|s| !s.is_empty()).ok_or(JsValue::NULL)
}

async fn load() -> Result<(String, Catalog), &'static str> {
    let raw = stored().await.map_err(|_| "Chrome could not read your projects.")?;
    let invalid = "This version could not open your saved projects.";
    if raw.is_empty() { return Ok((raw, Catalog::default())); }
    let catalog: Catalog = serde_json::from_str(&raw).map_err(|_| invalid)?;
    catalog.validate().map_err(|_| invalid)?;
    Ok((raw, catalog))
}


// Keep only the request identity across a disconnect. A marker is never authority
// to issue a delete. Recovery only asks for an existing receipt.
fn deletion_slot(store: &str) -> String {
    format!("metldr.pendingDeletion:{store}")
}

async fn clear_marker(slot: &str) -> Result<(), JsValue> {
    crate::await_call(&store::local()?, "remove", &[slot.into()]).await.map(|_| ())
}

async fn finish_deletion(scope: &Scope, slot: &str) -> Result<(), JsValue> {
    let owner = super::super::companion_owner(scope);
    draft::forget_companion(&scope.store, &scope.conversation)?;
    let link = ChatLink::companion(&scope.store, &scope.conversation);
    let (_, mut catalog) = load().await.map_err(|_| JsValue::NULL)?;
    if catalog.chat(&link).is_some() {
        catalog.chats.retain(|chat| chat.link != link);
        let next = serde_json::to_string(&catalog).map_err(|_| JsValue::NULL)?;
        store::keep(&[(KEY, next.into())]).await?;
    }
    gateway::retire_usage(&owner, gateway::Usage::Delete).await?;
    crate::pins::forget_owners(vec![owner]).await?;
    clear_marker(slot).await
}

async fn recover_deletion(flow: &FlowClient, store_id: &str, slot: &str, retry: Option<&str>) -> Result<(), JsValue> {
    let value = store::value(slot).await?;
    if value.is_undefined() { return Ok(()); }
    let raw = value.as_string().ok_or(JsValue::NULL)?;
    let (id, scope): (String, Scope) = serde_json::from_str(&raw).map_err(|_| JsValue::NULL)?;
    scope.validate().map_err(|_| JsValue::NULL)?;
    if scope.store != store_id { return Err(JsValue::NULL); }
    if retry == Some(raw.as_str()) { return Ok(()); }
    let probe = crate::flow::ConversationRequest { id, scope, change: crate::history::Change::CheckDelete };
    match flow.change_conversation(&probe).await {
        Ok(_) => finish_deletion(&probe.scope, slot).await,
        Err(FlowError::HistoryStale) => clear_marker(slot).await,
        Err(_) => Err(JsValue::NULL),
    }
}

pub(super) async fn recover_chat(core: &Core) -> Result<(), JsValue> {
    let store_id = core.scope.store.clone();
    let slot = deletion_slot(&store_id);
    if store::value(&slot).await?.is_undefined() { return Ok(()); }
    let flow = core.flow();
    gateway::locked(async move {
        recover_deletion(&flow, &store_id, &slot, None).await
    }).await
}

pub(in crate::ui_bridge) async fn delete_saved(
    flow: FlowClient, request: crate::flow::ConversationRequest,
) -> Result<crate::history::Changed, FlowError> {
    gateway::locked(async move {
        let scope = &request.scope;
        let slot = deletion_slot(&scope.store);
        let marker = serde_json::to_string(&(&request.id, scope)).map_err(|_| JsValue::NULL)?;
        recover_deletion(&flow, &scope.store, &slot, Some(&marker)).await?;
        if !store::accepted().await { return Ok(Err(FlowError::HistoryStale)); }
        store::keep(&[(&slot, marker.into())]).await?;
        let result = flow.change_conversation(&request).await;
        match &result {
            Ok(_) => finish_deletion(scope, &slot).await?,
            Err(FlowError::HistoryBusy | FlowError::HistoryStale) => clear_marker(&slot).await?,
            Err(_) => {}
        }
        Ok(result)
    }).await.map_err(|_| FlowError::Host("Could not finish deleting this chat. Try again to check what was saved.".into()))?
}

pub(super) fn open(state: &mut State, tx: &mut Tx) {
    if !idle(state) || state.projects.busy { return; }
    state.dictation.cancel();
    state.menu = None;
    state.source_engaged = false;
    let generation = state.gateway().and_then(|g| g.generation());
    state.projects = Projects { open: true, busy: true, generation, ..Default::default() };
    tx.focus("projects-back");
    spawn_local(async {
        let result = load().await;
        if result.as_ref().is_ok_and(|(raw, _)| !raw.is_empty()) {
            spawn_local(files::recover());
        }
        update(move |s, tx| match result {
            Ok((raw, catalog)) => {
                let selected = current(s).and_then(|link| catalog.chat(&link)?.project.clone());
                s.projects.catalog = catalog;
                s.projects.loaded = true;
                s.projects.raw = raw;
                s.projects.show(selected);
                tx.focus(if s.projects.selected.is_some() { "projects-list" } else { "project-new" });
            }
            Err(e) => s.projects.error = e.into(),
        });
    });
}

pub(super) fn close(state: &mut State, tx: &mut Tx) {
    if state.projects.busy { return; }
    if state.projects.deleting_chat.is_some() { return keep_chat(state, tx); }
    if matches!(state.projects.export, Some(files::Export::Ready { .. })) {
        return files::cancel_export(state, tx);
    }
    if files::confirm_discard(state, tx, close_now) { return; }
    close_now(state, tx);
}

fn close_now(state: &mut State, tx: &mut Tx) {
    state.projects.files = None;
    state.projects.open = false;
    tx.focus("projects-open");
}

fn finish(state: &mut State, tx: &mut Tx) {
    state.projects.files = None;
    state.projects.open = false;
    tx.focus("rune-composer-field");
}

enum After {
    Show(Option<String>),
    Files,
    Chat,
    Start(String, bool),
}

fn save(state: &mut State, catalog: Catalog, after: After) {
    commit(state, catalog, after, None)
}

fn commit(state: &mut State, catalog: Catalog, after: After, staged: Option<files::Upload>) {
    let Ok(raw) = serde_json::to_string(&catalog) else {
        state.projects.error = SAVE_ERROR.into();
        return;
    };
    let previous = state.projects.raw.clone();
    let gateway = state.gateway().cloned();
    let updates = state.updates.clone();
    state.projects.busy = true;
    state.projects.error.clear();
    spawn_local(async move {
        let result = if let After::Start(key, take) = &after {
            match (gateway, updates) {
                (Some(g), Some(u)) => g.start_chat(key, *take, &u, (KEY, &previous, &raw)).await.map_err(|e| e.to_string()),
                _ => Err("The chat is no longer open.".into()),
            }
        } else {
            let sweep = matches!(after, After::Files | After::Show(None));
            files::publish(previous, &raw, &catalog, staged, sweep).await
        };
        update(move |s, tx| {
            if let Err(e) = result {
                s.projects.error = e;
                return;
            }
            s.projects.raw = raw;
            s.projects.catalog = catalog;
            match after {
                After::Files => files::open(s, tx),
                After::Show(id) => {
                    s.projects.show(id);
                    tx.focus(if s.projects.selected.is_some() { "project-start" } else { "project-new" });
                }
                After::Chat => finish(s, tx),
                After::Start(_, _) => browser_arrived(s, tx),
            }
        });
    });
}

fn save_project(state: &mut State, _: &mut Tx) {
    let p = &mut state.projects;
    if p.busy || p.name.preedit.is_some() || p.brief.preedit.is_some() { return; }
    let mut catalog = p.catalog.clone();
    let name = p.name.text.trim();
    let brief = p.brief.text.trim();
    let Some(id) = p.selected.clone().or_else(|| identity().ok()) else {
        p.error = "Could not create a project ID.".into();
        return;
    };
    if let Err(error) = catalog.save(&id, p.selected.is_none(), name, brief) {
        p.error = error.into();
        return;
    }
    save(state, catalog, After::Show(Some(id)));
}

fn delete(state: &mut State, _: &mut Tx) {
    let p = &state.projects;
    let Some(id) = p.selected.as_deref().filter(|_| p.deleting && !p.busy) else { return };
    let mut catalog = p.catalog.clone();
    if let Err(error) = catalog.remove_project(id) {
        state.projects.error = error.into();
        return;
    }
    save(state, catalog, After::Show(None));
}

fn ask_delete_chat(state: &mut State, tx: &mut Tx) {
    let Some(link @ ChatLink::Gateway { .. }) = current(state) else { return };
    let Some(chat) = state.projects.catalog.chat(&link) else { return };
    if chat.project != state.projects.selected || state.projects.busy { return; }
    state.projects.deleting_chat = Some(ChatDeletion {
        link, number: chat.number, draft_version: state.draft_version, consent: state.stats.consent.get(),
    });
    state.projects.error.clear();
    tx.focus("chat-keep");
}

fn keep_chat(state: &mut State, tx: &mut Tx) {
    state.projects.deleting_chat = None;
    state.projects.error.clear();
    tx.focus("project-chat-delete");
}

fn delete_chat(state: &mut State, tx: &mut Tx) {
    if state.projects.busy { return; }
    let Some(ask) = state.projects.deleting_chat.take() else { return };
    if let Err(error) = guard(state, true) {
        state.projects.error = error.into();
        tx.focus("project-chat-delete");
        return;
    }
    if current(state).as_ref() != Some(&ask.link) || state.draft_version != ask.draft_version {
        state.projects.error = "The chat or draft changed. Check it before deleting.".into();
        tx.focus("project-chat-delete");
        return;
    }
    let (Some(g), Some(u), Some(generation)) = (state.gateway().cloned(), state.updates.clone(), state.projects.generation) else { return };
    let mut catalog = state.projects.catalog.clone();
    catalog.chats.retain(|chat| chat.link != ask.link);
    let ChatLink::Gateway { key } = ask.link else { return };
    let Ok(raw) = serde_json::to_string(&catalog) else {
        state.projects.error = SAVE_ERROR.into();
        return;
    };
    let change = (state.projects.raw.clone(), raw.clone());
    let consent = state.stats.consent.clone();
    state.projects.busy = true;
    state.projects.after_delete = Some(Default::default());
    spawn_local(async move {
        let result = g.delete_project_chat(u, key, generation, change, consent, ask.consent).await;
        update(move |s, tx| {
            if result.is_ok() {
                s.projects.catalog = catalog;
                s.projects.raw = raw;
                s.projects.generation = s.gateway().and_then(|g| g.generation());
                s.replace_draft(draft::restore(draft::BROWSER).unwrap_or_default());
            }
            s.flush_after_delete(tx);
            match result {
                Ok(true) => finish(s, tx),
                Ok(false) => {
                    s.projects.error = "Chat removed. Reopen the panel to finish clearing its data.".into();
                    tx.focus("projects-back");
                }
                Err(e) => {
                    s.projects.error = e.into();
                    tx.focus("project-chat-delete");
                }
            }
        });
    });
}

fn guard(state: &State, deleting: bool) -> Result<(), &'static str> {
    if !idle(state) || state.conversations.busy || state.projects.busy || state.draft.preedit.is_some() {
        return Err("Wait for this chat to finish first.");
    }
    if let Some(g) = state.gateway() {
        if g.generation() != state.projects.generation {
            return Err("The page changed. Open Projects again.");
        }
        let attaching = g.pictures.loading.get() || !g.pictures.draft.borrow().is_empty();
        if g.summarizing() || attaching || (!deleting && !state.draft.text.is_empty()) {
            return Err("Finish the current draft or page summary before switching chats.");
        }
    }
    Ok(())
}

fn assign(state: &mut State, link: ChatLink, after: After) {
    let Some(id) = state.projects.selected.as_deref() else { return };
    let mut catalog = state.projects.catalog.clone();
    if catalog.assign(link, id).is_err() {
        state.projects.error = CHANGED.into();
        return;
    }
    save(state, catalog, after);
}

fn add(state: &mut State, take: bool) {
    if let Err(e) = guard(state, false) {
        state.projects.error = e.into();
        return;
    }
    if take && let Some(link) = current(state) {
        return assign(state, link, After::Chat);
    }
    if state.core().is_some() {
        return navigate(state, crate::history::Change::Create);
    }
    let Ok(id) = identity() else {
        state.projects.error = "Could not create a chat ID.".into();
        return;
    };
    let key = format!("project:{id}");
    assign(state, ChatLink::gateway(&key), After::Start(key, take));
}

fn navigate(state: &mut State, change: crate::history::Change) {
    state.projects.navigation = Some(change.clone());
    continue_navigation(state, Some(change));
}

fn continue_navigation(state: &mut State, change: Option<crate::history::Change>) {
    let (Some(core), Some(updates)) = (state.core().cloned(), state.updates.clone()) else { return };
    state.projects.busy = true;
    state.conversations.navigate(&core, &updates, change);
    navigation_error(state);
}

pub(super) fn navigation_error(state: &mut State) {
    if !state.conversations.busy && state.projects.busy && state.projects.navigation.is_some() {
        state.projects.busy = false;
        // A confirmed create may still need a refresh. Retry the original receipt.
        if !state.core().is_some_and(|c| matches!(*c.owner.borrow(), Owner::Navigating(_))) {
            state.projects.navigation = None;
        }
        state.projects.error = state.conversations.error.clone().unwrap_or_else(|| "Could not switch chats.".into());
    }
}

/// A create has no conversation ID until the companion confirms the new scope.
pub(super) fn arrived(state: &mut State, core: &Core, tx: &mut Tx) {
    let Some(change) = state.projects.navigation.take() else { return };
    state.projects.busy = false;
    let scope = &core.scope;
    if matches!(change, crate::history::Change::Create) {
        assign(state, ChatLink::companion(&scope.store, &scope.conversation), After::Chat);
    } else {
        finish(state, tx);
    }
}

fn browser_arrived(state: &mut State, tx: &mut Tx) {
    let draft = state.gateway().and_then(|g| draft::restore(draft_key(&g.key.borrow())));
    if let Some(text) = draft { state.replace_draft(text); }
    finish(state, tx);
}

fn select(state: &mut State, link: Option<&ChatLink>, tx: &mut Tx) {
    if let Err(e) = guard(state, false) {
        state.projects.error = e.into();
        return;
    }
    if link.is_some() && current(state).as_ref() == link { return finish(state, tx); }
    if let Some(ChatLink::Companion { store, conversation }) = link {
        if state.core().is_some_and(|c| &c.scope.store == store) {
            navigate(state, crate::history::Change::Select { conversation: conversation.clone() });
        } else {
            state.projects.error = "Open this chat with its original companion.".into();
        }
        return;
    }
    let (Some(g), Some(u)) = (state.gateway().cloned(), state.updates.clone()) else {
        state.projects.error = "Open this chat in browser mode.".into();
        return;
    };
    let target = link.cloned();
    state.projects.busy = true;
    spawn_local(async move {
        let result = if let Some(ChatLink::Gateway { key }) = target {
            g.open_chat(&key, &u).await
        } else {
            g.leave_chat(&u).await
        };
        update(move |s, tx| match result {
            Ok(()) => browser_arrived(s, tx),
            Err(e) => s.projects.error = e.to_string(),
        });
    });
}

fn insert_brief(state: &mut State, _: &mut Tx) {
    let Some(project) = state.projects.selected() else { return };
    insert(state, project.brief.clone());
}

fn insert(state: &mut State, content: String) {
    if !idle(state) || state.projects.busy || state.draft.preedit.is_some() || !files::member(state) { return; }
    let (suffix, clipped) = crate::prompt_suffix(&state.draft.text, content);
    if clipped {
        state.projects.error = "This text won’t fit. Shorten it or make room in the prompt.".into();
        return;
    }
    edit_prompt(state, async move {
        move |s: &mut State, tx: &mut Tx| {
            s.append_suffix(suffix);
            finish(s, tx);
        }
    });
}

// Prepare pictures before taking the writer lock. Hold it from the catalog read until
// Rune applies the edit, so another panel cannot revoke membership in between.
fn edit_prompt<F>(state: &mut State, prepare: impl Future<Output = F> + 'static)
where F: FnOnce(&mut State, &mut Tx) + Send + 'static {
    let target = current(state);
    let previous = state.projects.raw.clone();
    let version = state.draft_version;
    state.projects.busy = true;
    state.projects.error.clear();
    spawn_local(async move {
        let edit = prepare.await;
        let result = gateway::locked(async move {
            if stored().await? != previous { return Ok(false); }
            apply_edit(move |s, tx| {
                s.projects.busy = false;
                if current(s) != target || !files::member(s) || !idle(s) || s.draft_version != version
                    || s.draft.preedit.is_some() || s.gateway().and_then(|g| g.generation()) != s.projects.generation {
                    s.projects.error = "The chat or project changed. Open Projects again.".into();
                } else {
                    edit(s, tx);
                }
            }).await?;
            Ok(true)
        }).await;
        let message = match result {
            Ok(true) => return,
            Ok(false) => CHANGED,
            Err(_) => "Could not verify the project. Try again.",
        };
        update(move |s, _| s.projects.error = message.into());
    });
}

fn field(state: &State, name: bool) -> El {
    let (key, label, edit, height) = if name {
        ("project-name", "Project name", &state.projects.name, d::TARGET)
    } else {
        ("project-brief", "Brief", &state.projects.brief, 110.0)
    };
    let input = rows::input(state, key, edit, height, move |s| {
        if name { &mut s.projects.name } else { &mut s.projects.brief }
    });
    rows::field(state, label, input, height, None, None)
}

pub(super) fn view(state: &State) -> El {
    let (p, font) = (state.preferences.palette(), state.preferences.typography());
    let panel = &state.projects;
    let button = |title: &str, key: &str, action: fn(&mut State, &mut Tx)| {
        if matches!(key, "project-delete" | "project-confirm" | "chat-confirm") {
            return rows::danger(state, key, title, true, action).self_start();
        }
        let primary = matches!(key, "project-save" | "project-start" | "project-new" | "project-retry" | "export-choose");
        rows::action(state, key, title, primary, true, Cue::Page, action).self_start()
    };
    let mut body = col().w_full().gap(12.0);
    if let Some(files::Export::Verified(name)) = &panel.export {
        body = body.child(rows::status(state, format!("Saved and verified {name}"), false));
    }
    if !panel.error.is_empty() {
        body = body.child(font.text(&panel.error).wrap().role("alert").color(p.red));
    }
    if panel.busy {
        body = body.child(font.text("Working…").role("status"));
    } else if let Some(ask) = &panel.deleting_chat {
        let title = format!("Delete Chat {}?", ask.number);
        let detail = rows::hint(state, "This removes its draft, pictures, file links, collected rows and usage counts. Original files and recovery copies stay.");
        body = body.child(rows::group(state, &title, 2, detail.role("alert")))
            .child(rows::actions(button("Cancel", "chat-keep", keep_chat), button("Delete", "chat-confirm", delete_chat)));
    } else if let Some(files::Export::Ready { name, .. }) = &panel.export {
        body = body.child(font.text(name).wrap_anywhere().role("heading"))
            .child(font.text("Use a new name. Choosing an existing file can erase its contents.").wrap().role("alert"))
            .child(button("Choose destination", "export-choose", files::choose_destination))
            .child(button("Cancel", "export-cancel", files::cancel_export));
    } else if let Some(files) = &panel.files {
        body = body.child(files.view(state));
    } else if panel.navigation.is_some() {
        body = body.child(button("Retry opening chat", "project-retry", |s, _| continue_navigation(s, None)));
    } else if panel.editing {
        body = body.child(field(state, true)).child(field(state, false))
            .child(row().gap(8.0)
                .child(button("Save project", "project-save", save_project))
                .child(button("Cancel", "project-cancel", |s, tx| {
                    s.projects.editing = false;
                    s.projects.error.clear();
                    tx.focus(if s.projects.selected.is_some() { "project-edit" } else { "project-new" });
                })));
    } else if panel.loaded {
        let active = current(state);
        if let Some(project) = panel.selected() {
            let member = active.as_ref().and_then(|a| panel.catalog.chat(a)).and_then(|c| c.project.as_ref());
            body = body.child(row().w_full().justify_between()
                .child(button("All projects", "projects-list", |s, tx| { s.projects.show(None); tx.focus("project-new"); }))
                .child(button("Edit project", "project-edit", |s, tx| s.projects.edit(tx))))
                .child(font.text(&project.name).font(d::title(font)).wrap_anywhere().role("heading"));
            if !project.brief.is_empty() {
                body = body.child(font.text(&project.brief).font(d::label(font)).color(p.ink_2).wrap_anywhere());
                if member == panel.selected.as_ref() {
                    body = body.child(button("Add brief to current prompt", "project-insert", insert_brief));
                }
            }
            body = body.child(row().w_full().items_center().gap(d::INSET).flex_wrap()
                .child(button("New chat in project", "project-start", |s, _| add(s, false)))
                .child(button("Project files", "project-files", files::open)));
            if member != panel.selected.as_ref() {
                let label = if member.is_some() { "Move current chat here" } else { "Add current chat" };
                body = body.child(button(label, "project-add", |s, _| add(s, true)));
            }
        } else {
            body = body.child(button("New project", "project-new", |s, tx| s.projects.edit(tx)));
            let mut projects: Vec<_> = panel.catalog.projects.iter().collect();
            projects.sort_by_key(|(_, project)| project.name.as_str());
            for (id, project) in projects {
                let id = id.clone();
                body = body.child(conversations::chat_row(p, font, &project.name, None, format!("project-{id}"), true, move |s, tx| {
                    s.projects.show(Some(id.clone()));
                    tx.focus("project-start");
                }));
            }
        }
        let mut chats: Vec<_> = panel.catalog.chats.iter().filter(|c| c.project == panel.selected).collect();
        if !chats.is_empty() {
            let heading = if panel.selected.is_some() { chat_labels::chats() } else { "Chats outside projects" };
            body = body.child(font.text(heading).font(d::group(font)).pt(d::PAD).role("heading"));
        }
        chats.sort_unstable_by_key(|chat| chat.number);
        for chat in chats {
            let link = chat.link.clone();
            let mut label = format!("Chat {}", chat.number);
            let current = Some(&link) == active.as_ref();
            if current { label.push_str(" (current)"); }
            let key = format!("project-chat-{}-{}", chat.project.as_deref().unwrap_or_default(), chat.number);
            let open = conversations::chat_row(p, font, &label, None, key, true, move |s, tx| select(s, Some(&link), tx));
            body = body.child(if current && !panel.deleting && matches!(chat.link, ChatLink::Gateway { .. }) {
                conversations::deletable_chat_row(state, open, "project-chat-delete", ask_delete_chat)
            } else { open });
        }
        if in_browser_chat(state) {
            body = body.child(button("Return to page chat", "project-leave", |s, tx| select(s, None, tx)));
        }
        if panel.deleting {
            let message = if panel.selected().is_some_and(|p| !p.files.is_empty()) {
                body = body.child(button("Download all files as ZIP", "project-backup", files::export_all))
                    .child(button("Save and verify ZIP", "project-verify", files::verify_zip));
                "Delete this project, its brief and files? Check your backup first. All chats will stay available."
            } else {
                "Delete this project and its brief? All chats will stay available."
            };
            body = body.child(font.text(message).wrap().role("alert"))
                .child(row().gap(8.0)
                    .child(button("Cancel", "project-keep", |s, tx| { s.projects.deleting = false; tx.focus("project-delete"); }))
                    .child(button("Delete", "project-confirm", delete)));
        } else if panel.selected.is_some() {
            body = body.child(button("Delete project", "project-delete", |s, tx| { s.projects.deleting = true; tx.focus("project-keep"); }));
        }
    }
    let title = if panel.files.is_some() { "Project files" } else { chat_labels::projects() };
    screen(state, title, "projects", body, close)
}
