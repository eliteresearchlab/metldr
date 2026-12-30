use super::*;
use crate::store;
use metldr_ui::collapsible;
use ::rune::{
    App, AppHandle, AppSpec, Cx, El, ScrollSpec, TextEdit, Tx, col, row,
};
use wasm_bindgen_futures::spawn_local;

mod activities;
mod answers;
mod bigquery;
mod cards;
mod chart;
mod chat_labels;
mod collect;
mod composer;
mod conversations;
mod copy;
mod corrections;
mod data_use;
mod desktop_apps;
mod dictation;
mod draft;
use metldr_ui::fonts;
mod gateway;
mod glyphs;
mod gmail_replies;
mod gmail_summary;
mod inpage;
mod ground;
use theme::Root as _;
mod glimm;
mod markdown;
mod messages;
mod notes;
mod pi_replies;
mod page_tools;
mod pdf;
mod pictures;
mod pins;
mod preferences;
mod prompts;
pub(super) mod projects;
mod queue;
mod replies;
mod secrets;
mod rows;
mod settings;
use theme::settings as d;
use crate::interaction_audio::Cue;
mod sources;
mod stats;
mod task_queue;
mod tasks;
mod summary_settings;
mod theme;
mod word;

use activities::Activities;
use chat_labels::ChatStatus;
use messages::Messages;

#[derive(PartialEq, Eq)]
enum Menu {
    Sources,
    Models,
    Table(String, usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Configured,
    Plan,
}

enum OpenRouter {
    Idle,
    Waiting,
    Connected,
    Failed(String),
}

#[derive(Clone)]
enum NextFence {
    Gateway(gateway::FollowUp),
    Task(Rc<task_queue::TaskFence>),
}

enum Session {
    /// The reader has not accepted how metldr uses their data; nothing is read or sent yet.
    Notice(Option<Box<data_use::Notice>>),
    Connecting,
    Ready(Rc<Core>),
    /// No companion: page questions go through the extension's model gateway.
    Gateway(Rc<gateway::Gateway>),
    Failed,
}

struct Presentation {
    messages: Messages,
    older_cursor: Option<String>,
    connected: Option<Result<Rc<Core>, FlowError>>,
    accepted_draft: Option<String>,
    accepted_queue: Option<String>,
    update_advice: Option<String>,
    error: Option<String>,
    followup: Option<answers::Followup>,
    /// The data notice has to be accepted before the chat starts (`true`), or was (`false`).
    notice: Option<bool>,
}

struct Updates {
    copy: RefCell<Option<Rc<copy::Feedback>>>,
    collection: RefCell<Option<collect::Collection>>,
    web_page: Cell<bool>,
    presentation: RefCell<Presentation>,
    dirty: Cell<bool>,
    closed: Cell<bool>,
    wake: ::rune::Waker,
    archive_epoch: Rc<Cell<u64>>,
    titles_dirty: Cell<bool>,
    /// A gateway opened after the companion could not connect, for the next poll to adopt;
    /// `Some(None)` when no route is ready.
    gateway: RefCell<Option<Option<Rc<gateway::Gateway>>>>,
    /// The active page's title and key sentences, for the setup screen when nothing answers.
    key_sentences: RefCell<Option<(String, Vec<String>)>>,
}

impl Updates {
    fn new(wake: ::rune::Waker, archive_epoch: Rc<Cell<u64>>) -> Rc<Self> {
        Rc::new(Self {
            copy: RefCell::default(),
            collection: RefCell::default(),
            web_page: Cell::default(),
            presentation: RefCell::new(Presentation {
                messages: Messages::new(),
                older_cursor: None,
                connected: None,
                accepted_draft: None,
                accepted_queue: None,
                update_advice: None,
                error: None,
                followup: None,
                notice: None,
            }),
            dirty: Cell::new(false),
            closed: Cell::new(false),
            wake,
            archive_epoch,
            titles_dirty: Cell::new(false),
            gateway: RefCell::default(),
            key_sentences: RefCell::default(),
        })
    }

    fn changed(&self) {
        self.dirty.set(true);
        (self.wake)();
    }

    fn finish(&self, result: Result<(), FlowError>) {
        if !self.closed.get() {
            if let Err(error) = result {
                let mut presentation = self.presentation.borrow_mut();
                if matches!(error, FlowError::Incompatible(_)) {
                    presentation.update_advice = Some(error.to_string());
                } else {
                    presentation.error = Some(error.to_string());
                }
            }
            self.changed();
        }
    }

    fn event(&self, event: Event) -> Result<(), FlowError> {
        if self.closed.get() {
            return Err(FlowError::Disconnected);
        }
        let mut presentation = self.presentation.borrow_mut();
        if let Event::RunError { message, .. } = &event {
            presentation.error = Some(message.clone());
        }
        if matches!(event, Event::RunFinished { .. } | Event::RunError { .. }) {
            self.titles_dirty.set(true);
        }
        presentation.messages.apply(event)?;
        self.archive_epoch
            .set(self.archive_epoch.get().wrapping_add(1));
        drop(presentation);
        self.changed();
        Ok(())
    }
}

struct StopNotice {
    text: String,
    expires: Option<f64>,
}

struct State {
    session: Session,
    stop_notice: Option<StopNotice>,
    updates: Option<Rc<Updates>>,
    /// When a lost companion was last asked for without the button.
    reconnected: f64,
    observation: Option<Rc<active::Active>>,
    draft: TextEdit,
    /// The draft goes out by itself when the running answer ends.
    next: Option<queue::Queued<NextFence>>,
    task_delivery: Option<task_queue::Delivery>,
    dictation: dictation::Dictation,
    task_tab: crate::flow::task_tab::TaskTab,
    draft_version: u64,
    corrections: corrections::Corrections,
    menu: Option<Menu>,
    /// The open tooltip: its trigger's key and its text.
    tooltip: Option<(&'static str, &'static str)>,
    source_engaged: bool,
    selection: String,
    mode: Mode,
    celebration: u32,
    replies: replies::Replies,
    pi_replies: pi_replies::PiReplies,
    settings: settings::Settings,
    sources: sources::Sources,
    preferences: preferences::Preferences,
    page_tools: page_tools::PageTools,
    stats: stats::Stats,
    tasks: tasks::Tasks,
    stats_open: bool,
    settings_open: bool,
    openrouter: OpenRouter,
    destination: Option<Destination>,
    picker: Option<&'static str>,
    confirm: Option<rows::Confirm>,
    setup_error: bool,
    conversations: conversations::Conversations,
    projects: projects::Projects,
    pins: Option<pins::Panel>,
    query: Option<Box<bigquery::Panel>>,
    tabs: conversations::Tabs,
    focus_tab_after_titles: Option<String>,
    activities: Activities,
    browser_receipts_open: bool,
    secret: secrets::SecretEntry,
    app_card: cards::Shown,
    app_rows: RefCell<std::collections::BTreeMap<String, cards::Shown>>,
    /// The plan or browser step that waits for an answer.
    step_card: cards::Shown,
    answers: answers::Answers,
    thread_rect: ::rune::Live<[f32; 4]>,
    proposed_followup: Option<answers::Followup>,
    /// Set only in a word popup's frame, where this state draws the popup and nothing else.
    word_popup: Option<Box<word::Popup>>,
    pdf_tools: Option<Box<pdf::Tools>>,
    /// Set only in a Gmail reply frame, where this state draws the reply card and nothing else.
    gmail_replies: Option<Box<gmail_replies::Replies>>,
    /// Set only in a Gmail summary frame, where this state draws the summary card and nothing else.
    gmail_summary: Option<Box<gmail_summary::Card>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            session: Session::Connecting,
            updates: None,
            reconnected: 0.0,
            stop_notice: None,
            observation: None,
            draft: TextEdit::default(),
            next: None,
            task_delivery: None,
            dictation: Default::default(),
            task_tab: Default::default(),
            draft_version: 0,
            corrections: corrections::Corrections::default(),
            menu: None,
            tooltip: None,
            source_engaged: false,
            selection: String::new(),
            mode: Mode::Configured,
            celebration: 0,
            replies: replies::Replies::default(),
            pi_replies: pi_replies::PiReplies::default(),
            settings: settings::Settings::default(),
            sources: sources::Sources::default(),
            preferences: preferences::Preferences::default(),
            page_tools: page_tools::PageTools::default(),
            stats: stats::Stats::default(),
            tasks: Default::default(),
            stats_open: false,
            settings_open: false,
            openrouter: OpenRouter::Idle,
            destination: None, picker: None, confirm: None, setup_error: false,
            conversations: conversations::Conversations::default(),
            projects: projects::Projects::default(),
            pins: None,
            query: None,
            tabs: conversations::Tabs::default(),
            focus_tab_after_titles: None,
            activities: Activities::default(),
            browser_receipts_open: false,
            secret: secrets::SecretEntry::default(),
            app_card: Default::default(),
            app_rows: Default::default(),
            step_card: Default::default(),
            answers: answers::Answers::default(),
            thread_rect: ::rune::Live::new([0.0; 4]),
            proposed_followup: None,
            word_popup: None,
            pdf_tools: None,
            gmail_replies: None,
            gmail_summary: None,
        }
    }
}

impl State {
    fn sound(&self, cue: crate::interaction_audio::Cue) {
        if let Some(set) = self.preferences.snapshot().filter(|set| set.sounds_enabled()) {
            let _ = crate::interaction_audio::play(cue, set.theme_key());
        }
    }

    fn preference(&mut self, action: preferences::Action, tx: &mut Tx) {
        if matches!(action, preferences::Action::RetrySetup) {
            if let Some(updates) = &self.updates {
                self.preferences.retry_setup(updates.wake.clone(), tx);
            }
        } else {
            self.sound(match action {
                preferences::Action::Sound(on) => crate::interaction_audio::Cue::Latch(on),
                _ => crate::interaction_audio::Cue::Tick,
            });
            self.preferences.apply(action, tx);
        }
    }
    fn draft_changed(&mut self) {
        self.draft_version = self
            .draft_version
            .checked_add(1)
            .expect("draft version exhausted");
        if self.next.as_ref().is_some_and(|queued| !queued.matches(&self.draft.text)) {
            self.cancel_next();
        }
        match &self.session {
            Session::Ready(core) => draft::changed((&core.scope.store, &core.scope.conversation), &self.draft.text),
            Session::Gateway(g) => draft::changed(projects::draft_key(&g.key.borrow()), &self.draft.text),
            _ => {}
        }
    }

    fn replace_draft(&mut self, text: impl Into<String>) {
        self.draft.replace_text(text);
        self.draft_changed();
        self.task_tab = Default::default();
        self.task_tab.exclude(&self.draft.text);
    }

    fn append_suffix(&mut self, suffix: String) {
        let text = crate::append_suffix(std::mem::take(&mut self.draft.text), suffix);
        self.replace_draft(text);
    }

    fn draft_too_long(&self) {
        self.fail(FlowError::Host("The full question did not fit in the draft.".into()));
    }

    fn flush_after_delete(&mut self, tx: &mut Tx) {
        if let Some((text, clipped)) = self.projects.after_delete.take() {
            if !text.is_empty() {
                self.address_bar_draft(text, tx);
            }
            if clipped {
                self.draft_too_long();
            }
        }
    }

    fn address_bar_draft(&mut self, question: String, tx: &mut Tx) {
        // Report clipping after the change of chat clears the previous errors.
        if let Some((waiting, clipped)) = &mut self.projects.after_delete {
            let (suffix, short) = crate::prompt_suffix(waiting, question);
            waiting.push_str(&suffix);
            *clipped |= short;
            return;
        }
        let (suffix, clipped) = crate::prompt_suffix(&self.draft.text, question);
        if clipped { self.draft_too_long(); }
        if !suffix.is_empty() {
            let end = self.draft.text.len();
            (self.draft.anchor, self.draft.focus) = (end, end);
            self.draft.insert(&suffix);
            self.draft_changed();
        }
        self.conversations.dismiss();
        if self.settings_open {
            self.close_settings(tx);
        }
        self.stats.invalidate_export();
        self.stats_open = false;
        self.menu = None;
        self.source_engaged = false;
        self.focus_tab_after_titles = None;
        tx.focus("rune-composer-field");
    }

    /// Up and Down in the prompt walk through the questions of this chat, each once.
    fn recall(&mut self, older: bool) -> bool {
        let Some(updates) = self.updates.clone() else { return false };
        let presentation = updates.presentation.borrow();
        let mut questions: Vec<&str> = Vec::new();
        for message in presentation.messages.messages.iter().rev() {
            if let crate::ag_ui::AgUiMessage::User { content, .. } = message
                && !questions.contains(&content.as_str())
            {
                questions.push(content);
            }
        }
        let Some(found) = composer::recalled(&questions, &self.draft.text, self.draft.focus, older) else {
            return false;
        };
        self.replace_draft(found.map_or("", |at| questions[at]));
        true
    }

    fn clear_draft(&mut self) {
        // A run can acknowledge the previous prompt after the next dictation has started.
        self.draft.clear();
        self.draft_changed();
        self.task_tab = Default::default();
    }

    /// Removes the submitted prefix and its boundary newline, keeping any unsent suffix exactly.
    pub(super) fn settle_sent(&mut self, submitted: &str, queued: bool) {
        if queued {
            if let Some(rest) = self.draft.text.strip_prefix(submitted) {
                if rest.is_empty() {
                    self.clear_draft();
                } else if let Some(suffix) = rest.strip_prefix('\n') {
                    if suffix.is_empty() {
                        self.clear_draft();
                    } else {
                        self.replace_draft(suffix.to_owned());
                    }
                }
            }
        } else if self.draft.text.trim() == submitted {
            self.clear_draft();
        }
    }

    /// Removes a synthetic trailing boundary newline, keeping a nonempty unsent suffix separate.
    pub(super) fn cancel_queued_sent(&mut self, confirmed: &str) {
        if self.draft.text.strip_prefix(confirmed) == Some("\n") {
            self.replace_draft(confirmed.to_owned());
        }
    }

    /// Drops the confirmed boundary, restoring the exact draft when no unsent suffix follows.
    pub(super) fn cancel_next(&mut self) {
        if let Some(delivery) = self.task_delivery.take() {
            delivery.cancelled.set(true);
        }
        if let Some(queued) = self.next.take() {
            self.cancel_queued_sent(queued.confirmed());
        }
        if let Some(updates) = &self.updates {
            updates.presentation.borrow_mut().accepted_queue = None;
        }
    }

    fn open_settings(&mut self, tx: &mut Tx) {
        self.dictation.cancel();
        self.sound(crate::interaction_audio::Cue::Press);
        if self.conversations.is_open() {
            self.conversations.close(tx);
        }
        self.menu = None;
        self.source_engaged = false;
        self.settings_open = true;
        self.destination = None;
        self.setup_error = false;
        tx.focus("settings-back");
    }

