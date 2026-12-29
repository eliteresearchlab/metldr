//! A local answer. Each completed page and its next address are saved together.
use super::*;
use crate::projects::is_project_key;
use metldr_conversation::MAX_TABLE_ROWS;
use metldr_core::tables;
use serde::{Deserialize, Serialize};
use serde_json::json;

const MAX_ROWS: usize = 5_000;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_PAGES: usize = 50;
const BETWEEN_PAGES_MS: i32 = 1000;
pub(super) const KEY: &str = "metldr:collected-rows";

/// Only a direct request from the composer can start paging.
fn fields(question: &str) -> Option<Vec<String>> {
    let lower = question.trim_end_matches(['.', '?', '!']).to_lowercase();
    let request = lower.strip_prefix("please ").unwrap_or(&lower);
    let request = request.strip_prefix("collect ").or_else(|| request.strip_prefix("extract "))?;
    let names = [" every page", " all pages", " each page"].iter().find_map(|end| request.strip_suffix(end))?;
    let (names, preposition) = names.rsplit_once(' ')?;
    if !matches!(preposition, "from" | "across" | "on" | "over") {
        return None;
    }
    if matches!(names, "rows" | "all rows" | "the rows" | "table" | "the table" | "items" | "all items") {
        return Some(vec![]);
    }
    let names = names.replace(" and ", ",").replace(" & ", ",");
    let parts = names.split(',').map(str::trim).filter(|s| !s.is_empty());
    let names: Vec<_> = parts.map(str::to_owned).collect();
    (!names.is_empty()).then_some(names)
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    grids: Vec<tables::Grid>,
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
    digest: Option<u32>,
    table: bool,
    #[serde(default)]
    pager: bool,
    #[serde(default)]
    off_path: bool,
    instead: String,
    full: bool,
    next: Option<String>,
}

impl Page {
    fn use_table(&mut self, table: tables::Collected) {
        self.table = true;
        self.columns = table.columns;
        self.rows = table.rows;
        self.digest = Some(table.digest);
        self.full = table.full;
        if self.instead == "sign-in" { self.instead.clear(); }
    }

    fn collect_locally(&self, names: &[String]) -> bool {
        if !self.grids.is_empty() { return true }
        // Only a confirmed mismatch of named fields goes back to ordinary chat.
        self.full || names.is_empty() || self.columns.len() == names.len()
            && self.columns.iter().zip(names).all(|(path, name)| {
                tables::heading_match(path, name).is_some_and(|rank| self.table || rank == 0)
            })
    }
}

fn pdf(url: &str) -> bool {
    url.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase().ends_with(".pdf")
}

async fn read_page(tab: f64, mut collect: serde_json::Value) -> Result<Page, &'static str> {
    use tables::CollectError::*;
    const FAILED: &str = "Could not read the table. Check site access and try again.";
    collect["limit"] = MAX_ROWS.into();
    collect["bytes"] = MAX_BYTES.into();
    let args = json!([{"collect":&collect}]);
    let (_, result) = gateway::inject(tab, args).await.map_err(|_| FAILED)?;
    let json = js_sys::JSON::stringify(&result).ok().and_then(|s| s.as_string()).ok_or(FAILED)?;
    let mut page: Page = serde_json::from_str(&json).map_err(|_| FAILED)?;
    if page.instead == "visibility" {
        return Err("Could not tell which table is visible.");
    }
    let fields: Vec<_> = collect["fields"].as_array().ok_or(FAILED)?.iter().filter_map(|s| s.as_str()).collect();
    let grids = std::mem::take(&mut page.grids);
    match tables::collect(&grids, &fields, collect["source"] != collect["url"]) {
        Ok(table) => page.use_table(table),
        Err(_) if !page.instead.is_empty() && page.instead != "sign-in" => {}
        Err(Choose(indices)) => {
            // Keep only matching snapshots until the reader picks one. No refetch or model call.
            page.grids = grids.into_iter().enumerate()
                .filter_map(|(i, grid)| indices.binary_search(&i).is_ok().then_some(grid)).collect();
            page.table = true;
            page.instead.clear();
            page.columns = fields.into_iter().map(str::to_owned).collect();
            page.rows.clear();
        }
        Err(_) if !page.instead.is_empty() => {}
        Err(Mismatch) => {}
        Err(Ambiguous) => return Err("More than one column matches. Use full headings or collect all rows."),
        Err(Limit) => {
            page.columns.clear();
            page.rows.clear();
            page.full = true;
        }
        Err(Rejected) if !page.full && page.columns.is_empty() => return Err("Could not identify a data table on this page."),
        Err(Rejected) => {}
    }
    Ok(page)
}

