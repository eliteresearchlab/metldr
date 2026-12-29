use super::theme::ThemeCaret;
use super::*;
use crate::{history::Change, model::RunStatus};
use ::rune::Icon;

#[derive(Default)]
pub(super) struct Tabs {
    rows: Vec<Tab>,
    pub(super) closing: Option<String>,
    selected_title: Option<(String, String)>,
}

struct Tab {
    id: String,
    title: String,
    draft: String,
}

impl Tabs {
    /// The title of the open tab for `conversation`, which names the panel it shows.
    pub(super) fn title(&self, conversation: &str) -> Option<&str> {
        self.rows.iter().find(|tab| tab.id == conversation).map(|tab| tab.title.as_str())
    }

    fn contains(&self, id: &str) -> bool {
        self.rows.iter().any(|tab| tab.id == id)
    }

    fn next_after_close(&self, id: &str) -> Option<String> {
        self.rows
            .iter()
            .rev()
            .find(|tab| tab.id != id)
            .map(|tab| tab.id.clone())
    }

    pub(super) fn closing(&self) -> Option<&str> {
        self.closing.as_deref()
    }

    pub(super) fn save_draft(&mut self, id: &str, draft: &str) {
        if let Some(tab) = self.rows.iter_mut().find(|tab| tab.id == id) {
            tab.draft = draft.to_owned();
        }
    }

    pub(super) fn arrive(&mut self, id: &str) -> (Option<String>, bool) {
        let closing = self.closing.take();
        if let Some(closing) = &closing {
            self.rows.retain(|tab| &tab.id != closing);
        }
        if !self.contains(id) {
            self.rows.push(Tab {
                id: id.into(),
                title: self
                    .selected_title
                    .take()
                    .filter(|(selected, _)| selected == id)
                    .map(|(_, title)| title)
                    .unwrap_or_else(|| chat_labels::new().into()),
                draft: String::new(),
            });
        }
        let draft = self
            .rows
            .iter()
            .find(|tab| tab.id == id)
            .map(|tab| tab.draft.clone());
        (draft, closing.is_some())
    }

    fn titles(&mut self, page: &super::super::conversations::Page) {
        for tab in &mut self.rows {
            if let Some(item) = page
                .conversations
                .iter()
                .find(|item| item.id == tab.id && !item.title.text.is_empty())
                && tab.title != item.title.text
            {
                tab.title.clone_from(&item.title.text);
            }
        }
    }
}

// Results are handed to the shared State only while their original Core is current.
enum ResultPage {
    Chats(Result<super::super::conversations::Page, FlowError>),
    /// The archive it was asked for, whether an older page was, and the page.
    Archive(u64, bool, Result<super::super::history::Page, FlowError>),
    Navigation(Result<UiBridge, FlowError>),
}

pub(super) enum Completion {
    /// A page of the chat's messages, and whether it is older than the latest.
    Archive(super::super::history::Page, bool),
    Navigation(Rc<Core>),
    /// The search text changed while a list was loading: load it again for the new text.
    Search,
}

struct Deletion {
    scope: crate::history::Scope,
    title: String,
    draft_version: u64,
    consent: u64,
}

#[derive(Default)]
pub(super) struct Conversations {
    open: bool,
    pub(super) busy: bool,
    deleting: Option<Deletion>,
    pending_delete: Option<String>,
    page: Option<super::super::conversations::Page>,
    /// The title search; empty lists chats by date.
    search: TextEdit,
    /// Lists only chats whose last run did not finish.
    unfinished: bool,
    /// The search or its filter changed while a list was loading.
    search_stale: bool,
    older_cursor: Option<String>,
    /// The thread shows an older page than the latest.
    older: bool,
    pub(super) error: Option<String>,
    archive_generation: Rc<Cell<u64>>,
    pending: Rc<RefCell<Option<(Rc<Core>, ResultPage)>>>,
}

impl Conversations {
    pub(super) fn open(&mut self, core: &Rc<Core>, updates: &Rc<Updates>, tx: &mut Tx) {
        self.open = true;
        tx.focus("saved-chats-search");
        self.load_chats(core, updates, None);
    }

    pub(super) fn close(&mut self, tx: &mut Tx) {
        self.dismiss();
        tx.focus("saved-chats-open");
    }

    /// Closes the dialog from Escape or its backdrop; the dialog returns focus to its trigger.
    pub(super) fn dismiss(&mut self) {
        self.open = false;
        self.deleting = None;
        self.search = TextEdit::default();
        self.unfinished = false;
    }

    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn is_deleting(&self) -> bool {
        self.deleting.is_some()
    }

    pub(super) fn deleting_chat(&self) -> bool {
        self.pending_delete.is_some()
    }

    pub(super) fn take_pending_delete(&mut self) -> Option<String> {
        self.pending_delete.take()
    }

    pub(super) fn keep(&mut self, tx: &mut Tx) {
        self.deleting = None;
        self.error = None;
        tx.focus("saved-chat-delete");
    }

    pub(super) fn set_older_cursor(&mut self, cursor: Option<String>, older: bool) {
        self.older_cursor = cursor;
        self.older = older;
    }