    /// Opens the saved prompts, on a new one that starts as the draft when there is one.
    fn open_prompts(&mut self, save_draft: bool, tx: &mut Tx) {
        self.open_settings(tx);
        self.destination = Some(Destination::Prompts);
        if save_draft {
            self.page_tools.prompts.edit(None, Some(prompts::Prompt { name: String::new(), text: self.draft.text.trim().into() }));
            tx.focus("prompt-name");
        }
    }

    fn open_stats(&mut self, tx: &mut Tx) {
        self.dictation.cancel();
        self.sound(crate::interaction_audio::Cue::Press);
        self.menu = None;
        self.settings_open = false;
        self.stats_open = true;
        self.stats.load();
        tx.focus("stats-back");
    }

    fn close_stats(&mut self, tx: &mut Tx) {
        self.sound(crate::interaction_audio::Cue::Press);
        self.stats.invalidate_export();
        self.stats_open = false;
        tx.focus("stats-open");
    }

    fn close_settings(&mut self, tx: &mut Tx) {
        self.stats.invalidate_export();
        self.sound(crate::interaction_audio::Cue::Press);
        self.settings.clear_keys();
        self.picker = None;
        self.confirm = None;
        if !matches!(self.openrouter, OpenRouter::Waiting) {
            self.openrouter = OpenRouter::Idle;
        }
        self.settings_open = false;
        tx.focus("settings-open");
    }

    fn open_conversations(&mut self, tx: &mut Tx) {
        self.dictation.cancel();
        let (Some(core), Some(updates)) = (self.core().cloned(), self.updates.clone()) else {
            return;
        };
        self.settings.clear_keys();
        self.sound(crate::interaction_audio::Cue::Press);
        self.settings_open = false;
        self.menu = None;
        self.source_engaged = false;
        self.conversations.open(&core, &updates, tx);
    }

    fn switch_core(&mut self, core: Rc<Core>, previous: &Rc<Updates>) {
        self.dictation.cancel();
        self.cancel_next();
        if let Some(old) = self.core() {
            let id = old.scope.conversation.clone();
            self.tabs.save_draft(&id, &self.draft.text);
        }
        previous.closed.set(true);
        if let Some(active) = self.observation.take() {
            active.detach();
        }
        if let Some(old) = self.core() {
            old.page.changed.borrow_mut().take();
        }
        self.answers = answers::Answers::default();
        self.activities = Activities::default();
        self.browser_receipts_open = false;
        self.replies = replies::Replies::default();
        self.pi_replies = pi_replies::PiReplies::default();
        self.corrections = corrections::Corrections::default();
        self.settings = settings::Settings::default();
        self.sources = sources::Sources::default();
        self.conversations = conversations::Conversations::default();
        self.proposed_followup = None;
        self.menu = None;
        self.source_engaged = false;
        self.settings_open = false;
        self.selection.clear();
        self.mode = Mode::Configured;
        draft::flush();
        self.session = Session::Connecting;
        self.clear_draft();
        let updates = Updates::new(previous.wake.clone(), self.conversations.archive_epoch());
        self.updates = Some(Rc::clone(&updates));
        spawn_local(async move {
            let connected = prepare_core(core, &updates).await;
            if !updates.closed.get() {
                updates.presentation.borrow_mut().connected = Some(connected);
                updates.changed();
            }
        });
    }

    fn add_followup(&mut self, tx: &mut Tx) {
        self.sound(crate::interaction_audio::Cue::Press);
        self.use_followup(true, tx);
    }

    fn dismiss_followup(&mut self, tx: &mut Tx) {
        self.sound(crate::interaction_audio::Cue::Release);
        self.use_followup(false, tx);
    }

    fn use_followup(&mut self, add: bool, tx: &mut Tx) {
        if add && self.draft.preedit.is_some() {
            self.fail(FlowError::InvalidInput(
                "Finish composing your draft first.".into(),
            ));
            return;
        }
        let Some(followup) = self.proposed_followup.take() else {
            return;
        };
        if !followup.is_current(&self.activities) {
            return;
        }
        let result = self
            .core()
            .ok_or(FlowError::Disconnected)
            .and_then(|core| core.ensure_current())
            .and_then(|()| {
                self.answers.consume_followup(&followup).map_err(|_| {
                    FlowError::Host("The answer followup is no longer available.".into())
                })
            });
        match result {
            Ok(()) => {
                if add {
                    self.task_tab.exclude(&followup.text);
                    let text = if self.draft.text.is_empty() {
                        followup.text
                    } else {
                        format!("{}\n\n{}", self.draft.text, followup.text)
                    };
                    self.draft.replace_text(text);
                    self.draft_changed();
                    self.menu = None;
                    tx.focus("rune-composer-field");
                }
            }
            Err(error) => {
                self.proposed_followup = Some(followup);
                self.fail(error);
            }
        }
    }

    fn core(&self) -> Option<&Rc<Core>> {
        match &self.session {
            Session::Ready(core) => Some(core),
            _ => None,
        }
    }

    fn choices(&self) -> Vec<crate::composer::choices::Choice> {
        match self.core() {
            Some(core) => crate::composer::choices::list(Some(&core.page.view.borrow())),
            None => vec![],
        }
    }

    /// The selected choice alone, for drawing; the menu builds the full list only when open.
    fn selected_choice(&self) -> Option<crate::composer::choices::Choice> {
        let core = self.core()?;
        crate::composer::choices::selected(Some(&core.page.view.borrow()), &self.selection)
    }

    /// Without the companion: the page's summary, always when `manual`, else as the settings say.
    fn summarize_page(&mut self, manual: bool) {
        if let (Some(gateway), Some(updates)) = (self.gateway().cloned(), self.updates.clone()) {
            spawn_local(async move {
                let done = gateway.summarize(Rc::clone(&updates), manual).await;
                updates.finish(done);
            });
        }
    }

    /// Opens the file picker for a PDF to make the chat's source.
    fn pick_document(&mut self, tx: &mut Tx) {
        self.menu = None;
        tx.focus("rune-composer-field");
        self.sound(crate::interaction_audio::Cue::Press);
        if !crate::flow::pick_document() {
            self.fail(FlowError::Host("The file picker could not open.".into()));
        }
    }

    /// Makes the read document the chat's source and asks for its summary.
    fn attach_document(&mut self, name: String, markdown: String, error: Option<String>) {
        let (Some(gateway), Some(updates)) = (self.gateway().cloned(), self.updates.clone()) else {
            let gateway_only = "PDFs open in the chat once it answers through the extension.";
            return self.fail(FlowError::Host(gateway_only.into()));
        };
        if let Some(error) = error {
            return self.fail(FlowError::Host(error));
        }
        if gateway.streaming() {
            return self.fail(FlowError::Host("Wait for the answer, then attach the PDF.".into()));
        }
        if markdown.is_empty() {
            return self.fail(FlowError::Host(crate::flow::SCANNED.into()));
        }
        spawn_local(async move {
            let done = gateway.attach(name, markdown, Rc::clone(&updates)).await;
            updates.finish(done);
        });
    }

    /// Selects the cited `words` on `page` and scrolls them into view.
    fn show_on_page(&mut self, page: &str, words: &str) {
        let (page, words) = (page.to_owned(), words.to_owned());
        let updates = self.updates.clone();
        spawn_local(async move {
            if let (Err(error), Some(updates)) = (gateway::show_words(&page, &words).await, updates) {
                updates.finish(Err(error));
            }
        });
    }

    /// Without the companion: questions go to everything read, or back to the page.
    fn search_everywhere(&mut self, on: bool) {
        if let (Some(gateway), Some(updates)) = (self.gateway(), self.updates.as_ref()) {
            gateway.set_everywhere(on, updates);
        }
    }

    /// Without the companion: answers with gateway route `index` from now on.
    pub(super) fn choose_gateway(&mut self, index: usize) {
        if self.running() {
            return;
        }
        if let (Some(gateway), Some(updates)) = (self.gateway().cloned(), self.updates.clone()) {
            self.sound(crate::interaction_audio::Cue::Press);
            updates.finish(gateway.choose(index));
            updates.changed();
        }
    }

    /// Opens the extension's setup page, where routes are found and keys are added.
    pub(super) fn open_setup(&mut self) {
        self.setup_page("welcome.html");
    }

