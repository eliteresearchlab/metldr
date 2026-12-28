//! Bounded activity reads and Rune presentation for the conversation.
use super::*;
use crate::{
    ag_ui::{Activity, AgUiMessage},
    flow::ArtifactContent,
};
use metldr_conversation::{Chart, ChartKind, Table};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};

#[derive(Default)]
pub(super) struct Activities {
    inner: Rc<RefCell<Cache>>,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<String, Entry>,
    reading: bool,
    core: Weak<Core>,
    generation: u64,
    next_token: u64,
}

struct Entry {
    activity: Activity,
    value: Value,
    offset: u32,
    open: HashSet<String>,
    rect: ::rune::Live<[f32; 4]>,
    height: f32,
    token: u64,
    refresh_needed: bool,
    refreshing: bool,
    saving: bool,
    copied: u64,
    pump_allowed: Rc<Cell<bool>>,
}

enum Value {
    Pending,
    Loading,
    Waiting(Rc<UiAnswerFrame>),
    Failed,
    Table(Table),
    Chart(Chart),
    Generated(Rc<UiAnswerFrame>),
    Tools(UiNativeTools),
    Details(UiRunDetails),
}

/// Marks the chat changed when dropped, after a read has stored its value.
struct Wake(Weak<Updates>);

impl Drop for Wake {
    fn drop(&mut self) {
        if let Some(updates) = self.0.upgrade() {
            updates.changed();
        }
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.pump_allowed.set(false);
        if let Value::Generated(frame) | Value::Waiting(frame) = &self.value {
            frame.close();
        }
    }
}

impl Activities {
    fn reconcile(cache: &mut Cache, messages: &[AgUiMessage]) {
        cache.entries.retain(|id, _| {
            messages.iter().any(|message| {
                matches!(message,
            AgUiMessage::Activity { id: current, .. } if current == id)
            })
        });
        for message in messages {
            if let AgUiMessage::Activity { id, activity } = message {
                if let Some(entry) = cache.entries.get_mut(id) {
                    if entry.activity == *activity {
                        continue;
                    }
                    if let (Activity::Generated(old), Activity::Generated(new)) =
                        (&entry.activity, activity)
                        && old.run_id == new.run_id
                        && old.artifact_id == new.artifact_id
                    {
                        if new.revision.0 > old.revision.0 || new.completion != old.completion {
                            entry.activity = activity.clone();
                            entry.refresh_needed = true;
                            entry.pump_allowed.set(false);
                        }
                        continue;
                    }
                    // A table, chart, tool list or run summary keeps showing while its update
                    // loads, so a running turn does not flash "Loading activity" and move the
                    // thread under the reader.
                    if !matches!(activity, Activity::Generated(_))
                        && std::mem::discriminant(&entry.activity) == std::mem::discriminant(activity)
                        && matches!(entry.value, Value::Table(_) | Value::Chart(_) | Value::Tools(_) | Value::Details(_))
                    {
                        entry.activity = activity.clone();
                        entry.refresh_needed = true;
                        continue;
                    }
                }
                cache.next_token = cache.next_token.wrapping_add(1);
                let token = cache.next_token;
                cache.entries.insert(
                    id.clone(),
                    Entry {
                        activity: activity.clone(),
                        value: Value::Pending,
                        offset: 0,
                        open: HashSet::new(),
                        rect: ::rune::Live::new([0.0; 4]),
                        height: 200.0,
                        token,
                        refresh_needed: false,
                        refreshing: false,
                        saving: false,
                        copied: 0,
                        pump_allowed: Rc::new(Cell::new(false)),
                    },
                );
            }
        }
    }

    pub(super) fn sync(&self, core: &Rc<Core>, updates: &Rc<Updates>, messages: &Messages) {
        let mut cache = self.inner.borrow_mut();
        let core_changed = cache.core.as_ptr() != Rc::as_ptr(core);
        if core_changed {
            cache.entries.clear();
            cache.generation = cache.generation.wrapping_add(1);
            cache.core = Rc::downgrade(core);
        }
        if messages.activities_changed.replace(false) || core_changed {
            Self::reconcile(&mut cache, &messages.messages);
        }
        // A completed read wakes the queue even when the messages have not changed.
        if cache.reading {
            return;
        }
        let Some((id, entry)) = cache.entries.iter_mut().find(|(_, entry)| {
            matches!(entry.value, Value::Pending)
                || (entry.refresh_needed && !matches!(entry.value, Value::Loading | Value::Failed))
        }) else {
            return;
        };
        let (id, activity, token) = (id.clone(), entry.activity.clone(), entry.token);
        let frame = match &entry.value {
            Value::Generated(frame) | Value::Waiting(frame) => Some(Rc::clone(frame)),
            _ => None,
        };
        if matches!(entry.value, Value::Pending) {
            entry.value = Value::Loading;
        }
        entry.refresh_needed = false;
        entry.refreshing = true;
        cache.reading = true;
        let generation = cache.generation;
        drop(cache);
        let (cache, core, updates) = (Rc::downgrade(&self.inner), Rc::clone(core), Rc::downgrade(updates));
        spawn_local(async move {
            let result = read(core, &activity, frame.clone()).await;
            // The next waiting activity loads on the poll this starts.
            let _wake = Wake(updates);
            if let Some(cache) = cache.upgrade() {
                let mut cache = cache.borrow_mut();
                cache.reading = false;
                if cache.generation == generation
                    && let Some(entry) = cache.entries.get_mut(&id)
                    && entry.token == token
                    && entry.refreshing
                    && match (&frame, &entry.value) {
                        (None, Value::Generated(_) | Value::Waiting(_)) => false,
                        (None, _) => true,
                        (Some(old), Value::Generated(current) | Value::Waiting(current)) => {
                            Rc::ptr_eq(old, current)
                        }
                        _ => false,
                    }
                {
                    entry.refreshing = false;
                    if entry.activity != activity {
                        entry.refresh_needed = true;
                        if frame.is_none() {
                            match result {
                                Ok(Value::Generated(frame) | Value::Waiting(frame)) => {
                                    entry.value = Value::Waiting(frame);
                                }
                                Ok(value) => entry.value = value,
                                Err(_) if matches!(entry.value, Value::Loading) => {
                                    entry.value = Value::Pending;
                                }
                                Err(_) => {}
                            }
                        }
                    } else {
                        let first_display =
                            matches!(&entry.value, Value::Loading | Value::Waiting(_));
                        let value = result.unwrap_or_else(|_| {
                            if let Some(frame) = &frame {
                                frame.close();
                            }
                            Value::Failed
                        });
                        let value = match (&entry.value, value) {
                            (Value::Generated(_), Value::Waiting(frame)) => {
                                entry.pump_allowed.set(false);
                                Value::Generated(frame)
                            }
                            (_, value) => {
                                entry
                                    .pump_allowed
                                    .set(matches!(&value, Value::Generated(_)));
                                value
                            }
                        };
                        if first_display && let Value::Generated(frame) = &value {
                            entry.height = frame.height() as f32;
                        }
                        entry.value = value;
                    }
                }
            }
        });
    }

