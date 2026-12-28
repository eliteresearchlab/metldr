use crate::Result;
use crate::model::{Command, ConversationAction, Request, Status, Store, valid_request_id};
use crate::store::Disk;
use metldr_conversation::Change;
use serde_json::json;
use std::{
    collections::BTreeMap,
    io,
    sync::{
        Arc,
        atomic::AtomicBool,
        mpsc::{Receiver, SyncSender},
    },
    thread::JoinHandle,
    time::Instant,
};

mod view;

pub(super) fn fatal(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
    error.downcast_ref::<io::Error>().is_some() || crate::history::is_failure(error)
}

/// The owner's answer to a browser worker; awaiting it wakes the worker at once.
pub(super) type OwnerReply<T> = tokio::sync::oneshot::Sender<std::result::Result<T, String>>;

/// A one-time answer channel: a blocking sender or an awaited oneshot.
pub(super) trait Ack<T> {
    fn ack(self, value: std::result::Result<T, String>);
}
impl<T> Ack<T> for SyncSender<std::result::Result<T, String>> {
    fn ack(self, value: std::result::Result<T, String>) {
        let _ = self.send(value);
    }
}
impl<T> Ack<T> for OwnerReply<T> {
    fn ack(self, value: std::result::Result<T, String>) {
        let _ = self.send(value);
    }
}

pub(super) fn acknowledge<T>(ack: impl Ack<T>, result: Result<T>) -> Result<()> {
    match result {
        Ok(value) => {
            ack.ack(Ok(value));
            Ok(())
        }
        Err(error) => {
            ack.ack(Err(error.to_string()));
            if fatal(error.as_ref()) {
                Err(error)
            } else {
                Ok(())
            }
        }
    }
}

pub(super) enum BindingReply {
    Blocking(SyncSender<std::result::Result<bool, String>>),
    Async(OwnerReply<bool>),
}

impl Ack<bool> for BindingReply {
    fn ack(self, value: std::result::Result<bool, String>) {
        match self {
            Self::Blocking(tx) => tx.ack(value),
            Self::Async(tx) => tx.ack(value),
        }
    }
}

pub(super) enum Event {
    CorrectionReady {
        run: String,
        target: crate::native_correction::Target,
    },
    CorrectionDispatch {
        run: String,
        request: String,
        target: crate::native_correction::Target,
        ack: SyncSender<bool>,
    },
    CorrectionFinished {
        run: String,
        request: String,
        outcome: crate::native_correction::Phase,
    },
    CorrectionClosed {
        run: String,
    },
    AppCall(crate::apps::Call),
    Provider(crate::provider_settings::Completion),
    BrowserIo(crate::browser_io::Call),
    Browser(crate::browser_owner::Event),
    BrowserSettings {
        run: String,
        ack: OwnerReply<serde_json::Value>,
    },
    Input(crate::transport::Input),
    Text {
        run: String,
        change: Change,
    },
    Presentation {
        run: String,
        update: crate::presentation::Update,
        ack: SyncSender<std::result::Result<metldr_conversation::ArtifactId, String>>,
    },
    ToolProgress {
        run: String,
        call: crate::tool_report::Call,
    },
    Settled {
        run: String,
        result: std::result::Result<(), String>,
        ledger: Option<metldr_conversation::Ledger>,
    },
    PiUi {
        run: String,
        change: crate::agent::ui::Change,
    },
    CodexInput {
        run: String,
        key: metldr_codex_session::InputId,
        prompt: metldr_codex_session::InputPrompt,
        answer: SyncSender<metldr_codex_session::InputAnswer>,
    },
    CodexInputWithdraw {
        run: String,
        key: metldr_codex_session::InputId,
    },
    NativePermission {
        run: String,
        key: u64,
        details: serde_json::Value,
        ack: std::sync::mpsc::SyncSender<Option<String>>,
    },
    NativePermissionResolved {
        run: String,
        key: u64,
    },
    HarnessBound {
        run: String,
        workflow: String,
        session: String,
        /// The harness's own session id inside the thread, for a harness that has one.
        native: Option<String>,
        /// The model the session opened with, for a harness that reports it.
        selection: Option<crate::harness_model::Selection>,
        /// Whether the selection binds the session (OpenCode) or only the turn (Codex).
        sticky: bool,
        ack: BindingReply,
    },
    HarnessActivity {
        run: String,
        activity: crate::agent_model::Activity,
    },
    HarnessSettled {
        run: String,
        result: crate::agent::Outcome,
        released: bool,
    },
}

