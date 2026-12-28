//! When a taught task runs alone: the plan, the one consent, and what its runs did. The worker
//! owns the schedules; this screen reads them and sends it the reader's choices.
use super::*;
use crate::schedule::{self, KEY, NOTIFY_KEY, Outcome, Plan, Repeat, Schedule, TitleMode, TitleTrigger};

const REPEATS: [(Repeat, &str); 5] = [
    (Repeat::Once, "Once"),
    (Repeat::Daily, "Every day"),
    (Repeat::Weekdays, "Monday to Friday"),
    (Repeat::Weekly, "Every week"),
    (Repeat::Monthly, "Every month"),
];
const RULES: &str = "Chrome shows a debugging banner while metldr controls a background tab, even with the panel closed. It checks local target fingerprints and stops if a target changes or you open the tab. After startup, a failed run leaves the tab open. Three such failures in a row pause the schedule.";
const LATE: &str = "If Chrome is closed or offline at that time, it runs when it can that day. After that day the run is missed. If a run is still going when the next one is due, the next one is skipped.";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum TriggerKind {
    #[default]
    Time,
    Title,
}

fn minutes_words(minutes: u64) -> String {
    if minutes == 1 { "1 minute".into() } else { format!("{minutes} minutes") }
}

fn title_words(title: &TitleTrigger) -> String {
    match title.mode {
        TitleMode::Ask => "Asks before each run".into(),
        TitleMode::Automatic => match title.interval {
            Some(minutes) => format!("Runs automatically, at least {} apart", minutes_words(minutes)),
            None => "Automatic".into(),
        },
    }
}

#[derive(Default)]
pub(super) struct Form {
    trigger: TriggerKind,
    repeat: Repeat,
    from: TextEdit,
    time: TextEdit,
    until: TextEdit,
    title: TextEdit,
    title_saved: Option<String>,
    mode: TitleMode,
    auto_minutes: TextEdit,
}

#[derive(Default)]
pub(super) struct Notifications {
    on: bool,
    busy: bool,
    error: String,
    ready: bool,
    result: Option<ResultNotice>,
    shown_at: Cell<Option<DisplayOrder>>,
}

// Two panels can draw in the same millisecond. Break ties without identifying the window.
type DisplayOrder = (u64, u32);

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
struct ResultNotice {
    name: String,
    due: i64,
    outcome: Outcome,
}

// The first panel to show a result keeps it. Dismissal clears it in every panel.
thread_local! {
    static READ: Option<web_sys::BroadcastChannel> = result_channel();
}

fn result_channel() -> Option<web_sys::BroadcastChannel> {
    let channel = web_sys::BroadcastChannel::new("metldr.scheduleRead").ok()?;
    let receive = Closure::<dyn Fn(web_sys::MessageEvent)>::new(|event: web_sys::MessageEvent| {
        let Some(text) = event.data().as_string() else { return };
        let Ok((read, shown)) = serde_json::from_str::<(ResultNotice, Option<DisplayOrder>)>(&text) else { return };
        update(move |t, _| {
            let notices = &mut t.notifications;
            if notices.shown_at.get().is_none_or(|ours| shown.is_none_or(|other| other < ours)) {
                notices.result.take_if(|result| *result == read);
            }
        });
    });
    channel.set_onmessage(Some(receive.into_js_value().unchecked_ref()));
    Some(channel)
}

fn share_result(result: &ResultNotice, shown: Option<DisplayOrder>) {
    READ.with(|channel| {
        if let Some(channel) = channel && let Ok(text) = serde_json::to_string(&(result, shown)) {
            let _ = channel.post_message(&text.into());
        }
    });
}