    /// The host must mount this controller in its restricted answer iframe.
    pub(super) fn answer_frame(&self, id: &str) -> Option<Rc<UiAnswerFrame>> {
        let cache = self.inner.borrow();
        let entry = cache.entries.get(id)?;
        match &entry.value {
            Value::Generated(frame)
                if matches!(&entry.activity, Activity::Generated(reference)
                    if reference.completion == metldr_conversation::ArtifactCompletion::Interrupted)
                    && frame.completion() != "interrupted" =>
            {
                None
            }
            Value::Generated(frame) => Some(Rc::clone(frame)),
            _ => None,
        }
    }

    pub(super) fn answer_rect(&self, id: &str) -> Option<::rune::Live<[f32; 4]>> {
        Some(self.inner.borrow().entries.get(id)?.rect.clone())
    }

    pub(super) fn answer_gate(&self, id: &str) -> Option<Rc<Cell<bool>>> {
        Some(Rc::clone(
            &self.inner.borrow().entries.get(id)?.pump_allowed,
        ))
    }

    pub(super) fn answer_height(&self, id: &str, updates: &Rc<Updates>) -> Rc<dyn Fn(f32)> {
        let cache = Rc::downgrade(&self.inner);
        let updates = Rc::downgrade(updates);
        let frame = self.answer_frame(id).map(|frame| Rc::downgrade(&frame));
        let id = id.to_owned();
        Rc::new(move |height| {
            if let Some(cache) = cache.upgrade()
                && let Some(entry) = cache.borrow_mut().entries.get_mut(&id)
                && let Value::Generated(current) = &entry.value
                && frame
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .is_some_and(|frame| Rc::ptr_eq(&frame, current))
            {
                entry.height = height;
            }
            if let Some(updates) = updates.upgrade() {
                updates.changed();
            }
        })
    }

    pub(super) fn answer_failure(&self, id: &str, updates: &Rc<Updates>) -> Rc<dyn Fn()> {
        let cache = Rc::downgrade(&self.inner);
        let updates = Rc::downgrade(updates);
        let frame = self.answer_frame(id).map(|frame| Rc::downgrade(&frame));
        let id = id.to_owned();
        Rc::new(move || {
            if let Some(cache) = cache.upgrade()
                && let Some(entry) = cache.borrow_mut().entries.get_mut(&id)
                && let Value::Generated(current) = &entry.value
                && frame
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .is_some_and(|frame| Rc::ptr_eq(&frame, current))
            {
                entry.pump_allowed.set(false);
                entry.value = Value::Failed;
            }
            if let Some(updates) = updates.upgrade() {
                updates.changed();
            }
        })
    }

