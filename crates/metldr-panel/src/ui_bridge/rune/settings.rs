use crate::ui_bridge::settings::Family;
use super::*;
use Destination as Target;
use crate::model::{AgentKind, AgentProfile, AgentSettingView, Protocol, ProviderConnectionView, ProviderConnectionState};
use std::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    rc::{Rc, Weak},
};

type WorkFuture = Pin<Box<dyn Future<Output = Result<js_sys::Undefined, FlowError>>>>;

struct ProviderDraft {
    protocol: Protocol,
    revision: u64,
    endpoint: TextEdit,
    model: TextEdit,
    key: TextEdit,
    /// Chat Completions only.
    keyless: bool,
    timeout: TextEdit,
    dirty: bool,
    version: u64,
}

struct AgentDraft {
    agent: AgentKind,
    revision: u64,
    executable: TextEdit,
    workspace: TextEdit,
    session_dir: TextEdit,
    provider: TextEdit,
    model: TextEdit,
    offline: bool,
    dirty: bool,
    version: u64,
}

struct Completed {
    target: Target,
    version: u64,
    success: bool,
}

pub(super) struct Settings {
    owner: Weak<Core>,
    flow: Option<FlowClient>,
    providers: Vec<ProviderDraft>,
    agents: Vec<AgentDraft>,
    completed: Rc<RefCell<Option<Completed>>>,
    message: Option<&'static str>,
    pending: Option<(Target, bool)>,
    message_for: Option<Target>,
}

const PRESET_TRIGGER: &str = "settings-preset-trigger";

/// The Chat Completions preset whose endpoint `draft` holds now.
fn chosen_preset(draft: &ProviderDraft) -> Option<usize> {
    metldr_core::gateway::chat_routes().position(|route| route.endpoint() == draft.endpoint.text)
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            owner: Weak::new(),
            flow: None,
            providers: Protocol::KEYED
                .into_iter()
                .map(|protocol| ProviderDraft {
                    protocol,
                    revision: 0,
                    endpoint: TextEdit::default(),
                    model: TextEdit::default(),
                    key: TextEdit::default().secure(),
                    keyless: false,
                    timeout: TextEdit::default(),
                    dirty: false,
                    version: 0,
                })
                .collect(),
            agents: AgentKind::ALL
                .into_iter()
                .map(|agent| AgentDraft {
                    agent,
                    revision: 0,
                    executable: TextEdit::default(),
                    workspace: TextEdit::default(),
                    session_dir: TextEdit::default(),
                    provider: TextEdit::default(),
                    model: TextEdit::default(),
                    offline: false,
                    dirty: false,
                    version: 0,
                })
                .collect(),
            completed: Rc::new(RefCell::new(None)),
            message: None,
            pending: None,
            message_for: None,
        }
    }
}

impl Settings {
    /// Call from the shared poll after accepting page updates.
    pub(super) fn sync(&mut self, core: &Rc<Core>) -> Option<Target> {
        if self.owner.as_ptr() != Rc::as_ptr(core) {
            *self = Self::default();
            self.owner = Rc::downgrade(core);
        }
        let flow = core.page.flow.borrow().clone();
        if core.page.invalidated.get()
            || !flow.is_connected()
            || self
                .flow
                .as_ref()
                .is_none_or(|previous| !flow.same_connection(previous))
        {
            self.clear_keys();
        }
        self.flow = Some(flow);
        let mut removed = None;
        let completed = self.completed.borrow_mut().take();
        if let Some(completed) = completed {
            let target = completed.target;
            if completed.success && target != target.parent() && self.pending == Some((target, false)) {
                removed = Some(target);
            }
            self.pending = None;
            self.message_for = Some(completed.target);
            self.message = (!completed.success).then_some("Couldn’t update settings. Refresh before trying again.");
            if completed.success {
                match completed.target {
                    Target::Provider(i) if self.providers[i].version == completed.version => self.providers[i].dirty = false,
                    Target::Agent(i) if self.agents[i].version == completed.version => self.agents[i].dirty = false,
                    _ => {}
                }
            }
        }
        let view = core.page.view.borrow();
        for draft in &mut self.providers {
            if !draft.dirty
                && let Some(row) = view
                    .provider_settings
                    .connections
                    .iter()
                    .find(|row| row.protocol == draft.protocol)
            {
                draft.revision = row.revision;
                // A decision connection not yet set up starts at its service and model.
                let decision = metldr_core::gateway::decision_route(draft.protocol)
                    .filter(|_| row.endpoint.is_none());
                let endpoint = decision.map(|route| route.endpoint());
                let model = decision.map(|_| metldr_core::gateway::DECISION_MODEL);
                let endpoint = row.endpoint.as_deref().or(endpoint.as_deref()).unwrap_or("");
                replace_if_changed(&mut draft.endpoint, endpoint);
                replace_if_changed(&mut draft.model, row.model.as_deref().or(model).unwrap_or(""));
                draft.keyless = row.keyless;
                replace_if_changed(
                    &mut draft.timeout,
                    &row.timeout_secs
                        .map(|secs| secs.to_string())
                        .unwrap_or_default(),
                );
            }
        }
        for draft in &mut self.agents {
            if !draft.dirty
                && let Some(row) = view
                    .agent_settings
                    .agents
                    .iter()
                    .find(|row| row.agent == draft.agent)
            {
                draft.revision = row.revision;
                draft.load(row.profile.as_ref());
            }
        }
        removed
    }