#[derive(Serialize, Deserialize)]
pub(super) struct Collection {
    #[serde(skip)]
    running: Option<Rc<()>>,
    #[serde(skip)]
    choice: Option<Box<Page>>,
    chat: String,
    pub(super) after: usize,
    question: String,
    source: String,
    visited: Vec<String>,
    next: Option<String>,
    pub(super) columns: Vec<String>,
    pub(super) rows: Vec<Vec<String>>,
    digest: Option<u32>,
    #[serde(default)]
    pager: bool,
    #[serde(default)]
    table: bool,
    reason: String,
}

impl Collection {
    fn bytes(&self) -> usize {
        self.columns.iter().chain(self.rows.iter().flatten()).map(String::len).sum()
    }

    fn valid(&self) -> bool {
        self.visited.len() <= MAX_PAGES && self.columns.len() <= 12 && self.rows.len() <= MAX_ROWS
            && self.rows.iter().all(|row| row.len() == self.columns.len()) && self.bytes() <= MAX_BYTES
    }

    fn accept(&mut self, page: Page) {
        if let Some(reason) = crate::reading::Capture::missing_reason(&page.instead) {
            self.reason = reason;
            return;
        }
        if !page.full && page.digest.is_some() && page.digest == self.digest && self.rows.ends_with(&page.rows) {
            self.reason = "This page repeats the previous page.".into();
            self.next = None;
            return;
        }
        let missing = page.columns.is_empty();
        self.digest = page.digest;
        self.pager = page.pager;
        self.table |= page.table;
        if self.columns.is_empty() {
            self.columns = page.columns;
        }
        let mut bytes = self.bytes();
        for row in page.rows {
            bytes += row.iter().map(String::len).sum::<usize>();
            if bytes > MAX_BYTES || self.rows.len() == MAX_ROWS {
                break;
            }
            self.rows.push(row);
        }
        let Some(mut url) = self.next.take() else { return };
        if let Some(fragment) = url.find('#') {
            url.truncate(fragment);
        }
        self.visited.push(url);
        self.reason = match page.next {
            _ if self.rows.len() == MAX_ROWS => "Reached the limit of 5,000 rows.".into(),
            _ if bytes > MAX_BYTES => "Reached the 2 MB text limit.".into(),
            _ if page.full => "Reached the table size limit.".into(),
            _ if missing => "No matching rows were found on this page.".into(),
            _ if page.off_path => "The next link leads to another part of this site.".into(),
            None => "The next link leaves this site or is invalid.".into(),
            Some(next) if next.is_empty() => "No next page link was found.".into(),
            Some(next) if self.visited.contains(&next) => "The next link returns to a page already read.".into(),
            _ if self.visited.len() >= MAX_PAGES => format!("Reached the limit of {MAX_PAGES} pages."),
            Some(next) => {
                self.next = Some(next);
                String::new()
            }
        };
    }