    pub(super) fn view(
        &self,
        tables: markdown::Tables<'_>,
        updates: &Rc<Updates>,
        typography: super::preferences::Typography,
        palette: &super::preferences::Palette,
    ) -> El {
        let id = tables.id;
        let cache = self.inner.borrow();
        let Some(entry) = cache.entries.get(id) else {
            return typography.text("Loading activity");
        };
        match &entry.value {
            Value::Pending | Value::Loading => typography.text("Loading activity").role("status"),
            Value::Waiting(_) => {
                let completion = match &entry.activity {
                    Activity::Generated(reference) => reference.completion,
                    _ => unreachable!(),
                };
                let mut answer = col().child(
                    typography
                        .text(
                            if completion == metldr_conversation::ArtifactCompletion::Streaming {
                                "Creating answer"
                            } else {
                                "The saved answer is unfinished."
                            },
                        )
                        .role("status"),
                );
                if completion == metldr_conversation::ArtifactCompletion::Interrupted {
                    answer = answer.child(typography.text("Generation stopped"));
                }
                answer
            }
            Value::Failed => {
                let mut content = col().gap(8.0).child(
                    typography
                        .text("The activity could not be loaded.")
                        .role("alert")
                        .wrap(),
                );
                content = content.child(self.button(id, "Retry", None, updates, typography));
                content
            }
            Value::Table(table) => table_view(table, typography, palette, tables),
            Value::Chart(chart) => chart_view(chart, typography, palette)
            .child(self.chart_export(id, updates, typography, false, false))
            .child(self.chart_export(id, updates, typography, true, entry.copied != 0)),
            Value::Generated(frame) => {
                let completion = match &entry.activity {
                    Activity::Generated(reference) => reference.completion,
                    _ => unreachable!(),
                };
                let mut answer = col()
                    .gap(8.0)
                    .child(typography.text("Interactive answer"))
                    .child({
                        let id = id.to_owned();
                        let key = format!("answer-open:{id}");
                        let action = Rc::new(move |state: &mut State, _: &mut Tx| {
                            state.sound(crate::interaction_audio::Cue::Press);
                            if state.answers.focus(&id).is_err() {
                                state.fail(FlowError::Host(
                                    "The answer could not be focused.".into(),
                                ));
                            }
                        });
                        let press = Rc::clone(&action);
                        typography
                            .text("Interact with answer")
                            .key(key)
                            .role("button")
                            .focusable(true)
                            .press(typography.press)
                            .press_scale(super::theme::PRESS_SCALE)
                            .on_press_tx(move |state: &mut State, tx| press(state, tx))
                            .on_key(move |state: &mut State, key, tx| {
                                if key.key != ::rune::Key::Enter {
                                    return false;
                                }
                                if !tx.key_repeat() {
                                    action(state, tx);
                                }
                                true
                            })
                    })
                    .child(if frame.has_content() {
                        ::rune::row()
                            .w_full()
                            .h(entry.height)
                            .drawn_rect_into(&entry.rect)
                    } else {
                        typography
                            .text(
                                if completion == metldr_conversation::ArtifactCompletion::Streaming
                                {
                                    "Creating answer"
                                } else {
                                    "The saved answer is unfinished."
                                },
                            )
                            .role("status")
                    });
                if completion == metldr_conversation::ArtifactCompletion::Completed
                    && frame.completion() == "completed"
                {
                    answer =
                        answer.child(self.answer_export(id, entry.saving, updates, typography));
                } else if completion == metldr_conversation::ArtifactCompletion::Interrupted {
                    answer = answer.child(typography.text("Generation stopped"));
                }
                answer
            }
            Value::Tools(tools) => match tools.page(entry.offset).or_else(|error| if entry.refresh_needed || entry.refreshing { tools.last_page(entry.offset) } else { Err(error) }) {
                Ok(page) => {
                    let open = !entry.open.contains("tools-closed");
                    let count = tools.tool_count();
                    let label = if count == 1 { "1 step".to_owned() } else { format!("{count} steps") };
                    let title = cards::note(palette, typography, label.as_str()).grow(1.0);
                    let mut out = col().w_full().child(self.fold(id, "tools-closed", &label, open, [title], updates, palette));
                    if !open {
                        return out;
                    }
                    for tool in page.rows {
                        let key = format!("tool:{}", tool.id.as_str());
                        let open = entry.open.contains(&key);
                        let (label, head) = step_head(palette, typography, tool);
                        out = out
                            .child(self.fold(id, &key, &label, open, head, updates, palette).min_h(32.0))
                            .children(open.then(|| step_facts(palette, typography, tool)));
                    }
                    self.paging(
                        out,
                        id,
                        entry.offset,
                        page.next_offset,
                        updates,
                        typography,
                    )
                }
                Err(_) => typography.text("Tool activity is no longer available."),
            },
            Value::Details(details) if !details.current(entry.refresh_needed || entry.refreshing) => {
                typography.text("Run details are no longer available.")
            }
            Value::Details(details) => {
                let open = entry.open.contains("details");
                let (words, lamp) = cards::run_state(palette, details.status);
                let head = [
                    super::theme::led(lamp, palette),
                    cards::note(palette, typography, words).color(palette.ink),
                    cards::note(palette, typography, details.summary.as_str()).truncate().grow(1.0).min_w(0.0),
                ];
                let label = format!("Run details, {words}");
                let out = col().w_full().child(self.fold(id, "details", &label, open, head, updates, palette));
                if !open {
                    return out;
                }
                let fact = |name: &str, value: String| cards::fact(palette, typography, name, value);
                let facts = details.facts.iter().map(|(name, value)| fact(name, value.clone()));
                let loose = details.loose.iter().map(|step| {
                    let (words, _) = cards::step_state(palette, step.phase, step.outcome);
                    fact("Step", format!("{}, {words}", crate::display::plain(&step.tool)))
                });
                let corrections = details.corrections.iter().map(|receipt| {
                    fact("Correction", format!("{}: {}", receipt.state.label(), receipt.text.text))
                });
                let save = details.finished().map(|(core, reference)| {
                    let updates = Rc::downgrade(updates);
                    let save = move |_: &mut State, _: &mut Tx| {
                        let (core, reference, updates) = (Rc::clone(&core), reference.clone(), updates.clone());
                        spawn_local(async move {
                            let file = super::super::task_file::read(&core, &reference).await;
                            let saved = file.is_ok_and(|(name, text)| download(&name, "text/markdown", &text).is_ok());
                            if !saved && let Some(updates) = updates.upgrade() {
                                updates.finish(Err(FlowError::Host("The task could not be saved.".into())));
                            }
                        });
                    };
                    let key = format!("activity:{id}:save");
                    cards::choices([cards::press(cards::pill(palette, typography, "Save task", key, true, false), typography, true, save)])
                });
                out.child(cards::facts(palette, facts.chain(loose).chain(corrections))).children(save.map(|save| save.pt(8.0)))
            }
        }
    }