    fn setup_page(&mut self, page: &str) {
        self.setup_error = false;
        let url = crate::chrome_api("runtime")
            .and_then(|runtime| crate::call(&runtime, "getURL", &[page.into()]));
        let opened = url.and_then(|url| crate::open_tab(&url.as_string().unwrap_or_default(), true));
        spawn_local(async move {
            if let Ok(tab) = opened {
                let created = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::resolve(&tab));
                if created.await.is_ok() { return; }
            }
            HOST.with(|host| {
                if let Some(host) = host.borrow().as_ref() {
                    host.update(|s, _| {
                        if s.settings_open { s.setup_error = true; }
                        else { s.fail(FlowError::Host("The setup page could not open.".into())); }
                    });
                }
            });
        });
    }

    fn connect_openrouter(&mut self, _: &mut Tx) {
        if matches!(self.openrouter, OpenRouter::Waiting) {
            return;
        }
        self.openrouter = OpenRouter::Waiting;
        spawn_local(async {
            let result = metldr_core::gateway::connect_openrouter().await
                .and_then(|reply| crate::string_property(&reply, "model").map_err(|_| "OpenRouter could not connect.".to_owned()));
            HOST.with(|host| {
                if let Some(host) = host.borrow().as_ref() {
                    host.update(move |state, _| {
                        state.openrouter = match result {
                            Ok(model) => {
                                if let Some(gateway) = state.gateway() {
                                    gateway.use_openrouter(&model);
                                }
                                OpenRouter::Connected
                            }
                            Err(error) => OpenRouter::Failed(error),
                        };
                    });
                }
            });
        });
    }

    fn gateway(&self) -> Option<&Rc<gateway::Gateway>> {
        match &self.session {
            Session::Gateway(gateway) => Some(gateway),
            _ => None,
        }
    }

    fn running(&self) -> bool {
        if self.updates.as_ref().is_some_and(|u| u.collecting()) { return true }
        if let Some(gateway) = self.gateway() {
            return gateway.streaming();
        }
        self.core().is_some_and(|core| {
            matches!(
                *core.owner.borrow(),
                Owner::Starting { .. } | Owner::Running { .. } | Owner::Observing(_)
            ) || core
                .page
                .view
                .borrow()
                .runs
                .iter()
                .any(|run| !run.status.is_terminal())
        })
    }

    fn can_send(&self) -> bool {
        !self.draft.text.trim().is_empty() && self.can_start()
    }

    /// An answer or task is on its way, and the draft can follow it.
    fn can_wait(&self) -> bool {
        !self.draft.text.trim().is_empty()
            && (self.gateway().is_some_and(|gateway| gateway.answering())
                || (self.gateway().is_none() && task_queue::can_wait(self)))
    }

    /// A run can start now: the chat is connected, ready and idle, and the selected route can
    /// take one.
    fn can_start(&self) -> bool {
        self.can_start_with(self.running(), |core| {
            crate::composer::choices::selected_enabled(Some(&core.page.view.borrow()), &self.selection)
        })
    }

    fn can_start_with(&self, running: bool, enabled: impl FnOnce(&Core) -> bool) -> bool {
        !running && (self.gateway().is_some_and(|g| !g.restoring() && g.pictures.ready()) || self.core().is_some_and(|core| {
            core.page.controls_ready()
                && !core.page.settings_blocked()
                && core.page.flow.borrow().is_connected()
                && enabled(core)
        }))
    }

    fn capture_disabled(&self) -> bool {
        self.core().is_none_or(|core| {
            !core.page.controls_ready()
                || core.page.settings_blocked()
                || !core.page.flow.borrow().is_connected()
        })
    }

    fn fail(&self, error: FlowError) {
        if let Some(updates) = &self.updates {
            updates.finish(Err(error));
        }
    }

    fn decide_browser_action(&mut self, decision: browser_actions::DecisionKey, tx: &mut Tx) {
        let Some(core) = self.core().cloned() else {
            return;
        };
        let Some(updates) = self.updates.clone() else {
            return;
        };
        match core.decide_from_rune(decision, tx) {
            Ok(work) => {
                self.sound(crate::interaction_audio::Cue::Press);
                spawn_local(async move {
                    updates.finish(work.await);
                });
            }
            Err(error) => self.fail(error),
        }
    }

    fn decide_plan(&mut self, plan: crate::model::TaskPlanView, approve: bool, tx: &mut Tx) {
        let key = plan_key(&plan, approve);
        if !tx.consume_activation(&key) {
            return;
        }
        let Some(core) = self.core().cloned() else {
            return;
        };
        let Some(updates) = self.updates.clone() else {
            return;
        };
        let valid = core.ensure_current().is_ok()
            && core.flow().is_connected()
            && !core.page.recovery.borrow().active()
            && !core.page.settings.borrow().blocked()
            && !core.page.navigating.get()
            && core.page.view.borrow().task_plan.as_ref() == Some(&plan)
            && core.page.view.borrow().active_run() == Some(&plan.run)
            && plan.state == crate::model::PlanState::Proposed;
        if !valid {
            return;
        }
        let mut pending = core.plan_operation.borrow_mut();
        if pending.as_ref() == Some(&(plan.run.clone(), plan.revision)) {
            return;
        }
        *pending = Some((plan.run.clone(), plan.revision));
        drop(pending);
        self.sound(crate::interaction_audio::Cue::Press);
        spawn_local(async move {
            let result = core
                .flow()
                .decide_plan(core.scope.clone(), plan.run.clone(), plan.revision, approve)
                .await
                .and_then(|view| core.accept(view, |_| ()));
            finish_plan(&core.plan_operation, &plan.run, plan.revision);
            updates.finish(result);
        });
    }

    /// The chat's approval mode; Ask until the companion's view says otherwise.
    pub(super) fn approval_mode(&self) -> crate::model::ApprovalMode {
        self.core().map_or(crate::model::ApprovalMode::Ask, |core| core.page.view.borrow().approval_mode)
    }

    /// Saves the chat's approval mode from the model menu.
    pub(super) fn set_approval(&mut self, mode: crate::model::ApprovalMode) {
        let (Some(core), Some(updates)) = (self.core().cloned(), self.updates.clone()) else {
            return;
        };
        if core.ensure_current().is_err()
            || !core.flow().is_connected()
            || core.page.view.borrow().approval_mode == mode
        {
            return;
        }
        self.sound(crate::interaction_audio::Cue::Press);
        spawn_local(async move {
            let result = core
                .flow()
                .set_approval_mode(core.scope.clone(), mode)
                .await
                .and_then(|view| core.accept(view, |_| ()));
            updates.finish(result);
        });
    }

    fn select(&mut self, value: String, _: &mut Tx) {
        let result = (|| {
            let core = self.core().ok_or(FlowError::Disconnected)?;
            core.ensure_current()?;
            if !core.page.controls_ready() || core.page.settings_blocked() {
                return Err(FlowError::HistoryBusy);
            }
            crate::composer::resolve(&core.page.view.borrow(), &value)
                .map_err(FlowError::InvalidInput)?;
            core.page.execution_preference.borrow_mut().remember(&value);
            Ok(())
        })();
        match result {
            Ok(()) => {
                if self.selection != value {
                    self.cancel_next();
                    self.celebration = self.celebration.wrapping_add(1);
                }
                self.selection = value;
                if !self.supports_task_tab() {
                    self.task_tab.enabled = false;
                }
                self.sound(crate::interaction_audio::Cue::Tick);
                self.menu = None;
                self.draft.focused = true;
            }
            Err(error) => self.fail(error),
        }
    }

    fn supports_task_tab(&self) -> bool {
        self.core().is_some() && !self.selection.is_empty() && !self.selection.starts_with("page:")
    }

    fn send(&mut self, tx: &mut Tx) {
        if self.dictation.active() { return; }
        // Only an old message can be left here; it goes with the question.
        self.dictation.cancel();
        if self.can_wait() {
            if let Some(queued) = &self.next {
                if !queued.matches(&self.draft.text) {
                    self.cancel_next();
                    return;
                }
                let extended = match queue::extend_question(
                    queued.confirmed(),
                    queued.unsent(&self.draft.text).unwrap_or(""),
                ) {
                    Ok(Some(extended)) => extended,
                    Ok(None) => return,
                    Err(()) => return self.fail(FlowError::Host("This prompt does not fit after what you wrote.".into())),
                };
                self.sound(crate::interaction_audio::Cue::Press);
                let draft = format!("{extended}\n");
                if let Some(queued) = &mut self.next {
                    queued.confirm(extended);
                }
                self.replace_draft(draft);
                return;
            }
            let submitted = match queue::first_question(&self.draft.text) {
                Ok(submitted) => submitted,
                Err(()) => return self.fail(FlowError::Host("This prompt does not fit after what you wrote.".into())),
            };
            // `/usage` opens the token totals instead of asking the model.
            if submitted == "/usage" {
                self.clear_draft();
                return self.open_stats(tx);
            }
            let fence = if let Some(follow) = self.gateway().and_then(|g| g.follow_up()) {
                Some(NextFence::Gateway(follow))
            } else if self.gateway().is_none() {
                task_queue::fence(self).map(NextFence::Task)
            } else {
                None
            };
            if let Some(fence) = fence {
                self.sound(crate::interaction_audio::Cue::Press);
                let draft = format!("{submitted}\n");
                self.next = Some(queue::Queued::new(fence, submitted));
                self.replace_draft(draft);
            }
            return;
        }
        if self.next.as_ref().is_some_and(|queued| matches!(&queued.fence, NextFence::Task(_))) {
            task_queue::upkeep(self);
            return;
        }
        if self.next.as_ref().is_some_and(|queued| !queued.matches(&self.draft.text)) {
            self.cancel_next();
            return;
        }
        if let Some(queued) = &self.next
            && match &queued.fence {
                NextFence::Gateway(follow) => !self.gateway().is_some_and(|g| follow.completed(g)),
                NextFence::Task(_) => true,
            }
        {
            self.cancel_next();
            return;
        }
        let submitted = match &self.next {
            Some(queued) => queued.submitted(&self.draft.text).unwrap_or_default(),
            None => self.draft.text.trim().to_owned(),
        };
        if submitted.is_empty() {
            self.cancel_next();
            return;
        }
        if submitted == "/usage" {
            let queued = self.next.take().is_some();
            self.settle_sent(&submitted, queued);
            return self.open_stats(tx);
        }
        let with_pictures = self.gateway().is_some_and(|g| !g.pictures.draft.borrow().is_empty());
        if !self.can_send() {
            self.cancel_next();
            return;
        }
        let fence = match self.next.take() {
            Some(queued) => match queued.fence {
                NextFence::Gateway(follow) => Some(follow),
                NextFence::Task(_) => None,
            },
            None => None,
        };
        if !with_pictures && self.collect_rows(&submitted, fence.clone()) {
            return;
        }
        self.send_question(fence, submitted);
    }

    fn send_question(&mut self, fence: Option<gateway::FollowUp>, text: String) {
        let (Some(gateway), Some(updates)) = (self.gateway().cloned(), self.updates.clone()) else {
            return self.start_run(self.draft.text.clone(), false);
        };
        if gateway.everywhere() && !gateway.pictures.draft.borrow().is_empty() {
            return self.fail(FlowError::Host("Turn off Search everything to ask about pictures.".into()));
        }
        self.sound(crate::interaction_audio::Cue::Pulse);
        let sent = gateway.pictures.ids();
        spawn_local(async move {
            let asked = gateway.ask(gateway::Question::Draft(text, sent, fence), Rc::clone(&updates)).await;
            updates.finish(asked);
        });
    }

    /// Without the companion: asks the unanswered question again.
    fn ask_again(&mut self, generation: u64) {
        let (Some(gateway), Some(updates)) = (self.gateway().cloned(), self.updates.clone()) else { return };
        self.sound(crate::interaction_audio::Cue::Pulse);
        spawn_local(async move {
            let asked = gateway.ask(gateway::Question::Retry(generation), Rc::clone(&updates)).await;
            updates.finish(asked);
        });
    }

    /// Summarizes the saved page through the selected route, leaving the draft as it is.
    fn summarize(&mut self, _: &mut Tx) {
        if self.can_start() {
            self.start_run(SUMMARY_REQUEST.into(), true);
        }
    }

    fn start_run(&mut self, text: String, summary: bool) {
        self.start_run_at(self.selection.clone(), text, summary, !summary);
    }

    /// Lends the chat's page to a desktop app that asked for it; the draft stays.
    fn lend_tab(&mut self, app: &str, label: &str) {
        self.start_run_at(format!("app:{app}"), format!("Lend this tab to {label}"), false, false);
    }

    /// Starts a run at `destination`; `drafted` says its text came from the composer.
    fn start_run_at(&mut self, destination: String, text: String, summary: bool, drafted: bool) {
        let _ = self.start_run_requested(destination, text, summary, drafted, None);
    }

    fn start_task_delivery(
        &mut self,
        fence: Rc<task_queue::TaskFence>,
        text: String,
    ) -> Result<(String, Rc<Cell<bool>>), FlowError> {
        // Automatic delivery never opens a new task tab and always checks the refreshed view.
        let cancelled = Rc::new(Cell::new(false));
        let request = self.start_run_requested(
            fence.selection().to_owned(),
            text,
            false,
            false,
            Some((fence, Rc::clone(&cancelled))),
        )?;
        Ok((request, cancelled))
    }

    fn start_run_requested(
        &mut self,
        destination: String,
        text: String,
        summary: bool,
        drafted: bool,
        queued: Option<(Rc<task_queue::TaskFence>, Rc<Cell<bool>>)>,
    ) -> Result<String, FlowError> {
        let core = self.core().cloned().ok_or(FlowError::Disconnected)?;
        let updates = self.updates.clone().ok_or(FlowError::Disconnected)?;
        let queued_accept = queued.is_some();
        let admitted = (|| {
            let request_id = identity()?;
            let check = queued.map(|(fence, cancelled)| {
                Box::new(move |view: &crate::model::PageView,
                               flow: &crate::flow::FlowClient,
                               destination: &crate::composer::Destination| {
                    !cancelled.get() && fence.matches_refreshed(view, flow, destination)
                }) as Box<dyn Fn(&crate::model::PageView, &crate::flow::FlowClient, &crate::composer::Destination) -> bool>
            });
            let request = UiRunRequest {
                thread: core.scope.conversation.clone(),
                id: request_id.clone(),
                message: identity()?,
                destination,
                text: UserText::try_from(text.as_str())?,
                task_tab: if drafted && self.supports_task_tab() {
                    self.task_tab.take_address(&text)
                } else {
                    None
                },
                mode: match self.mode {
                    Mode::Configured => "configured",
                    Mode::Plan => "plan",
                }
                .into(),
                summary,
                queued: check,
            };
            let events = Rc::clone(&updates);
            let accepted = request_id.clone();
            let draft = (drafted && !queued_accept).then(|| text.clone());
            let running = core.run(request, move |event| {
                // RunStream's RunStarted carries the UI request id, not the native run id.
                if matches!(&event, Event::RunStarted { run_id, .. } if run_id == &accepted) {
                    if queued_accept {
                        events.presentation.borrow_mut().accepted_queue = Some(accepted.clone());
                    } else if let Some(text) = &draft {
                        events.presentation.borrow_mut().accepted_draft = Some(text.clone());
                    }
                }
                events.event(event)
            })?;
            Ok::<_, FlowError>((request_id, running))
        })();
        match admitted {
            Ok((request_id, running)) => {
                self.sound(crate::interaction_audio::Cue::Pulse);
                self.conversations.invalidate_archive();
                updates.presentation.borrow_mut().error = None;
                self.menu = None;
                spawn_local(async move {
                    updates.finish(running.await);
                });
                Ok(request_id)
            }
            Err(error) => {
                self.fail(error.clone());
                Err(error)
            }
        }
    }

    fn capture(&mut self, _: &mut Tx) {
        let Some(core) = self.core() else { return };
        let Some(updates) = self.updates.clone() else {
            return;
        };
        match core.capture() {
            Ok(capturing) => {
                self.sound(crate::interaction_audio::Cue::Press);
                self.menu = None;
                self.draft.focused = true;
                spawn_local(async move {
                    updates.finish(capturing.await);
                });
            }
            Err(error) => self.fail(error),
        }
    }

    fn stop(&mut self, tx: &mut Tx) {
        let Some(updates) = self.updates.clone() else {
            return;
        };
        // The waiting questions stay in the prompt box.
        self.cancel_next();
        if updates.stop_rows() {
            tx.focus("collect-resume");
            return;
        }
        if let Some(gateway) = self.gateway() {
            self.sound(crate::interaction_audio::Cue::Release);
            updates.finish(gateway.stop(&updates));
            return;
        }
        if let Some(active) = &self.observation {
            match active.stop() {
                Ok(stopping) => {
                    self.sound(crate::interaction_audio::Cue::Release);
                    spawn_local(async move {
                        updates.finish(stopping.await.map(|_| ()));
                    });
                }
                Err(error) => self.fail(error),
            }
            return;
        }
        let Some(core) = self.core() else { return };
        let ui = match &*core.owner.borrow() {
            Owner::Starting { ui, .. } | Owner::Running { ui, .. } => ui.clone(),
            _ => return,
        };
        match core.stop(&ui) {
            Ok(stopping) => {
                self.sound(crate::interaction_audio::Cue::Release);
                spawn_local(async move {
                    updates.finish(stopping.await.map(|_| ()));
                });
            }
            Err(error) => self.fail(error),
        }
    }

    /// A lost companion is asked for by itself, once a minute at most; the button stays for the rest.
    fn reconnect_lost(&mut self, tx: &mut Tx) {
        let Some(core) = self.core() else { return };
        let connection = connection::UiConnectionSnapshot::read(core);
        if let Some(updates) = &self.updates {
            if connection.connected() {
                updates.presentation.borrow_mut().update_advice = None;
            } else if updates.presentation.borrow().update_advice.is_some() {
                return;
            }
        }
        let now = js_sys::Date::now();
        if !connection.connected() && connection.can_reconnect() && now - self.reconnected > 60_000.0 {
            self.reconnected = now;
            self.reconnect(tx);
        }
    }

    fn reconnect(&mut self, _: &mut Tx) {
        let Some(core) = self.core() else { return };
        let Some(updates) = self.updates.clone() else {
            return;
        };
        let recovery = (|| {
            core.ensure_current()?;
            if !connection::UiConnectionSnapshot::read(core).can_reconnect() {
                return Err(FlowError::HistoryBusy);
            }
            connection::Recovery::begin(Rc::clone(&core.page))
        })();
        match recovery {
            Ok(recovery) => spawn_local(async move {
                updates.finish(recovery.retry().await);
            }),
            Err(error) => self.fail(error),
        }
    }

    fn review(&mut self, _: &mut Tx) {
        draft::flush();
        if web_sys::window().is_none_or(|window| window.location().reload().is_err()) {
            self.fail(FlowError::Host("The chat could not reload.".into()));
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.preferences.close();
        if self.gateway().is_some()
            && let Some((waiting, _)) = self.projects.after_delete.take().filter(|(q, _)| !q.is_empty())
        {
            let mut text = draft::restore(draft::BROWSER).unwrap_or_default();
            text.push_str(&crate::prompt_suffix(&text, waiting).0);
            draft::changed(draft::BROWSER, &text);
            draft::flush();
        }
        if let Some(updates) = &self.updates {
            updates.closed.set(true);
        }
        if let Some(active) = &self.observation {
            active.detach();
        }
        if let Some(core) = self.core() {
            core.page.changed.borrow_mut().take();
        }
    }
}

fn identity() -> Result<String, FlowError> {
    let crypto = crate::get(&js_sys::global(), "crypto")
        .map_err(|_| FlowError::Protocol("Request identity is unavailable.".into()))?;
    crate::call(&crypto, "randomUUID", &[])
        .ok()
        .and_then(|value| value.as_string())
        .filter(|value| crate::ag_ui::valid_id(value))
        .ok_or_else(|| FlowError::Protocol("Request identity is unavailable.".into()))
}

async fn prepare_core(core: Rc<Core>, updates: &Rc<Updates>) -> Result<Rc<Core>, FlowError> {
    let history = core.history(None).await?;
    if updates.closed.get() {
        return Err(FlowError::Disconnected);
    }
    {
        let mut presentation = updates.presentation.borrow_mut();
        presentation.messages.replace_archive(history.messages)?;
        presentation.older_cursor = history.older_cursor;
    }
    let weak = Rc::downgrade(updates);
    *core.page.changed.borrow_mut() = Some(Rc::new(move || {
        if let Some(updates) = weak.upgrade() {
            updates.changed();
        }
    }));
    Ok(core)
}

fn setup(state: &mut State, wake: ::rune::Waker) {
    state.preferences.setup(wake.clone());
    state.page_tools.setup(wake.clone(), state.stats.consent.clone());
    state.stats.setup(wake.clone());
    let updates = Updates::new(wake, state.conversations.archive_epoch());
    state.updates = Some(Rc::clone(&updates));
    spawn_local(async move {
        if store::accepted().await {
            connect(&updates).await;
        } else {
            updates.presentation.borrow_mut().notice = Some(true);
            updates.changed();
        }
    });
}

/// Starts the chat: the companion's conversation, or what `poll` opens when it is not there.
async fn connect(updates: &Rc<Updates>) {
    tasks::load();
    updates.presentation.borrow_mut().notice = Some(false);
    updates.changed();
    let connected = async {
        let flow = FlowClient::connect().await?;
        let view = flow.current_page().await?;
        let core = UiBridge::from_view(flow, view)?.core;
        if projects::recover_chat(&core).await.is_err() {
            updates.presentation.borrow_mut().error =
                Some("Could not finish cleaning up a deleted chat. Reopen the panel to retry.".into());
        }
        prepare_core(core, updates).await
    }
    .await;
    if !updates.closed.get() {
        updates.presentation.borrow_mut().connected = Some(connected);
        updates.changed();
    }
}