    fn report(&self) -> String {
        if self.choice.is_some() {
            return "Which table should I collect rows from?".into();
        }
        let (rows, pages) = (self.rows.len(), self.visited.len());
        let row = if rows == 1 { "row" } else { "rows" };
        let page = if pages == 1 { "page" } else { "pages" };
        let count = if rows >= 1000 { format!("{},{:03}", rows / 1000, rows % 1000) } else { rows.to_string() };
        if self.running.is_some() {
            return format!("Collecting rows. {count} {row} from {pages} {page}.");
        }
        let mut text = format!("{count} {row} from {pages} {page}. {}", self.reason);
        if rows > MAX_TABLE_ROWS {
            text.push_str(&format!("\nShowing the first {MAX_TABLE_ROWS} of {count} rows."));
        }
        for (i, name) in self.columns.iter().enumerate() {
            let mut empty = self.rows.iter().enumerate().filter(|(_, row)| row[i].is_empty());
            let missing: Vec<_> = empty.by_ref().take(10).map(|(n, _)| (n + 1).to_string()).collect();
            if !missing.is_empty() {
                let noun = if missing.len() == 1 { "row" } else { "rows" };
                text.push_str(&format!("\n{name} is missing in {noun} {}", missing.join(", ")));
                let more = empty.count();
                if more != 0 {
                    text.push_str(&format!(" and {more} more"));
                }
                text.push('.');
            }
        }
        text
    }

    fn save(&self) -> Option<()> {
        let storage = draft::storage()?;
        let key = slot(&self.chat).ok()?;
        if self.rows.is_empty() && storage.get_item(&key).ok()?.is_some() { return Some(()) }
        storage.set_item(&key, &serde_json::to_string(self).ok()?).ok()
    }

    fn pause(&mut self) {
        self.running = None;
        self.choice = None;
        if self.reason.is_empty() {
            self.reason = "Stopped.".into();
        }
    }
}

pub(super) fn companion_key(store: &str, conversation: &str) -> String {
    format!("{store}:{conversation}")
}

fn for_chat(saved: &str, chat: &str) -> Option<Collection> {
    serde_json::from_str::<Collection>(saved).ok().filter(|c| c.chat == chat)
}

/// Ordinary chats keep the original slot; each validated project key gets its own.
pub(super) fn slot(chat: &str) -> Result<std::borrow::Cow<'static, str>, JsValue> {
    if !chat.starts_with("project:") { return Ok(KEY.into()); }
    if !is_project_key(chat) { return Err(JsValue::NULL); }
    Ok(format!("{KEY}:{chat}").into())
}

fn saved(chat: &str) -> Option<Collection> {
    let key = slot(chat).ok()?;
    for_chat(&draft::storage()?.get_item(&key).ok()??, chat)
}

/// The rows go with their chat; another chat's rows stay.
pub(super) fn forget(chat: &str) {
    if let Some(storage) = draft::storage() {
        let _ = forget_from(&storage, chat);
    }
}

pub(super) fn forget_from(storage: &web_sys::Storage, chat: &str) -> Result<(), JsValue> {
    let key = slot(chat)?;
    if is_project_key(chat) || storage.get_item(&key)?.is_some_and(|raw| for_chat(&raw, chat).is_some()) {
        storage.remove_item(&key)?;
    }
    Ok(())
}

/// Copies the matching source collection to the new project slot before the move commits,
/// leaving the source in place. An existing target is never overwritten.
pub(super) fn stage_rows(from: &str, to: &str) -> Result<(), JsValue> {
    if !is_project_key(to) { return Err(JsValue::NULL); }
    let storage = draft::storage().ok_or(JsValue::NULL)?;
    let target = slot(to)?;
    if storage.get_item(&target)?.is_some() { return Err(JsValue::NULL); }
    let Some(raw) = storage.get_item(&slot(from)?)? else { return Ok(()) };
    let Some(mut collection) = for_chat(&raw, from) else { return Ok(()) };
    collection.chat = to.to_owned();
    let encoded = serde_json::to_string(&collection).map_err(|_| JsValue::NULL)?;
    storage.set_item(&target, &encoded)
}

/// An interrupted move can leave staged rows without a committed chat.
pub(super) fn sweep_rows(live: &gateway::LiveChats) -> Result<(), JsValue> {
    let storage = draft::storage().ok_or(JsValue::NULL)?;
    let prefix = format!("{KEY}:");
    for index in (0..storage.length()?).rev() {
        let Some(name) = storage.key(index)? else { continue };
        let Some(chat) = name.strip_prefix(&prefix) else { continue };
        if is_project_key(chat) && !live.contains(chat) {
            storage.remove_item(&name)?;
        }
    }
    Ok(())
}