    pub(super) fn update_titles(&self, tabs: &mut Tabs) {
        if let Some(page) = &self.page {
            tabs.titles(page);
        }
    }

    pub(super) fn refresh_titles(&mut self, core: &Rc<Core>, updates: &Rc<Updates>) {
        self.load_chats(core, updates, None);
    }

    pub(super) fn tabs(&self, state: &State, core: &Core) -> El {
        let typography = state.preferences.typography();
        let p = state.preferences.palette();
        let enabled =
            !self.busy && !state.running() && !matches!(*core.owner.borrow(), Owner::Navigating(_));
        let mut list = row().gap(4.0).items_center();
        for tab in &state.tabs.rows {
            let id = tab.id.clone();
            let close_id = id.clone();
            let delete_id = id.clone();
            let active = id == core.scope.conversation;
            let color = if active { p.ink } else { p.ink_2 };
            let title = typography.text(&tab.title).font(typography.font(12.5, 500.0)).color(color);
            let select = row()
                .h(theme::TARGET)
                .items_center()
                .label(&tab.title)
                .child(title.truncate().min_w(0.0).grow(1.0))
                .grow(1.0)
                .min_w(0.0)
                .key(format!("chat-tab-{id}"));
            // Switching loads a conversation, so the arrows only move focus (manual activation).
            let select = metldr_ui::tabs::tab(select, active, !enabled, Some("chat-panel"), move |state: &mut State, _| {
                if state.core().is_some_and(|core| core.scope.conversation != id) {
                    action(state, Action::Select(id.clone()));
                }
            });
            let close = metldr_ui::button::button(
                icon_button(&CLOSE, 11.0, theme::TARGET, 5.0, p)
                    .key(format!("chat-close-{}", tab.id))
                    .label(format!("{} {}", chat_labels::close(), tab.title))
                    .native_activation(),
                metldr_ui::button::Props {
                    disabled: !enabled,
                    ..Default::default()
                },
                move |state: &mut State, tx| close_tab(state, &close_id, tx),
            )
            // Delete on the tab closes it, so the close button stays out of the arrows' path.
            .focusable(false);
            let tab = row()
                .w(144.0)
                .h(theme::TARGET)
                .pl(10.0)
                .pr(2.0)
                .gap(2.0)
                .radius(7.0)
                .items_center()
                .opacity(if enabled { 1.0 } else { 0.48 })
                .child(select)
                .child(close)
                .on_key(move |state: &mut State, key, tx| {
                    let delete = matches!(key.key, ::rune::Key::Delete | ::rune::Key::Backspace);
                    if delete && enabled && !tx.key_repeat() {
                        close_tab(state, &delete_id, tx);
                    }
                    delete
                });
            list = list.child(if active {
                tab.fill(p.hover_2)
            } else {
                tab.hover(p.hover)
            });
        }
        let list = metldr_ui::tabs::list(
            list,
            chat_labels::chats(),
            metldr_ui::tabs::ListProps { activation: metldr_ui::tabs::Activation::Manual, ..Default::default() },
        );
        let plus = icon_button(&super::composer::PLUS, 15.0, theme::TARGET, 7.0, p).key("chat-new");
        let new_chat = metldr_ui::button::button(
            theme::tip(plus, "chat-new", chat_labels::new(), state).ml(2.0).native_activation(),
            metldr_ui::button::Props { disabled: !enabled, ..Default::default() },
            |state: &mut State, _| action(state, Action::New),
        );
        row().gap(4.0).h(theme::TARGET).px(8.0).items_center()
            .child(list).child(new_chat).w_full().scroll_x()
    }

    pub(super) fn archive_epoch(&self) -> Rc<Cell<u64>> {
        Rc::clone(&self.archive_generation)
    }

    pub(super) fn invalidate_archive(&self) {
        self.archive_generation
            .set(self.archive_generation.get().wrapping_add(1));
    }

    fn begin(&mut self) -> bool {
        if self.busy {
            return false;
        }
        self.busy = true;
        self.error = None;
        true
    }

    fn complete(
        &self,
        core: Rc<Core>,
        updates: &Rc<Updates>,
        work: impl Future<Output = ResultPage> + 'static,
    ) {
        let pending = Rc::downgrade(&self.pending);
        let updates = Rc::downgrade(updates);
        spawn_local(async move {
            let result = work.await;
            if let Some(pending) = pending.upgrade() {
                *pending.borrow_mut() = Some((core, result));
                if let Some(updates) = updates.upgrade() {
                    updates.changed();
                }
            }
        });
    }

    fn load_chats(&mut self, core: &Rc<Core>, updates: &Rc<Updates>, cursor: Option<String>) {
        if !self.begin() {
            return;
        }
        let owner = Rc::clone(core);
        let work = Rc::clone(core);
        let query = cursor
            .is_none()
            .then(|| self.search.text.trim().to_owned())
            .filter(|query| !query.is_empty());
        self.search_stale = false;
        let unfinished = self.unfinished;
        self.complete(owner, updates, async move {
            ResultPage::Chats(work.conversation_page(cursor.as_deref(), query.as_deref(), unfinished).await)
        });
    }