fn poll(state: &mut State, now: f64, tx: &mut Tx) -> bool {
    if state.query.as_ref().is_some_and(|panel| !panel.current(state)) {
        bigquery::close(state, tx);
        return true;
    }
    if state.pins.as_ref().is_some_and(|panel| !panel.current(state)) {
        pins::close(state, tx);
        return true;
    }
    let page = state.destination.filter(|_| state.settings_open);
    let stats_visible = state.stats_open || page == Some(Destination::Activity);
    let mut appearance_changed = state.preferences.poll()
        | state.page_tools.poll(tx, page)
        | stats::sync_chat(state, stats_visible)
        | state.stats.poll(stats_visible, tx);
    if let Some(notice) = &mut state.stop_notice {
        let until = notice.expires.get_or_insert_with(|| {
            let duration = std::time::Duration::from_secs(5);
            tx.wake_after(duration);
            now + duration.as_secs_f64()
        });
        if now >= *until {
            state.stop_notice = None;
            appearance_changed = true;
        }
    }
    if let Some(preferred) = state.page_tools.take_preferred() {
        if matches!(state.session, Session::Failed) {
            state.review(tx);
        } else if preferred["route"] == "openrouter"
            && let Some(model) = preferred["model"].as_str()
            && let Some(gateway) = state.gateway()
        {
            gateway.use_openrouter(model);
            appearance_changed = true;
        }
    }
    let Some(updates) = state.updates.clone() else {
        return appearance_changed;
    };
    corrections::sync(state);
    if state.task_delivery.is_some()
        || state.next.as_ref().is_some_and(|queued| matches!(&queued.fence, NextFence::Task(_)))
    {
        appearance_changed |= task_queue::upkeep(state);
    }
    if !updates.dirty.replace(false) {
        return appearance_changed;
    }
    let notice = updates.presentation.borrow_mut().notice.take();
    if let Some(notice) = notice {
        state.session = if notice { Session::Notice(data_use::load()) } else { Session::Connecting };
    }
    let connected = updates.presentation.borrow_mut().connected.take();
    if let Some(connected) = connected {
        match connected {
            Ok(core) => {
                if let Some(closing) = state.tabs.closing() {
                    draft::close_chat(&core.scope.store, closing);
                }
                let (draft, focus_tab) = state.tabs.arrive(&core.scope.conversation);
                state.conversations.update_titles(&mut state.tabs);
                state
                    .conversations
                    .set_older_cursor(updates.presentation.borrow_mut().older_cursor.take(), false);
                let restored = draft.filter(|text| !text.is_empty())
                    .or_else(|| draft::restore((&core.scope.store, &core.scope.conversation)));
                state.selection = core
                    .page
                    .execution_preference
                    .borrow()
                    .value()
                    .or_else(|| {
                        crate::composer::choices::list(Some(&core.page.view.borrow()))
                            .into_iter()
                            .find(|choice| choice.enabled)
                            .map(|choice| choice.value.into_owned())
                    })
                    .unwrap_or_default();
                let active = core
                    .page
                    .view
                    .borrow()
                    .runs
                    .iter()
                    .find(|run| !run.status.is_terminal())
                    .map(|run| Rc::new(active::Active::new(Rc::clone(&core), run)));
                updates.restore_rows(&collect::companion_key(&core.scope.store, &core.scope.conversation));
                state.session = Session::Ready(core);
                if let Some(text) = restored { state.replace_draft(text); }
                state.flush_after_delete(tx);
                if let Some(core) = state.core().cloned() {
                    state.conversations.refresh_titles(&core, &updates);
                }
                if focus_tab {
                    let id = &state.core().unwrap().scope.conversation;
                    state.focus_tab_after_titles = Some(format!("chat-tab-{id}"));
                } else {
                    tx.focus("rune-composer-field");
                }
                if let Some(active) = active {
                    let observing = identity().and_then(|id| {
                        let events = Rc::clone(&updates);
                        active.watch(id, move |event| events.event(event))
                    });
                    match observing {
                        Ok(observing) => {
                            state.observation = Some(active);
                            let completion = Rc::clone(&updates);
                            spawn_local(async move {
                                completion.finish(observing.await);
                            });
                        }
                        Err(error) => state.fail(error),
                    }
                }
            }
            Err(error) => {
                // Without the companion, the extension's own model gateway can still answer. The
                // panel stays connecting until its routes are known, so nobody with a model is
                // first told to set one up.
                state.fail(error);
                state.session = Session::Connecting;
                let opening = Rc::clone(&updates);
                spawn_local(async move {
                    let gateway = gateway::Gateway::open(&opening).await;
                    let setup = gateway.is_none();
                    *opening.gateway.borrow_mut() = Some(gateway);
                    opening.changed();
                    // Only the setup screen uses the page's own key sentences.
                    if setup && !opening.closed.get() && let Some(found) = gateway::key_sentences().await {
                        *opening.key_sentences.borrow_mut() = Some(found);
                        opening.changed();
                    }
                });
            }
        }
    }
    // A tab switch that came while an answer was on its way brings its page's chat now.
    if let Some(gateway) = state.gateway().cloned()
        && !updates.collecting()
        && let Some(url) = gateway.idle_pending()
    {
        // The waiting questions were for the chat of the page they were typed on.
        if !gateway.shows(&url) { state.cancel_next(); }
        let updates = Rc::clone(&updates);
        spawn_local(async move { gateway.follow(&url, &updates).await });
    }
    match updates.gateway.borrow_mut().take() {
        Some(Some(gateway)) => {
            state.session = Session::Gateway(Rc::clone(&gateway));
            updates.presentation.borrow_mut().error = None;
            if state.draft.text.is_empty() && let Some(text) = draft::restore(projects::draft_key(&gateway.key.borrow())) {
                state.replace_draft(text);
            }
            // The page's summary, where the summary settings call for one.
            state.summarize_page(false);
        }
        Some(None) => state.session = Session::Failed,
        None => (),
    }
    if let Some(core) = state.core().cloned() {
        let running = state.running();
        match state.conversations.poll(&core, running, &mut state.tabs) {
            Some(conversations::Completion::Navigation(core)) => {
                if let Some(deleted) = state.conversations.take_pending_delete() {
                    state.tabs.closing = Some(deleted);
                }
                projects::arrived(state, &core, tx);
                state.switch_core(core, &updates);
                return true;
            }
            Some(conversations::Completion::Search) => {
                state.conversations.refresh_titles(&core, &updates);
            }
            Some(conversations::Completion::Archive(page, older)) => {
                let replaced = updates
                    .presentation
                    .borrow_mut()
                    .messages
                    .replace_archive(page.messages);
                match replaced {
                    Ok(()) => {
                        state.conversations.invalidate_archive();
                        state.conversations.set_older_cursor(page.older_cursor, older);
                    }
                    Err(error) => state.fail(error),
                }
            }
            None => {}
        }
        if !state.conversations.busy
            && !matches!(*core.owner.borrow(), Owner::Navigating(_))
            && state.conversations.take_pending_delete().is_some()
        {
            state.flush_after_delete(tx);
        }
        projects::navigation_error(state);
        if updates.titles_dirty.get()
            && !state.conversations.busy
            && !core.history_loading.get()
            && !state.running()
        {
            updates.titles_dirty.set(false);
            state.conversations.refresh_titles(&core, &updates);
        }
        if !state.conversations.busy
            && let Some(key) = state.focus_tab_after_titles.take()
        {
            tx.focus(key);
        }
    }
    let accepted = updates.presentation.borrow_mut().accepted_draft.take();
    if let Some(accepted) = accepted
        && state.draft.text == accepted
    {
        state.clear_draft();
    }
    if !state.running() {
        state.observation = None;
        // After a failed answer the questions stay for the reader to decide.
        if state.next.as_ref().is_some_and(|queued| matches!(&queued.fence, NextFence::Gateway(_))) {
            if updates.presentation.borrow().error.is_none() && !state.dictation.active() {
                state.send(tx);
            } else {
                state.cancel_next();
            }
        }
    }
    if state.selection.is_empty()
        && let Some(choice) = state.choices().into_iter().find(|choice| choice.enabled)
    {
        state.selection = choice.value.into_owned();
    }
    replies::sync(state);
    pi_replies::sync(state);
    secrets::sync(state);
    if let Some(core) = state.core().cloned() {
        if let Some(removed) = state.settings.sync(&core)
            && state.settings_open && state.destination == Some(removed)
        {
            state.settings_back(tx);
        }
        state.sources.sync(&core, &updates);
        let presentation = updates.presentation.borrow();
        state
            .activities
            .sync(&core, &updates, &presentation.messages);
        if state
            .answers
            .sync(&state.activities, &presentation.messages.messages, &updates)
            .is_err()
        {
            drop(presentation);
            state.fail(FlowError::Host(
                "The interactive answer could not be opened.".into(),
            ));
        }
    } else {
        state.settings.clear_keys();
    }
    state.reconnect_lost(tx);
    let followup = updates.presentation.borrow_mut().followup.take();
    if let Some(followup) = followup {
        state.proposed_followup = Some(followup);
    }
    if state
        .proposed_followup
        .as_ref()
        .is_some_and(|followup| !followup.is_current(&state.activities))
    {
        state.proposed_followup = None;
    }
    true
}

fn followup_controls<S: 'static>(
    p: &preferences::Palette,
    typography: preferences::Typography,
    add: fn(&mut S, &mut Tx),
    dismiss: fn(&mut S, &mut Tx),
) -> El {
    cards::choices([("Add to draft", add), ("Dismiss", dismiss)].map(|(label, action)| {
        let pill = cards::pill(p, typography, label, label.into(), true, label == "Add to draft");
        cards::press(pill, typography, true, action).on_key(move |state: &mut S, key, tx| composer::enter(state, key, tx, action))
    }))
}

/// A way back after the companion was lost or the chat fell behind.
fn recovery(p: &preferences::Palette, typography: preferences::Typography, label: &'static str, enabled: bool, action: fn(&mut State, &mut Tx)) -> El {
    let pill = cards::pill(p, typography, label, label.into(), enabled, true);
    let pill = if enabled { pill.press(typography.press).press_scale(theme::PRESS_SCALE).on_press_tx(action) } else { pill };
    pill.on_key(move |state: &mut State, key, tx| composer::enter(state, key, tx, action))
}

#[cfg(test)]
mod followup_tests {
    use super::*;
    use ::rune::{Env, Key, KeyEvent, Mods, Runtime};

    #[test]
    fn address_bar_preserves_selected_text_and_fits_only_whole_characters() {
        let mut state = State::default();
        let draft = "a".repeat(metldr_conversation::MAX_QUESTION_BYTES - 5);
        state.replace_draft(&draft);
        state.draft.anchor = 0;
        state.address_bar_draft("é🦀".into(), &mut Tx::default());
        assert_eq!(state.draft.text, format!("{draft}\n\né"));
        state.address_bar_draft("more".into(), &mut Tx::default());
        assert_eq!(state.draft.text, format!("{draft}\n\né"));
    }

    fn sample_plan(state: crate::model::PlanState) -> crate::model::TaskPlanView {
        crate::model::TaskPlanView {
            proposer: "Agent".into(),
            run: serde_json::from_value(serde_json::json!("0123456789abcdef0123456789abcdef:1"))
                .unwrap(),
            goal: "Find information".into(),
            intended_effects: vec!["Open a page".into()],
            scope: "One site".into(),
            revision: 7,
            state,
        }
    }