    /// A row of this activity that opens or closes what is under `key`.
    #[allow(clippy::too_many_arguments)]
    fn fold(
        &self,
        id: &str,
        key: &str,
        label: &str,
        open: bool,
        head: impl IntoIterator<Item = El>,
        updates: &Rc<Updates>,
        palette: &super::preferences::Palette,
    ) -> El {
        let cache = Rc::downgrade(&self.inner);
        let updates = Rc::downgrade(updates);
        let row = format!("activity:{id}:{key}");
        let (id, key) = (id.to_owned(), key.to_owned());
        cards::fold(palette, row, label, None, open, head, move |state, _| {
            state.sound(crate::interaction_audio::Cue::Tick);
            if let Some(cache) = cache.upgrade()
                && let Some(entry) = cache.borrow_mut().entries.get_mut(&id)
                && !entry.open.remove(&key)
            {
                entry.open.insert(key.clone());
            }
            if let Some(updates) = updates.upgrade() {
                updates.changed();
            }
        })
    }

    fn paging(
        &self,
        mut out: El,
        id: &str,
        offset: u32,
        next: Option<u32>,
        updates: &Rc<Updates>,
        typography: super::preferences::Typography,
    ) -> El {
        if offset > 0 {
            out = out.child(self.button(id, "First page", Some(0), updates, typography));
        }
        if let Some(next) = next {
            out = out.child(self.button(id, "Next page", Some(next), updates, typography));
        }
        out
    }

    fn button(
        &self,
        id: &str,
        label: &'static str,
        offset: Option<u32>,
        updates: &Rc<Updates>,
        typography: super::preferences::Typography,
    ) -> El {
        let cache: Weak<RefCell<Cache>> = Rc::downgrade(&self.inner);
        let updates = Rc::downgrade(updates);
        let id = id.to_owned();
        let action = move |_: &mut State, _: &mut Tx| {
            if let Some(cache) = cache.upgrade()
                && let Some(entry) = cache.borrow_mut().entries.get_mut(&id)
            {
                if let Some(offset) = offset {
                    entry.offset = offset;
                } else {
                    entry.value = Value::Pending;
                }
            }
            if let Some(updates) = updates.upgrade() {
                updates.changed();
            }
        };
        let action = Rc::new(action);
        let press = Rc::clone(&action);
        typography
            .text(label)
            .role("button")
            .focusable(true)
            .on_press_tx(move |s: &mut State, tx| {
                s.sound(crate::interaction_audio::Cue::Press);
                press(s, tx)
            })
            .on_key(move |s: &mut State, key, tx| {
                if key.key == ::rune::Key::Enter {
                    s.sound(crate::interaction_audio::Cue::Press);
                    action(s, tx);
                    true
                } else {
                    false
                }
            })
    }