    pub(super) fn clear_keys(&mut self) {
        for (i, draft) in self.providers.iter_mut().enumerate() {
            if !draft.key.text.is_empty() || draft.key.preedit.is_some() {
                draft.dirty = false;
                draft.version = draft.version.wrapping_add(1);
                draft.endpoint.clear();
                draft.model.clear();
                draft.timeout.clear();
                draft.keyless = false;
                if self.message_for == Some(Target::Provider(i)) { self.message = None; }
            }
            draft.key.clear();
        }
    }

    fn launch(
        &mut self,
        target: Target,
        version: u64,
        save: bool,
        work: Result<WorkFuture, FlowError>,
        updates: &Rc<Updates>,
    ) {
        self.message_for = Some(target);
        match work {
            Ok(work) => {
                self.pending = Some((target, save));
                self.message = None;
                let completed = Rc::downgrade(&self.completed);
                let updates = Rc::downgrade(updates);
                spawn_local(async move {
                    let success = work.await.is_ok();
                    if let Some(completed) = completed.upgrade() {
                        *completed.borrow_mut() = Some(Completed {
                            target,
                            version,
                            success,
                        });
                    }
                    if let Some(updates) = updates.upgrade() {
                        updates.changed();
                    }
                });
            }
            Err(_) => {
                self.message = Some("Settings changed or are busy. Refresh and try again.")
            }
        }
    }

    fn provider_action(state: &mut State, index: usize, expected_version: u64, save: bool, tx: &mut Tx) {
        state.settings.message_for = Some(Target::Provider(index));
        let (Some(core), Some(updates)) = (state.core().cloned(), state.updates.clone()) else {
            return;
        };
        let Some(draft) = state.settings.providers.get_mut(index) else {
            return;
        };
        if draft.version != expected_version {
            return;
        }
        if save
            && [&draft.endpoint, &draft.model, &draft.key, &draft.timeout]
                .iter()
                .any(|edit| edit.preedit.is_some())
        {
            draft.key.clear();
            state.settings.message = Some("Finish composing text before saving.");
            return;
        }
        let chat = draft.protocol == Protocol::ChatCompletions;
        let timeout = match draft.timeout.text.trim() {
            "" => None,
            text => match text.parse::<u16>() {
                Ok(secs) if chat && crate::model::PROVIDER_TIMEOUT_SECS.contains(&secs) => {
                    Some(secs)
                }
                _ if save => {
                    draft.key.clear();
                    state.settings.message = Some(TIMEOUT_ERROR);
                    tx.focus(format!("settings-provider-{index}-Response timeout (seconds)"));
                    return;
                }
                _ => None,
            },
        };
        let row = core
            .page
            .view
            .borrow()
            .provider_settings
            .connections
            .iter()
            .find(|row| row.protocol == draft.protocol && row.revision == draft.revision)
            .cloned();
        if save && !draft.keyless && draft.key.text.trim().is_empty() && !saved_key(row.as_ref(), draft) {
            draft.key.clear();
            state.settings.message = Some(KEY_ERROR);
            tx.focus(format!("settings-provider-{index}-API key"));
            return;
        }
        // Send the timeout only when it changed, so an older companion still accepts other saves.
        let saved_timeout = row.as_ref().and_then(|row| row.timeout_secs);
        let timeout = match (timeout, saved_timeout) {
            (requested, saved) if requested == saved => None,
            (None, Some(_)) => Some(0),
            (requested, _) => requested,
        };
        let key = if save && row.is_some() && chat && draft.keyless {
            crate::model::ProviderKey::None
        } else if save && row.is_some() && !draft.key.text.is_empty() {
            crate::model::ProviderKey::Replace(std::mem::take(&mut draft.key.text))
        } else {
            crate::model::ProviderKey::Keep
        };
        draft.key.clear();
        let version = draft.version;
        let work: Result<WorkFuture, FlowError> = match row {
            Some(row) => {
                let connection = UiProviderConnection::new(Rc::clone(&core.page), row);
                if save {
                    connection
                        .save_work(
                            draft.endpoint.text.clone(),
                            draft.model.text.clone(),
                            key,
                            timeout,
                        )
                        .map(|work| Box::pin(work) as WorkFuture)
                } else {
                    connection
                        .remove_work()
                        .map(|work| Box::pin(work) as WorkFuture)
                }
            }
            None => Err(FlowError::HistoryStale),
        };
        state
            .settings
            .launch(Target::Provider(index), version, save, work, &updates);
    }