    #[test]
    fn declined_plan_has_no_buttons_and_untrusted_input_is_ignored() {
        fn view(_: &State, _: &mut Cx<State>) -> El {
            cards::plan(
                &sample_plan(crate::model::PlanState::Declined),
                true,
                &cards::Shown::default(),
                &preferences::Palette::for_theme("light"),
                preferences::Typography::new(1.0, &preferences::Palette::for_theme("light")),
                State::decide_plan,
            )
        }
        let mut rt = Runtime::new(State::default(), view, (640.0, 300.0), Env::default());
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|el| el.role == "group" && el.label.as_deref() == Some("Task plan"))
        );
        assert!(
            elements
                .iter()
                .any(|el| el.text.as_deref() == Some("Declined"))
        );
        assert!(!elements.iter().any(|el| el.role == "button"));
        let plan = sample_plan(crate::model::PlanState::Proposed);
        assert!(!Tx::default().consume_activation(&plan_key(&plan, true)));
        assert_ne!(plan_key(&plan, true), plan_key(&plan, false));
    }

    fn plan_card(plan: &crate::model::TaskPlanView) -> El {
        cards::plan(
            plan,
            true,
            &cards::Shown::default(),
            &preferences::Palette::for_theme("light"),
            preferences::Typography::new(1.0, &preferences::Palette::for_theme("light")),
            State::decide_plan,
        )
    }

    fn card_buttons_and_status(
        view: fn(&State, &mut Cx<State>) -> El,
    ) -> (Vec<String>, Vec<String>) {
        let mut rt = Runtime::new(State::default(), view, (640.0, 400.0), Env::default());
        rt.frame(0.0);
        let elements = rt.elements();
        let buttons = elements
            .iter()
            .filter(|el| el.role == "button")
            .filter_map(|el| el.label.clone())
            .collect();
        let status = elements
            .iter()
            .filter(|el| el.role == "status")
            .filter_map(|el| el.text.clone())
            .collect();
        (buttons, status)
    }

    #[test]
    fn an_approved_plan_has_no_buttons_and_the_mode_command_names_the_mode() {
        fn approved(_: &State, _: &mut Cx<State>) -> El {
            plan_card(&sample_plan(crate::model::PlanState::Approved))
        }
        let (buttons, _) = card_buttons_and_status(approved);
        assert!(buttons.is_empty());
        assert_eq!(
            crate::flow::approval_mode(crate::model::ApprovalMode::Full),
            serde_json::json!({"op":"set_approval_mode", "mode":"full"})
        );
    }

    #[derive(Default)]
    struct PlanTest {
        shown: cards::Shown,
        pending: RefCell<Option<(RunId, u32)>>,
        replies: Vec<serde_json::Value>,
    }

    fn test_plan_view(state: &PlanTest, _: &mut Cx<PlanTest>) -> El {
        let plan = sample_plan(crate::model::PlanState::Proposed);
        let enabled = state.pending.borrow().as_ref() != Some(&(plan.run.clone(), plan.revision));
        cards::plan(
            &plan,
            enabled,
            &state.shown,
            &preferences::Palette::for_theme("light"),
            preferences::Typography::new(1.0, &preferences::Palette::for_theme("light")),
            |state: &mut PlanTest, plan, approve, _| {
                *state.pending.borrow_mut() = Some((plan.run.clone(), plan.revision));
                state
                    .replies
                    .push(crate::flow::plan_reply(&plan.run, plan.revision, approve));
            },
        )
    }

    #[test]
    fn a_yes_counts_only_once_its_card_has_been_there_for_half_a_second() {
        #[derive(Default)]
        struct Steps {
            shown: cards::Shown,
            answers: Vec<(&'static str, bool)>,
        }
        fn step() -> browser_actions::UiBrowserAction {
            let action = browser_actions::pending_action();
            let display = crate::browser_action_display::display(&action);
            browser_actions::UiBrowserAction { action, display, approve: true, decline: true }
        }
        fn both(state: &Steps, _: &mut Cx<Steps>) -> El {
            let p = preferences::Palette::for_theme("light");
            let t = preferences::Typography::new(1.0, &p);
            let plan = sample_plan(crate::model::PlanState::Proposed);
            col()
                .w_full()
                .child(cards::plan(&plan, true, &state.shown, &p, t, |state: &mut Steps, _, approve, _| {
                    state.answers.push(("plan", approve))
                }))
                .child(cards::action(&step(), &state.shown, &p, t, |state: &mut Steps, decision, _| {
                    state.answers.push(("step", decision.approve))
                }))
        }
        let plan = sample_plan(crate::model::PlanState::Proposed);
        let action = step().action;
        let key = |approve| browser_actions::DecisionKey { id: action.id.clone(), revision: action.revision, approve }.element_key();
        let mut rt = Runtime::new(Steps::default(), both, (640.0, 900.0), Env::default());
        let mut press = |key: &str, since: f64| {
            rt.frame(0.0);
            rt.state.shown.draw(format!("{key} {since}"), cards::now_ms() - since);
            let [x, y, w, h] = rt.elements().into_iter().find(|el| el.key.as_deref() == Some(key)).unwrap().rect;
            rt.pointer_down(x + w / 2.0, y + h / 2.0);
            rt.pointer_up(x + w / 2.0, y + h / 2.0);
            rt.frame(0.0);
            std::mem::take(&mut rt.state.answers)
        };
        for (card, yes, no) in [("plan", plan_key(&plan, true), plan_key(&plan, false)), ("step", key(true), key(false))] {
            assert!(press(&yes, 0.0).is_empty(), "{card}");
            assert_eq!(press(&no, 0.0), [(card, false)]);
            assert_eq!(press(&yes, 500.0), [(card, true)]);
        }
    }

    #[test]
    fn enter_approves_the_displayed_revision_once() {
        let mut rt = Runtime::new(
            PlanTest::default(),
            test_plan_view,
            (640.0, 300.0),
            Env::default(),
        );
        rt.state.shown.draw("plan".into(), cards::now_ms() - 500.0);
        rt.set_tab_visits_controls(true);
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        let plan = sample_plan(crate::model::PlanState::Proposed);
        assert_eq!(
            rt.elements()
                .iter()
                .find(|el| el.focused)
                .and_then(|el| el.key.as_deref()),
            Some(plan_key(&plan, true).as_str())
        );
        let enter = KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        };
        rt.key(enter.clone());
        rt.repeat_key(enter);
        rt.frame(0.0);
        assert_eq!(
            rt.state.replies,
            vec![
                serde_json::json!({"op":"plan_reply", "run":plan.run, "revision":7, "approve":true})
            ]
        );
    }

    #[test]
    fn failed_reply_reenables_buttons_without_clearing_newer_work() {
        let plan = sample_plan(crate::model::PlanState::Proposed);
        let state = PlanTest::default();
        *state.pending.borrow_mut() = Some((plan.run.clone(), plan.revision));
        let mut rt = Runtime::new(state, test_plan_view, (640.0, 300.0), Env::default());
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .filter(|el| el.role == "button")
                .all(|el| !el.focusable)
        );
        finish_plan(&rt.state.pending, &plan.run, plan.revision + 1);
        assert!(rt.state.pending.borrow().is_some());
        finish_plan(&rt.state.pending, &plan.run, plan.revision);
        let mut rt = Runtime::new(rt.state, test_plan_view, (640.0, 300.0), Env::default());
        rt.frame(0.0);
        let buttons: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|el| el.role == "button")
            .collect();
        assert_eq!(buttons.len(), 2);
        assert!(buttons.iter().all(|el| el.focusable));
    }

    #[test]
    fn replacing_an_answer_with_the_same_id_updates_its_text() {
        let updates = Updates::new(std::sync::Arc::new(|| {}), Default::default());
        let mut rt = Runtime::new(State::default(), view, (640.0, 600.0), Env::default());
        rt.update(|state, _| state.updates = Some(updates.clone()));
        for text in ["Before", "Change"] {
            rt.update(|_, _| {
                let answer = crate::ag_ui::AgUiMessage::Assistant { id: "same".into(), content: text.into() };
                updates.presentation.borrow_mut().messages.replace_archive(vec![answer]).unwrap();
            });
            rt.frame(0.0);
            assert!(rt.accessibility_json().to_string().contains(text));
        }
        assert!(!rt.accessibility_json().to_string().contains("Before"));
    }

    #[test]
    fn message_roles_and_startup_error_match_the_reference() {
        let updates = Updates::new(std::sync::Arc::new(|| {}), Rc::new(Cell::new(0)));
        {
            let mut presentation = updates.presentation.borrow_mut();
            presentation.error = Some("Connection failed".into());
            presentation
                .messages
                .replace_archive(vec![
                    crate::ag_ui::AgUiMessage::User {
                        id: "user".into(),
                        content: "Question".into(),
                    },
                    crate::ag_ui::AgUiMessage::Assistant {
                        id: "assistant".into(),
                        content: "Answer".into(),
                    },
                ])
                .unwrap();
        }
        let mut state = State::default();
        state.session = Session::Failed;
        state.updates = Some(updates);
        let mut rt = Runtime::new(state, view, (640.0, 600.0), Env::default());
        rt.frame(0.0);
        let elements = rt.elements();
        let user = elements
            .iter()
            .find(|el| el.key.as_deref() == Some("user"))
            .unwrap();
        let assistant = elements
            .iter()
            .find(|el| el.key.as_deref() == Some("assistant"))
            .unwrap();
        assert_eq!((user.role, user.label.as_deref()), ("none", None));
        assert_eq!(
            (assistant.role, assistant.label.as_deref()),
            ("article", None)
        );
        let errors: Vec<_> = elements
            .iter()
            .filter(|el| el.text.as_deref() == Some("Connection failed"))
            .collect();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].role, "status");
    }

    #[test]
    fn an_empty_chat_centres_and_an_overflowing_one_starts_at_the_top() {
        fn view(tall: &bool, _: &mut Cx<bool>) -> El {
            col().h_full().child(
                col()
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(
                        col()
                            .key("body")
                            .w_full()
                            .h(if *tall { 300.0 } else { 40.0 })
                            .my_auto(),
                    )
                    .scroll(ScrollSpec { stick_bottom: false }),
            )
        }
        for (tall, top) in [(false, 30.0), (true, 0.0)] {
            let mut rt = Runtime::new(tall, view, (200.0, 100.0), Env::default());
            rt.frame(0.0);
            let body = rt
                .elements()
                .into_iter()
                .find(|el| el.key.as_deref() == Some("body"))
                .unwrap();
            assert_eq!(body.rect[1], top);
        }
    }

    #[test]
    fn enter_activates_each_followup_once_and_ignores_repeat() {
        fn view(_: &[u32; 2], _: &mut Cx<[u32; 2]>) -> El {
            followup_controls(
                &preferences::Palette::for_theme("light"),
                preferences::Typography::new(1.0, &preferences::Palette::for_theme("light")),
                |counts: &mut [u32; 2], _| counts[0] += 1,
                |counts: &mut [u32; 2], _| counts[1] += 1,
            )
        }
        let mut rt = Runtime::new([0, 0], view, (640.0, 100.0), Env::default());
        rt.set_tab_visits_controls(true);
        rt.frame(0.0);
        for (label, expected) in [("Add to draft", [1, 0]), ("Dismiss", [1, 1])] {
            rt.key(KeyEvent {
                key: Key::Tab,
                mods: Mods::default(),
            });
            rt.frame(0.0);
            assert_eq!(
                rt.elements()
                    .into_iter()
                    .find(|el| el.focused)
                    .and_then(|el| el.key)
                    .as_deref(),
                Some(label)
            );
            let enter = KeyEvent {
                key: Key::Enter,
                mods: Mods::default(),
            };
            rt.key(enter.clone());
            rt.repeat_key(enter);
            rt.frame(0.0);
            assert_eq!(rt.state, expected);
        }
    }

    #[test]
    fn queued_prefix_edits_cancel_and_unsent_whitespace_survives_sending() {
        let queued = |confirmed: &str| {
            queue::Queued::new(NextFence::Gateway(gateway::test_follow()), confirmed.to_owned())
        };
        let mut state = State::default();
        state.replace_draft("one\nnext");
        state.next = Some(queued("one"));
        state.draft.replace_text("🦀");
        state.draft_changed();
        assert!(state.next.is_none());
        state.replace_draft("one\n  unsent  \n");
        state.settle_sent("one", true);
        assert_eq!(state.draft.text, "  unsent  \n");
        state.replace_draft("one\n");
        state.next = Some(queued("one"));
        state.cancel_next();
        assert_eq!(state.draft.text, "one");
        state.replace_draft("one\n  unsent  \n");
        state.next = Some(queued("one"));
        state.cancel_next();
        assert_eq!(state.draft.text, "one\n  unsent  \n");
    }
}

fn key(state: &mut State, key: &::rune::KeyEvent, tx: &mut Tx) -> bool {
    if key.key == ::rune::Key::Escape && state.dictation.cancel() {
        tx.focus("rune-composer-field");
        return true;
    }
    if state.tasks.open() {
        if key.key == ::rune::Key::Escape {
            state.tasks.close(state.settings_open, tx);
            return true;
        }
        return false;
    }
    if state.query.is_some() {
        if key.key == ::rune::Key::Escape {
            bigquery::close(state, tx);
            return true;
        }
        return false;
    }
    if state.pins.is_some() {
        if key.key == ::rune::Key::Escape {
            pins::back(state, tx);
            return true;
        }
        return false;
    }
    if state.projects.open {
        if key.key == ::rune::Key::Escape {
            projects::close(state, tx);
            return true;
        }
        return false;
    }
    if key.key == ::rune::Key::Escape && state.conversations.is_open() {
        if state.conversations.busy && state.conversations.deleting_chat() {
            return true;
        }
        if state.conversations.is_deleting() {
            state.conversations.keep(tx);
        } else {
            state.conversations.close(tx);
        }
        true
    } else if key.key == ::rune::Key::Escape && state.settings_open {
        state.settings_back(tx);
        true
    } else if key.key == ::rune::Key::Escape && state.stats_open {
        state.close_stats(tx);
        true
    } else if key.is_command('l') && key.mods.shift {
        // Ctrl+Shift+L (Cmd+Shift+L on macOS) summarizes the page, as the old panel did.
        if state.gateway().is_some() {
            state.summarize_page(true);
        } else {
            state.summarize(tx);
        }
        true
    } else if key.key == ::rune::Key::Escape && state.menu.is_some() {
        state.menu = None;
        state.source_engaged = false;
        true
    } else if key.key == ::rune::Key::Escape && state.next.is_some() {
        state.cancel_next();
        true
    } else {
        false
    }
}

/// Names the plan and the browser step that wait for an answer; a new one is a new card.
fn waiting_step(view: &crate::model::PageView) -> String {
    let plan = view.task_plan.as_ref().filter(|plan| plan.state == crate::model::PlanState::Proposed);
    let step = view.browser_actions.iter().find(|action| action.phase == crate::model::BrowserActionPhase::Pending);
    format!("{:?}:{:?}", plan.map(|plan| (&plan.run, plan.revision)), step.map(|action| &action.id))
}

fn plan_key(plan: &crate::model::TaskPlanView, approve: bool) -> String {
    format!(
        "plan:{}:{}:{}",
        plan.run.as_str(),
        plan.revision,
        u8::from(approve)
    )
}