/// Collects the streamed deltas for `run` behind `first` until `until`, and those already queued
/// after it, so one owner iteration persists them in one intermediate edit. The first event that
/// is not a delta for `run` is returned unprocessed, so the events keep their order.
pub(super) fn drain_texts(
    rx: &Receiver<Event>,
    run: &str,
    first: Change,
    until: Instant,
) -> (Vec<Change>, Option<Event>) {
    let mut changes = vec![first];
    // A stream faster than the disk still lets the owner answer Stop between batches.
    while changes.len() < 256
        && let Ok(event) = rx.recv_timeout(until.saturating_duration_since(Instant::now()))
    {
        match event {
            Event::Text { run: next, change } if next == run => changes.push(change),
            other => return (changes, Some(other)),
        }
    }
    (changes, None)
}

pub(super) struct PendingPermission {
    pub run: String,
    pub key: u64,
    pub details: serde_json::Value,
    pub ack: std::sync::mpsc::SyncSender<Option<String>>,
}
pub(super) struct Operation {
    pub(super) stop: Arc<AtomicBool>,
    pub(super) worker: JoinHandle<()>,
    pub(super) correction: Option<crate::native_correction::Slot>,
    pub(super) browser_io: Option<Box<crate::browser_io::Slot>>,
}
#[derive(Clone)]
pub(super) struct Subscription {
    pub(super) scope: crate::history::Selection,
    pub(super) run: String,
}

pub(super) struct Owner {
    pub(super) transport: crate::transport::Transport,
    /// Before `disk` and `record_history`, which hold the writer lock: fields drop in this order,
    /// and the next companion may open its app socket as soon as the lock is free.
    pub(super) agent_runtime: crate::agent_settings::Runtime,
    pub(super) disk: Disk,
    pub(super) record_history: crate::history::History,
    pub(super) history_pins: crate::history_io::Pins,
    pub(super) settings: crate::provider_settings::Runtime,
    pub(super) state: Store,
    pub(super) browser_view: BTreeMap<String, crate::browser_action::Action>,
    pub(super) fixture: Option<crate::native::Fixture>,
    pub(super) subscribers: BTreeMap<String, Subscription>,
    pub(super) operations: BTreeMap<String, Operation>,
    pub(super) tx: SyncSender<Event>,
    pub(super) native_permissions: BTreeMap<String, PendingPermission>,
    pub(super) pi_ui: BTreeMap<String, crate::pi_ui::State>,
    pub(super) codex_input: BTreeMap<String, crate::codex_input::State>,
    pub(super) plan_hold: Option<crate::browser_owner::PlanHold>,
    /// Runs whose user stop is already recorded, so a repeated stop needs no second write.
    pub(super) stopping: std::collections::BTreeSet<String>,
    pub(super) browser_approval: Option<crate::browser_owner::PendingApproval>,
    pub(super) browser_route: Option<crate::https_profile::Profile>,
    pub(super) responses_route: Option<crate::https_profile::Profile>,
    pub(super) google_route: Option<crate::https_profile::Profile>,
    pub(super) chat_route: Option<crate::https_profile::Profile>,
}

impl Owner {
    /// An owner with nothing running yet.
    pub(super) fn new(
        transport: crate::transport::Transport,
        disk: Disk,
        state: Store,
        record_history: crate::history::History,
        tx: SyncSender<Event>,
    ) -> Self {
        Self {
            transport,
            disk,
            record_history,
            history_pins: Default::default(),
            settings: Default::default(),
            agent_runtime: Default::default(),
            state,
            browser_view: Default::default(),
            fixture: None,
            subscribers: Default::default(),
            operations: Default::default(),
            tx,
            native_permissions: Default::default(),
            pi_ui: Default::default(),
            codex_input: Default::default(),
            plan_hold: None,
            stopping: Default::default(),
            browser_approval: None,
            browser_route: None,
            responses_route: None,
            google_route: None,
            chat_route: None,
        }
    }