    /// Fills the Chat Completions endpoint from a known provider; the user still saves.
    fn chat_preset(state: &mut State, index: usize, expected_version: u64, preset: usize) {
        if !editable(state) { return; }
        let (Some(draft), Some(route)) = (
            state.settings.providers.get_mut(index),
            metldr_core::gateway::chat_routes().nth(preset),
        ) else {
            return;
        };
        if draft.version != expected_version {
            return;
        }
        replace_if_changed(&mut draft.endpoint, &route.endpoint());
        state.settings.message = None;
        draft.keyless = route.keyless();
        draft.key.clear();
        draft.dirty = true;
        draft.version = draft.version.wrapping_add(1);
    }

    /// Fills the executable with the one the companion found; the user still saves.
    fn use_found(state: &mut State, index: usize, expected_version: u64, path: &str) {
        if !editable(state) { return; }
        let Some(draft) = state.settings.agents.get_mut(index) else {
            return;
        };
        if draft.version != expected_version {
            return;
        }
        replace_if_changed(&mut draft.executable, path);
        draft.dirty = true;
        draft.version = draft.version.wrapping_add(1);
    }

    fn agent_action(state: &mut State, index: usize, expected_version: u64, save: bool) {
        state.settings.message_for = Some(Target::Agent(index));
        let (Some(core), Some(updates)) = (state.core().cloned(), state.updates.clone()) else {
            return;
        };
        let Some(draft) = state.settings.agents.get(index) else {
            return;
        };
        if draft.version != expected_version {
            return;
        }
        if save
            && [
                &draft.executable,
                &draft.workspace,
                &draft.session_dir,
                &draft.provider,
                &draft.model,
            ]
            .iter()
            .any(|edit| edit.preedit.is_some())
        {
            state.settings.message = Some("Finish composing text before saving.");
            return;
        }
        let row = core
            .page
            .view
            .borrow()
            .agent_settings
            .agents
            .iter()
            .find(|row| row.agent == draft.agent && row.revision == draft.revision)
            .cloned();
        let version = draft.version;
        let work: Result<WorkFuture, FlowError> = match row {
            Some(row) => {
                let configuration = UiAgentConfiguration::new(Rc::clone(&core.page), row);
                if save {
                    configuration
                        .save_work(draft.profile())
                        .map(|work| Box::pin(work) as WorkFuture)
                } else {
                    configuration
                        .remove_work()
                        .map(|work| Box::pin(work) as WorkFuture)
                }
            }
            None => Err(FlowError::HistoryStale),
        };
        state
            .settings
            .launch(Target::Agent(index), version, save, work, &updates);
    }

    fn refresh(state: &mut State, family: Family) {
        let (Some(core), Some(updates)) = (state.core().cloned(), state.updates.clone()) else {
            return;
        };
        let work: Result<WorkFuture, FlowError> = match family {
            Family::Providers => {
                UiProviderSettings::new(Rc::clone(&core.page))
                    .refresh_work()
                    .map(|work| Box::pin(work) as WorkFuture)
            }
            Family::Agents => {
                UiAgentSettings::new(Rc::clone(&core.page))
                    .refresh_work()
                    .map(|work| Box::pin(work) as WorkFuture)
            }
        };
        let target = if family == Family::Providers { Target::Providers } else { Target::Agents };
        state.settings.launch(target, 0, false, work, &updates);
    }
}