fn finish_plan(pending: &RefCell<Option<(RunId, u32)>>, run: &RunId, revision: u32) {
    let mut pending = pending.borrow_mut();
    if pending
        .as_ref()
        .is_some_and(|key| key.0 == *run && key.1 == revision)
    {
        *pending = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Destination {
    Summaries,
    Dictionaries,
    OfflineModels,
    Prompts,
    Notes,
    Activity,
    Tasks,
    OpenRouter,
    Providers,
    Agents,
    Apps,
    Provider(usize),
    Agent(usize),
}

impl Destination {
    fn parent(self) -> Self {
        match self {
            Self::Provider(_) => Self::Providers,
            Self::Agent(_) => Self::Agents,
            page => page,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Summaries => "Page summaries",
            Self::Dictionaries => "Dictionaries",
            Self::OfflineModels => "Offline models",
            Self::Prompts => "Saved prompts",
            Self::Notes => "Your notes",
            Self::Activity => chat_labels::stats(),
            Self::Tasks => tasks::LIST,
            Self::OpenRouter => "OpenRouter",
            Self::Providers => "Providers",
            Self::Agents => "Agents",
            Self::Apps => "Desktop apps",
            Self::Provider(i) => crate::model::Protocol::KEYED[i].label(),
            Self::Agent(i) => crate::model::AgentKind::ALL[i].label(),
        }
    }

    fn key(self) -> String {
        match self {
            Self::Summaries => "settings-summaries",
            Self::Dictionaries => "settings-dictionaries",
            Self::OfflineModels => "settings-offline-models",
            Self::Prompts => "settings-section-prompts",
            Self::Notes => "settings-notes",
            Self::Activity => "settings-stats",
            Self::Tasks => "settings-section-tasks",
            Self::OpenRouter => "settings-openrouter",
            Self::Providers => "settings-section-providers",
            Self::Agents => "settings-section-agents",
            Self::Apps => "settings-desktop-apps",
            Self::Provider(i) => return format!("settings-provider-{i}"),
            Self::Agent(i) => return format!("settings-agent-{i}"),
        }.into()
    }

    fn row(self, s: &State, selected: Option<Self>, value: &str) -> El {
        rows::value(s, self.key(), self.title(), value, selected == Some(self), move |s, tx| {
            s.stats.invalidate_export();
            s.app_rows.get_mut().clear();
            s.setup_error = false;
            s.settings.clear_keys();
            if self == Self::Tasks {
                return s.tasks.choose("", tx);
            }
            if self == Self::Activity { s.stats.load(); }
            if self == Self::OfflineModels { s.page_tools.check_models(); }
            s.destination = Some(self);
            if selected.is_none() { tx.focus("settings-up"); return; }
            match self {
                Self::Summaries => tx.focus(format!("summary-mode-{}", s.page_tools.summaries.mode)),
                Self::Dictionaries => tx.focus(s.page_tools.first_language()),
                Self::OfflineModels => tx.focus("offline-search"),
                Self::Prompts => tx.focus(if s.page_tools.prompts.editor().is_some() { "prompt-name" } else { "prompt-import" }),
                Self::Notes => tx.focus("notes-text"),
                Self::Activity => tx.focus(s.stats.selected_key()),
                Self::Providers => tx.focus(Self::Provider(0).key()),
                Self::Agents => tx.focus(Self::Agent(0).key()),
                Self::Apps => desktop_apps::focus(s, tx),
                Self::OpenRouter if matches!(s.openrouter, OpenRouter::Connected) => tx.focus("openrouter-paste"),
                _ => tx.focus("openrouter-connect"),
            }
        })
    }
}

impl State {
    fn settings_back(&mut self, tx: &mut Tx) {
        if self.confirm.take().is_some() || self.picker.take().is_some() { return; }
        let Some(page) = self.destination else { return self.close_settings(tx); };
        if page == Destination::Prompts && self.page_tools.prompts.editor().is_some() {
            self.page_tools.prompts.leave(tx, false);
            return;
        }
        self.settings.clear_keys();
        self.stats.invalidate_export();
        self.destination = (page.parent() != page).then(|| page.parent());
        tx.focus(page.key());
    }
}

fn openrouter_controls(s: &State) -> El {
    let enabled = !matches!(s.openrouter, OpenRouter::Waiting);
    let connect = match s.openrouter {
        OpenRouter::Connected => rows::status(s, "OpenRouter connected", false).min_h(d::ROW),
        _ => rows::pending(rows::external(s, "openrouter-connect", if enabled { "Connect OpenRouter" } else { "Connecting…" },
            enabled, State::connect_openrouter), !enabled),
    };
    let paste = rows::external(s, "openrouter-paste", "Paste a key", enabled, |s, _| s.setup_page("welcome.html#openrouter"));
    let mut out = rows::list(s, [connect, paste]);
    if let OpenRouter::Failed(error) = &s.openrouter { out = out.child(rows::status(s, error, true)); }
    out.children(s.setup_error.then(|| rows::status(s, "The setup page could not open.", true)))
}

fn settings_index(s: &State, selected: Option<Destination>, popup: &mut Option<El>) -> El {
    use Destination::*;
    let reading = rows::list(s, [
        Summaries.row(s, selected, s.page_tools.summaries.saved_mode()),
        s.page_tools.lookup(s),
        Dictionaries.row(s, selected, &s.page_tools.selection()),
    ]);
    let count = s.tasks.list.len();
    let tasks = if count == 0 { "None".into() } else { count.to_string() };
    let chat = rows::list(s, [
        s.page_tools.prompts.index(s, selected),
        Notes.row(s, selected, s.page_tools.notes.value()),
        Tasks.row(s, selected, &tasks),
    ]);
    let mut models = Vec::with_capacity(4);
    match &s.session {
        Session::Ready(core) => {
            let view = core.page.view.borrow();
            let ready = view.provider_settings.connections.iter().filter(|c| c.state == crate::model::ProviderConnectionState::Ready).count();
            let n = view.agent_settings.agents.iter().filter(|a| a.profile.is_some()).count();
            models.push(Providers.row(s, selected, &format!("{ready} ready")));
            models.push(Agents.row(s, selected, &format!("{n} profile{}", if n == 1 { "" } else { "s" })));
            models.extend(desktop_apps::index(s, selected, &view.agent_settings.apps));
        }
        Session::Gateway(_) | Session::Failed => {
            let connected = matches!(s.openrouter, self::OpenRouter::Connected);
            models.push(OpenRouter.row(s, selected, if connected { "Connected" } else { "Not connected" }));
        }
        _ => {}
    }
    models.push(OfflineModels.row(s, selected, ""));
    let guide = rows::external(s, "page-tools-guide", "Setup guide", true, |s, _| s.open_setup());
    col().w_full().gap(d::GROUP)
        .child(rows::group(s, "Models", 2, rows::list(s, models)))
        .child(rows::group(s, "Reading", 2, reading))
        .child(rows::group(s, "Chat", 2, chat))
        .child(rows::group(s, "Appearance and sound", 2, s.preferences.view(s, popup)))
        .child(rows::group(s, "Activity and help", 2, rows::list(s, [Activity.row(s, selected, ""), guide])))
        .children(s.setup_error.then(|| rows::status(s, "The setup page could not open.", true)))
}

fn settings_pane(s: &State, title: &str, body: El, wide: bool, index: bool, back: bool) -> El {
    let t = s.preferences.typography();
    let p = s.preferences.palette();
    let start = if !wide { d::INSET } else if index { d::SIDE } else { d::LEAD };
    let end = if wide { d::SIDE } else { d::INSET };
    let icon = || row().size(d::TARGET, d::TARGET).radius(d::RADIUS).center();
    let mut head = row().w_full().min_h(d::HEADER).items_center().pl(start).pr(end - d::EDGE);
    if back {
        let up = icon().key("settings-up").label("Back").ml(-d::EDGE).child(rows::chevron(p, true));
        head = head.child(rows::button(s, up, true, Cue::Press, State::settings_back));
    }
    head = head.child(t.text(title).role("heading").level(if wide && !index { 2 } else { 1 })
        .font(d::title(t)).grow(1.0).min_w(0.0).wrap_anywhere());
    if !wide || !index {
        let close = icon().key("settings-back").label("Back to chat")
            .child(::rune::el::icon(&conversations::CLOSE, d::ICON).color(p.ink_2));
        head = head.child(metldr_ui::button::button(close.hover(p.hover).press(p.press).press_scale(theme::PRESS_SCALE),
            Default::default(), State::close_settings));
    }
    let body = col().key(if index { "settings-index" } else { title })
        .grow(1.0).min_h(0.0).w_full().child(body.pl(start).pr(end).pt(d::EDGE).pb(d::FOOT));
    col().w_full().h_full().child(head).child(metldr_ui::scroll_area::viewport(body, title, false))
}

fn settings_view(s: &State, cx: &mut Cx<State>) -> El {
    use Destination::*;
    let p = s.preferences.palette();
    let width = cx.layout_size("settings").map_or(0.0, |[w, _]| w);
    let wide = width >= d::WIDE;
    let page = s.destination.or(wide.then_some(Summaries));
    let mut popup = None;
    let mut root = row().key("settings").w_full().h_full().justify_center().fill(p.page)
        .color(p.ink).focus_ring_default(d::FOCUS, d::FOCUS, p.ink).material(p);
    if wide || page.is_none() {
        let body = settings_index(s, page.map(Destination::parent), &mut popup);
        let pane = settings_pane(s, chat_labels::settings(), body, wide, true, false);
        root = root.child(if wide {
            let gutter = (width - d::INDEX - d::DETAIL).max(0.0) / 2.0;
            pane.w(gutter + d::INDEX).pl(gutter).fill(p.canvas)
        } else { pane.max_w(d::SINGLE) });
    }
    if let Some(page) = page {
        let editor = (page == Prompts).then(|| s.page_tools.prompts.editor()).flatten();
        let title = editor.unwrap_or_else(|| page.title());
        let w = if wide {
            (width - d::INDEX).min(d::DETAIL) - d::LEAD - d::SIDE
        } else {
            width.min(d::SINGLE) - 2.0 * d::INSET
        };
        let body = match page {
            Summaries => s.page_tools.summaries.view(s, w),
            Dictionaries => s.page_tools.dictionaries(s),
            OfflineModels => s.page_tools.offline_models(s),
            Prompts => s.page_tools.prompts.view(s),
            Notes => s.page_tools.notes.view(s),
            Activity => s.stats.view(s),
            OpenRouter => openrouter_controls(s),
            Apps => desktop_apps::page(s),
            _ => s.settings.view(s, page, &mut popup),
        };
        let pane = settings_pane(s, title, body, wide, false, !wide || page != page.parent() || editor.is_some());
        root = root.child(if wide { pane.grow(1.0).max_w(d::DETAIL) } else { pane.max_w(d::SINGLE) });
        if wide { root = root.child(::rune::el().w((width - d::INDEX - d::DETAIL).max(0.0) / 2.0)); }
        root = root.child(metldr_ui::announcer::announcer(Some(title)).absolute(0.0, 0.0));
    }
    root.children(popup).children(rows::confirm(s))
}

/// Keep the caller’s storage lock until Rune has applied the edit.
async fn apply_edit(edit: impl FnOnce(&mut State, &mut Tx) + Send + 'static) -> Result<(), JsValue> {
    // A hidden panel may stop drawing. Expire the queued edit as well as the lock.
    let signal = crate::call(&crate::get(&js_sys::global(), "AbortSignal")?, "timeout", &[10_000.into()])?;
    let mut callbacks = None;
    let applied = js_sys::Promise::new(&mut |done, reject| callbacks = Some((done, reject)));
    let (done, reject) = callbacks.ok_or(JsValue::NULL)?;
    if !js_sys::Reflect::set(&signal, &"onabort".into(), &reject)? { return Err(JsValue::NULL); }
    HOST.with(|host| {
        let host = host.borrow();
        let host = host.as_ref().ok_or(JsValue::NULL)?;
        host.update(move |s, tx| {
            if crate::get(&signal, "aborted").ok() != Some(JsValue::FALSE) { return; }
            edit(s, tx);
            let _ = done.call0(&JsValue::NULL);
        });
        Ok::<_, JsValue>(())
    })?;
    wasm_bindgen_futures::JsFuture::from(applied).await?;
    Ok(())
}

/// The stats screen.
fn stats_view(state: &State) -> El {
    let body = state.stats.view(state);
    screen(state, chat_labels::stats(), "stats", body, State::close_stats)
}

/// The widest a chat, its prompt box and the screens over it grow, for a comfortable line.
const COLUMN: f32 = 764.0;

/// Keep the header in place while the full width of the panel accepts scrolling.
fn screen(state: &State, title: &str, key: &str, body: El, close: fn(&mut State, &mut Tx)) -> El {
    let (p, t) = (state.preferences.palette(), state.preferences.typography());
    let back = conversations::icon_button(&conversations::CLOSE, d::ICON, d::TARGET, theme::chat::ROW, p)
        .key(format!("{key}-back")).label("Back to chat");
    let back = rows::button(state, back, true, Cue::Press, close);
    let header = row().w_full().max_w(COLUMN).items_center().justify_between().gap(12.0)
        .child(t.text(title).font(theme::settings::title(t)).shrink().wrap().role("heading"))
        .child(back);
    let scroll = col().w_full().items_center().child(body.max_w(COLUMN))
        .grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false });
    let panel = col().key(format!("{key}-card")).w_full().grow(1.0).min_h(0.0)
        .items_center().gap(20.0).padding(16.0).child(header).child(scroll);
    card(state, Vec::new(), panel)
}

fn hero(typography: preferences::Typography, line: &str, wide: bool) -> El {
    let size = if wide { theme::chat::DESKTOP_TITLE } else { theme::chat::TITLE };
    typography.text(line).font(typography.font(size, 500.0).lh(size * 1.25 * typography.scale)).wrap()
}

/// One fixed status line with its lamp: a longer status never rewraps the controls or moves the
/// thread below it. A molded theme prints it on its gray LCD.
fn readout(state: &State, status: ChatStatus, lamp: ::rune::Color, compact: bool) -> El {
    let (p, typography) = (state.preferences.palette(), state.preferences.typography());
    let line = typography
        .text(status.label(compact))
        .label(status.label(false))
        .font(typography.font(12.0, 400.0).features("'tnum' 1").lh(16.0 * typography.scale))
        .color(if p.molded() { p.print } else if p.neon() || p.retro() { p.accent } else { p.ink_2 })
        .single_line()
        .truncate()
        .h(16.0 * typography.scale)
        .grow(1.0)
        .key("conversation-status")
        .role("status");
    let brand = (!compact && !p.crafted() && status == ChatStatus::Ready).then(|| {
        typography.text("metldr").font(typography.font(17.0, 600.0)).mr(6.0)
    });
    let readout = row().w_full().gap(6.0).items_center().children(brand).child(theme::led(lamp, p)).child(line);
    let readout = if p.crafted() { readout.px(if compact { 4.0 } else { 10.0 }).py(5.0) } else { readout };
    if p.molded() {
        theme::lcd(readout, p)
    } else if p.neon() {
        // A neon status reads as a HUD strip: the line in the accent over a dark glass edged in it.
        readout.radius(2.0).fill(p.page).border(1.0, p.accent.alpha(0.35))
    } else if p.retro() {
        // A retro status is a terminal line: the accent on the darkest ground, stamped in.
        readout.radius(4.0).fill(p.lip).border(1.5, p.line_strong)
    } else {
        readout
    }
}

/// The chat's bar, one line in every state: its status and lamp, then `tools`. A `problem` is
/// written in full under them, never cut short.
fn bar(state: &State, cx: &Cx<State>, status: ChatStatus, lamp: ::rune::Color, problem: Option<&str>, tools: Vec<El>) -> El {
    let (p, typography) = (state.preferences.palette(), state.preferences.typography());
    // Align the last icon with the text below. Padding around its face is pressable.
    let edge = if p.crafted() { -6.0 } else { -14.0 };
    let room = tools.len() as f32 * theme::TARGET + edge + 8.0;
    let compact = cx.layout_size("chat-panel").is_some_and(|[width, _]| width - 32.0 - room < 104.0 * typography.scale);
    // The tools end a layer as wide as the bar, over the room the status leaves them: the layer
    // never moves, so a tool that appears does not slide in across the ones already there.
    let tools = row().absolute(-edge, 0.0).w_full().h(theme::TARGET).justify_end().children(tools);
    let tools = metldr_ui::toolbar::toolbar(tools, chat_labels::actions(), Default::default());
    let line = row()
        .w_full()
        .h(theme::TARGET)
        .pr(room)
        .items_center()
        .child(col().grow(1.0).min_w(0.0).ml(if compact { -8.0 } else { 0.0 }).child(readout(state, status, lamp, compact)))
        .child(tools);
    let problem = problem.map(|text| typography.text(text).font(typography.font(12.5, 400.0)).wrap().color(p.ink).role("alert"));
    col().w_full().gap(6.0).child(line).children(problem)
}

/// The chat under its card's header: `bar`, then `head` and the thread scrolling in one centred
/// 720 px column, then `composer`.
fn page_body(state: &State, bar: Option<El>, composer: Option<El>, head: Option<El>, thread: El, start: Option<El>) -> El {
    // Each has its own key, so the prompt box comes back in its place instead of sliding from Stop.
    let (dock, composer) = match &state.updates {
        Some(updates) if composer.is_some() && updates.collecting() => ("collect-dock", Some(collect::stop(state).max_w(COLUMN))),
        _ => ("composer-dock", composer),
    };
    // A scroll area does not count its own bottom padding, so the space below the last message is here.
    let body = col().w_full().max_w(COLUMN).pb(16.0).gap(32.0)
        .children(projects::context(state)).children(head).child(thread);
    let scroll = col()
        .w_full()
        .px(16.0)
        .pt(24.0)
        .items_center()
        .child(body)
        .drawn_rect_into(&state.thread_rect)
        .grow(1.0)
        .min_h(0.0);
    let scroll = metldr_ui::scroll_area::viewport(scroll, chat_labels::messages(), true);
    let paused = tasks::schedules::notice(state);
    // Give the lower spacer a little more room to keep the prompt above centre.
    let centered = start.is_some() && dock == "composer-dock";
    let title = centered.then(|| {
        let wide = state.thread_rect.get()[2] >= theme::chat::INLINE;
        hero(state.preferences.typography(), chat_labels::greeting(), wide)
            .role("heading").level(1).self_center().mb(if wide { 30.0 } else { 22.0 })
    });
    col()
        .key("chat-panel")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .children(bar.map(|bar| col().w_full().px(16.0).items_center().child(bar.max_w(COLUMN))))
        .children(paused.map(|line| col().w_full().px(16.0).items_center().child(line.max_w(COLUMN))))
        .child(scroll)
        .children(title)
        .children(composer.map(|composer| col().key(dock).w_full().px(16.0).pb(16.0).center_y().child(composer)))
        .children(start)
        .children(centered.then(|| col().grow(1.3)))
}