impl Updates {
    /// Shows the rows of `chat`. Rows of another chat stay saved for the reader's return.
    pub(super) fn restore_rows(&self, chat: &str) {
        self.collection.replace(saved(chat).filter(Collection::valid).map(|mut c| { c.pause(); c }));
    }

    pub(super) fn collecting(&self) -> bool {
        self.collection.borrow().as_ref().is_some_and(|c| c.running.is_some())
    }

    pub(super) fn choosing_table(&self) -> bool {
        self.collection.borrow().as_ref().is_some_and(|c| c.choice.is_some())
    }

    pub(super) fn stop_rows(&self) -> bool {
        let mut slot = self.collection.borrow_mut();
        let Some(c) = slot.as_mut().filter(|c| c.running.is_some()) else { return false };
        self.pause_rows(c);
        self.changed();
        true
    }

    fn pause_rows(&self, c: &mut Collection) {
        c.pause();
        if c.rows.is_empty() && let Some(mut previous) = saved(&c.chat).filter(|s| !s.rows.is_empty() && s.valid()) {
            self.presentation.borrow_mut().error = Some(c.report());
            previous.pause();
            *c = previous;
        }
    }

    fn start_rows(self: &Rc<Self>, mut collection: Collection, mut first: Option<Page>) {
        let token = Rc::new(());
        collection.running = Some(token.clone());
        collection.reason.clear();
        let source = collection.source.clone();
        self.collection.replace(Some(collection));
        self.presentation.borrow_mut().error = None;
        self.changed();
        let updates = Rc::clone(self);
        spawn_local(async move {
            let current = || !updates.closed.get() && updates.collection.borrow().as_ref()
                .and_then(|c| c.running.as_ref()).is_some_and(|r| Rc::ptr_eq(r, &token));
            while current() {
                let read = if let Some(page) = first.take() {
                    Ok(page)
                } else {
                    let (url, request) = {
                        let slot = updates.collection.borrow();
                        let Some(c) = slot.as_ref() else { return };
                        let Some(url) = c.next.clone() else { return };
                        let request = json!({"source":source,"url":url,"fields":c.columns,"table":c.table,
                            "pager":c.pager,"from":c.visited.last().unwrap_or(&source)});
                        (url, request)
                    };
                    let failed = "The page could not load. Check site access and try again.";
                    if let Ok((tab, active)) = gateway::active_tab().await && active == source {
                        if crate::flow::check_access(&url, false).await.is_ok() && current() {
                            read_page(tab, request).await
                        } else { Err(failed) }
                    } else {
                        Err("Return to the original page to continue.")
                    }
                };
                if !current() { return }
                {
                    let mut slot = updates.collection.borrow_mut();
                    let Some(c) = slot.as_mut() else { return };
                    match read {
                        Ok(page) if !page.grids.is_empty() => {
                            c.choice = Some(Box::new(page));
                            updates.changed();
                            return;
                        }
                        Ok(page) => c.accept(page),
                        Err(reason) => c.reason = reason.into(),
                    }
                    if c.save().is_none() {
                        c.reason = "Could not save progress. Save the table before closing the panel.".into();
                    }
                    updates.changed();
                    if !c.reason.is_empty() {
                        updates.pause_rows(c);
                        return;
                    }
                }
                crate::pause(BETWEEN_PAGES_MS).await;
            }
        });
    }
}

impl State {
    pub(super) fn check_collection_page(&self) {
        let Some(updates) = self.updates.clone() else { return };
        updates.web_page.set(false);
        if !self.draft.text.is_empty() || self.gateway().is_some_and(|g| !g.uses_page()) {
            return;
        }
        spawn_local(async move {
            if let Ok((_, url)) = gateway::active_tab().await
                && !pdf(&url) && crate::flow::validate_url(&url).is_ok()
            {
                updates.web_page.set(true);
                updates.changed();
            }
        });
    }

    fn collection_chat(&self) -> Option<String> {
        match &self.session {
            Session::Gateway(g) if g.uses_page() => Some(g.key.borrow().clone()),
            Session::Ready(core) => Some(companion_key(&core.scope.store, &core.scope.conversation)),
            _ => None,
        }
    }