    fn load_archive(&mut self, core: &Rc<Core>, updates: &Rc<Updates>, cursor: Option<String>) {
        if !self.begin() {
            return;
        }
        let owner = Rc::clone(core);
        let work = Rc::clone(core);
        let generation = self.archive_generation.get();
        self.complete(owner, updates, async move {
            ResultPage::Archive(generation, cursor.is_some(), work.history(cursor.as_deref()).await)
        });
    }

    pub(super) fn navigate(&mut self, core: &Rc<Core>, updates: &Rc<Updates>, change: Option<Change>) {
        if !self.begin() {
            return;
        }
        if let Some(change) = change
            && let Err(error) = core.start_conversation_navigation(change)
        {
            self.busy = false;
            self.error = Some(error.to_string());
            return;
        }
        let owner = Rc::clone(core);
        let work = Rc::clone(core);
        self.complete(owner, updates, async move {
            ResultPage::Navigation(work.continue_conversation_navigation().await)
        });
    }

    // Call from the shared poll. The caller applies archive replacement or Core handover.
    pub(super) fn poll(&mut self, current: &Rc<Core>, running: bool, tabs: &mut Tabs) -> Option<Completion> {
        let (owner, result) = self.pending.borrow_mut().take()?;
        self.busy = false;
        if !Rc::ptr_eq(&owner, current) {
            return None;
        }
        if matches!(&result, ResultPage::Chats(_)) && self.search_stale {
            return Some(Completion::Search);
        }
        if !matches!(&result, ResultPage::Navigation(_))
            && let Err(error) = current.ensure_current()
        {
            self.error = Some(error.to_string());
            return None;
        }
        match result {
            ResultPage::Chats(Ok(page)) => {
                tabs.titles(&page);
                self.page = Some(page);
            }
            ResultPage::Archive(generation, older, Ok(page))
                if !running && generation == self.archive_generation.get() =>
            {
                return Some(Completion::Archive(page, older));
            }
            ResultPage::Archive(_, _, Ok(_)) => self.error = Some(FlowError::HistoryStale.to_string()),
            ResultPage::Navigation(Ok(bridge)) => return Some(Completion::Navigation(bridge.core)),
            ResultPage::Chats(Err(error))
            | ResultPage::Archive(_, _, Err(error))
            | ResultPage::Navigation(Err(error)) => self.error = Some(error.to_string()),
        }
        None
    }