    pub(super) fn emit(&mut self, value: serde_json::Value) -> Result<()> {
        self.transport.emit(value)
    }
    pub(super) fn reply_view(
        &mut self,
        request: Option<&str>,
        kind: &str,
        ended: bool,
    ) -> Result<()> {
        let (history, view) = self.view_parts();
        let (selection, choices) =
            history.current_choices(view.state.view.source.as_ref(), &view.native_fingerprints()?)?;
        let (plan, mode) = history.edit(|edit| {
            Ok((
                edit.plan_view(&selection, view.state)?,
                edit.approval_mode(&selection.conversation)?,
            ))
        })?;
        let reply = view.reply(
            view.state,
            request,
            kind,
            ended,
            view.browser_actions,
            &selection,
            &choices,
            plan,
            mode,
        )?;
        self.emit(reply)
    }
    fn reply_watch(&mut self, request: &str, subscription: &Subscription) -> Result<bool> {
        self.require_conversation(&subscription.scope)?;
        if let Some(run) = self
            .state
            .view
            .runs
            .iter()
            .find(|run| run.id == subscription.run)
        {
            let ended = run.status.terminal();
            self.reply_view(Some(request), "view", ended)?;
            return Ok(ended);
        }
        let (history, view) = self.view_parts();
        let profiles = view.native_fingerprints()?;
        let (reply, ended) = history.edit(|edit| {
            let state = edit.project(&subscription.scope, Some(&subscription.run))?;
            let ended = state
                .view
                .runs
                .iter()
                .find(|run| run.id == subscription.run)
                .ok_or("watched run is absent")?
                .status
                .terminal();
            let runs: Vec<_> = state.view.runs.iter().map(|run| run.id.as_str()).collect();
            let actions = edit.browser_view(&subscription.scope, &runs)?;
            let choices =
                edit.native_choices(&subscription.scope, state.view.source.as_ref(), &profiles)?;
            let plan = edit.plan_view(&subscription.scope, &state)?;
            let mode = edit.approval_mode(&subscription.scope.conversation)?;
            Ok((
                view.reply(
                    &state,
                    Some(request),
                    "view",
                    ended,
                    &actions,
                    &subscription.scope,
                    &choices,
                    plan,
                    mode,
                )?,
                ended,
            ))
        })?;
        self.emit(reply)?;
        Ok(ended)
    }
    pub(super) fn publish(&mut self) -> Result<()> {
        self.reply_view(None, "changed", false)?;
        let subscriptions: Vec<_> = self
            .subscribers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (request, subscription) in subscriptions {
            match self.reply_watch(&request, &subscription) {
                Ok(false) => continue,
                Ok(true) => {}
                Err(error) if fatal(error.as_ref()) => return Err(error),
                Err(_) => {
                    self.emit(json!({"v":crate::WIRE_VERSION,"request":request,"kind":"error","message":"watched run is unavailable"}))?;
                }
            }
            self.subscribers.remove(&request);
        }
        self.prune_pi_ui();
        Ok(())
    }
    pub(super) fn request(&mut self, request: Request) -> Result<()> {
        let id = request.request;
        let result = self.command(&id, request.command);
        if let Err(e) = result {
            if fatal(e.as_ref()) {
                return Err(e);
            }
            if let Some(error) = e.downcast_ref::<crate::history_io::ReadError>() {
                return self.emit(match error {
                    crate::history_io::ReadError::Busy => json!({"v":crate::WIRE_VERSION,"request":id,"kind":"history_busy"}),
                    crate::history_io::ReadError::Stale => json!({"v":crate::WIRE_VERSION,"request":id,"kind":"history_stale","observation":null}),
                });
            }
            if e.downcast_ref::<crate::history::ConversationBusy>()
                .is_some()
            {
                return self.emit(
                    json!({"v":crate::WIRE_VERSION,"request":id,"kind":"conversation_busy"}),
                );
            }
            self.emit(
                json!({"v":crate::WIRE_VERSION,"request":id,"kind":"error","message":e.to_string()}),
            )?;
        }
        Ok(())
    }
    pub(super) fn command(&mut self, id: &str, command: Command) -> Result<()> {
        match command {
            Command::StopRun { run } => {
                if !self.operations.contains_key(&run) {
                    return Err("run is not active".into());
                }
                self.stop_run(id, &run)
            }
            Command::StopAll => {
                let runs: Vec<_> = self.operations.keys().cloned().collect();
                let mut stopped = 0;
                let mut failed = 0;
                let prefix: String = id.chars().take(40).collect();
                for run in runs {
                    match self.stop_run(&format!("{prefix}-run-{stopped}-{failed}"), &run) {
                        Ok(()) => stopped += 1,
                        Err(_) => failed += 1,
                    }
                }
                self.emit(json!({"v":crate::WIRE_VERSION,"request":id,"kind":"stop_all","stopped":stopped,"failed":failed}))
            }
            Command::HistoryCurrent => self.history_current(id),
            Command::ConversationChange { scope, change } => {
                self.conversation_change(id, scope, change)
            }
            Command::HistoryConversations {
                scope,
                generation,
                cursor,
                query,
                unfinished,
            } => self.history_conversations(id, scope, &generation, cursor, query, unfinished),
            Command::HistoryRuns {
                scope,
                generation,
                cursor,
            } => self.history_runs(id, scope, &generation, cursor),
            Command::HistoryPin {
                scope,
                generation,
                kind,
                document,
                revision,
            } => self.history_pin(id, scope, &generation, kind, &document, revision),
            Command::HistoryPage { identity, offset } => self.history_page(id, identity, offset),
            Command::HistoryRelease { identity } => self.history_release(id, identity),
            Command::ProviderSave {
                protocol,
                expected_revision,
                endpoint,
                model,
                key,
                timeout_secs,
            } => self.provider_save(
                id,
                protocol,
                expected_revision,
                endpoint,
                model,
                key,
                timeout_secs,
            ),
            Command::ProviderRemove {
                protocol,
                expected_revision,
            } => self.provider_remove(id, protocol, expected_revision),
            Command::ProviderRefresh => self.provider_load(Some(id.into())),
            Command::AgentSave {
                expected_revision,
                profile,
            } => self.agent_save(id, expected_revision, profile),
            Command::AgentRemove {
                agent,
                expected_revision,
            } => self.agent_remove(id, agent, expected_revision),
            Command::AgentRefresh => self.agent_refresh(id),
            Command::AppConnect { app } => self.app_connect(id, &app),
            Command::AppDisconnect { app } => self.app_disconnect(id, &app),
            Command::AppAllow { app } => self.app_allow(id, &app),
            Command::AppDismiss { app } => self.app_dismiss(id, &app),
            Command::AppReturn => self.app_return(id),
            Command::BrowserReply { call, run, result } => {
                self.browser_io_reply(&run, call, result);
                Ok(())
            }
            Command::BrowserEvent {
                run,
                tab,
                session,
                method,
                params,
            } => {
                self.browser_io_event(&run, tab, session, method, params);
                Ok(())
            }
            Command::View => self.reply_view(Some(id), "view", true),
            Command::Conversation { scope, action } => {
                scope.validate()?;
                let expected = crate::history::Selection {
                    store: scope.store,
                    conversation: scope.conversation,
                    epoch: scope.epoch.0,
                };
                self.conversation_action(id, &expected, action)
            }
        }
    }

