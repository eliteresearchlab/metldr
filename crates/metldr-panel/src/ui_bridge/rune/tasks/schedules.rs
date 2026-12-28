//! When a taught task runs alone: the plan, the one consent, and what its runs did. The worker
//! owns the schedules; this screen reads them and sends it the reader's choices.
use super::*;
use crate::schedule::{self, KEY, Outcome, Plan, Repeat, Schedule};

const REPEATS: [(Repeat, &str); 5] = [
    (Repeat::Once, "Once"),
    (Repeat::Daily, "Every day"),
    (Repeat::Weekdays, "Monday to Friday"),
    (Repeat::Weekly, "Every week"),
    (Repeat::Monthly, "Every month"),
];
const RULES: &str = "Chrome shows a debugging banner while metldr controls a background tab, even with this panel closed. It checks target fingerprints saved on this device. The run stops if a target changes or you open the tab. Failed runs after startup leave the tab open. Three consecutive failures after startup pause the schedule.";
const LATE: &str = "If Chrome is closed or offline at that time, it runs when it can that day. After that day the run is missed. If a run is still going when the next one is due, the next one is skipped.";

#[derive(Default)]
pub(super) struct Form {
    repeat: Repeat,
    from: TextEdit,
    time: TextEdit,
    until: TextEdit,
}

pub(in super::super) fn load() {
    spawn_local(async {
        let text = store::text(KEY).await;
        update(move |t, _| match text.map_or(Ok(Vec::new()), |text| serde_json::from_str(&text)) {
            Ok(list) => t.schedules = list,
            Err(_) => t.error = "Could not read your schedules.".into(),
        });
    });
}

impl Tasks {
    pub(super) fn schedule_of(&self, at: usize) -> Option<&Schedule> {
        let name = &self.list.get(at)?.current.name;
        self.schedules.iter().find(|s| s.task.name == *name)
    }

    fn scheduled(&self) -> Option<&Schedule> {
        self.schedule_of(self.at?)
    }