impl AgentDraft {
    fn load(&mut self, profile: Option<&AgentProfile>) {
        let (executable, workspace, session_dir, provider, model, offline) = match profile {
            Some(
                AgentProfile::Codex {
                    executable,
                    workspace,
                }
                | AgentProfile::Opencode {
                    executable,
                    workspace,
                }
                | AgentProfile::Claude {
                    executable,
                    workspace,
                },
            ) => (executable.as_str(), workspace.as_str(), "", "", "", false),
            Some(AgentProfile::Pi {
                executable,
                workspace,
                session_dir,
                provider,
                model,
                offline,
            }) => (
                executable.as_str(),
                workspace.as_str(),
                session_dir.as_str(),
                provider.as_str(),
                model.as_str(),
                *offline,
            ),
            None => ("", "", "", "", "", false),
        };
        replace_if_changed(&mut self.executable, executable);
        replace_if_changed(&mut self.workspace, workspace);
        replace_if_changed(&mut self.session_dir, session_dir);
        replace_if_changed(&mut self.provider, provider);
        replace_if_changed(&mut self.model, model);
        self.offline = offline;
    }
    fn profile(&self) -> AgentProfile {
        match self.agent {
            AgentKind::Codex => AgentProfile::Codex {
                executable: self.executable.text.clone(),
                workspace: self.workspace.text.clone(),
            },
            AgentKind::Opencode => AgentProfile::Opencode {
                executable: self.executable.text.clone(),
                workspace: self.workspace.text.clone(),
            },
            AgentKind::Claude => AgentProfile::Claude {
                executable: self.executable.text.clone(),
                workspace: self.workspace.text.clone(),
            },
            AgentKind::Pi => AgentProfile::Pi {
                executable: self.executable.text.clone(),
                workspace: self.workspace.text.clone(),
                session_dir: self.session_dir.text.clone(),
                provider: self.provider.text.clone(),
                model: self.model.text.clone(),
                offline: self.offline,
            },
        }
    }
}

fn replace_if_changed(edit: &mut TextEdit, value: &str) {
    if edit.text != value {
        edit.replace_text(value);
    }
}

const TIMEOUT_ERROR: &str = "Enter a whole number from 5 to 600.";
const KEY_ERROR: &str = "Enter an API key.";

fn saved_key(row: Option<&ProviderConnectionView>, draft: &ProviderDraft) -> bool {
    row.is_some_and(|r| !r.keyless && r.state == ProviderConnectionState::Ready
        && r.endpoint.as_deref() == Some(draft.endpoint.text.trim()))
}

impl Settings {
    pub(super) fn view(&self, s: &State, page: Destination, wide: bool, popup: &mut Option<El>) -> El {
        let Some(core) = s.core() else { return rows::status(s, "Refresh to reconnect, or reload the panel.", true); };
        let session = &core.page;
        let connected = session.flow.borrow().is_connected();
        let enabled = connected && session.controls_ready() && !session.settings_blocked();
        let view = session.view.borrow();
        let providers = &view.provider_settings;
        let agents = &view.agent_settings;
        let provider = |i: usize| providers.connections.iter().find(|r| r.protocol == self.providers[i].protocol);
        let agent = |i: usize| agents.agents.iter().find(|r| r.agent == self.agents[i].agent);
        let is_provider = page.parent() == Target::Providers;
        let family = if is_provider { Family::Providers } else { Family::Agents };
        let mut out = col().w_full().gap(d::FIELD_GAP);
        let refresh = || {
            let refreshing = self.pending == Some((page, false));
            let label = if refreshing { "Refreshing…" } else if is_provider { "Refresh providers" } else { "Refresh agents" };
            let key = if is_provider { "settings-provider-refresh" } else { "settings-agent-refresh" };
            let allowed = session.controls_ready() && session.settings.borrow().can_refresh(family);
            let button = row().key(key).label(label).min_h(d::TARGET).items_center().child(rows::hint(s, label));
            rows::pending(rows::button(s, button, allowed, Cue::Press, move |s, _| Self::refresh(s, family)), refreshing).self_start()
        };
        if !connected { out = out.child(rows::status(s, "Refresh to reconnect, or reload the panel.", true)); }
        if session.settings.borrow().uncertain(family) {
            let error = if is_provider { "Couldn’t confirm the last provider change. Refresh before trying again." }
                else { "Couldn’t confirm the last agent change. Refresh before trying again." };
            out = out.child(rows::status(s, error, true));
        }
        if is_provider {
            if providers.cleanup_pending { out = out.child(rows::status(s, "A provider is waiting for removal.", false)); }
            out = out.children(providers.notice.as_ref().map(|text| rows::status(s, text, false)));
        }
        if let Some(msg) = self.error(page).filter(|m| !matches!(*m, KEY_ERROR | TIMEOUT_ERROR)) {
            out = out.child(rows::status(s, msg, true));
        }
        match page {
            Target::Providers => out.child(rows::list(s, (0..self.providers.len()).map(|i| {
                let row = provider(i);
                let status = row.map_or("Loading…", |r| r.state.label());
                let item = Target::Provider(i).row(s, None, status);
                match row.and_then(|r| r.model.as_deref()) {
                    Some(model) => col().w_full().child(item).child(rows::hint(s, model).pb(d::PAD)),
                    None => item,
                }
            }))).child(refresh()),
            Target::Agents => {
                out = out.child(rows::list(s, (0..self.agents.len()).map(|i|
                    Target::Agent(i).row(s, None, agent(i).map_or("Loading…", |r| r.state.label()))))).child(refresh());
                if !agents.apps.is_empty() {
                    let apps = rows::list(s, agents.apps.iter().map(|app| {
                        let status = match (&app.config, app.local_config) {
                            (Some(path), _) => format!("Config at {path}"),
                            (None, true) => "Not found".into(),
                            (None, false) => "Add metldr in the app’s settings.".into(),
                        };
                        let t = s.preferences.typography();
                        col().w_full().py(d::PAD).child(t.text(&app.label).font(d::label(t)).wrap_anywhere()).child(rows::hint(s, status))
                    }));
                    out = out.child(rows::group(s, "Desktop apps", if wide { 3 } else { 2 }, apps).key("settings-desktop-apps"));
                }
                out
            }
            Target::Provider(i) => out.child(self.provider(s, i, provider(i), enabled, popup)),
            Target::Agent(i) => out.child(self.agent(s, i, agent(i), enabled)),
            _ => unreachable!(),
        }
    }