    pub(super) fn collect_rows(&self, text: &str, fence: Option<gateway::FollowUp>) -> bool {
        let Some(names) = fields(text) else { return false };
        let Some(chat) = self.collection_chat() else { return false };
        let question = text.to_owned();
        spawn_local(async move {
            let first = async {
                let (tab, url) = gateway::active_tab().await?;
                if chat.starts_with("http") && chat != gateway::page_key(&url) {
                    return Err(FlowError::Host("Return to the original page to collect rows.".into()));
                }
                if pdf(&url) { return Ok(None) }
                crate::flow::check_access(&url, true).await?;
                let page = read_page(tab, json!({"source":url,"url":url,"fields":names})).await
                    .map_err(|reason| FlowError::Host(reason.into()))?;
                if page.instead == "pdf" { return Ok(None) }
                if let Some(reason) = crate::reading::Capture::missing_reason(&page.instead) {
                    return Err(FlowError::Host(reason));
                }
                Ok(page.collect_locally(&names).then_some((url, page)))
            }.await;
            HOST.with_borrow(|host| {
                let Some(host) = host else { return };
                host.update(move |state, tx| {
                    let current = match &fence {
                        Some(fence) => {
                            let rest = state.draft.text.strip_prefix(&question);
                            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('\n'))
                                && state.gateway().is_some_and(|gateway| fence.completed(gateway))
                        }
                        None => state.draft.text.trim() == question,
                    };
                    if !current || !state.can_send() || state.collection_chat().as_ref() != Some(&chat) {
                        if fence.is_some() {
                            state.cancel_queued_sent(&question);
                        }
                        return;
                    }
                    let (source, page) = match first {
                        Ok(Some(first)) => first,
                        // The reader sent no picture. One added since waits for its own Send.
                        Ok(None) if state.gateway().is_some_and(|g| !g.pictures.ids().is_empty()) => {
                            if fence.is_some() {
                                state.cancel_queued_sent(&question);
                            }
                            return state.fail(FlowError::Host(pictures::CHANGED.into()));
                        }
                        Ok(None) => return state.send_question(fence.clone(), question.clone()),
                        Err(error) => {
                            if fence.is_some() {
                                state.cancel_queued_sent(&question);
                            }
                            return state.fail(error);
                        }
                    };
                    let Some(updates) = state.updates.clone() else { return };
                    let after = updates.presentation.borrow().messages.messages.len();
                    match &fence {
                        Some(_) => state.settle_sent(&question, true),
                        None => state.clear_draft(),
                    }
                    updates.start_rows(Collection {
                        chat, after, question, next: Some(source.clone()), source, visited: vec![], columns: vec![], rows: vec![],
                        reason: String::new(), running: None, choice: None, digest: None, pager: false, table: false,
                    }, Some(page));
                    tx.focus("collect-stop");
                });
            });
        });
        true
    }

    fn choose_table(&mut self, token: &Rc<()>, index: usize, tx: &mut Tx) {
        let Some(updates) = &self.updates else { return };
        let mut slot = updates.collection.borrow_mut();
        let Some(c) = slot.as_mut() else { return };
        if !c.running.as_ref().is_some_and(|run| Rc::ptr_eq(run, token))
            || self.collection_chat().as_ref() != Some(&c.chat) { return }
        let Some(page) = &mut c.choice else { return };
        let Some(grid) = page.grids.get(index) else { return };
        let fields: Vec<_> = page.columns.iter().map(String::as_str).collect();
        let Ok(table) = tables::collect(std::slice::from_ref(grid), &fields, !c.visited.is_empty()) else { return };
        page.use_table(table);
        page.grids.clear();
        let Some(first) = c.choice.take() else { return };
        let Some(collection) = slot.take() else { return };
        drop(slot);
        updates.start_rows(collection, Some(*first));
        tx.focus("collect-stop");
    }

    fn resume_rows(&mut self, tx: &mut Tx) {
        if self.running() || self.collection_chat().is_none() { return }
        if let Some(updates) = &self.updates && let Some(collection) = updates.collection.take() {
            updates.start_rows(collection, None);
            tx.focus("collect-stop");
        }
    }
}