async fn notifications_allowed() -> bool {
    let Ok(permissions) = crate::chrome_api("permissions") else { return false };
    let Ok(query) = js_sys::JSON::parse(r#"{"permissions":["notifications"]}"#) else { return false };
    crate::await_call(&permissions, "contains", &[query])
        .await
        .ok()
        .and_then(|value| value.as_bool())
        == Some(true)
}

async fn notifications_enabled() -> bool {
    let opted_in = store::value(NOTIFY_KEY).await.ok().and_then(|value| value.as_bool()) == Some(true);
    opted_in && notifications_allowed().await
}

async fn request_notifications() -> Result<bool, wasm_bindgen::JsValue> {
    let query = js_sys::JSON::parse(r#"{"permissions":["notifications"]}"#)?;
    let permissions = crate::chrome_api("permissions")?;
    let pending = crate::promise(crate::call(&permissions, "request", &[query])?)?;
    let granted = pending.await?;
    Ok(granted.as_bool() == Some(true))
}

async fn change_notifications(on: bool) -> Result<bool, ()> {
    if on {
        let granted = request_notifications().await.map_err(|_| ())?;
        if !granted {
            return Ok(false);
        }
        store::keep(&[(NOTIFY_KEY, wasm_bindgen::JsValue::from_bool(true))]).await.map_err(|_| ())?;
        Ok(true)
    } else {
        store::keep(&[(NOTIFY_KEY, wasm_bindgen::JsValue::from_bool(false))]).await.map_err(|_| ())?;
        let _ = gateway::ask_extension(&json!({"type":"SCHEDULE_NOTIFY_OFF"})).await;
        Ok(false)
    }
}

fn read_list(text: Option<&str>) -> serde_json::Result<Vec<Schedule>> {
    text.map_or(Ok(Vec::new()), serde_json::from_str)
}

pub(in super::super) fn load() {
    READ.with(|_| {});
    spawn_local(async {
        let text = store::text(KEY).await;
        let loaded = read_list(text.as_deref());
        update(move |t, _| match loaded {
            Ok(list) => {
                t.schedules = list;
                t.notifications.ready = true;
            }
            Err(_) => t.error = "Could not read your schedules.".into(),
        });
    });
    load_notifications();
}

fn load_notifications() {
    spawn_local(async {
        let on = notifications_enabled().await;
        update(move |t, _| t.notifications.on = on);
    });
}

pub(in super::super) fn notifications_changed(opted_in: bool) {
    spawn_local(async move {
        let on = opted_in && notifications_allowed().await;
        update(move |t, _| t.notifications.on = on);
    });
}

pub(in super::super) fn changed(text: Option<String>) {
    let visible = document_visible();
    update(move |t, _| {
        let next = match read_list(text.as_deref()) {
            Ok(list) => list,
            Err(_) => {
                t.error = "Could not read your schedules.".into();
                return;
            }
        };
        if t.notifications.ready && visible && let Some(result) = fresh_result(t, &next) {
            t.notifications.shown_at.set(None);
            t.notifications.result = Some(result);
        } else if let Some(result) = &t.notifications.result
            && !next.iter().any(|schedule| schedule.task.name == result.name)
        {
            t.notifications.result = None;
        }
        t.schedules = next;
    });
}

fn fresh_result(t: &Tasks, next: &[Schedule]) -> Option<ResultNotice> {
    let shown = if t.screen == Screen::Scheduled { t.scheduled() } else { None };
    let mut latest: Option<(i64, &str, Outcome)> = None;
    for schedule in next {
        let Some(run) = schedule.runs.first() else { continue };
        if shown.is_some_and(|s| s.task.name == schedule.task.name) {
            continue;
        }
        let Some(old) = t.schedules.iter().find(|old| old.task.name == schedule.task.name) else { continue };
        if old.runs.iter().any(|old| old.due == run.due && old.outcome == run.outcome) {
            continue;
        }
        if latest.as_ref().is_none_or(|latest| run.due > latest.0) {
            latest = Some((run.due, &schedule.task.name, run.outcome));
        }
    }
    latest.map(|(due, name, outcome)| ResultNotice { name: name.to_owned(), due, outcome })
}

pub(super) async fn stored() -> Vec<Schedule> {
    read_list(store::text(KEY).await.as_deref()).unwrap_or_default()
}

/// Opens the schedule screen for a task name from a notification click. Never runs anything.
pub(in super::super) fn open_schedule_named(name: String) {
    if name.is_empty() || name.len() > 40 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) {
        return;
    }
    spawn_local(async move {
        let list = super::stored().await.unwrap_or_default();
        let schedules = stored().await;
        update(move |t, tx| {
            if t.writing {
                return;
            }
            let safe = match t.screen {
                Screen::Chat | Screen::List => true,
                Screen::Scheduled => t.scheduled().is_some_and(|s| s.running.is_none()),
                _ => false,
            };
            if !safe {
                return;
            }
            let Some(at) = list.iter().position(|saved| saved.current.name == name) else { return };
            if !schedules.iter().any(|s| s.task.name == name) {
                return;
            }
            t.list = list;
            t.schedules = schedules;
            t.open_schedule(at, tx);
        });
    });
}

impl Tasks {
    fn dismiss_result(&mut self) {
        if let Some(result) = self.notifications.result.take() {
            share_result(&result, None);
        }
    }

    pub(super) fn schedule_of(&self, at: usize) -> Option<&Schedule> {
        let name = &self.list.get(at)?.current.name;
        self.schedules.iter().find(|s| s.task.name == *name)
    }

    fn scheduled(&self) -> Option<&Schedule> {
        self.schedule_of(self.at?)
    }

    pub(super) fn open_schedule(&mut self, at: usize, tx: &mut Tx) {
        let name = self.list[at].current.name.clone();
        self.reset(Screen::Scheduled);
        if self.notifications.result.as_ref().is_some_and(|result| result.name == name) {
            self.dismiss_result();
        }
        self.at = Some(at);
        self.run.task = self.list[at].current.clone();
        if self.scheduled().is_none() { self.plan(tx) } else { tx.focus("task-close") }
    }

    fn open_schedule_for(&mut self, name: &str, tx: &mut Tx) {
        if let Some(at) = self.list.iter().position(|saved| saved.current.name == name)
            && self.schedule_of(at).is_some()
        {
            self.open_schedule(at, tx);
        }
    }

    pub(super) fn set_notifications(&mut self, on: bool) {
        if self.notifications.busy {
            return;
        }
        self.notifications.busy = true;
        self.notifications.error.clear();
        spawn_local(async move {
            let result = change_notifications(on).await;
            update(move |t, _| {
                t.notifications.busy = false;
                match result {
                    Ok(enabled) => {
                        t.notifications.on = enabled;
                        if on && !enabled {
                            t.notifications.error = "Chrome did not allow notifications.".into();
                        } else {
                            t.notifications.error.clear();
                        }
                    }
                    Err(()) => {
                        t.notifications.error = "Notifications could not be changed.".into();
                    }
                }
            });
        });
    }

    fn plan(&mut self, tx: &mut Tx) {
        let Some(at) = self.at else { return };
        self.reset(Screen::Plan);
        self.at = Some(at);
        self.run.task = self.list[at].current.clone();
        self.fields(false);
        let zone = schedule::local_zone();
        let old = self.scheduled().cloned();
        let plan = old.as_ref().map_or_else(
            || {
                let tomorrow = schedule::today(&zone) + 1;
                Plan { from: tomorrow, minute: 9 * 60, ..Default::default() }
            },
            |old| old.plan.clone(),
        );
        self.form.trigger = if old.as_ref().is_some_and(|old| old.title.is_some()) { TriggerKind::Title } else { TriggerKind::Time };
        self.form.repeat = plan.repeat;
        self.form.from.replace_text(&schedule::iso(plan.from));
        self.form.time.replace_text(&schedule::clock(plan.minute));
        self.form.until.replace_text(&plan.until.map(schedule::iso).unwrap_or_default());
        self.form.title.replace_text("");
        let title = old.as_ref().filter(|s| s.task == self.run.task).and_then(|s| s.title.as_ref());
        self.form.title_saved = title.map(|title| title.digest.clone());
        self.form.mode = title.map(|title| title.mode).unwrap_or_default();
        self.form.auto_minutes.replace_text(
            &title
                .and_then(|title| title.interval)
                .map(|minutes| minutes.to_string())
                .unwrap_or_default(),
        );
        if let Some(old) = old.filter(|old| old.task == self.run.task) {
            for (&i, value) in &old.values {
                let asked = self
                    .run
                    .task
                    .steps
                    .get(i)
                    .is_some_and(|step| step.action == crate::taught::Action::Type && step.ask);
                if asked && let Some(answer) = self.answers.get_mut(i) {
                    answer.replace_text(value);
                }
            }
        }
        self.draft = Schedule { task: self.run.task.clone(), plan: Plan { zone, ..plan }, ..Default::default() };
        tx.focus("task-close");
    }

    fn review(&mut self, tx: &mut Tx) {
        self.error.clear();
        let (form, draft) = (&self.form, &mut self.draft);
        let bad = |t: &mut String, tx: &mut Tx, key: &str, why: &str| {
            *t = why.into();
            tx.focus(key.to_owned());
        };
        match form.trigger {
            TriggerKind::Time => {
                let Some(from) = schedule::read_day(&form.from.text) else {
                    return bad(&mut self.error, tx, "plan-from", "Write the date like 2027-01-31.");
                };
                let Some(minute) = schedule::read_minute(&form.time.text) else {
                    return bad(&mut self.error, tx, "plan-time", "Write the time like 09:00 or 17:30.");
                };
                let once = form.repeat == Repeat::Once;
                let until = Some(form.until.text.trim()).filter(|text| !text.is_empty() && !once);
                let last = until.and_then(schedule::read_day);
                if until.is_some() && last.is_none_or(|last| last < from) {
                    return bad(&mut self.error, tx, "plan-until", "Write an end date after the first day, like 2027-01-31.");
                }
                draft.plan = Plan { repeat: form.repeat, from, until: last, minute, zone: std::mem::take(&mut draft.plan.zone) };
                draft.next = draft.plan.next(schedule::now(), &schedule::offset(&draft.plan.zone));
                if draft.next.is_none() {
                    return bad(&mut self.error, tx, "plan-from", "That time has passed.");
                }
                draft.title = None;
            }
            TriggerKind::Title => {
                let digest = if !form.title.text.trim().is_empty() {
                    schedule::title_digest(&form.title.text)
                } else if let Some(saved) = &form.title_saved {
                    saved.clone()
                } else {
                    return bad(&mut self.error, tx, "plan-title", "Enter the exact page title.");
                };
                let interval = match form.mode {
                    TitleMode::Ask => None,
                    TitleMode::Automatic => {
                        let Some(minutes) = schedule::read_interval(&form.auto_minutes.text) else {
                            return bad(
                                &mut self.error,
                                tx,
                                "plan-title-interval",
                                "Enter a positive whole number of minutes.",
                            );
                        };
                        Some(minutes)
                    }
                };
                let zone = std::mem::take(&mut draft.plan.zone);
                draft.plan = Plan {
                    repeat: Repeat::Daily,
                    from: schedule::today(&zone),
                    until: None,
                    minute: 0,
                    zone,
                };
                draft.next = None;
                draft.title = Some(TitleTrigger::configured(digest, form.mode, interval));
            }
        }
        let asked = draft.task.steps.iter().enumerate().filter(|(_, step)| step.ask);
        draft.values = asked.map(|(i, _)| (i, self.answers[i].text.clone())).collect();
        draft.allowed = (0..draft.task.steps.len()).collect();
        let refused = draft.refused();
        // Every step that asks starts as not allowed.
        draft.allowed.clear();
        if let Some(why) = refused {
            let empty = draft.values.iter().find(|(_, value)| value.is_empty());
            let key = empty.map_or("task-close".into(), |(i, _)| format!("answer-{i}"));
            return bad(&mut self.error, tx, &key, &why);
        }
        // The consent shows what will be typed, not the question.
        self.run.task = draft.task.clone();
        for (i, value) in &draft.values {
            let step = &mut self.run.task.steps[*i];
            step.ask = false;
            step.value.clone_from(value);
        }
        self.screen = Screen::Consent;
        tx.focus("task-close");
    }

    fn allow(&mut self, tx: &mut Tx) {
        if let Some(why) = self.draft.refused() {
            self.error = why;
            if let Some(i) = (0..self.draft.task.steps.len()).find(|&i| self.allowed(i) == Some(false)) {
                tx.focus(format!("toggle-{}", i + 1));
            }
            return;
        }
        self.order(json!({"op":"save","schedule":self.draft}), |t, tx| {
            t.screen = Screen::Scheduled;
            tx.focus("task-close");
        });
    }

    /// Sends the worker one choice, then does `then` if it was carried out.
    pub(super) fn order(&mut self, command: Value, then: impl FnOnce(&mut Self, &mut Tx) + Send + 'static) {
        self.writing = true;
        self.error.clear();
        let id = self.id;
        spawn_local(async move {
            let reply = gateway::ask_extension(&json!({"type":"SCHEDULE","command":command})).await;
            update(move |t, tx| {
                if id != t.id {
                    return;
                }
                t.writing = false;
                match reply {
                    Some(reply) => match reply["error"].as_str() {
                        Some(why) => t.error = why.into(),
                        None => then(t, tx),
                    },
                    None => t.error = "metldr did not answer. Try again.".into(),
                }
            });
        });
    }

    fn tell(&mut self, op: &str) {
        self.order(json!({"op":op,"name":self.run.task.name}), |_, _| {});
    }

    fn skip_next(&mut self, due: i64, version: u32) {
        self.order(json!({"op":"skip","name":self.run.task.name,"due":due,"version":version}), |_, _| {});
    }

    fn allow_title(&mut self, at: i64, version: u32) {
        self.order(json!({"op":"title_approve","name":self.run.task.name,"at":at,"version":version}), |_, _| {});
    }

    fn dismiss_title(&mut self, at: i64, version: u32) {
        self.order(json!({"op":"title_dismiss","name":self.run.task.name,"at":at,"version":version}), |_, _| {});
    }

    fn unschedule(&mut self) {
        let old = self.scheduled().cloned();
        self.order(json!({"op":"delete","name":self.run.task.name}), |t, tx| {
            t.reset(Screen::List);
            t.unscheduled = old;
            tx.focus("task-undo");
        });
    }

    pub(super) fn restore_schedule(&mut self, schedule: Schedule) {
        self.order(json!({"op":"restore","schedule":schedule}), |t, tx| {
            t.unscheduled = None;
            tx.focus("task-close");
        });
    }

    pub(super) fn close_schedule(&mut self, tx: &mut Tx) {
        match self.screen {
            Screen::Consent => {
                self.screen = Screen::Plan;
                self.run.task = self.draft.task.clone();
                self.error.clear();
            }
            Screen::Plan if self.scheduled().is_some() => self.screen = Screen::Scheduled,
            _ => self.reset(Screen::List),
        }
        tx.focus("task-close");
    }

    pub(super) fn allowed(&self, step: usize) -> Option<bool> {
        if self.screen != Screen::Consent {
            return None;
        }
        schedule::asks(&self.draft.task.steps[step]).then(|| self.draft.allowed.contains(&step))
    }

    pub(super) fn set_allowed(&mut self, step: usize, on: bool) {
        self.error.clear();
        if on { self.draft.allowed.insert(step) } else { self.draft.allowed.remove(&step) };
    }
}

fn result_words(name: &str, outcome: Outcome) -> String {
    match outcome {
        Outcome::Done => format!("The schedule for {name} finished."),
        Outcome::Failed => format!("The schedule for {name} failed."),
        Outcome::Stopped => format!("The schedule for {name} stopped."),
        Outcome::Missed => format!("The schedule for {name} was missed."),
        Outcome::Skipped => format!("The schedule for {name} was skipped."),
    }
}

/// One notice takes the reader to schedules that need attention or the latest fresh result.
pub(in super::super) fn notice(state: &State) -> Option<El> {
    let t = &state.tasks;
    let mut notices = (0..t.list.len()).filter_map(|at| {
        let s = t.schedule_of(at)?;
        let paused = s.paused.is_some() || s.ended(&t.list);
        (paused || s.title.as_ref()?.pending.is_some()).then(|| (t.list[at].current.name.as_str(), paused))
    });
    let v = View { p: state.preferences.palette(), font: state.preferences.typography() };
    if let Some((name, paused)) = notices.next() {
        let name = name.to_owned();
        let more = notices.count();
        let words = match more {
            0 if !paused => format!("{name} is waiting for your approval."),
            0 => format!("The schedule for {name} is paused."),
            _ => format!("{} schedules need your attention.", more + 1),
        };
        let action = move |s: &mut State, tx: &mut Tx| {
            if more == 0 { s.tasks.open_schedule_for(&name, tx); } else { s.tasks.choose("", tx); }
        };
        return Some(v.notice_button(words, None, action));
    }
    let result = t.notifications.result.as_ref()?;
    let at = t.list.iter().position(|saved| saved.current.name == result.name)?;
    t.schedule_of(at)?;
    if t.notifications.shown_at.get().is_none() && !state.conversations.is_open() && document_visible() {
        let now = (js_sys::Date::now() as u64, (js_sys::Math::random() * u32::MAX as f64) as u32);
        t.notifications.shown_at.set(Some(now));
        share_result(result, Some(now));
    }
    let words = result_words(&result.name, result.outcome);
    let name = result.name.clone();
    let dismiss = v.button("schedule-notice-dismiss", "Dismiss", |s: &mut State, tx| {
        s.tasks.dismiss_result();
        tx.focus("rune-composer-field");
    });
    let action = move |s: &mut State, tx: &mut Tx| {
        s.tasks.open_schedule_for(&name, tx);
    };
    Some(v.notice_button(words, Some(dismiss), action))
}

impl View<'_> {
    fn notice_button(
        self,
        words: String,
        dismiss: Option<El>,
        action: impl Fn(&mut State, &mut Tx) + 'static,
    ) -> El {
        let line = row()
            .w_full()
            .min_w(0.0)
            .min_h(44.0)
            .items_center()
            .gap(8.0)
            .radius(6.0)
            .key("schedule-notice")
            .label(words.clone())
            .hover(self.p.hover)
            .press(self.p.press)
            .child(self.text(words).wrap_anywhere().grow(1.0).min_w(0.0))
            .child(self.chevron());
        let open = metldr_ui::button::button(line, Default::default(), move |s: &mut State, tx| {
            s.sound(crate::interaction_audio::Cue::Press);
            s.dictation.cancel();
            action(s, tx);
        });
        match dismiss {
            Some(dismiss) => row()
                .w_full()
                .gap(4.0)
                .items_center()
                .child(open.grow(1.0).min_w(0.0))
                .child(dismiss),
            None => open,
        }
    }

    fn chevron(self) -> El {
        ::rune::el::icon(&composer::CHEVRON, 14.0).icon_rotation(-std::f32::consts::FRAC_PI_2).color(self.p.ink_2)
    }

    fn note(self, value: impl Into<String>) -> El {
        self.font.text(value).color(self.p.ink_2).wrap()
    }

    /// The way from a task in the list to its schedule.
    pub(super) fn schedule_row(self, t: &Tasks, at: usize) -> El {
        let name = &t.list[at].current.name;
        let value = match t.schedule_of(at) {
            None => "Off".into(),
            Some(s) if s.running.is_some() => "Running".into(),
            Some(s) if s.ended(&t.list) => "Needs review".into(),
            Some(s) if s.paused.is_some() => "Paused".into(),
            Some(s) if s.title.is_some() => match s.title.as_ref() {
                Some(title) if title.pending.is_some() => "Title matched".into(),
                Some(title) if title.mode == TitleMode::Ask => "Title match, asks".into(),
                _ => "Title match, automatic".into(),
            },
            Some(s) if s.next.is_none() => "Finished".into(),
            Some(s) => s.plan.words(),
        };
        let row = row()
            .w_full()
            .min_h(44.0)
            .items_center()
            .gap(8.0)
            .radius(6.0)
            .key(format!("task-schedule-{at}"))
            .label(format!("Schedule for {name}, {value}"))
            .hover(self.p.hover)
            .press(self.p.press)
            .child(self.font.legend("Schedule").font(self.font.font(14.0, 500.0)))
            .child(self.note(value).grow(1.0).min_w(0.0).align(::rune::Align::End))
            .child(self.chevron());
        metldr_ui::button::button(row, Default::default(), move |s: &mut State, tx| {
            if !s.tasks.writing {
                s.sound(crate::interaction_audio::Cue::Press);
                s.tasks.open_schedule(at, tx);
            }
        })
    }

    pub(super) fn notification_control(self, t: &Tasks) -> El {
        let p = self.p;
        let on = t.notifications.on;
        let switch = row()
            .w_full()
            .min_h(44.0)
            .items_center()
            .gap(8.0)
            .key("schedule-notifications")
            .label("Schedule notifications")
            .hover(p.hover)
            .press(p.press)
            .child(self.text("Schedule notifications").grow(1.0))
            .child(self.font.legend(if on { "On" } else { "Off" }).color(p.ink_2));
        let switch = metldr_ui::choice::switch(switch, t.notifications.busy, on, move |s: &mut State, on, _| {
            s.tasks.set_notifications(on);
        });
        let note = if !t.notifications.error.is_empty() {
            self.text(t.notifications.error.clone()).color(p.red).role("alert")
        } else if t.notifications.busy {
            self.note("Waiting for Chrome.")
        } else {
            self.note("Only while this panel is hidden. No task details are shown.")
        };
        col().w_full().gap(4.0).child(switch).child(note)
    }

    fn option(self, label: &'static str, on: bool, select: impl Fn(&mut Form) + 'static) -> El {
        let p = self.p;
        let dot = ::rune::el()
            .size(16.0, 16.0)
            .radius(8.0)
            .border(if on { 5.0 } else { 1.0 }, if on { p.accent } else { p.ink_2 });
        let choice = row()
            .w_full()
            .min_h(metldr_ui::theme::settings::TARGET)
            .items_center()
            .gap(12.0)
            .radius(6.0)
            .key(format!("plan-{label}"))
            .label(label)
            .hover(p.hover)
            .press(p.press)
            .child(dot)
            .child(self.text(label));
        metldr_ui::choice::radio(choice, false, on, move |s: &mut State, _| {
            select(&mut s.tasks.form);
            s.tasks.error.clear();
        })
    }

    pub(super) fn plan(self, t: &Tasks) -> El {
        let mut out = col().w_full().gap(16.0);
        if let Some(why) = schedule::barred(&t.run.task) {
            return out.child(self.text(why));
        }
        let trigger_group = metldr_ui::choice::radio_group(col().w_full().key("plan-trigger"), "Trigger", Default::default());
        let triggers = [
            (TriggerKind::Time, "At a time"),
            (TriggerKind::Title, "When the page title changes"),
        ]
        .into_iter()
        .map(|(kind, label)| self.option(label, t.form.trigger == kind, move |form| form.trigger = kind));
        out = out.child(trigger_group.children(triggers));
        if t.form.trigger == TriggerKind::Time {
            let radios = REPEATS.into_iter()
                .map(|(repeat, label)| self.option(label, t.form.repeat == repeat, move |form| form.repeat = repeat));
            let once = t.form.repeat == Repeat::Once;
            let time = format!("Time in {}", t.draft.plan.zone.replace('_', " "));
            let group = metldr_ui::choice::radio_group(col().w_full().key("plan-repeat"), "Repeat", Default::default());
            out = out
                .child(group.children(radios))
                .child(self.field("plan-from", if once { "Day" } else { "First day" }, &t.form.from, |s| &mut s.tasks.form.from))
                .child(self.field("plan-time", &time, &t.form.time, |s| &mut s.tasks.form.time))
                .children((!once).then(|| {
                    self.field("plan-until", "Last day, if it should end", &t.form.until, |s| &mut s.tasks.form.until)
                }));
        } else {
            out = out
                .child(self.field("plan-title", "Page title", &t.form.title, |s| &mut s.tasks.form.title))
                .child(self.note("The exact title is stored only as a fingerprint."));
            if t.form.title_saved.is_some() {
                out = out.child(self.note("Leave empty to keep the saved title."));
            }
            let mode_group = metldr_ui::choice::radio_group(col().w_full().key("plan-title-mode"), "When the title matches", Default::default());
            let modes = [
                (TitleMode::Ask, "Ask each time"),
                (TitleMode::Automatic, "Automatic"),
            ]
            .into_iter()
            .map(|(mode, label)| self.option(label, t.form.mode == mode, move |form| form.mode = mode));
            out = out.child(mode_group.children(modes));
            if t.form.mode == TitleMode::Automatic {
                out = out
                    .child(self.field("plan-title-interval", "Minutes between automatic runs", &t.form.auto_minutes, |s| &mut s.tasks.form.auto_minutes))
                    .child(self.note("Enter a positive whole number of minutes. The page can trigger this task repeatedly, no sooner than this interval."));
            } else {
                out = out.child(self.note("Asks you before each run when the title matches."));
            }
        }
        let asked = || t.run.task.steps.iter().enumerate().filter(|(_, step)| step.ask);
        let kept = "Answers for “Ask each time” stay on this device until you delete the schedule.";
        out.children(asked().map(|(i, step)| {
            self.field(format!("answer-{i}"), &step.target.label, &t.answers[i], move |s| &mut s.tasks.answers[i])
        }))
        .children(asked().next().map(|_| self.note(kept)))
    }

    /// Everything the reader agrees to, but for the steps, which follow.
    pub(super) fn terms(self, t: &Tasks) -> El {
        let (plan, task) = (&t.draft.plan, &t.draft.task);
        let sites = task.sites.iter().map(|site| site.split("//").last().unwrap_or(site)).collect::<Vec<_>>();
        if let Some(title) = &t.draft.title {
            let mut out = col().w_full().gap(8.0)
                .child(self.text("When the page title changes").font(self.font.font(17.0, 600.0)))
                .child(self.text(format!("Only on {}", sites.join(", "))))
                .child(self.note(format!("Watch for an exact title match at {}", task.url)))
                .child(self.note(if t.form.title.text.is_empty() {
                    "Keep the previously approved title.".to_owned()
                } else {
                    format!("Match “{}”", t.form.title.text)
                }));
            match title.mode {
                TitleMode::Ask => out = out.child(self.note("Ask before each run.")),
                TitleMode::Automatic => {
                    if let Some(minutes) = title.interval {
                        out = out.child(self.note(format!(
                            "Runs automatically, at least {} apart.",
                            minutes_words(minutes)
                        )));
                    }
                    out = out.child(self.note("The page can trigger this task repeatedly."));
                }
            }
            return out
                .child(self.note("A page title is untrusted and never grants access to other tasks or sites."))
                .child(self.note(RULES));
        }
        self.when(plan, t.draft.next)
            .child(self.text(format!("Only on {}", sites.join(", "))))
            .child(self.note(RULES))
            .child(self.note(LATE))
    }

    fn when(self, plan: &Plan, next: Option<i64>) -> El {
        let zone = plan.zone.replace('_', " ");
        let offset = schedule::offset(&plan.zone);
        col()
            .w_full()
            .gap(8.0)
            .child(self.text(plan.words()).font(self.font.font(17.0, 600.0)))
            .child(self.text(format!("{zone} time")))
            .children(next.map(|at| self.text(format!("Next run {}", schedule::moment(at, &offset)))))
            .children(plan.until.map(|day| self.text(format!("Last day {}", schedule::date(day)))))
    }

    pub(super) fn scheduled(self, t: &Tasks) -> El {
        let Some(s) = t.scheduled() else { return self.text("This schedule was deleted.") };
        let ended = s.ended(&t.list);
        let live = s.paused.is_none() && !ended;
        let pending = s.title.as_ref().and_then(|title| title.pending.as_ref());
        let state = match (&s.running, &s.paused) {
            (Some(run), _) => Some(format!("Running step {} of {}", run.step, s.task.steps.len() + 1)),
            _ if ended => Some(schedule::EDITED.into()),
            (_, Some(why)) if why.is_empty() => Some("Paused".into()),
            (_, Some(why)) => Some(format!("Paused. {why}")),
            _ if pending.is_some() => Some("The page title matched. Run this task?".into()),
            _ if s.tries > 0 => Some("The page did not load. It tries again soon.".into()),
            _ if s.title.is_some() => None,
            _ if s.next.is_none() => Some("Finished".into()),
            _ => None,
        };
        let timed = s.title.is_none();
        let turn = match live {
            _ if ended => None,
            true if timed && s.next.is_none() => None,
            true => Some(self.button("schedule-pause", "Pause", |s, _| s.tasks.tell("pause"))),
            false => Some(self.button("schedule-resume", "Resume", |s, _| s.tasks.tell("resume"))),
        };
        let skip = s.next.filter(|_| live && s.running.is_none() && timed).map(|due| {
            let version = s.task.version;
            self.button("schedule-skip", "Skip next run", move |s, _| s.tasks.skip_next(due, version))
        });
        let dismiss = pending.filter(|_| live && s.running.is_none()).map(|pending| {
            let (at, version) = (pending.at, s.task.version);
            self.button("schedule-stop-pending", "Stop", move |s, _| s.tasks.dismiss_title(at, version))
        });
        let controls = row()
            .w_full()
            .flex_wrap()
            .gap(12.0)
            .children(turn)
            .children(skip)
            .children(dismiss)
            .children((!ended).then(|| self.button("schedule-change", "Change", |s, tx| s.tasks.plan(tx))))
            .child(self.button("schedule-delete", "Delete", |s, _| s.tasks.unschedule()));
        let offset = schedule::offset(&s.plan.zone);
        let runs = s.runs.iter().map(|run| {
            let result = match run.outcome {
                Outcome::Done => "All steps done",
                Outcome::Failed => "Failed",
                Outcome::Stopped => "Stopped",
                Outcome::Missed => "Missed",
                Outcome::Skipped => "Skipped",
            };
            let line = row()
                .w_full()
                .gap(12.0)
                .child(self.text(schedule::moment(run.due, &offset)).grow(1.0))
                .child(self.text(result).color(if run.outcome == Outcome::Failed { self.p.red } else { self.p.ink }));
            let why = (!run.why.is_empty()).then(|| self.note(&run.why));
            col().w_full().py(8.0).gap(2.0).role("listitem").child(line).children(why)
        });
        let heading = self.text("Last runs").font(self.font.font(17.0, 600.0)).role("heading").level(2);
        let when = if let Some(title) = &s.title {
            col()
                .w_full()
                .gap(8.0)
                .child(self.text("When the page title matches").font(self.font.font(17.0, 600.0)))
                .child(self.note(title_words(title)))
        } else {
            self.when(&s.plan, s.next.filter(|_| live))
        };
        when.children(state.map(|state| self.text(state).role("status")))
            .child(controls)
            .children((!s.runs.is_empty()).then(|| heading))
            .child(col().w_full().role("list").children(runs))
    }

    /// The screen's one filled button.
    pub(super) fn schedule_action(self, t: &Tasks) -> Option<El> {
        Some(match t.screen {
            Screen::Plan if schedule::barred(&t.run.task).is_some() => return None,
            Screen::Plan => self.primary("schedule-review", "Review", |s, tx| s.tasks.review(tx)),
            Screen::Consent => self.primary("schedule-allow", "Allow schedule", |s, tx| s.tasks.allow(tx)),
            _ => {
                let s = t.scheduled()?;
                let pending = if s.paused.is_none() && !s.ended(&t.list) && s.running.is_none() {
                    s.title.as_ref().and_then(|title| title.pending.as_ref()).map(|p| (p.at, s.task.version))
                } else {
                    None
                };
                if let Some((at, version)) = pending {
                    self.primary("schedule-title-run", "Run task", move |s, _| s.tasks.allow_title(at, version))
                } else if s.running.is_some() {
                    self.primary("schedule-stop", "Stop run", |s, _| s.tasks.tell("stop"))
                } else if s.ended(&t.list) {
                    self.primary("schedule-again", "Review schedule", |s, tx| s.tasks.plan(tx))
                } else {
                    self.primary("schedule-run", "Run now", |s, _| s.tasks.tell("run"))
                }
            }
        })
    }
}