    /// The Saved chats sheet: a title row with Close, one row per chat, then Recent and Older chats.
    pub(super) fn view(&self, state: &State) -> El {
        let typography = state.preferences.typography();
        let p = state.preferences.palette();
        let Some(core) = state.core() else {
            return col();
        };
        let retry = matches!(*core.owner.borrow(), Owner::Navigating(_));
        let available = !self.busy && !state.running() && !retry;
        let header = row()
            .w_full()
            .items_center()
            .gap(16.0)
            .child(
                typography
                    .text(chat_labels::saved())
                    .font(typography.font(16.0, 600.0))
                    .role("heading")
                    .grow(1.0),
            )
            .child(sheet_button(
                p,
                typography,
                "Close",
                "saved-chats-close".into(),
                !(self.busy && self.deleting_chat()),
                |state, tx| {
                    if state.conversations.busy && state.conversations.deleting_chat() {
                        return;
                    }
                    if state.conversations.is_deleting() {
                        state.conversations.keep(tx);
                    } else {
                        state.conversations.close(tx);
                    }
                },
            ));
        let search = ::rune::el::text_input(&self.search, typography.input())
            .key("saved-chats-search")
            .label("Search saved chats")
            .w_full()
            .min_h(44.0)
            .px(12.0)
            .py(12.0)
            .single_line()
            .color(p.ink)
            .placeholder("Search", p.ink_3)
            .caret(p.ink, p.selection)
            .theme_caret(p)
            .on_edit(|state: &mut State| &mut state.conversations.search)
            .on_input_change(|state: &mut State, _| reload(state));
        // The same field surface as the rows and buttons below it, in every theme.
        let search = super::theme::keycap(search, p).w(0.0).grow(1.0).min_w(0.0);
        let unfinished = entry_toggle(p, typography, "Unfinished", "saved-chats-unfinished", &SEARCH, true, self.unfinished, |state, on| {
            state.conversations.unfinished = on;
            reload(state);
        });
        let search = row().w_full().gap(8.0).child(search).child(unfinished.min_h(44.0).px(12.0));
        let mut list = chat_list();
        // A list on screen stays while the next one loads, so typing a search never shifts it.
        if self.busy && self.page.is_none() {
            list = list.child(typography.text("Loading chats").role("status"));
        }
        if let Some(error) = &self.error {
            list = list.child(typography.text(error).wrap().role("alert"));
        }
        if retry {
            list = list.child(sheet_button(
                p,
                typography,
                "Try again",
                "saved-chats-retry".into(),
                !self.busy,
                |state, _| action(state, Action::Retry),
            ));
        }
        if let Some(ask) = &self.deleting {
            let title = format!("Delete \"{}\"?", ask.title);
            let detail = rows::hint(
                state,
                "This removes the chat, its draft, collected rows, file links and usage counts. Original files and recovery copies stay.",
            );
            let keep = rows::action(
                state,
                "saved-chat-keep",
                "Cancel",
                false,
                !self.busy,
                Cue::Page,
                |s, tx| s.conversations.keep(tx),
            )
            .self_start();
            let confirm = rows::danger(
                state,
                "saved-chat-confirm",
                "Delete",
                !self.busy,
                delete_chat,
            )
            .self_start();
            list = list
                .child(rows::group(state, &title, 2, detail.role("alert")))
                .child(rows::actions(keep, confirm));
        } else if let Some(page) = &self.page {
            if page.conversations.is_empty() {
                list = list.child(typography.text(match (self.search.text.trim().is_empty(), self.unfinished) {
                    (true, false) => "No saved chats",
                    (true, true) => "No unfinished chats",
                    _ => "No matching chats",
                }));
            }
            for item in &page.conversations {
                let id = item.id.clone();
                let current = item.id == core.scope.conversation;
                let title = if item.title.text.is_empty() {
                    chat_labels::new()
                } else {
                    &item.title.text
                };
                let open = chat_row(
                    p,
                    typography,
                    title,
                    item.status,
                    format!("saved-chat-{}", item.id),
                    available,
                    move |state, tx| {
                        if state
                            .core()
                            .is_some_and(|core| core.scope.conversation == id)
                        {
                            state.conversations.close(tx);
                        } else {
                            action(state, Action::Select(id.clone()));
                        }
                    },
                );
                list = list.child(if current && available && projects::idle(state) {
                    deletable_chat_row(state, open, "saved-chat-delete", ask_delete)
                } else {
                    open
                });
            }
        }
        let footer = row()
            .w_full()
            .flex_wrap()
            .gap(8.0)
            .child(sheet_button(
                p,
                typography,
                "Recent chats",
                "saved-chats-recent".into(),
                !self.busy && !retry,
                |state, _| {
                    state.conversations.search = TextEdit::default();
                    state.conversations.unfinished = false;
                    action(state, Action::Recent)
                },
            ))
            .child(sheet_button(
                p,
                typography,
                "Older chats",
                "saved-chats-older".into(),
                !self.busy && !retry && self.page.as_ref().is_some_and(|p| p.older_cursor.is_some()),
                |state, _| action(state, Action::OlderChats),
            ));
        col()
            .key("saved-chats-card")
            .w_full()
            .shrink()
            .min_h(0.0)
            .gap(16.0)
            .padding(16.0)
            .radius(14.0)
            .border(1.0, p.line)
            .fill(p.page)
            .transition(super::theme::sheet(p))
            .child(header)
            .children(self.deleting.is_none().then_some(search))
            .child(list.shrink().min_h(0.0).scroll(ScrollSpec {
                stick_bottom: false,
            }))
            .children(self.deleting.is_none().then_some(footer))
    }

    /// Older and Latest messages above the thread, each only when it leads somewhere.
    pub(super) fn paging(&self, state: &State) -> Option<El> {
        let (p, typography) = (state.preferences.palette(), state.preferences.typography());
        let available = !self.busy && !state.running();
        let older = self.older_cursor.is_some().then(|| {
            button(p, typography, "Older messages", "archive-older".into(), available, |state, _| action(state, Action::OlderArchive))
        });
        let latest = self.older.then(|| {
            button(p, typography, "Latest messages", "archive-latest".into(), available, |state, _| action(state, Action::LatestArchive))
        });
        (older.is_some() || latest.is_some()).then(|| row().w_full().justify_center().gap(8.0).children(older).children(latest))
    }
}