pub(super) fn stop(state: &State) -> El {
    let (p, t) = (state.preferences.palette(), state.preferences.typography());
    let stop = conversations::sheet_button(p, t, "Stop", "collect-stop".into(), true, State::stop);
    row().w_full().justify_end().child(stop)
}

impl Collection {
    pub(super) fn view(&self, state: &State) -> El {
        let (p, t) = (state.preferences.palette(), state.preferences.typography());
        let text = t.text(&self.question).color(p.ink).wrap_anywhere();
        let question = asked(text, p, state.thread_rect.get()[2] >= 640.0);
        let status = t.text(self.report()).color(p.ink).wrap_anywhere().role("status");
        let mut body = col().w_full().gap(8.0).child(question).child(status);
        if let (Some(page), Some(token)) = (&self.choice, &self.running) {
            for (index, grid) in page.grids.iter().enumerate() {
                let token = Rc::clone(token);
                body = body.child(conversations::entry(p, t, &grid.label(index + 1), format!("pick-table-{index}"),
                    &conversations::SUMMARY, true, true, move |state, tx| state.choose_table(&token, index, tx)));
            }
        }
        if self.running.is_none() {
            if self.next.is_some() && state.collection_chat().is_some() {
                let resume = conversations::sheet_button(p, t, "Continue", "collect-resume".into(), !state.running(), State::resume_rows);
                body = body.child(row().child(resume));
            }
            if !self.rows.is_empty() {
                let open = matches!(&state.menu, Some(Menu::Table(id, 0)) if id == KEY).then_some(0);
                let appearance = state.preferences.snapshot().map(|look| (look.theme_key(), look.size_key(), look.key_color().key()));
                let visible = &self.rows[..self.rows.len().min(MAX_TABLE_ROWS)];
                let feedback = state.updates.as_ref().and_then(|u| u.feedback(KEY, None));
                let table = copy::Target::Collection(self.rows.len(), self.digest);
                let version = (&self.columns, visible, appearance, open, feedback, table);
                body = body.child(::rune::memo(KEY, version, || {
                    markdown::table("Collected rows", &self.columns, visible, t, p, markdown::Tables { id: KEY, open, feedback, table })
                }));
            }
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> Collection {
        Collection {
            question: "collect ID and price from every page".into(), source: "one".into(),
            next: Some("one".into()), chat: "chat".into(), after: 0, visited: vec![],
            columns: vec![], rows: vec![], reason: String::new(), running: None, choice: None, digest: None, pager: false, table: false,
        }
    }

    fn page(id: &str, next: &str) -> Page {
        Page { grids: vec![], table: true, columns: vec!["ID".into(), "Price".into()], rows: vec![vec![id.into(), String::new()]],
            digest: id.parse().ok(), pager: false, off_path: false, instead: String::new(), full: false, next: Some(next.into()) }
    }

    #[test]
    fn companion_rows_belong_to_one_chat_in_one_store() {
        let mut c = start();
        c.chat = companion_key("one", "chat");
        c.accept(page("001", "two"));
        let saved = serde_json::to_string(&c).unwrap();
        assert!(for_chat(&saved, &companion_key("two", "chat")).is_none());
        assert!(for_chat(&saved, &companion_key("one", "other")).is_none());
        assert_eq!(for_chat(&saved, &companion_key("one", "chat")).unwrap().rows, c.rows);
    }

    #[test]
    fn resume_keeps_identifiers_and_overlapping_rows() {
        let mut saved = start();
        assert_eq!(fields(&saved.question).unwrap(), ["id", "price"]);
        assert!(fields("how do I collect rows on every page?").is_none());
        saved.accept(page("001", "two"));
        let mut restored: Collection = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        restored.pause();
        assert_eq!(restored.next.as_deref(), Some("two"));
        let mut second = page("1", "one");
        second.rows.push(vec!["001".into(), String::new()]);
        restored.accept(second);
        assert_eq!(restored.rows.len(), 3);
        assert!(restored.report().contains("Price is missing in rows 1, 2, 3."));
        assert!(restored.reason.contains("already read"));
        assert!(restored.next.is_none());
    }

    #[test]
    fn keep_the_full_collection_and_bound_the_preview_and_missing_list() {
        let mut saved = start();
        let mut many = page("001", "two");
        many.rows = (0..=MAX_ROWS).map(|n| vec![n.to_string(), String::new()]).collect();
        saved.accept(many);
        assert_eq!(saved.rows.len(), MAX_ROWS);
        assert!(saved.report().contains("Showing the first 200 of 5,000 rows."));
        assert!(saved.report().contains("9, 10 and 4990 more."));
        assert!(saved.next.is_none());
    }

    #[test]
    fn repeated_prices_are_rows_until_the_whole_page_repeats() {
        let mut saved = start();
        for (prices, digest, next) in [("5559", 1, "two"), ("9595", 2, "three"), ("9595", 3, "four"), ("9595", 3, "five")] {
            let mut p = page("", next);
            p.digest = Some(digest);
            p.rows = prices.chars().map(|n| vec![String::new(), n.to_string()]).collect();
            saved.accept(p);
        }
        assert_eq!(saved.rows.iter().map(|row| row[1].as_str()).collect::<String>(), "555995959595");
        assert!(saved.next.is_none() && saved.reason.contains("repeats"));
    }

    #[test]
    fn collect_only_matching_fields_on_web_pages() {
        let mut p = page("001", "two");
        assert!(p.collect_locally(&fields(&start().question).unwrap()));
        let mut parent = page("001", "two");
        parent.columns = vec!["Price > USD".into()];
        assert!(parent.collect_locally(&["price".into()]));
        assert!(parent.collect_locally(&["usd".into()]));
        assert!(!parent.collect_locally(&["cost".into()]));
        assert!(!parent.collect_locally(&["price".into(), "price".into()]));
        parent.table = false;
        assert!(!parent.collect_locally(&["price".into()]));
        p.rows.clear();
        assert!(p.collect_locally(&fields(&start().question).unwrap()));
        for q in ["extract the dates from every page", "Extract the main arguments from all pages", "collect ID and cost from every page"] {
            assert!(!p.collect_locally(&fields(q).unwrap()));
        }
        assert!(pdf("https://example.org/report.PDF?q=1#page=3"));
        let mut saved = start();
        saved.accept(p);
        assert_eq!(saved.next.as_deref(), Some("two"));
    }

    #[test]
    fn a_blank_list_field_can_continue_but_a_size_limit_stays_local() {
        let mut p = page("", "two");
        p.table = false;
        p.columns = vec!["Price".into()];
        p.rows.clear();
        let mut saved = start();
        assert!(p.collect_locally(&["price".into()]));
        saved.accept(p);
        assert_eq!(saved.next.as_deref(), Some("two"));
        let limit = Page { full: true, table: false, columns: vec![], rows: vec![], ..page("", "") };
        assert!(limit.collect_locally(&[]));
        assert!(limit.collect_locally(&["price".into()]));
        let missing = Page { full: false, ..limit };
        assert!(missing.collect_locally(&[]));
        assert!(!missing.collect_locally(&["price".into()]));
        let mut saved = start();
        saved.accept(page("001", "two"));
        saved.accept(missing);
        assert_eq!(saved.rows[0][0], "001");
        assert!(saved.reason.contains("No matching rows"));
    }

    #[test]
    fn retry_only_an_unread_page() {
        let mut saved = start();
        saved.accept(page("001", "two"));
        for reason in ["sign-in", "check", "503"] {
            saved.accept(Page { instead: reason.into(), ..page("002", "three") });
            assert_eq!(saved.next.as_deref(), Some("two"));
            assert_eq!(saved.rows.len(), 1);
        }
        saved.accept(page("001", "three"));
        assert!(saved.reason.contains("repeats"));
        assert!(saved.next.is_none());
        let mut last = start();
        last.accept(page("001", ""));
        assert!(last.reason.contains("No next page link"));
        let mut refused = start();
        refused.accept(Page { off_path: true, ..page("001", "") });
        assert!(refused.next.is_none() && refused.reason.contains("another part"));
    }
}