    fn chart_export(
        &self,
        id: &str,
        updates: &Rc<Updates>,
        typography: super::preferences::Typography,
        copy: bool,
        copied: bool,
    ) -> El {
        let cache = Rc::downgrade(&self.inner);
        let updates = Rc::downgrade(updates);
        let control_key = format!("chart-export:{id}:{copy}");
        let id = id.to_owned();
        let action = Rc::new(move |_: &mut State, _: &mut Tx| {
            let Some(cache) = cache.upgrade() else { return };
            let (chart, reference) = match cache.borrow().entries.get(&id) {
                Some(Entry { activity: Activity::Chart(reference), value: Value::Chart(chart), .. }) => {
                    (chart.clone(), reference.clone())
                }
                _ => return,
            };
            let id = id.clone();
            let updates = updates.clone();
            let cache = Rc::downgrade(&cache);
            spawn_local(async move {
                let result = async {
                    let html = chart.html().map_err(|error| crate::err(&error))?;
                    if !copy {
                        return download(&chart.filename(), "text/html", &html);
                    }
                    copy_text(&html).await
                }
                .await;
                if result.is_ok()
                    && copy
                    && let Some(cache) = cache.upgrade()
                {
                    let token = {
                        let mut cache = cache.borrow_mut();
                        cache.next_token = cache.next_token.wrapping_add(1).max(1);
                        let token = cache.next_token;
                        if let Some(entry) = cache.entries.get_mut(&id)
                            && entry.activity == Activity::Chart(reference)
                        {
                            entry.copied = token;
                        }
                        token
                    };
                    if let Some(updates) = updates.upgrade() {
                        updates.changed();
                    }
                    let cache = Rc::downgrade(&cache);
                    let timer_updates = updates.clone();
                    let clear = Closure::once_into_js(move || {
                        if let Some(cache) = cache.upgrade() {
                            if let Some(entry) = cache.borrow_mut().entries.get_mut(&id)
                                && entry.copied == token
                            {
                                entry.copied = 0;
                            }
                            if let Some(updates) = timer_updates.upgrade() {
                                updates.changed();
                            }
                        }
                    });
                    if let Some(window) = web_sys::window() {
                        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                            clear.unchecked_ref(),
                            1800,
                        );
                    }
                }
                if result.is_err()
                    && let Some(updates) = updates.upgrade()
                {
                    updates.finish(Err(FlowError::Host(
                        if copy {
                            "The chart could not be copied."
                        } else {
                            "The chart could not be saved."
                        }
                        .into(),
                    )));
                }
            });
        });
        let press = Rc::clone(&action);
        typography
            .text(if copy && copied {
                "Copied!"
            } else if copy {
                "Copy to clipboard"
            } else {
                "Save chart"
            })
            .key(control_key)
            .role("button")
            .focusable(true)
            .native_activation()
            .on_press_tx(move |s: &mut State, tx| {
                s.sound(crate::interaction_audio::Cue::Press);
                press(s, tx)
            })
    }

    fn answer_export(
        &self,
        id: &str,
        saving: bool,
        updates: &Rc<Updates>,
        typography: super::preferences::Typography,
    ) -> El {
        let cache = Rc::downgrade(&self.inner);
        let updates = Rc::downgrade(updates);
        let id = id.to_owned();
        let action = Rc::new(move |_: &mut State, _: &mut Tx| {
            let Some(cache) = cache.upgrade() else { return };
            let frame = {
                let mut cache = cache.borrow_mut();
                let Some(entry) = cache.entries.get_mut(&id) else {
                    return;
                };
                if entry.saving {
                    return;
                }
                let Value::Generated(frame) = &entry.value else {
                    return;
                };
                let frame = Rc::clone(frame);
                entry.saving = true;
                frame
            };
            if let Some(updates) = updates.upgrade() {
                updates.changed();
            }
            let id = id.clone();
            let updates = updates.clone();
            let cache = Rc::downgrade(&cache);
            spawn_local(async move {
                let result = async {
                    let html = frame.export_html().await?;
                    let current = cache.upgrade().is_some_and(|cache| cache.borrow().entries.get(&id)
                        .is_some_and(|entry| matches!(&entry.value, Value::Generated(now) if Rc::ptr_eq(now, &frame))));
                    if !current { return Err(crate::err("Answer changed during export.")); }
                    if let Some(html) = html { download("metldr-answer.html", "text/html", &html)?; }
                    Ok::<(), JsValue>(())
                }.await;
                if let Some(cache) = cache.upgrade()
                    && let Some(entry) = cache.borrow_mut().entries.get_mut(&id)
                    && matches!(&entry.value, Value::Generated(now) if Rc::ptr_eq(now, &frame))
                {
                    entry.saving = false;
                }
                if let Some(updates) = updates.upgrade() {
                    updates.changed();
                }
                if result.is_err()
                    && let Some(updates) = updates.upgrade()
                {
                    updates.finish(Err(FlowError::Host(
                        "The answer could not be saved.".into(),
                    )));
                }
            });
        });
        let button = typography
            .text(if saving {
                "Saving answer"
            } else {
                "Save answer"
            })
            .role("button")
            .focusable(!saving)
            .disabled(saving);
        if saving {
            button
        } else {
            button
                .native_activation()
                .on_press_tx(move |s: &mut State, tx| {
                    s.sound(crate::interaction_audio::Cue::Press);
                    action(s, tx)
                })
        }
    }
}

async fn read(
    core: Rc<Core>,
    activity: &Activity,
    existing: Option<Rc<UiAnswerFrame>>,
) -> Result<Value, ()> {
    // Another history read holds the panel's single read slot. A first read waits as Pending and
    // retries on the next sync instead of failing for good.
    if existing.is_none() && core.history_loading.get() {
        return Ok(Value::Pending);
    }
    match activity {
        Activity::Table(reference) | Activity::Chart(reference) => {
            let saved = core.artifact(&reference.run_id, &reference.artifact_id).await;
            match (activity, saved.map_err(|_| ())?) {
                (Activity::Table(_), ArtifactContent::Table { table }) => Ok(Value::Table(table)),
                (Activity::Chart(_), ArtifactContent::Chart { chart }) => Ok(Value::Chart(chart)),
                _ => Err(()),
            }
        }
        Activity::Generated(reference) => {
            let frame = match existing {
                Some(frame) => frame,
                None => Rc::new(
                    UiAnswerFrame::new(core, reference.run_id.clone(), reference.artifact_id.clone())
                        .map_err(|_| ())?,
                ),
            };
            let interrupted = frame.completion() == "interrupted";
            if !frame
                .refresh(reference.revision.0.to_string())
                .await
                .map_err(|_| ())?
            {
                return Ok(Value::Waiting(frame));
            }
            if !interrupted && frame.completion() == "interrupted" {
                frame.restart().map_err(|_| ())?;
            }
            Ok(Value::Generated(frame))
        }
        Activity::NativeTools(reference) => {
            super::native_tools::open_reference(core, reference.clone())
                .await
                .map(Value::Tools)
                .map_err(|_| ())
        }
        Activity::RunDetails(reference) => {
            super::run_details::open_reference(core, reference.clone())
                .await
                .map(Value::Details)
                .map_err(|_| ())
        }
    }
}

/// What a step did, and how it stands unless it is simply done.
fn step_head(p: &super::preferences::Palette, typography: super::preferences::Typography, tool: &crate::ag_ui::tools::ToolRow) -> (String, [El; 3]) {
    let details = tool.details.as_ref();
    let name = details.map_or_else(|| tool.id.as_str().to_owned(), |d| crate::display::plain(&d.name));
    let title = details.and_then(|d| d.title.as_ref()).map(|title| crate::display::plain(&title.text));
    let title = title.filter(|title| !title.trim().is_empty() && *title != name);
    let (words, lamp) = details.map_or(("Done", p.ink_3), |d| cards::step_state(p, d.phase, d.outcome));
    let aside = if words == "Done" { "" } else { words };
    let title = title.as_ref().unwrap_or(&name);
    let head = [
        super::theme::led(lamp, p),
        typography.text(title.as_str()).font(typography.font(13.0, 400.0)).color(p.ink).truncate().shrink().min_w(0.0),
        // One line that never gives way, so a long title cannot squeeze it out.
        typography.text(aside).font(typography.font(12.0, 400.0)).color(p.ink_2).grow(1.0),
    ];
    (format!("{title}, {words}"), head)
}