pub(super) const TRASH: Icon = Icon {
    name: "delete-chat",
    view: 24.0,
    body: r#"<path d="M4 6h16M9 6V3h6v3M6 6l1 14q0 1 1 1h8q1 0 1-1l1-14m-8 4v7m4-7v7" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// A saved chat row paired with a Delete chat icon button for the active chat.
pub(super) fn deletable_chat_row(
    state: &State,
    open: El,
    key: &'static str,
    on_delete: fn(&mut State, &mut Tx),
) -> El {
    let p = state.preferences.palette();
    let delete = icon_button(&TRASH, d::ICON, d::TARGET, theme::chat::ROW, p)
        .key(key)
        .label("Delete chat");
    row()
        .w_full()
        .items_center()
        .gap(d::HINT)
        .child(open.grow(1.0).shrink().min_w(0.0))
        .child(rows::button(state, delete, true, Cue::Press, on_delete))
}

pub(super) const CLOSE: Icon = Icon {
    name: "metldr-close",
    view: 24.0,
    body: "<path d=\"M18 6 6 18M6 6l12 12\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2.4\" stroke-linecap=\"round\"/>",
};

/// A square icon control: `size` points wide, icon `glyph` points.
pub(super) fn icon_button(icon: &'static Icon, glyph: f32, size: f32, radius: f32, p: &super::preferences::Palette) -> El {
    row()
        .size(size, size)
        .radius(radius)
        .center()
        .child(::rune::el::icon(icon, glyph).color(p.ink_2))
        .role("button")
        .focusable(true)
        .hover(p.hover)
        .press(p.hover_2)
        .press_scale(super::theme::PRESS_SCALE)
}

fn chat_list() -> El {
    col().w_full().gap(1.0).padding(6.0).instant_changes()
}

enum Action {
    New,
    Select(String),
    Retry,
    Recent,
    OlderChats,
    OlderArchive,
    LatestArchive,
}
/// Lists the chats again for the search as it now stands.
fn reload(state: &mut State) {
    if state.conversations.busy {
        state.conversations.search_stale = true;
    } else {
        action(state, Action::Recent);
    }
}

fn action(state: &mut State, action: Action) {
    let (Some(core), Some(updates)) = (state.core().cloned(), state.updates.clone()) else {
        return;
    };
    if state.running()
        && matches!(
            action,
            Action::New | Action::Select(_) | Action::OlderArchive | Action::LatestArchive
        )
    {
        state.conversations.error = Some(FlowError::HistoryBusy.to_string());
        return;
    }
    if matches!(action, Action::New | Action::Select(_)) {
        if state.draft.preedit.is_some() {
            state.conversations.error = Some("Finish composing your draft first.".into());
            return;
        }
        state.tabs.closing = None;
    }
    match action {
        Action::New => state
            .conversations
            .navigate(&core, &updates, Some(Change::Create)),
        Action::Select(id) => {
            if !state.tabs.contains(&id)
                && !state
                    .conversations
                    .page
                    .as_ref()
                    .is_some_and(|page| page.conversations.iter().any(|item| item.id == id))
            {
                state.conversations.error = Some(FlowError::HistoryStale.to_string());
                return;
            }
            state.tabs.selected_title = state
                .conversations
                .page
                .as_ref()
                .and_then(|page| {
                    page.conversations
                        .iter()
                        .find(|item| item.id == id && !item.title.text.is_empty())
                })
                .map(|item| (item.id.clone(), item.title.text.clone()));
            state
                .conversations
                .navigate(&core, &updates, Some(Change::Select { conversation: id }))
        }
        Action::Retry => state.conversations.navigate(&core, &updates, None),
        Action::Recent => state.conversations.load_chats(&core, &updates, None),
        Action::OlderChats => {
            let cursor = state
                .conversations
                .page
                .as_ref()
                .and_then(|p| p.older_cursor.clone());
            if cursor.is_some() {
                state.conversations.load_chats(&core, &updates, cursor);
            }
        }
        Action::OlderArchive => {
            let cursor = state.conversations.older_cursor.clone();
            if cursor.is_some() {
                state.conversations.load_archive(&core, &updates, cursor);
            }
        }
        Action::LatestArchive => state.conversations.load_archive(&core, &updates, None),
    }
}

fn ask_delete(state: &mut State, tx: &mut Tx) {
    let Some(core) = state.core() else { return };
    if state.conversations.busy || !projects::idle(state) {
        state.conversations.error = Some(FlowError::HistoryBusy.to_string());
        return;
    }
    if state.draft.preedit.is_some() {
        state.conversations.error = Some("Finish composing your draft first.".into());
        return;
    }
    let Some(title) = state
        .conversations
        .page
        .as_ref()
        .and_then(|page| {
            page.conversations
                .iter()
                .find(|item| item.id == core.scope.conversation)
        })
        .map(|item| {
            if item.title.text.is_empty() {
                chat_labels::new().to_owned()
            } else {
                item.title.text.clone()
            }
        })
    else {
        state.conversations.error = Some(FlowError::HistoryStale.to_string());
        return;
    };
    state.conversations.deleting = Some(Deletion {
        scope: core.scope.clone(),
        title,
        draft_version: state.draft_version,
        consent: state.stats.consent.get(),
    });
    state.conversations.error = None;
    tx.focus("saved-chat-keep");
}

fn delete_chat(state: &mut State, tx: &mut Tx) {
    if state.conversations.busy {
        return;
    }
    let Some(ask) = state.conversations.deleting.take() else {
        return;
    };
    let (Some(core), Some(updates)) = (state.core().cloned(), state.updates.clone()) else {
        return;
    };
    if !projects::idle(state) {
        state.conversations.error = Some(FlowError::HistoryBusy.to_string());
        tx.focus("saved-chat-delete");
        return;
    }
    if state.draft.preedit.is_some() {
        state.conversations.error = Some("Finish composing your draft first.".into());
        tx.focus("saved-chat-delete");
        return;
    }
    if core.scope != ask.scope {
        state.conversations.error = Some("The chat changed. Check it before deleting.".into());
        tx.focus("saved-chat-delete");
        return;
    }
    if state.draft_version != ask.draft_version {
        state.conversations.error = Some("The draft changed. Check it before deleting.".into());
        tx.focus("saved-chat-delete");
        return;
    }
    if state.stats.consent.get() != ask.consent {
        state.conversations.error = Some("Data access changed. Reopen Saved chats.".into());
        tx.focus("saved-chat-delete");
        return;
    }
    state.tabs.closing = None;
    state.conversations.pending_delete = Some(ask.scope.conversation);
    state.projects.after_delete = Some(Default::default());
    state
        .conversations
        .navigate(&core, &updates, Some(Change::Delete));
    if !state.conversations.busy {
        state.conversations.take_pending_delete();
        state.flush_after_delete(tx);
        tx.focus("saved-chat-delete");
    }
}

fn close_tab(state: &mut State, id: &str, tx: &mut Tx) {
    let Some(core) = state.core() else { return };
    let active = core.scope.conversation.clone();
    if id != active {
        super::draft::close_chat(&core.scope.store, id);
        state.tabs.rows.retain(|tab| tab.id != id);
        tx.focus(format!("chat-tab-{active}"));
        return;
    }
    let next = state.tabs.next_after_close(id);
    action(state, next.map_or(Action::New, Action::Select));
    if state.conversations.busy {
        state.tabs.closing = Some(id.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unavailable control stays on the arrows' path, as a starter row and as a tool on the bar.
    #[test]
    fn an_unavailable_toolbar_entry_stays_on_the_arrows_path_in_both_layouts() {
        fn view<const ROWS: bool>(state: &State, _: &mut Cx<State>) -> El {
            let (p, typography) = (state.preferences.palette(), state.preferences.typography());
            let entries = [("Saved chats", "saved-chats", true), ("Summarize page", "summarize", false), ("Stats", "stats", true)].map(|(label, key, enabled)| match ROWS {
                true => entry(p, typography, label, key.into(), &HISTORY, true, enabled, |_, _| {}),
                false => tool(state, label, key, &HISTORY, enabled, |_, _| {}),
            });
            let bar = if ROWS { ::rune::col().w_full() } else { ::rune::row() };
            let axis = if ROWS { ::rune::FocusAxis::Vertical } else { ::rune::FocusAxis::Horizontal };
            metldr_ui::toolbar::toolbar(bar.children(entries), "Chat actions", metldr_ui::toolbar::Props { axis, wrap: true })
        }
        fn reaches(view: fn(&State, &mut Cx<State>) -> El, key: ::rune::Key) -> Option<String> {
            let mut rt = ::rune::Runtime::new(State::default(), view, (420.0, 300.0), ::rune::Env::default());
            rt.frame(0.0);
            rt.update(|_, tx| tx.focus("saved-chats"));
            rt.frame(0.0);
            rt.key(::rune::KeyEvent { key, mods: ::rune::Mods::default() });
            rt.frame(0.0);
            rt.frame(0.0);
            rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key)
        }
        assert_eq!(reaches(view::<true>, ::rune::Key::Down).as_deref(), Some("summarize"), "rows");
        assert_eq!(reaches(view::<false>, ::rune::Key::Right).as_deref(), Some("summarize"), "tools");
    }

    #[test]
    fn a_long_question_wraps_inside_a_narrow_panel() {
        fn view(_: &(), _: &mut Cx<()>) -> El {
            let state = State::default();
            let text = "How many units does the North report give, and how does that compare with the other regions?";
            asked(state.preferences.typography().text(text).wrap_anywhere().key("asked"), state.preferences.palette(), false)
        }
        let mut rt = ::rune::Runtime::new((), view, (337.0, 300.0), ::rune::Env::default());
        rt.frame(0.0);
        let [x, _, w, h] = rt.elements().into_iter().find(|el| el.key.as_deref() == Some("asked")).unwrap().rect;
        assert!(x >= 40.0 && x + w <= 337.0 && h > 30.0, "{x} {w} {h}");
    }

    #[test]
    fn saved_chat_rows_do_not_move_after_the_list_updates() {
        fn view(loading: &bool, _: &mut Cx<bool>) -> El {
            let mut list = chat_list();
            if *loading {
                list = list.child(::rune::text("Loading chats").h(30.0));
            }
            list.child(::rune::text("North report").key("saved-chat"))
        }
        let mut rt = ::rune::Runtime::new(true, view, (360.0, 300.0), ::rune::Env::default());
        rt.frame(0.0);
        rt.update(|loading, _| *loading = false);
        rt.frame(0.0);
        let row = rt
            .elements()
            .into_iter()
            .find(|el| el.key.as_deref() == Some("saved-chat"))
            .unwrap();
        assert_eq!(row.rect, row.target);
    }

    #[test]
    fn opening_switching_closing_and_starting_a_chat_preserves_other_tabs() {
        let mut tabs = Tabs::default();
        tabs.arrive("first");
        tabs.save_draft("first", "unfinished");
        tabs.arrive("second");
        assert_eq!(tabs.arrive("first").0.as_deref(), Some("unfinished"));
        assert_eq!(tabs.next_after_close("first").as_deref(), Some("second"));
        tabs.closing = Some("first".into());
        assert_eq!(tabs.arrive("second"), (Some(String::new()), true));
        assert!(!tabs.contains("first"));
        tabs.closing = Some("second".into());
        assert_eq!(tabs.next_after_close("second"), None);
        tabs.arrive("new");
        assert!(tabs.contains("new"));
        assert!(!tabs.contains("second"));
    }
}

/// A control's press, shared behind one pointer so every copy of the control reuses it.
type Press = Rc<dyn Fn(&mut State, &mut Tx)>;

/// A toolbar chip: 32 points tall with a small muted legend.
pub(super) fn button(
    p: &super::preferences::Palette,
    typography: super::preferences::Typography,
    label: &str,
    key: String,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    keyed(p, typography, label, key, enabled, false, Rc::new(action))
}

/// A labelled key: a toolbar chip, or (`sheet`) a control on the Saved chats sheet, 44 points
/// tall with body text.
fn keyed(
    p: &super::preferences::Palette,
    typography: super::preferences::Typography,
    label: &str,
    key: String,
    enabled: bool,
    sheet: bool,
    action: Press,
) -> El {
    let legend = typography.legend(label);
    let (height, inset, legend) = if sheet {
        (44.0, 12.0, legend.color(p.ink))
    } else {
        (32.0, 8.0, legend.font(typography.font(12.0, 400.0)).color(p.ink_2))
    };
    let el = row().key(key).min_h(height).px(inset).items_center().child(legend);
    // A toolbar chip stays on the arrows' path while unavailable; a sheet key leaves the order.
    let button = pressable(el, p, label, enabled, true, !sheet, action);
    if sheet { button.radius(p.action_radius()) } else { button }
}

/// A shortcut below the prompt or a full row for a choice with a long name.
#[allow(clippy::too_many_arguments)]
pub(super) fn entry(
    p: &super::preferences::Palette,
    typography: super::preferences::Typography,
    label: &str,
    key: String,
    icon: &'static Icon,
    full: bool,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let button = if full {
        row().key(key).w_full().min_h(theme::TARGET).items_center().gap(d::GAP)
            .child(::rune::el::icon(icon, d::GLYPH).color(p.ink_2))
            .child(typography.legend(label).font(d::label(typography)).grow(1.0).wrap_anywhere())
            .label(label).hover(p.hover).press(p.press)
    } else {
        entry_row(p, typography, label, key, icon)
    };
    page_button(button, enabled, true, action)
}

fn entry_row(p: &super::preferences::Palette, typography: super::preferences::Typography, label: &str, key: String, icon: &'static Icon) -> El {
    let button = row().key(key).min_h(theme::TARGET).px(12.0).gap(7.0).items_center()
        .child(::rune::el::icon(icon, 16.0).color(p.ink_2))
        .child(typography.legend(label).font(typography.font(13.0, 500.0)).color(p.ink).truncate())
        .label(label).hover(p.hover).press(p.press);
    if p.crafted() {
        super::theme::keycap(button, p)
    } else {
        button.radius(p.action_radius()).border(1.0, p.line_strong)
    }
}

/// An `entry` that switches something on and off; on, it keeps the pressed fill.
#[allow(clippy::too_many_arguments)]
pub(super) fn entry_toggle(
    p: &super::preferences::Palette,
    typography: super::preferences::Typography,
    label: &str,
    key: &str,
    icon: &'static Icon,
    enabled: bool,
    on: bool,
    action: fn(&mut State, bool),
) -> El {
    let el = entry_row(p, typography, label, key.into(), icon);
    let el = if on { el.fill(p.hover_2) } else { el };
    toggle(el, enabled, on, action)
}

/// A tool on the chat's bar: an icon named by its tooltip. On a theme with its own keys it is one.
/// While unavailable it stays on the arrows' path.
pub(super) fn tool(
    state: &State,
    label: &'static str,
    key: &'static str,
    icon: &'static Icon,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    page_button(tool_icon(state, label, key, icon, false), enabled, true, action)
}

/// A `tool` that switches something on and off; on, it keeps the pressed fill and full ink.
pub(super) fn tool_toggle(
    state: &State,
    label: &'static str,
    key: &'static str,
    icon: &'static Icon,
    enabled: bool,
    on: bool,
    action: fn(&mut State, bool),
) -> El {
    toggle(tool_icon(state, label, key, icon, on), enabled, on, action)
}

fn toggle(el: El, enabled: bool, on: bool, action: fn(&mut State, bool)) -> El {
    let el = metldr_ui::toggle::toggle(el, metldr_ui::toggle::Props { disabled: !enabled }, on, move |state: &mut State, on, _| action(state, on));
    if enabled { el } else { el.opacity(theme::chat::DISABLED) }
}

fn tool_icon(state: &State, label: &'static str, key: &'static str, icon: &'static Icon, on: bool) -> El {
    let p = state.preferences.palette();
    let el = row()
        .size(theme::TARGET, theme::TARGET)
        .px(6.0).py(6.0)
        .paint_inside_padding()
        .radius(8.0)
        .center()
        .child(::rune::el::icon(icon, 18.0).color(if on { p.ink } else { p.ink_2 }))
        .key(key);
    let el = if p.crafted() { super::theme::keycap(el, p) } else { el.press_scale(super::theme::PRESS_SCALE) };
    let el = el.hover(p.hover).press(p.hover_2);
    super::theme::tip(if on { el.fill(p.hover_2) } else { el }, key, label, state)
}

/// Play the page sound before switching views. Disabled controls can stay on the arrow path.
fn page_button(el: El, enabled: bool, focusable_when_disabled: bool, action: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let props = metldr_ui::button::Props { disabled: !enabled, focusable_when_disabled };
    let el = metldr_ui::button::button(el, props, move |state: &mut State, tx| {
        state.sound(crate::interaction_audio::Cue::Page);
        action(state, tx)
    });
    if enabled { el } else { el.opacity(theme::chat::DISABLED) }
}

/// New chat: a pen on a page (Lucide square-pen).
pub(super) const COMPOSE: Icon = Icon {
    name: "metldr-compose",
    view: 24.0,
    body: "<path d=\"M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7M18.375 2.625a1 1 0 0 1 3 3l-9.013 9.014a2 2 0 0 1-.853.505l-2.873.84a.5.5 0 0 1-.62-.62l.84-2.873a2 2 0 0 1 .506-.852z\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.9\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
};
/// Saved chats: a clock face.
pub(super) const HISTORY: Icon = Icon {
    name: "metldr-history",
    view: 24.0,
    body: "<circle cx=\"12\" cy=\"12\" r=\"9\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.9\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/><path d=\"M12 7v5l3 2\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.9\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
};
/// Settings: three sliders.
pub(super) const TUNE: Icon = Icon {
    name: "metldr-tune",
    view: 24.0,
    body: "<path d=\"M4 6h10M18 6h2M4 12h2M10 12h10M4 18h14\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.9\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/><circle cx=\"16\" cy=\"6\" r=\"2\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.9\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/><circle cx=\"8\" cy=\"12\" r=\"2\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.9\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/><circle cx=\"18\" cy=\"18\" r=\"2\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.9\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
};
/// Stats: bars rising (Lucide chart-column).
pub(super) const STATS: Icon = Icon {
    name: "metldr-stats",
    view: 24.0,
    body: "<path d=\"M3 3v16a2 2 0 0 0 2 2h16M18 17V9M13 17V5M8 17v-3\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.9\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
};
/// Summarize page: lines of text (Lucide text).
pub(super) const SUMMARY: Icon = Icon {
    name: "metldr-summary",
    view: 24.0,
    body: "<path d=\"M21 6H3M15 12H3M17 18H3\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.9\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
};
/// Search everything: a magnifier.
pub(super) const SEARCH: Icon = Icon {
    name: "metldr-search",
    view: 24.0,
    body: "<circle cx=\"11\" cy=\"11\" r=\"7\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.9\"/><path d=\"M20 20l-4-4\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.9\" stroke-linecap=\"round\"/>",
};
/// A Close or paging control on the Saved chats sheet.
pub(super) fn sheet_button(
    p: &super::preferences::Palette,
    typography: super::preferences::Typography,
    label: &str,
    key: String,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    keyed(p, typography, label, key, enabled, true, Rc::new(action))
}

/// One saved chat in the Saved chats list: a full-width row of wrapped title text. List rows never scale.
pub(super) fn chat_row(
    p: &super::preferences::Palette,
    typography: super::preferences::Typography,
    title: &str,
    status: Option<RunStatus>,
    key: String,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    // Only a chat whose last run did not finish says so.
    let ended = status.filter(|status| *status != RunStatus::Complete).map(|status| super::cards::run_state(p, status));
    let label = ended.map_or_else(|| title.to_owned(), |(words, _)| format!("{title}, {words}"));
    let words = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(typography.text(title).font(d::label(typography)).color(p.ink).wrap_anywhere())
        .children(ended.map(|(words, lamp)| super::cards::state(p, typography, lamp, words)));
    let el = row()
        .key(key)
        .w_full()
        .min_h(44.0)
        .px(12.0)
        .py(8.0)
        .items_center()
        .child(words)
        .child(rows::chevron(p, false));
    pressable(el, p, &label, enabled, false, false, Rc::new(action))
}

/// The outlined field surface, button semantics and Enter or press handling shared by every
/// control on these screens. `scale` makes an enabled control shrink while pressed. The action is
/// shared behind one pointer so every caller reuses a single copy of the press and key handlers.
fn pressable(
    el: El,
    p: &super::preferences::Palette,
    label: &str,
    enabled: bool,
    scale: bool,
    focusable_when_disabled: bool,
    action: Press,
) -> El {
    let el = page_button(super::theme::keycap(el, p).label(label), enabled, focusable_when_disabled, move |state: &mut State, tx: &mut Tx| action(state, tx));
    if !enabled {
        return el;
    }
    let el = if scale && !p.molded() {
        el.press_scale(super::theme::PRESS_SCALE)
    } else {
        el
    };
    el.hover(p.hover).press(p.hover_2)
}