    fn error(&self, page: Target) -> Option<&'static str> {
        self.message.filter(|_| self.message_for == Some(page))
    }

    fn provider(&self, s: &State, i: usize, saved: Option<&ProviderConnectionView>, enabled: bool, popup: &mut Option<El>) -> El {
        let draft = &self.providers[i];
        let page = Target::Provider(i);
        let enabled = enabled && saved.is_some();
        let version = draft.version;
        let chat = draft.protocol == Protocol::ChatCompletions;
        let mut fields = col().w_full().gap(d::FIELD_GAP)
            .children(saved.is_none_or(|r| r.state != ProviderConnectionState::Unmanaged)
                .then(|| rows::status(s, saved.map_or("Loading…", |r| r.state.label()), false)));
        if chat {
            thread_local! {
                static ROUTES: Rc<[metldr_ui::select::Item]> = metldr_core::gateway::chat_routes()
                    .enumerate().map(|(n, route)| metldr_ui::select::Item {
                        key: format!("settings-preset-{n}"), label: route.name.into(), disabled: false,
                    }).collect();
            }
            fields = fields.child(rows::select(s, popup, PRESET_TRIGGER, "Endpoint preset", ROUTES.with(Rc::clone),
                chosen_preset(draft), enabled, move |s, n, _| Self::chat_preset(s, i, version, n)));
        }
        let field = |label: &'static str, get: fn(&mut ProviderDraft) -> &mut TextEdit, edit: &TextEdit| {
            let timeout = label == "Timeout in seconds";
            let key = if timeout { "Response timeout (seconds)" } else { label };
            let mut control = rows::input(s, format!("settings-provider-{i}-{key}"), edit, d::TARGET,
                move |s| get(&mut s.settings.providers[i])).disabled(!enabled).on_input_change(move |s: &mut State, _| {
                    let draft = &mut s.settings.providers[i];
                    draft.dirty = true;
                    draft.version = draft.version.wrapping_add(1);
                    s.settings.message = None;
                });
            let error = if timeout {
                control = control.placeholder("45", s.preferences.palette().ink_2);
                self.error(page).filter(|e| *e == TIMEOUT_ERROR)
            } else if edit.is_secure() {
                if saved_key(saved, draft) { control = control.description("Leave blank to keep the saved key."); }
                self.error(page).filter(|e| *e == KEY_ERROR)
            } else { None };
            rows::field(s, label, control, if timeout { d::NUMBER } else { d::TARGET }, None, error)
        };
        fields = fields.child(field("Endpoint", |d| &mut d.endpoint, &draft.endpoint))
            .child(field("Model", |d| &mut d.model, &draft.model));
        if chat {
            fields = fields.child(rows::switch(s, format!("settings-provider-{i}-keyless"), "No API key", draft.keyless,
                enabled, move |s, on, _| {
                    if !editable(s) || s.settings.providers[i].version != version { return; }
                    s.sound(Cue::Press);
                    let draft = &mut s.settings.providers[i];
                    draft.keyless = on;
                    draft.key.clear();
                    draft.dirty = true;
                    draft.version = draft.version.wrapping_add(1);
                    s.settings.message = None;
                }));
        }
        if !chat || !draft.keyless {
            let key = field("API key", |d| &mut d.key, &draft.key);
            fields = fields.child(col().w_full().gap(d::HINT).child(key)
                .children(saved_key(saved, draft).then(|| rows::hint(s, "Leave blank to keep the saved key."))));
        }
        if chat { fields = fields.child(field("Timeout in seconds", |d| &mut d.timeout, &draft.timeout)); }
        let revision = saved.map(|r| r.revision);
        if let Some(r) = saved.filter(|r| draft.dirty && r.revision != draft.revision) {
            let values = format!("Endpoint: {}\nModel: {}", r.endpoint.as_deref().unwrap_or("None"), r.model.as_deref().unwrap_or("None"));
            fields = fields.child(self.review(s, page, enabled, version, r.revision, values));
        }
        let conflict = draft.dirty && revision != Some(draft.revision);
        fields.child(self.commands(s, page, version, revision, enabled, conflict, saved.is_some_and(|r| r.endpoint.is_some())))
    }

    fn agent(&self, s: &State, i: usize, saved: Option<&AgentSettingView>, enabled: bool) -> El {
        let draft = &self.agents[i];
        let page = Target::Agent(i);
        let version = draft.version;
        let enabled = enabled && saved.is_some();
        let mut fields = col().w_full().gap(d::FIELD_GAP)
            .children(saved.is_none_or(|r| r.state != crate::model::AgentSettingState::Unmanaged)
                .then(|| rows::status(s, saved.map_or("Loading…", |r| r.state.label()), false)));
        if let Some(r) = saved {
            if let Some(path) = &r.found {
                fields = fields.child(rows::hint(s, format!("Found at {path}")));
                if &draft.executable.text != path {
                    let path = path.clone();
                    fields = fields.child(rows::action(s, format!("settings-agent-{i}-found"), "Use this path", false,
                        enabled, Cue::Press, move |s, _| Self::use_found(s, i, version, &path)).self_start());
                }
            } else { fields = fields.child(rows::hint(s, "Not found on this computer")); }
        }
        let field = |label: &'static str, get: fn(&mut AgentDraft) -> &mut TextEdit, edit: &TextEdit| {
            let input = rows::input(s, format!("settings-agent-{i}-{label}"), edit, d::TARGET,
                move |s| get(&mut s.settings.agents[i])).disabled(!enabled).on_input_change(move |s: &mut State, _| {
                    let draft = &mut s.settings.agents[i];
                    draft.dirty = true;
                    draft.version = draft.version.wrapping_add(1);
                });
            rows::field(s, label, input, d::TARGET, None, None)
        };
        fields = fields.child(field("Executable", |d| &mut d.executable, &draft.executable))
            .child(field("Workspace", |d| &mut d.workspace, &draft.workspace));
        if draft.agent == AgentKind::Pi {
            fields = fields.child(field("Session directory", |d| &mut d.session_dir, &draft.session_dir))
                .child(field("Provider", |d| &mut d.provider, &draft.provider))
                .child(field("Model", |d| &mut d.model, &draft.model))
                .child(rows::switch(s, format!("settings-agent-{i}-offline"), "Offline", draft.offline,
                    enabled, move |s, on, _| {
                        if !editable(s) || s.settings.agents[i].version != version { return; }
                        s.sound(Cue::Tick);
                        let draft = &mut s.settings.agents[i];
                        draft.offline = on;
                        draft.dirty = true;
                        draft.version = draft.version.wrapping_add(1);
                    }));
        }
        let revision = saved.map(|r| r.revision);
        if let Some(r) = saved.filter(|r| draft.dirty && r.revision != draft.revision) {
            fields = fields.child(self.review(s, page, enabled, version, r.revision, saved_profile(r.profile.as_ref())));
        }
        let conflict = draft.dirty && revision != Some(draft.revision);
        fields.child(self.commands(s, page, version, revision, enabled, conflict, saved.is_some_and(|r| r.profile.is_some())))
    }

    fn review(&self, s: &State, page: Target, enabled: bool, version: u64, revision: u64, values: String) -> El {
        let keep = rows::action(s, format!("{}-keep", page.key()), "Keep my edits", false, enabled,
            Cue::Press, move |s, _| reconcile(s, page, version, Some(revision), true))
            .label(format!("Keep my edits for {}", context(page))).self_start();
        col().w_full().gap(d::HINT).child(rows::status(s, "Saved settings changed.", false))
            .child(rows::hint(s, values)).child(keep)
    }

    #[allow(clippy::too_many_arguments)]
    fn commands(&self, s: &State, page: Target, version: u64, revision: Option<u64>, enabled: bool, conflict: bool, removable: bool) -> El {
        let key = page.key();
        let name = context(page);
        let reset = rows::action(s, format!("{key}-reset"), "Use saved values", false, enabled, Cue::Press,
            move |s, _| reconcile(s, page, version, revision, false)).label(format!("Use saved values for {name}"));
        let saving = self.pending == Some((page, true));
        let save = rows::pending(rows::action(s, format!("{key}-save"), if saving { "Saving…" } else { "Save" },
            true, enabled && !conflict, Cue::Pulse, move |s, tx| submit(s, page, version, revision, true, tx))
            .label(format!("Save {name}")), saving);
        let mut out = col().w_full().gap(d::GROUP).child(rows::actions(reset, save));
        if removable {
            let key = format!("{key}-remove");
            let removing = self.pending == Some((page, false));
            let thing = if matches!(page, Target::Provider(_)) { "connection" } else { "profile" };
            let label = if removing { "Removing…".into() } else { format!("Remove {thing}") };
            let remove = rows::pending(rows::danger(s, key.clone(), &label, enabled && !conflict, move |s, _| {
                s.confirm = Some(rows::Confirm {
                    key: key.clone(), title: format!("Remove the {} {thing}?", page.title()), detail: None, verb: "Remove",
                    run: Box::new(move |s, tx| submit(s, page, version, revision, false, tx)),
                });
            }).label(format!("Remove {name}")), removing).has_popup("dialog");
            out = out.child(remove);
        }
        out
    }
}