    fn conversation_action(
        &mut self,
        id: &str,
        scope: &crate::history::Selection,
        action: ConversationAction,
    ) -> Result<()> {
        if self.replay_start(id, scope, &action)? {
            return Ok(());
        }
        match action {
            ConversationAction::NativeCorrection { run, text } => {
                self.require_conversation(scope)?;
                self.correct_native(id, scope, &run, &text)
            }
            ConversationAction::Capture {
                expected_source,
                page,
            } => {
                if !self.conversation_idle() {
                    return Err(crate::history::ConversationBusy.into());
                }
                let run = crate::settings_records::viewed_run(&self.state);
                self.record_change(|edit, _| {
                    edit.capture(scope, expected_source.as_deref(), page)?;
                    Ok(((), Some(edit.project(scope, run.as_deref())?)))
                })?;
                self.reply_view(Some(id), "view", true)
            }
            ConversationAction::PageText {
                source,
                protocol,
                fingerprint,
                prompt,
            } => self.page_text_start(id, scope, &source, protocol, &fingerprint, prompt),
            ConversationAction::BrowserTask {
                source,
                text,
                fingerprint,
            } => self.browser_start(id, scope, &source, &text, fingerprint.as_deref()),
            ConversationAction::GoogleTask {
                source,
                text,
                fingerprint,
            } => self.google_start(id, scope, &source, &text, &fingerprint),
            ConversationAction::ResponsesTask {
                source,
                text,
                fingerprint,
            } => self.responses_start(id, scope, &source, &text, &fingerprint),
            ConversationAction::ChatTask {
                source,
                text,
                fingerprint,
            } => self.chat_start(id, scope, &source, &text, &fingerprint),
            ConversationAction::AppLend { app, source } => self.app_lend(id, scope, &app, &source),
            ConversationAction::BrowserDecision {
                action,
                revision,
                approve,
            } => {
                self.require_conversation(scope)?;
                self.record_history
                    .edit(|edit| edit.current_action_execution(scope, &action).map(|_| ()))?;
                self.browser_decide(&action, revision, approve)?;
                self.reply_view(Some(id), "view", true)
            }
            ConversationAction::SecretEntry {
                action,
                revision,
                secret,
            } => {
                self.require_conversation(scope)?;
                self.record_history
                    .edit(|edit| edit.current_action_execution(scope, &action).map(|_| ()))?;
                self.secret_enter(&action, revision, secret)?;
                self.reply_view(Some(id), "view", true)
            }
            ConversationAction::PlanReply {
                run,
                revision,
                approve,
            } => {
                self.require_conversation(scope)?;
                self.browser_operation(&run)?;
                self.record_execution(&run, |edit, execution| {
                    edit.current_execution(scope, &run)?;
                    edit.review_reply(execution, revision, approve, id)
                })?;
                if approve {
                    self.release_plan_dispatch(&run)?;
                } else {
                    self.fail_plan_dispatch(&run)?;
                }
                self.reply_view(Some(id), "view", true)
            }
            ConversationAction::SetApprovalMode { mode } => {
                self.require_conversation(scope)?;
                self.record_history
                    .edit(|edit| edit.set_approval_mode(&scope.conversation, mode))?;
                self.reply_view(Some(id), "view", true)
            }
            command @ (ConversationAction::HarnessPrompt { .. }
            | ConversationAction::HarnessFollowUp { .. }) => self.harness_start(id, scope, command),
            ConversationAction::NativePermission {
                run,
                request,
                option,
            } => {
                self.require_current_run(scope, &run)?;
                self.native_decide(id, &run, &request, option.as_deref())
            }
            ConversationAction::PiUiReply {
                run,
                request,
                answer,
            } => {
                self.require_current_run(scope, &run)?;
                self.pi_ui_reply(id, &run, &request, answer)
            }
            ConversationAction::CodexInputReply {
                run,
                request,
                answer,
            } => {
                self.require_current_run(scope, &run)?;
                self.codex_input_reply(id, &run, &request, answer)
            }
            ConversationAction::Watch { run } => {
                self.require_conversation(scope)?;
                self.record_change(|edit, _| Ok(((), Some(edit.project(scope, Some(&run))?))))?;
                let status = self
                    .state
                    .view
                    .runs
                    .iter()
                    .find(|r| r.id == run)
                    .ok_or("unknown run")?
                    .status;
                if !status.terminal() {
                    if self.subscribers.len() >= 16 {
                        return Err("watch capacity reached".into());
                    }
                    self.subscribers.insert(
                        id.to_owned(),
                        Subscription {
                            scope: scope.clone(),
                            run,
                        },
                    );
                }
                self.reply_view(Some(id), "view", status.terminal())
            }
            ConversationAction::Unwatch { run, watch } => {
                self.require_conversation(scope)?;
                if !valid_request_id(&watch) {
                    return Err("invalid watch identity".into());
                }
                if self.subscribers.get(&watch).is_some_and(|subscription| {
                    subscription.scope == *scope && subscription.run == run
                }) {
                    self.subscribers.remove(&watch);
                }
                self.emit(json!({"v":crate::WIRE_VERSION,"request":id,"kind":"unwatched"}))
            }
            ConversationAction::Stop { run } => {
                self.require_current_run(scope, &run)?;
                self.stop_run(id, &run)
            }
            #[cfg(test)]
            start @ (ConversationAction::Summarize { .. } | ConversationAction::Ask { .. }) => {
                self.fixture_start(id, scope, start)
            }
        }
    }