/// The step in full: its tool, what went in and what came out.
fn step_facts(p: &super::preferences::Palette, typography: super::preferences::Typography, tool: &crate::ag_ui::tools::ToolRow) -> El {
    let Some(details) = &tool.details else {
        return cards::note(p, typography, "Nothing more was saved for this step.");
    };
    let (words, _) = cards::step_state(p, details.phase, details.outcome);
    let parts = [("Input", &details.input), ("Output", &details.output)].into_iter().filter_map(|(name, part)| {
        let part = part.as_ref()?;
        let rest = if part.truncated { "…" } else { "" };
        Some((name, format!("{}{rest}", crate::display::plain(&part.text))))
    });
    let facts = [("Tool", crate::display::plain(&details.name)), ("Result", words.to_owned())].into_iter().chain(parts);
    cards::facts(p, facts.map(|(name, value)| cards::fact(p, typography, name, value)))
}

fn table_view(table: &Table, typography: super::preferences::Typography, palette: &super::preferences::Palette, tables: markdown::Tables<'_>) -> El {
    let empty = table.rows().is_empty().then(|| typography.text("No rows to display."));
    col()
        .gap(6.0)
        .child(typography.text(table.title()).role("heading").wrap())
        .child(markdown::table(table.title(), table.columns(), table.rows(), typography, palette, tables))
        .children(empty)
        .child(typography.text(table.source()).color(palette.ink_2).wrap())
}

fn chart_view(chart: &Chart, typography: super::preferences::Typography, palette: &super::preferences::Palette) -> El {
    let points: Vec<chart::Point> = chart
        .data()
        .iter()
        .filter_map(|p| Some(chart::Point { label: p.label.clone(), value: p.value.as_f64()?, shown: p.value.to_string() }))
        .collect();
    let drawn = match chart.kind() {
        _ if points.is_empty() => typography.text("No data to display."),
        ChartKind::Pie if points.iter().any(|p| p.value > 0.0) => chart::pie(&points, typography, palette),
        ChartKind::Pie => typography.text("All values are zero."),
        ChartKind::Bar => chart::bars(&points, typography, palette),
    };
    col()
        .w_full()
        .gap(12.0)
        .child(typography.text(chart.title()).role("heading").wrap())
        .child(typography.text(chart.description()).color(palette.ink_2).wrap())
        .child(drawn)
        .child(typography.text(chart.source()).color(palette.ink_2).wrap())
}

pub(super) async fn copy_text(text: &str) -> Result<(), JsValue> {
    let navigator = crate::get(&js_sys::global(), "navigator")?;
    let clipboard = crate::get(&navigator, "clipboard")?;
    crate::promise(crate::call(&clipboard, "writeText", &[text.into()])?)?.await?;
    Ok(())
}

pub(super) fn download(filename: &str, kind: &str, text: &str) -> Result<(), JsValue> {
    let global = js_sys::global();
    let blob = js_sys::Reflect::get(&global, &"Blob".into())?.dyn_into::<js_sys::Function>()?;
    let parts = js_sys::Array::new();
    parts.push(&text.into());
    let options = js_sys::Object::new();
    js_sys::Reflect::set(&options, &"type".into(), &format!("{kind};charset=utf-8").into())?;
    let args = js_sys::Array::new();
    args.push(&parts);
    args.push(&options);
    let blob = js_sys::Reflect::construct(&blob, &args)?;
    download_blob(filename, &blob)
}

pub(super) fn download_blob(filename: &str, blob: &JsValue) -> Result<(), JsValue> {
    let global = js_sys::global();
    let url_api = js_sys::Reflect::get(&global, &"URL".into())?;
    let url = method(&url_api, "createObjectURL")?
        .call1(&url_api, blob)?
        .as_string()
        .ok_or_else(|| crate::err("File URL unavailable."))?;
    let document = web_sys::window()
        .and_then(|w| w.document())
        .ok_or_else(|| crate::err("Document unavailable."))?;
    let anchor = document
        .create_element("a")?
        .dyn_into::<web_sys::HtmlElement>()?;
    anchor.set_attribute("href", &url)?;
    anchor.set_attribute("download", filename)?;
    document
        .body()
        .ok_or_else(|| crate::err("Document body unavailable."))?
        .append_child(&anchor)?;
    anchor.click();
    anchor.remove();
    let revoke = Closure::once_into_js(move || {
        if let Ok(f) = method(&url_api, "revokeObjectURL") {
            let _ = f.call1(&url_api, &url.into());
        }
    });
    web_sys::window()
        .ok_or_else(|| crate::err("Window unavailable."))?
        .set_timeout_with_callback_and_timeout_and_arguments_0(revoke.unchecked_ref(), 0)?;
    Ok(())
}

/// Owns the existing answer protocol over a sandboxed iframe and private MessagePort.
/// The host positions and clips `container` to the corresponding Rune activity.
pub(super) struct AnswerMount(Rc<AnswerTransport>);