    pub(super) fn open_schedule(&mut self, at: usize, tx: &mut Tx) {
        self.reset(Screen::Scheduled);
        self.at = Some(at);
        self.run.task = self.list[at].current.clone();
        if self.scheduled().is_none() { self.plan(tx) } else { tx.focus("task-close") }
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
        self.form.repeat = plan.repeat;
        self.form.from.replace_text(&schedule::iso(plan.from));
        self.form.time.replace_text(&schedule::clock(plan.minute));
        self.form.until.replace_text(&plan.until.map(schedule::iso).unwrap_or_default());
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
            load();
        });
    }

    fn tell(&mut self, op: &str) {
        self.order(json!({"op":op,"name":self.run.task.name}), |_, _| {});
    }

    fn skip_next(&mut self, due: i64, version: u32) {
        self.order(json!({"op":"skip","name":self.run.task.name,"due":due,"version":version}), |_, _| {});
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

/// Show paused schedules in chat, including those that need fresh consent.
pub(in super::super) fn notice(state: &State) -> Option<El> {
    let t = &state.tasks;
    let halted = |at: &usize| {
        t.schedule_of(*at).is_some_and(|s| s.paused.is_some() || s.ended(&t.list))
    };
    let mut halted = (0..t.list.len()).filter(halted);
    let (at, more) = (halted.next()?, halted.count());
    let words = match more {
        0 => format!("The schedule for {} is paused.", t.list[at].current.name),
        _ => format!("{} schedules are paused.", more + 1),
    };
    let v = View { p: state.preferences.palette(), font: state.preferences.typography() };
    let row = row()
        .w_full()
        .min_h(44.0)
        .items_center()
        .gap(8.0)
        .radius(6.0)
        .key("schedule-notice")
        .label(words.clone())
        .hover(v.p.hover)
        .press(v.p.press)
        .child(v.text(words).grow(1.0))
        .child(v.chevron());
    Some(metldr_ui::button::button(row, Default::default(), move |s: &mut State, tx| {
        s.sound(crate::interaction_audio::Cue::Press);
        s.dictation.cancel();
        if more == 0 { s.tasks.open_schedule(at, tx) } else { s.tasks.choose("", tx) }
    }))
}

impl View<'_> {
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

    pub(super) fn plan(self, t: &Tasks) -> El {
        let p = self.p;
        let out = col().w_full().gap(16.0);
        if let Some(why) = schedule::barred(&t.run.task) {
            return out.child(self.text(why));
        }
        let radios = REPEATS.into_iter().map(|(repeat, label)| {
            let on = t.form.repeat == repeat;
            let dot = ::rune::el()
                .size(16.0, 16.0)
                .radius(8.0)
                .border(if on { 5.0 } else { 1.0 }, if on { p.accent } else { p.ink_2 });
            let row = row()
                .w_full()
                .min_h(44.0)
                .items_center()
                .gap(12.0)
                .radius(6.0)
                .key(format!("plan-{label}"))
                .label(label)
                .hover(p.hover)
                .press(p.press)
                .child(dot)
                .child(self.text(label));
            metldr_ui::choice::radio(row, false, on, move |s: &mut State, _| {
                s.tasks.form.repeat = repeat;
                s.tasks.error.clear();
            })
        });
        let once = t.form.repeat == Repeat::Once;
        let time = format!("Time in {}", t.draft.plan.zone.replace('_', " "));
        let group = metldr_ui::choice::radio_group(col().w_full().key("plan-repeat"), "Repeat", Default::default());
        let asked = || t.run.task.steps.iter().enumerate().filter(|(_, step)| step.ask);
        let kept = "Answers for “Ask each time” stay on this device until you delete the schedule.";
        out.child(group.children(radios))
            .child(self.field("plan-from", if once { "Day" } else { "First day" }, &t.form.from, |s| &mut s.tasks.form.from))
            .child(self.field("plan-time", &time, &t.form.time, |s| &mut s.tasks.form.time))
            .children((!once).then(|| {
                self.field("plan-until", "Last day, if it should end", &t.form.until, |s| &mut s.tasks.form.until)
            }))
            .children(asked().map(|(i, step)| {
                self.field(format!("answer-{i}"), &step.target.label, &t.answers[i], move |s| &mut s.tasks.answers[i])
            }))
            .children(asked().next().map(|_| self.note(kept)))
    }

    /// Everything the reader agrees to, but for the steps, which follow.
    pub(super) fn terms(self, t: &Tasks) -> El {
        let (plan, task) = (&t.draft.plan, &t.draft.task);
        let sites = task.sites.iter().map(|site| site.split("//").last().unwrap_or(site)).collect::<Vec<_>>();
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
        let state = match (&s.running, &s.paused) {
            (Some(run), _) => Some(format!("Running step {} of {}", run.step, s.task.steps.len() + 1)),
            _ if ended => Some(schedule::EDITED.into()),
            (_, Some(why)) if why.is_empty() => Some("Paused".into()),
            (_, Some(why)) => Some(format!("Paused. {why}")),
            _ if s.next.is_none() => Some("Finished".into()),
            _ if s.tries > 0 => Some("The page did not load. It tries again soon.".into()),
            _ => None,
        };
        let turn = match live {
            _ if ended => None,
            true if s.next.is_none() => None,
            true => Some(self.button("schedule-pause", "Pause", |s, _| s.tasks.tell("pause"))),
            false => Some(self.button("schedule-resume", "Resume", |s, _| s.tasks.tell("resume"))),
        };
        let skip = s.next.filter(|_| live && s.running.is_none()).map(|due| {
            let version = s.task.version;
            self.button("schedule-skip", "Skip next run", move |s, _| s.tasks.skip_next(due, version))
        });
        let controls = row()
            .w_full()
            .flex_wrap()
            .gap(12.0)
            .children(turn)
            .children(skip)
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
        self.when(&s.plan, s.next.filter(|_| live))
            .children(state.map(|state| self.text(state).role("status")))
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
                if s.running.is_some() {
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