    pub(super) fn require_conversation(&self, expected: &crate::history::Selection) -> Result<()> {
        let current = self.record_history.selection()?;
        if current != *expected {
            return Err("history selection changed".into());
        }
        Ok(())
    }

    fn require_current_run(
        &mut self,
        expected: &crate::history::Selection,
        run: &str,
    ) -> Result<()> {
        self.require_conversation(expected)?;
        self.record_history
            .edit(|edit| edit.current_execution(expected, run).map(|_| ()))?;
        Ok(())
    }

    pub(super) fn started_reply(
        &self,
        id: &str,
        scope: &crate::history::Selection,
        run: &str,
    ) -> Result<serde_json::Value> {
        let scope = crate::history_io::Scope::from(scope);
        scope.validate()?;
        Ok(json!({"v":crate::WIRE_VERSION,"request":id,"kind":"started","scope":scope,"run":run}))
    }

    pub(super) fn reply_stop(&mut self, id: &str, kind: &str, run: &str) -> Result<()> {
        let scope = self.record_history.selection()?;
        self.emit(json!({"v":crate::WIRE_VERSION,"request":id,"kind":kind,"scope":crate::history_io::Scope::from(&scope),"run":run}))
    }

    /// Persists streamed deltas for `run` in one intermediate (`Commit::Streamed`) edit. Settle is
    /// the next durable commit and persists them.
    pub(super) fn texts(&mut self, run: &str, changes: Vec<Change>) -> Result<()> {
        if changes
            .iter()
            .any(|change| matches!(change, Change::Artifact(_)))
        {
            return Err("artifact references require a committed table record".into());
        }
        self.record_streamed_execution(run, |edit, execution| {
            let mut record = edit.run(execution, run)?;
            if record.status.terminal() {
                return Ok(());
            }
            let mut changed = false;
            for change in changes {
                changed |= record.output.change(change)?;
            }
            if changed {
                edit.put_run(execution, record)?;
            }
            Ok(())
        })
    }