/// The reader's own message: inset from the left, further on a `wide` panel, and wrapped inside it.
fn asked(body: El, p: &preferences::Palette, wide: bool) -> El {
    let bubble = col().px(16.0).py(10.0).radius(theme::chat::BUBBLE).fill(p.field).shrink().min_w(0.0).child(body);
    row().w_full().justify_end().pl(if wide { 96.0 } else { 40.0 }).child(bubble)
}

/// A short window keeps its shortcuts in the scroll area so the prompt stays reachable.
fn starters(state: &State, cx: &Cx<State>, entries: impl IntoIterator<Item = El>) -> El {
    use metldr_ui::toolbar::{Props, toolbar};
    if composer::inline(state, cx) {
        let p = state.preferences.palette();
        let entries = entries.into_iter().map(|el| el.border(0.0, p.line).gap(14.0).px(20.0));
        let list = col().w_full().max_w(COLUMN).gap(4.0).children(entries);
        let rows = toolbar(list, chat_labels::start(), Props { axis: ::rune::FocusAxis::Vertical, wrap: true });
        col().w_full().px(16.0).items_center().child(rows)
    } else {
        let list = row().w_full().px(12.0).justify_center().flex_wrap().gap(8.0).children(entries);
        toolbar(list, chat_labels::start(), Props::default())
    }
}

fn room_for_start(cx: &Cx<State>, scale: f32) -> bool {
    cx.layout_size("chat-panel").is_none_or(|[_, h]| h >= 500.0 * scale)
}

fn card(state: &State, header: Vec<El>, body: El) -> El {
    let p = state.preferences.palette();
    let panel = col().key("chat-card").w_full().h_full().min_h(0.0)
        .color(p.ink).children(header).child(body);
    if !p.crafted() {
        return panel.fill(theme::chat::ground(p));
    }
    let panel = theme::module(panel, p).radius(theme::chat::FRAME).clip_rounded(theme::chat::FRAME);
    col().w_full().h_full().padding(10.0).fill(p.canvas).material(p).child(panel)
}

/// The chat without the companion: the same shell, answered by the extension's own routes.
fn gateway_view(state: &State, gateway: &gateway::Gateway, thread: El, cx: &mut Cx<State>, running: bool) -> El {
    let (p, typography) = (state.preferences.palette(), state.preferences.typography());
    let (empty, error) = state.updates.as_ref().map_or((true, None), |updates| {
        let presentation = updates.presentation.borrow();
        (presentation.messages.messages.is_empty() && updates.collection.borrow().is_none(), presentation.error.clone())
    });
    let lamp = if error.is_some() { p.red } else if running || gateway.summarizing() { p.orange } else { p.green };
    let restoring = gateway.restoring();
    let status = match (&error, running, gateway.everywhere()) {
        (Some(_), ..) => ChatStatus::Unanswered,
        _ if restoring => ChatStatus::Loading,
        (_, true, _) if state.updates.as_ref().is_some_and(|u| u.choosing_table()) => ChatStatus::Waiting,
        (_, true, _) => ChatStatus::Answering,
        _ if gateway.summarizing() => ChatStatus::Summarizing,
        (_, _, true) => ChatStatus::Searching,
        _ => ChatStatus::Ready,
    };
    let (composer, idle) = composer::view(state, cx, running && !restoring);
    let everywhere = gateway.everywhere();
    let summarize = |state: &mut State, _: &mut Tx| state.summarize_page(true);
    let screens = screens(state);
    let mut tools = Vec::with_capacity(screens.len() + if empty { 0 } else { 3 });
    let mut start = None;
    if empty && gateway.generation().is_some() {
        start = Some(starters(state, cx, [
            conversations::entry(p, typography, chat_labels::summarize(), "gateway-summarize".into(), &conversations::SUMMARY, false, idle, summarize),
            conversations::entry_toggle(p, typography, chat_labels::search(), "gateway-everywhere", &conversations::SEARCH, idle, everywhere, State::search_everywhere),
        ]));
    } else if !empty {
        tools.push(conversations::tool(state, chat_labels::new(), "gateway-new-chat", &conversations::COMPOSE, idle, projects::new_browser_chat));
        tools.push(conversations::tool(state, chat_labels::summarize(), "gateway-summarize", &conversations::SUMMARY, idle, summarize));
        tools.push(conversations::tool_toggle(state, chat_labels::search(), "gateway-everywhere", &conversations::SEARCH, idle, everywhere, State::search_everywhere));
    }
    tools.extend(screens);
    let advice = state.updates.as_ref().and_then(|u| u.presentation.borrow().update_advice.clone());
    let bar = bar(state, cx, status, lamp, error.as_deref().or(advice.as_deref()), tools);
    let head = if room_for_start(cx, typography.scale) && !running && error.is_none() { None } else { start.take() };
    card(state, Vec::new(), page_body(state, Some(bar), Some(composer), head, thread, start)).children(theme::tooltip(state))
}

/// Screens shared by both chat modes.
fn screens(state: &State) -> [El; 3] {
    [
        projects::tool(state),
        conversations::tool(state, chat_labels::stats(), "stats-open", &conversations::STATS, true, |state: &mut State, tx| state.open_stats(tx)),
        conversations::tool(state, chat_labels::settings(), "settings-open", &conversations::TUNE, true, |state: &mut State, tx| state.open_settings(tx)),
    ]
}

/// Starts again. Where the reader limits metldr to some sites, Chrome first asks for this device,
/// whose model servers it withholds like any other site.
fn retry_models() {
    spawn_local(async {
        let _ = crate::flow::access(&["http://127.0.0.1/*", "http://localhost/*"], true).await;
        if let Some(window) = web_sys::window() {
            let _ = window.location().reload();
        }
    });
}

/// What the panel shows when neither the companion nor a model on this device or with a key
/// answered: the reader needs one before metldr can chat.
fn setup_view(state: &State) -> El {
    let (p, typography) = (state.preferences.palette(), state.preferences.typography());
    let error = state
        .updates
        .as_ref()
        .and_then(|updates| {
            let presentation = updates.presentation.borrow();
            presentation.update_advice.clone().or_else(|| presentation.error.clone())
        })
        .filter(|error| error != "host disconnected");
    let set_up = conversations::button(p, typography, "Set up", "panel-setup-open".into(), true, |state: &mut State, _| state.open_setup());
    let retry = conversations::button(p, typography, "Try again", "panel-setup-retry".into(), true, |_: &mut State, _| retry_models());
    let tasks = conversations::button(p, typography, tasks::LIST, "panel-setup-tasks".into(), true, |state: &mut State, tx| state.tasks.choose("", tx));
    col()
        .key("panel-setup")
        .w_full()
        .gap(16.0)
        .child(hero(typography, "metldr needs a model to answer", false).color(p.ink).role("heading").level(1))
        .child(typography.text("Use a model on this device, an AI provider key, or the metldr companion.").wrap().color(p.ink_2))
        .children(error.map(|error| typography.text(error).role("status").wrap()))
        .child(row().gap(8.0).child(set_up).child(retry).child(tasks))
}

pub(crate) fn stop_notice(text: String) {
    HOST.with_borrow(|host| {
        if let Some(handle) = host {
            handle.update(move |state, _| {
                state.stop_notice = Some(StopNotice { text, expires: None });
            });
        }
    });
}

fn panel_view(state: &State, cx: &mut Cx<State>) -> El {
    let screen = col().w_full().grow(1.0).h(0.0)
        .min_h(0.0).child(view(state, cx));
    let p = state.preferences.palette();
    let message = state.stop_notice.as_ref().map_or("", |notice| notice.text.as_str());
    let text = state.preferences.typography().text(message).wrap_anywhere()
        .key("stop-notice").global_status();
    let bar = row().w_full().justify_center().instant_changes();
    let bar = if message.is_empty() {
        bar.h(0.0).child(text.size(1.0, 1.0))
    } else {
        bar.px(d::INSET).py(d::EDGE).fill(p.ink)
            .child(text.min_w(0.0).max_w(COLUMN).color(p.surface))
    };
    col().w_full().h_full().child(screen).child(bar)
}