fn context(page: Target) -> String {
    let kind = if matches!(page, Target::Provider(_)) { "provider connection" } else { "profile" };
    format!("{} {kind}", page.title())
}

fn editable(s: &State) -> bool {
    s.core().is_some_and(|core| core.page.controls_ready() && !core.page.settings_blocked())
}

/// A confirmation can stay open across a refresh. Only act on the row the reader saw.
fn current(s: &State, page: Target, version: u64, revision: Option<u64>) -> bool {
    let Some(core) = s.core().filter(|_| editable(s)) else { return false };
    let view = core.page.view.borrow();
    match page {
        Target::Provider(i) => {
            let d = &s.settings.providers[i];
            d.version == version && view.provider_settings.connections.iter().any(|r| r.protocol == d.protocol && Some(r.revision) == revision)
        }
        Target::Agent(i) => {
            let d = &s.settings.agents[i];
            d.version == version && view.agent_settings.agents.iter().any(|r| r.agent == d.agent && Some(r.revision) == revision)
        }
        _ => false,
    }
}

fn submit(s: &mut State, page: Target, version: u64, revision: Option<u64>, save: bool, tx: &mut Tx) {
    if !save { tx.focus("settings-up"); }
    if !current(s, page, version, revision) {
        s.settings.clear_keys();
        s.settings.message_for = Some(page);
        s.settings.message = Some("Settings changed or are busy. Refresh and try again.");
        return;
    }
    match page {
        Target::Provider(i) => Settings::provider_action(s, i, version, save, tx),
        Target::Agent(i) => Settings::agent_action(s, i, version, save),
        _ => {}
    }
}