    pub(super) fn spawn_provider(
        &self,
        run: &str,
        work: impl FnOnce(&str, &SyncSender<Event>, &mut crate::ledger::Recorder) -> Result<()>
            + Send
            + 'static,
    ) -> JoinHandle<()> {
        let tx = self.tx.clone();
        let run = run.to_owned();
        std::thread::spawn(move || {
            // Only the terminal event crosses this boundary after a panic.
            let (result, ledger) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut recorder = crate::ledger::Recorder::start();
                let result = work(&run, &tx, &mut recorder).map_err(|error| error.to_string());
                (result, recorder.finish())
            }))
            .unwrap_or_else(|_| (Err("Provider worker stopped unexpectedly.".into()), None));
            let _ = tx.send(Event::Settled { run, result, ledger });
        })
    }

    pub(super) fn settled(
        &mut self,
        run: &str,
        result: std::result::Result<(), String>,
        ledger: Option<metldr_conversation::Ledger>,
        disconnected: bool,
    ) -> Result<()> {
        self.stopping.remove(run);
        self.agent_runtime.apps.settled(run);
        let mut operation = self.operations.remove(run).ok_or({
            if self.operations.is_empty() {
                "settlement without operation"
            } else {
                "settlement run mismatch"
            }
        })?;
        drop(operation.browser_io.take());
        operation
            .worker
            .join()
            .map_err(|_| "provider worker panicked")?;
        self.record_execution(run, |edit, execution| {
            edit.finish_browser(execution, run)?;
            let mut record = edit.run(execution, run)?;
            record.status = if result.is_ok() {
                Status::Complete
            } else if disconnected {
                Status::Interrupted
            } else if record.status == Status::StopRequested {
                Status::Cancelled
            } else {
                Status::Failed
            };
            if record.status == Status::Failed {
                record.error = Some(result.err().unwrap_or_default().chars().take(200).collect());
            }
            record.ledger = ledger;
            edit.put_run(execution, record)?;
            Ok(())
        })?;
        self.cancel_browser_approval(run);
        Ok(())
    }
}