struct AnswerTransport {
    answer: Rc<UiAnswerFrame>,
    initialization: String,
    pump_allowed: Rc<Cell<bool>>,
    iframe: web_sys::Element,
    port: JsValue,
    load: RefCell<Option<Closure<dyn FnMut(web_sys::Event)>>>,
    message: RefCell<Option<Closure<dyn FnMut(JsValue)>>>,
    timeout: RefCell<Option<Closure<dyn FnMut()>>>,
    timeout_id: std::cell::Cell<Option<i32>>,
    closed: std::cell::Cell<bool>,
    loaded: std::cell::Cell<bool>,
    followup: Rc<dyn Fn(String)>,
    failure: Rc<dyn Fn()>,
    height: Rc<dyn Fn(f32)>,
    wheel: Rc<dyn Fn(f32, f32)>,
}

fn method(object: &JsValue, name: &str) -> Result<js_sys::Function, JsValue> {
    js_sys::Reflect::get(object, &name.into())?.dyn_into()
}

impl AnswerMount {
    pub(super) fn attach(
        container: &web_sys::Element,
        answer: Rc<UiAnswerFrame>,
        followup: Rc<dyn Fn(String)>,
        failure: Rc<dyn Fn()>,
        height: Rc<dyn Fn(f32)>,
        pump_allowed: Rc<Cell<bool>>,
        wheel: Rc<dyn Fn(f32, f32)>,
    ) -> Result<Self, JsValue> {
        let window = web_sys::window().ok_or_else(|| crate::err("Window unavailable."))?;
        let document = window
            .document()
            .ok_or_else(|| crate::err("Document unavailable."))?;
        container
            .clone()
            .dyn_into::<web_sys::HtmlElement>()?
            .style()
            .set_property("display", "none")?;
        let url =
            web_sys::Url::new_with_base("/answer-sandbox.html", &window.location().href()?)?.href();
        if document
            .query_selector("meta[data-answer-frame-policy]")?
            .is_none()
        {
            let policy = document.create_element("meta")?;
            policy.set_attribute("http-equiv", "Content-Security-Policy")?;
            policy.set_attribute("content", &format!("frame-src {url}"))?;
            policy.set_attribute("data-answer-frame-policy", "")?;
            document
                .query_selector("head")?
                .ok_or_else(|| crate::err("Document head unavailable."))?
                .append_child(&policy)?;
        }
        let iframe = document.create_element("iframe")?;
        iframe.set_attribute("title", "Interactive answer")?;
        iframe.set_attribute("sandbox", "allow-scripts")?;
        iframe.set_attribute("referrerpolicy", "no-referrer")?;
        iframe.set_attribute("width", "100%")?;
        iframe.set_attribute("height", &answer.height().to_string())?;
        let channel = js_sys::Reflect::get(&js_sys::global(), &"MessageChannel".into())?
            .dyn_into::<js_sys::Function>()?;
        let channel = js_sys::Reflect::construct(&channel, &js_sys::Array::new())?;
        let port = js_sys::Reflect::get(&channel, &"port1".into())?;
        let peer = js_sys::Reflect::get(&channel, &"port2".into())?;
        let initialization = answer.initialize()?;
        let inner = Rc::new(AnswerTransport {
            answer,
            initialization,
            pump_allowed,
            iframe,
            port,
            load: RefCell::new(None),
            message: RefCell::new(None),
            timeout: RefCell::new(None),
            timeout_id: std::cell::Cell::new(None),
            closed: std::cell::Cell::new(false),
            loaded: std::cell::Cell::new(false),
            followup,
            failure,
            height,
            wheel,
        });
        let weak = Rc::downgrade(&inner);
        let on_message = Closure::new(move |event: JsValue| {
            let Some(inner) = weak.upgrade() else { return };
            if inner.closed.get() || !inner.is_current() {
                return;
            }
            let result = (|| -> Result<(), JsValue> {
                let encoded = js_sys::Reflect::get(&event, &"data".into())?
                    .as_string()
                    .ok_or_else(|| crate::err("Invalid answer message."))?;
                let event = inner.answer.receive(encoded)?;
                match event.kind() {
                    metldr_answer_codec::AnswerEventKind::Ready
                    | metldr_answer_codec::AnswerEventKind::Ack => inner.cancel_timer(),
                    metldr_answer_codec::AnswerEventKind::Height => {
                        let height = event.height()? as f32;
                        inner
                            .iframe
                            .set_attribute("height", &format!("{}", height as u16))?;
                        (inner.height)(height);
                    }
                    metldr_answer_codec::AnswerEventKind::Followup => {
                        (inner.followup)(event.text()?)
                    }
                    metldr_answer_codec::AnswerEventKind::Wheel => {
                        (inner.wheel)(event.wheel_dx()? as f32, event.wheel_dy()? as f32);
                    }
                    metldr_answer_codec::AnswerEventKind::Failed
                    | metldr_answer_codec::AnswerEventKind::RuntimeFailed => {
                        return Err(crate::err("Answer failed."));
                    }
                }
                inner.pump()
            })();
            if result.is_err() {
                inner.fail();
            }
        });
        js_sys::Reflect::set(&inner.port, &"onmessage".into(), on_message.as_ref())?;
        method(&inner.port, "start")?.call0(&inner.port)?;
        *inner.message.borrow_mut() = Some(on_message);
        let weak = Rc::downgrade(&inner);
        let on_load = Closure::new(move |_: web_sys::Event| {
            let Some(inner) = weak.upgrade() else { return };
            if inner.closed.get() || !inner.is_current() {
                return;
            }
            if inner.loaded.replace(true) {
                inner.fail();
                return;
            }
            let result = (|| -> Result<(), JsValue> {
                let target = js_sys::Reflect::get(inner.iframe.as_ref(), &"contentWindow".into())?;
                if target.is_null() || target.is_undefined() {
                    return Err(crate::err("Answer frame unavailable."));
                }
                let transfer = js_sys::Array::new();
                transfer.push(&peer);
                method(&target, "postMessage")?.call3(
                    &target,
                    &inner.initialization.clone().into(),
                    &"*".into(),
                    &transfer,
                )?;
                Ok(())
            })();
            if result.is_err() {
                inner.fail();
            }
        });
        inner
            .iframe
            .add_event_listener_with_callback("load", on_load.as_ref().unchecked_ref())?;
        *inner.load.borrow_mut() = Some(on_load);
        inner.arm()?;
        inner.iframe.set_attribute("src", &url)?;
        container.append_child(&inner.iframe)?;
        Ok(Self(inner))
    }