fn reconcile(s: &mut State, page: Target, version: u64, revision: Option<u64>, keep: bool) {
    if !current(s, page, version, revision) { return; }
    let Some(revision) = revision else { return; };
    match page {
        Target::Provider(i) => {
            let d = &mut s.settings.providers[i];
            if !keep { d.key.clear(); d.dirty = false; }
            d.revision = revision;
            d.version = d.version.wrapping_add(1);
        }
        Target::Agent(i) => {
            let d = &mut s.settings.agents[i];
            if !keep { d.dirty = false; }
            d.revision = revision;
            d.version = d.version.wrapping_add(1);
        }
        _ => return,
    }
    s.settings.message = None;
    if let Some(core) = s.core().cloned() { s.settings.sync(&core); }
}

fn saved_profile(profile: Option<&AgentProfile>) -> String {
    let Some(profile) = profile else { return "No saved profile.".into(); };
    let (exe, dir) = match profile {
        AgentProfile::Pi { executable, workspace, .. } | AgentProfile::Claude { executable, workspace }
        | AgentProfile::Opencode { executable, workspace } | AgentProfile::Codex { executable, workspace } => (executable, workspace),
    };
    fn value(text: &str) -> &str { if text.is_empty() { "None" } else { text } }
    let mut text = format!("Executable: {}\nWorkspace: {}", value(exe), value(dir));
    if let AgentProfile::Pi { session_dir, provider, model, offline, .. } = profile {
        text.push_str(&format!("\nSession directory: {}\nProvider: {}\nModel: {}\nOffline: {}",
            value(session_dir), value(provider), value(model), if *offline { "On" } else { "Off" }));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::rune::{Env, Key, KeyEvent, Runtime};

    #[test]
    fn back_returns_to_the_destination_row() {
        let mut state = State::default();
        state.session = Session::Failed;
        let mut rt = Runtime::new(state, settings_view, (195.0, 820.0), Env::default());
        rt.frame(0.0);
        for page in [Target::Summaries, Target::Dictionaries, Target::Prompts, Target::OpenRouter] {
            rt.update(|_, tx| tx.focus(page.key()));
            rt.frame(0.0);
            rt.key(KeyEvent { key: Key::Enter, mods: Default::default() });
            rt.frame(0.0);
            assert!(rt.state.destination == Some(page), "{}", page.title());
            let [x, _, w, _] = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("settings-back")).unwrap().rect;
            assert!(x + w <= 195.0, "{}", page.title());
            rt.key(KeyEvent { key: Key::Enter, mods: Default::default() });
            rt.frame(0.0);
            assert!(rt.elements().iter().any(|el| el.focused && el.key.as_ref() == Some(&page.key())), "{}", page.title());
        }
        rt.update(|s, tx| {
            s.destination = Some(Target::Prompts);
            s.page_tools.prompts.edit(None, Some(prompts::Prompt { name: "brief".into(), text: "unsaved draft".into() }));
            s.settings_back(tx);
            s.page_tools.prompts.edit(None, Some(prompts::Prompt { name: "import".into(), text: "from file".into() }));
            s.settings_back(tx);
        });
        rt.frame(0.0);
        rt.key(KeyEvent { key: Key::Enter, mods: Default::default() });
        rt.frame(0.0);
        assert!(rt.a11y_json().contains("unsaved draft"));
        rt.update(|s, tx| s.page_tools.prompts.leave(tx, true));
        rt.frame(0.0);
        rt.key(KeyEvent { key: Key::Enter, mods: Default::default() });
        rt.frame(0.0);
        assert!(!rt.a11y_json().contains("unsaved draft"));
    }

    #[test]
    fn a_changed_connection_blocks_writes_and_never_exposes_the_key() {
        fn editor(s: &State, _: &mut Cx<State>) -> El {
            let row = ProviderConnectionView { protocol: Protocol::ChatCompletions, revision: 2,
                state: ProviderConnectionState::Ready, endpoint: Some("https://example.org".into()), model: Some("demo".into()),
                keyless: false, timeout_secs: None };
            s.settings.provider(s, 1, Some(&row), true, &mut None)
        }
        let mut s = State::default();
        s.settings.providers[1].endpoint.replace_text("https://new.example.org");
        s.settings.providers[1].key.replace_text("private fixture");
        s.settings.providers[1].dirty = true;
        let mut rt = Runtime::new(s, editor, (390.0, 1200.0), Env::default());
        rt.frame(0.0);
        assert!(!rt.a11y_json().contains("private fixture"));
        for key in ["settings-provider-1-save", "settings-provider-1-remove"] {
            assert!(!rt.elements().iter().find(|el| el.key.as_deref() == Some(key)).unwrap().focusable);
        }
        rt.update(State::close_settings);
        let draft = &rt.state.settings.providers[1];
        assert!(draft.key.text.is_empty() && draft.endpoint.text.is_empty() && !draft.dirty);
    }

    #[test]
    fn companion_editors_show_only_the_selected_form() {
        fn editor(s: &State, _: &mut Cx<State>) -> El {
            match s.destination.unwrap() {
                Target::Provider(i) => s.settings.provider(s, i, None, false, &mut None),
                Target::Agent(i) => s.settings.agent(s, i, None, false),
                _ => unreachable!(),
            }
        }
        for page in (0..Protocol::KEYED.len()).map(Target::Provider).chain((0..AgentKind::ALL.len()).map(Target::Agent)) {
            let mut state = State::default();
            state.destination = Some(page);
            let mut rt = Runtime::new(state, editor, (390.0, 820.0), Env::default());
            rt.frame(0.0);
            let controls = rt.elements();
            let count = |suffix: &str| controls.iter().filter(|e| e.key.as_deref().is_some_and(|k| k.ends_with(suffix))).count();
            assert_eq!(count("-API key"), usize::from(matches!(page, Target::Provider(_))), "{}", page.title());
            assert_eq!(count("-offline"), usize::from(page == Target::Agent(3)), "{}", page.title());
        }
    }
}