fn view(state: &State, cx: &mut Cx<State>) -> El {
    pictures::input(state);
    if state.tasks.open() {
        return tasks::view(state);
    }
    if state.projects.open {
        return projects::view(state);
    }
    if let Some(panel) = &state.query { return panel.view(state); }
    if let Some(panel) = &state.pins {
        return panel.view(state);
    }
    if let Session::Notice(notice) = &state.session {
        return card(state, Vec::new(), data_use::view(state, notice.as_deref()));
    }
    if state.settings_open {
        return settings_view(state, cx);
    }
    if state.stats_open {
        return stats_view(state);
    }
    let palette = state.preferences.palette();
    let ink = palette.ink;
    let typography = state.preferences.typography();
    let running = state.running();
    let mut thread = col().key("messages").w_full().gap(16.0);
    if let Some(updates) = &state.updates {
        let presentation = updates.presentation.borrow();
        let appearance = state.preferences.snapshot().map(|look| {
            (look.theme_key(), look.size_key(), look.key_color().key())
        });
        let mut budget = super::history::MESSAGE_BUDGET;
        let saved = updates.collection.borrow();
        let mut collection = saved.as_ref();
        for (index, message) in presentation.messages.messages.iter().enumerate() {
            if let Some(answer) = collection.take_if(|c| c.after == index) {
                thread = thread.child(answer.view(state));
            }
            let id = message.id();
            let open = match &state.menu {
                Some(Menu::Table(message, index)) if message == id => Some(*index),
                _ => None,
            };
            let feedback = updates.feedback(id, message.text());
            let tables = markdown::Tables { id, open, feedback, table: copy::Target::Table(0) };
            // An answer that has not begun has nothing to read yet.
            if let Some(content) = message.text().filter(|text| !text.is_empty()) {
                let user = matches!(message, crate::ag_ui::AgUiMessage::User { .. });
                // An answer is Markdown; what the reader wrote shows as written.
                let body = if user {
                    typography
                        .text(content)
                        .wrap_anywhere()
                        .font(markdown::body_font(typography))
                        .color(ink)
                        .selectable(true)
                } else if content.len() <= budget {
                    // Reused ids can carry new text after a snapshot or a chat switch.
                    budget -= content.len();
                    ::rune::memo(format!("answer-{id}"), (content, appearance, open, feedback), || {
                        markdown::view(content, typography, palette, tables)
                    })
                } else {
                    markdown::view(content, typography, palette, tables)
                };
                let message = if user {
                    let body = match state.gateway() {
                        Some(g) => g.pictures.question(state, index / 2, body),
                        None => body,
                    };
                    asked(body, palette, state.thread_rect.get()[2] >= 640.0).transition(theme::rise())
                } else {
                    col().w_full().child(body)
                };
                let cites = state.gateway().filter(|_| !user).and_then(|g| g.citations(id));
                let message = if let Some(cites) = cites.filter(|rows| !rows.is_empty()) {
                    // The sections the answer cites: each scrolls the page to its words.
                    let chips = cites.iter().enumerate().map(|(index, (n, words, _))| {
                        let cites = Rc::clone(&cites);
                        typography
                            .text(format!("[{n}] {words}"))
                            .font(typography.font(12.0, 400.0))
                            .truncate()
                            .shrink()
                            .color(palette.ink_2)
                            .px(8.0)
                            .py(13.0)
                            .min_h(theme::TARGET)
                            .radius(palette.action_radius())
                            .border(1.0, palette.line)
                            .key(format!("cite-{id}-{n}"))
                            .role("button")
                            .label(format!("Show section {n} on the page: {words}"))
                            .focusable(true)
                            .native_activation()
                            .on_press_tx(move |state: &mut State, _| {
                                let (_, words, page) = &cites[index];
                                state.show_on_page(page, words);
                            })
                    });
                    let chips = row().w_full().flex_wrap().gap(6.0).children(chips);
                    col().w_full().gap(6.0).child(message).child(chips)
                } else {
                    message
                };
                let message = if user { message } else {
                    message.child(row().w_full().child(copy::button(tables, copy::Target::Answer, palette)))
                };
                let message = message.key(id);
                thread = thread.child(if user {
                    message.role("none")
                } else {
                    message.role("article")
                });
            } else if let crate::ag_ui::AgUiMessage::Activity { id, .. } = message {
                thread = thread.child(
                    state
                        .activities
                        .view(tables, updates, typography, palette)
                        .key(id)
                        .w_full(),
                );
            }
        }
        thread = thread.children(collection.map(|c| c.view(state)));
        if running && presentation.messages.waiting() {
            thread = thread.child(typography.text("Working").key("working").role("status"));
        }
        if let Some(generation) = state.gateway().filter(|g| g.unanswered()).and_then(|g| g.generation()) {
            let again = move |state: &mut State, _: &mut Tx| state.ask_again(generation);
            thread = thread.child(row().child(conversations::button(palette, typography, "Try again", "gateway-retry".into(), true, again)));
        }
    }
    if matches!(state.session, Session::Connecting) {
        thread = thread.child(typography.text("Connecting").role("status"));
    }
    let Some(core) = state.core() else {
        if let Some(gateway) = state.gateway() {
            return gateway_view(state, gateway, thread, cx, running);
        }
        if matches!(state.session, Session::Failed) {
            thread = thread.child(setup_view(state));
            let picked = state.updates.as_ref().and_then(|updates| updates.key_sentences.borrow().clone());
            if let Some((title, sentences)) = picked {
                let point = |text: String| {
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(typography.text("\u{2022}").color(palette.ink_2))
                        .child(typography.text(text).wrap().grow(1.0).shrink())
                };
                let heading = if title.is_empty() { "Key sentences".to_owned() } else { format!("Key sentences: {title}") };
                thread = thread.child(
                    col()
                        .key("panel-key-sentences")
                        .w_full()
                        .gap(8.0)
                        .pt(16.0)
                        .child(typography.text(heading).role("heading").wrap())
                        .children(sentences.into_iter().map(point)),
                );
            }
        }
        return card(state, Vec::new(), page_body(state, None, None, None, thread, None));
    };
    let connection = connection::UiConnectionSnapshot::read(core);
    state.step_card.draw(waiting_step(&core.page.view.borrow()), cards::now_ms());
    if let Some(plan) = core.page.view.borrow().task_plan.as_ref() {
        let enabled = core.ensure_current().is_ok()
            && core.flow().is_connected()
            && core.page.view.borrow().active_run() == Some(&plan.run)
            && core.plan_operation.borrow().as_ref() != Some(&(plan.run.clone(), plan.revision));
        thread = thread.child(cards::plan(
            plan,
            enabled,
            &state.step_card,
            palette,
            typography,
            State::decide_plan,
        ));
    }
    let answers = core.ensure_current().is_ok() && core.flow().is_connected();
    thread = thread.children(desktop_apps::ask(state, &core.page.view.borrow(), answers));
    let empty = state
        .updates
        .as_ref()
        .is_none_or(|updates| updates.presentation.borrow().messages.messages.is_empty() && updates.collection.borrow().is_none());
    if let Some(followup) = &state.proposed_followup {
        thread = thread.child(
            theme::card(palette)
                .child(typography.text(&followup.text).wrap())
                .child(followup_controls(
                    palette,
                    typography,
                    State::add_followup,
                    State::dismiss_followup,
                )),
        );
    }
    for reply in replies::view(state, core) {
        thread = thread.child(reply);
    }
    for reply in pi_replies::view(state, core) {
        thread = thread.child(reply);
    }
    for correction in corrections::view(state, core) {
        thread = thread.child(correction);
    }
    let browser = core.rune_browser_actions();
    if let Some(notice) = browser.notice() {
        let role = if !browser.connected() || browser.stale() || browser.uncertain() {
            "alert"
        } else {
            "status"
        };
        thread = thread.child(typography.text(notice).role(role).wrap());
    }
    let actions = browser.actions();
    for action in actions.iter().filter(|action| !action.display.receipt) {
        thread = thread.child(if secrets::pending(action) {
            secrets::card(action, state, typography)
        } else {
            cards::action(action, &state.step_card, palette, typography, State::decide_browser_action)
        });
    }
    let receipts = actions.iter().filter(|action| action.display.receipt);
    let count = receipts.clone().count();
    if count > 0 {
        let toggle_label = format!("Browser action results ({count})");
        thread = thread.child(cards::fold(
            palette,
            "browser-receipts-toggle",
            &toggle_label,
            Some("browser-receipts"),
            state.browser_receipts_open,
            [typography.legend(toggle_label.as_str()).font(typography.font(13.0, 500.0)).grow(1.0)],
            |state, open| state.browser_receipts_open = open,
        ));
        if state.browser_receipts_open
            && let Some(panel) = collapsible::panel(
                col().w_full().gap(16.0)
                    .children(receipts.map(|action| cards::action(action, &state.step_card, palette, typography, State::decide_browser_action))),
                "browser-receipts",
                "browser-receipts-toggle",
                Default::default(),
                true,
            )
        {
            thread = thread.child(panel);
        }
    }
    if !connection.connected() {
        thread = thread.child(cards::choices([recovery(palette, typography, "Reconnect", connection.can_reconnect(), State::reconnect)]));
    }
    if connection.uncertain() || connection.stale() {
        thread = thread.child(cards::choices([recovery(palette, typography, "Review saved work", !connection.reconnecting(), State::review)]));
    }
    let (composer, can_start) = composer::view(state, cx, running);
    // The bar reads the error in place: the presentation stays borrowed only while this block
    // builds it, and no message is copied for it.
    let p = palette;
    let summarize = |state: &mut State, tx: &mut Tx| state.summarize(tx);
    let screens = screens(state);
    let mut tools = Vec::with_capacity(screens.len() + if empty { 1 } else { 2 });
    if !empty {
        tools.push(conversations::tool(state, chat_labels::summarize(), "summarize-page", &conversations::SUMMARY, can_start, summarize));
    }
    tools.push(
        conversations::tool(state, chat_labels::saved(), "saved-chats-open", &conversations::HISTORY, true, |state: &mut State, tx| state.open_conversations(tx))
            .has_popup("dialog"),
    );
    tools.extend(screens);
    let bar = {
        let presentation = state.updates.as_ref().map(|updates| updates.presentation.borrow());
        let error = presentation.as_ref().and_then(|presentation| presentation.error.as_deref()).or(state.conversations.error.as_deref());
        let (status, problem) = if connection.stale() {
            (ChatStatus::Stale, Some(chat_labels::reload()))
        } else if connection.reconnecting() {
            (ChatStatus::Reconnecting, None)
        } else if !connection.connected() {
            (ChatStatus::Lost, presentation.as_ref().and_then(|p| p.update_advice.as_deref()).or(error))
        } else if connection.uncertain() {
            (ChatStatus::Uncertain, Some(chat_labels::check()))
        } else if error.is_some() {
            (ChatStatus::Failed, error)
        } else if matches!(*core.owner.borrow(), Owner::Capturing) {
            (ChatStatus::Reading, None)
        } else if core.rune_has_native_requests() || core.rune_browser_action().is_some() {
            (ChatStatus::Approval, None)
        } else if running {
            (ChatStatus::Running, None)
        } else if state.conversations.busy || core.history_loading.get() {
            (ChatStatus::History, None)
        } else {
            (ChatStatus::Ready, None)
        };
        // The lamp beside the status: lost or failing is red, working amber, ready green.
        let fault = connection.stale() || !connection.connected() || connection.uncertain() || error.is_some();
        let lamp = if fault { p.red } else if status == ChatStatus::Ready { p.green } else { p.orange };
        bar(state, cx, status, lamp, problem, tools)
    };
    let mut head = col().w_full().gap(16.0);
    let mut start = empty.then(|| starters(state, cx, [
        conversations::entry(p, typography, chat_labels::summarize(), "summarize-page".into(), &conversations::SUMMARY, false, can_start, summarize),
    ]));
    if !room_for_start(cx, typography.scale) || !answers || running {
        head = head.children(start.take());
    }
    head = head.children(state.conversations.paging(state));
    head = head.child(state.sources.view(typography, p));
    let body = metldr_ui::tabs::panel(
        page_body(state, Some(bar), Some(composer), Some(head), thread, start),
        state.tabs.title(&core.scope.conversation).unwrap_or(chat_labels::new()),
    );
    card(state, vec![state.conversations.tabs(state, core), col().w_full().h(1.0).fill(p.line)], body)
        .children(state.conversations.is_open().then(|| {
            let saved = metldr_ui::dialog::dialog(
                state.conversations.view(state),
                chat_labels::saved(),
                None,
                "saved-chats-open",
                Default::default(),
                |state: &mut State| {
                    if !(state.conversations.busy && state.conversations.deleting_chat()) {
                        state.conversations.dismiss();
                    }
                },
            );
            metldr_ui::dialog::backdrop(saved, palette.scrim)
        }))
        .children(theme::tooltip(state))
}

/// What a summary shows as the user's message in the thread.
const SUMMARY_REQUEST: &str = "Summarize this page.";

thread_local! {
    static HOST: RefCell<Option<AppHandle<State>>> = const { RefCell::new(None) };
    static OPEN_PREVIEW: RefCell<Option<Function>> = const { RefCell::new(None) };
    static SAVED_PREVIEW: Cell<Option<String>> = const { Cell::new(None) };
    /// The page's font loader, called once with `"scripts"`, `"cjk"` and `"emoji"` when the chat
    /// first lays out text that needs each.
    static WANT_FONTS: RefCell<Option<Function>> = const { RefCell::new(None) };
    static ASKED: Cell<[bool; 4]> = const { Cell::new([false; 4]) };
}

/// Asks the page for each font group the first frame text needing it was laid out.
fn ask_for_fonts() {
    let mut asked = ASKED.get();
    let groups = [
        ("fallbacks", ::rune::text::fallbacks_seen()),
        ("scripts", ::rune::text::scripts_seen()),
        ("cjk", ::rune::text::cjk_seen()),
        ("emoji", ::rune::text::emoji_seen()),
    ];
    for ((group, seen), asked) in groups.into_iter().zip(&mut asked) {
        if seen && !*asked {
            *asked = true;
            WANT_FONTS.with_borrow(|want| want.as_ref().map(|want| want.call1(&JsValue::NULL, &JsValue::from_str(group))));
        }
    }
    ASKED.set(asked);
}

fn read_fonts(buffers: &js_sys::Array, names: &[&str]) -> Result<Vec<Vec<u8>>, JsValue> {
    let files: Vec<_> = buffers
        .iter()
        .map(|buffer| js_sys::Uint8Array::new(&buffer).to_vec())
        .collect();
    fonts::validate(&files, names).map_err(|error| crate::err(&error))?;
    Ok(files)
}

fn open_saved_preview(descriptor: String) -> Result<(), JsValue> {
    let pending = OPEN_PREVIEW.with_borrow(|open| {
        open.as_ref().ok_or(JsValue::NULL)?.call1(&JsValue::NULL, &descriptor.into())
    })?;
    let tab = crate::promise(pending)?;
    spawn_local(async move {
        if tab.await.is_err() {
            projects::preview_failed();
        }
    });
    Ok(())
}

fn take_saved_preview() -> Option<String> {
    SAVED_PREVIEW.take()
}

fn run_panel(app: App<State>) -> Result<(), JsValue> {
    let app = app.canvas_id("metldr-rune-chat").full_viewport().tab_visits_controls(true);
    let handle = app.handle();
    app.try_run().map_err(|error| crate::err(&error))?;
    HOST.with_borrow_mut(|host| *host = Some(handle));
    Ok(())
}

#[wasm_bindgen]
pub fn start_saved_preview(fonts: js_sys::Array, want_fonts: Function, thumbnail: Function, saved: Option<String>) -> Result<(), JsValue> {
    let fonts = read_fonts(&fonts, &fonts::NAMES)?;
    crate::flow::install_pick(thumbnail);
    WANT_FONTS.with_borrow_mut(|want| *want = Some(want_fonts));
    SAVED_PREVIEW.set(saved);
    let spec = AppSpec {
        fonts: fonts::retain(fonts),
        families: fonts::FAMILIES,
        setup: Some(projects::preview::setup),
        poll: Some(projects::preview::poll),
        ..AppSpec::new("File preview", (640.0, 720.0), State::default, projects::preview::view)
    };
    run_panel(App::new(spec).on_frame_drawn(|_| ask_for_fonts()))
}

#[wasm_bindgen]
pub fn invalidate_saved_preview(catalog: Option<String>) {
    SAVED_PREVIEW.take();
    HOST.with_borrow(|host| {
        if let Some(handle) = host {
            handle.update(move |state, tx| projects::preview::invalidate(state, tx, catalog));
        }
    });
}

#[wasm_bindgen]
pub fn stop_saved_preview() {
    SAVED_PREVIEW.take();
    if let Some(handle) = HOST.with_borrow_mut(Option::take) {
        handle.quit();
    }
}

#[wasm_bindgen]
pub fn start_rune_chat(
    capture: Function,
    pick: Function,
    read_pdf: Function,
    fonts: js_sys::Array,
    want_fonts: Function,
    listen_for_drafts: Function,
    dictate: Function,
    task_bridge: Function,
    listen_for_schedule: Function,
    open_preview: Function,
) -> Result<(), JsValue> {
    if HOST.with_borrow(Option::is_some) {
        return Err(crate::err("Rune already owns this document. Reload to reopen it."));
    }
    OPEN_PREVIEW.with_borrow_mut(|open| *open = Some(open_preview));
    let fonts = read_fonts(&fonts, &fonts::NAMES)?;
    crate::flow::install_capture(capture);
    dictation::install(dictate);
    tasks::BRIDGE.with(|bridge| bridge.replace(Some(task_bridge)));
    crate::flow::install_pick(pick);
    crate::flow::install_read_pdf(read_pdf);
    WANT_FONTS.with(|want| *want.borrow_mut() = Some(want_fonts));
    let spec = AppSpec {
        fonts: fonts::retain(fonts),
        families: fonts::FAMILIES,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(key),
        ..AppSpec::new("metldr", (640.0, 720.0), State::default, panel_view)
    };
    let mut listen = Some(listen_for_drafts);
    let mut schedules = Some(listen_for_schedule);
    let app = App::new(spec)
        .on_frame_drawn(move |runtime| {
            ask_for_fonts();
            let ready = matches!(runtime.state.session, Session::Ready(_) | Session::Gateway(_));
            // After consent, task history works even without a model.
            if (ready || matches!(runtime.state.session, Session::Failed)) && let Some(start) = schedules.take() {
                let _ = start.call0(&JsValue::UNDEFINED);
            }
            // Wait for the chat and any restored draft before taking the question.
            if ready && let Some(start) = listen.take() {
                let _ = start.call0(&JsValue::UNDEFINED);
            }
            if let Some(updates) = &runtime.state.updates {
                runtime.state.answers.drawn(
                    if runtime.state.tasks.open() || runtime.state.projects.open || runtime.state.pins.is_some() || runtime.state.query.is_some() || runtime.state.settings_open || runtime.state.conversations.is_open() {
                        [0.0; 4]
                    } else {
                        runtime.state.thread_rect.get()
                    },
                    updates,
                    &runtime.state.activities,
                    runtime.state.preferences.palette(),
                    runtime.state.preferences.typography(),
                );
            }
        })
        .compositor(glimm::Glimm::default());
    run_panel(app)
}

#[wasm_bindgen]
pub fn rune_chat_draft(question: String) {
    HOST.with(|host| {
        if let Some(host) = host.borrow().as_ref() {
            host.update(move |state, tx| state.address_bar_draft(question, tx));
        }
    });
}

/// Adds a requested font group once and lays out the affected text again on the next frame.
#[wasm_bindgen]
pub fn add_rune_chat_fonts(group: String, fonts: js_sys::Array) -> Result<(), JsValue> {
    let names = fonts::group(&group).ok_or_else(|| crate::err("Unknown font group."))?;
    let read = read_fonts(&fonts, names)?;
    if let Some(fonts) = fonts::retain_group(&group, read) {
        ::rune::text::add_fonts(fonts);
        HOST.with(|host| {
            if let Some(host) = host.borrow().as_ref() {
                host.wake();
            }
        });
    }
    Ok(())
}

/// Opens the schedule screen for `name`, after a desktop notification was clicked.
#[wasm_bindgen]
pub fn rune_chat_open_schedule(name: String) {
    tasks::schedules::open_schedule_named(name);
}

/// A document the page read for the chat: its file name and markdown, or the reader's error.
#[wasm_bindgen]
pub fn rune_chat_attach(name: String, markdown: String, error: Option<String>) {
    HOST.with(|host| {
        if let Some(host) = host.borrow().as_ref() {
            host.update(move |state: &mut State, _| state.attach_document(name, markdown, error));
        }
    });
}

#[wasm_bindgen]
pub fn stop_rune_chat() {
    draft::flush();
    HOST.with(|host| {
        if let Some(host) = host.borrow().as_ref() {
            host.quit();
        }
    });
}