    pub(super) fn consume_followup(&self) -> Result<(), JsValue> {
        self.0.answer.consume_followup()?;
        self.0.pump()
    }

    pub(super) fn matches_controller(&self, answer: &Rc<UiAnswerFrame>) -> bool {
        Rc::ptr_eq(&self.0.answer, answer) && self.0.is_current()
    }

    /// Call after `Activities::sync` and on the wake following a completed refresh.
    pub(super) fn pump(&self) -> Result<(), JsValue> {
        self.0.pump()
    }

    /// Position inside an independently measured scroll viewport; no unbounded overlay.
    pub(super) fn position(&self, bounds: [f32; 4], clip: [f32; 4]) -> Result<(), JsValue> {
        if bounds.iter().chain(clip.iter()).any(|v| !v.is_finite()) {
            return Err(crate::err("Invalid answer bounds."));
        }
        let (x, y, w, h) = (bounds[0], bounds[1], bounds[2].max(0.0), bounds[3].max(0.0));
        let left = x.max(clip[0]);
        let top = y.max(clip[1]);
        let right = (x + w).min(clip[0] + clip[2].max(0.0));
        let bottom = (y + h).min(clip[1] + clip[3].max(0.0));
        let host = self
            .0
            .iframe
            .parent_element()
            .ok_or_else(|| crate::err("Answer host unavailable."))?
            .dyn_into::<web_sys::HtmlElement>()?;
        let style = host.style();
        for (name, value) in [
            ("position", "fixed".to_owned()),
            ("overflow", "hidden".to_owned()),
            (
                "display",
                if right > left && bottom > top {
                    "block"
                } else {
                    "none"
                }
                .to_owned(),
            ),
            ("left", format!("{left}px")),
            ("top", format!("{top}px")),
            ("width", format!("{}px", (right - left).max(0.0))),
            ("height", format!("{}px", (bottom - top).max(0.0))),
        ] {
            style.set_property(name, &value)?;
        }
        let frame = self.0.iframe.clone().dyn_into::<web_sys::HtmlElement>()?;
        let style = frame.style();
        for (name, value) in [
            ("position", "absolute".to_owned()),
            ("left", format!("{}px", x - left)),
            ("top", format!("{}px", y - top)),
            ("width", format!("{w}px")),
            ("height", format!("{h}px")),
        ] {
            style.set_property(name, &value)?;
        }
        Ok(())
    }
}

impl AnswerTransport {
    fn is_current(&self) -> bool {
        self.answer
            .initialize()
            .is_ok_and(|binding| binding == self.initialization)
    }

    fn cancel_timer(&self) {
        if let Some(id) = self.timeout_id.take()
            && let Some(window) = web_sys::window()
        {
            window.clear_timeout_with_handle(id);
        }
    }

    fn arm(self: &Rc<Self>) -> Result<(), JsValue> {
        self.cancel_timer();
        let weak = Rc::downgrade(self);
        let timeout = Closure::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.fail();
            }
        });
        let window = web_sys::window().ok_or_else(|| crate::err("Window unavailable."))?;
        let id = window.set_timeout_with_callback_and_timeout_and_arguments_0(
            timeout.as_ref().unchecked_ref(),
            5_000,
        )?;
        *self.timeout.borrow_mut() = Some(timeout);
        self.timeout_id.set(Some(id));
        Ok(())
    }

    fn pump(self: &Rc<Self>) -> Result<(), JsValue> {
        if self.closed.get() {
            return Err(crate::err("Answer closed."));
        }
        if !self.pump_allowed.get() {
            return Ok(());
        }
        if let Some(command) = self.answer.next_command()? {
            self.arm()?;
            method(&self.port, "postMessage")?.call1(&self.port, &command.into())?;
        }
        Ok(())
    }

    fn fail(&self) {
        let current = self.is_current();
        if current {
            self.answer.close();
        }
        self.close();
        if current {
            (self.failure)();
        }
    }

    fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.cancel_timer();
        let _ = js_sys::Reflect::set(&self.port, &"onmessage".into(), &JsValue::NULL);
        if let Ok(close) = method(&self.port, "close") {
            let _ = close.call0(&self.port);
        }
        if let Some(load) = self.load.borrow().as_ref() {
            let _ = self
                .iframe
                .remove_event_listener_with_callback("load", load.as_ref().unchecked_ref());
        }
        self.iframe.remove();
    }
}

impl Drop for AnswerMount {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl Drop for AnswerTransport {
    fn drop(&mut self) {
        self.close();
    }
}
