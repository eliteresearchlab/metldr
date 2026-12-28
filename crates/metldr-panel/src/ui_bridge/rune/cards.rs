//! The cards that ask the reader, one look for all of them: what is asked, who asks, the facts in
//! labelled rows, then the choices at the bottom right with the main one dark.
use super::preferences::{Palette, Typography};
use super::*;
use crate::model::{ActivityOutcome, ActivityPhase};

pub(super) fn title(typography: Typography, text: impl Into<String>) -> El {
    typography.text(text).font(typography.font(14.0, 500.0)).wrap()
}

/// A quieter line: who asks, how long it lasts, what happens next.
pub(super) fn note(p: &Palette, typography: Typography, text: impl Into<String>) -> El {
    typography.text(text).font(typography.font(12.0, 400.0)).color(p.ink_2).wrap()
}

/// How it stands, beside a lamp in `color`.
pub(super) fn state(p: &Palette, typography: Typography, color: ::rune::Color, text: impl Into<String>) -> El {
    row().w_full().gap(6.0).items_center().child(theme::led(color, p)).child(note(p, typography, text).shrink().min_w(0.0))
}

/// A row that opens what is under it: `head`, whose last part fills the row, then the chevron.
/// Rows highlight but never scale.
pub(super) fn fold(p: &Palette, key: impl Into<String>, label: &str, panel: Option<&str>, open: bool, head: impl IntoIterator<Item = El>, toggle: impl Fn(&mut State, bool) + 'static) -> El {
    let turn = if open { std::f32::consts::PI } else { 0.0 };
    let head = row()
        .key(key.into())
        .w_full()
        .min_h(44.0)
        .gap(6.5)
        .items_center()
        .children(head)
        .child(::rune::el::icon(&composer::CHEVRON, 11.0).color(p.ink_2).icon_rotation(turn))
        .label(label)
        .hover(p.hover)
        .press(p.hover_2);
    collapsible::trigger(head, panel, Default::default(), open, move |state: &mut State, open, _| toggle(state, open))
}

/// How a run stands: its word and the colour of its lamp.
pub(super) fn run_state(p: &Palette, status: crate::model::RunStatus) -> (&'static str, ::rune::Color) {
    use crate::model::RunStatus::*;
    match status {
        Complete => ("Done", p.green),
        Running | StopRequested => ("Running", p.orange),
        Cancelled => ("Stopped", p.ink_3),
        Failed => ("Failed", p.red),
        Interrupted => ("Interrupted", p.red),
    }
}

/// The same for one step of a run.
pub(super) fn step_state(p: &Palette, phase: ActivityPhase, outcome: Option<ActivityOutcome>) -> (&'static str, ::rune::Color) {
    match (phase, outcome) {
        (_, Some(ActivityOutcome::Declined)) => ("Declined", p.ink_3),
        (ActivityPhase::Failed, _) | (_, Some(ActivityOutcome::Failed)) => ("Failed", p.red),
        (ActivityPhase::Started, _) => ("Started", p.orange),
        (ActivityPhase::Completed, _) => ("Done", p.green),
    }
}

/// Facts the choice rests on, in a field of their own.
pub(super) fn facts(p: &Palette, rows: impl IntoIterator<Item = El>) -> El {
    col().w_full().padding(10.0).gap(6.0).radius(8.0).fill(p.field).children(rows)
}

/// One fact: its name in a narrow column, its value whole, broken anywhere if it must.
pub(super) fn fact(p: &Palette, typography: Typography, label: &str, value: impl Into<String>) -> El {
    row()
        .w_full()
        .gap(8.0)
        .child(note(p, typography, label).w(76.0))
        .child(typography.text(value).font(typography.font(12.5, 400.0)).wrap_anywhere().grow(1.0).shrink().min_w(0.0).selectable(true))
}

/// The choices, side by side at the end.
pub(super) fn choices(pills: impl IntoIterator<Item = El>) -> El {
    row().w_full().flex_wrap().justify_end().gap(6.0).children(pills)
}

/// A pill action: dark for the main choice, quiet with a hairline for the rest.
pub(super) fn pill(p: &Palette, typography: Typography, label: impl Into<String>, key: String, enabled: bool, primary: bool) -> El {
    let label = label.into();
    let (fill, ink) = if primary { (p.ink, p.page) } else { (p.field, p.ink) };
    let legend = typography.legend(label.as_str()).font(typography.font(12.5, 500.0)).color(ink).wrap();
    let pill = row().key(key).min_h(32.0).px(14.0).radius(16.0).center().fill(fill).child(legend);
    let pill = if primary { pill } else { pill.border(1.0, p.line) };
    pill.role("button").focusable(enabled).disabled(!enabled).opacity(if enabled { 1.0 } else { 0.5 }).label(label)
}

/// Elapsed time for press guards, independent of changes to the wall clock.
#[cfg(target_arch = "wasm32")]
pub(super) fn now_ms() -> f64 {
    web_sys::window().and_then(|window| window.performance()).map_or(0.0, |clock| clock.now())
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn now_ms() -> f64 {
    use std::{sync::OnceLock, time::Instant};
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1_000.0
}

/// The card whose main button is under the pointer, and since when.
#[derive(Clone, Default)]
pub(super) struct Shown(std::rc::Rc<std::cell::RefCell<(String, f64)>>);

impl Shown {
    /// How long a new card ignores its main button: the second half of a double click on the
    /// card before it must not press what took its place.
    const SETTLE_MS: f64 = 500.0;

    pub(super) fn draw(&self, card: String, now: f64) {
        let mut shown = self.0.borrow_mut();
        if shown.0 != card {
            *shown = (card, now);
        }
    }

    pub(super) fn settled(&self, now: f64) -> bool {
        now - self.0.borrow().1 >= Self::SETTLE_MS
    }

    /// Ignore a second press even if the first one has not yet changed the button.
    pub(super) fn press(&self, now: f64) -> bool {
        if !self.settled(now) {
            return false;
        }
        self.0.borrow_mut().1 = now;
        true
    }

    /// Whether an answer comes too soon to count. A no always counts.
    pub(super) fn early(&self, approve: bool) -> bool {
        approve && !self.settled(now_ms())
    }
}

/// One answer to pick: a check mark, then `text` and what it means.
pub(super) fn option(p: &Palette, typography: Typography, text: &str, about: &str, key: String, picked: bool, enabled: bool) -> El {
    let mark = row().size(16.0, 16.0).radius(5.0).center();
    let mark = if picked {
        mark.fill(p.ink).child(::rune::el::icon(&composer::CHECK, 11.0).color(p.page))
    } else {
        mark.border(1.5, p.ink_3)
    };
    let about = (!about.is_empty()).then(|| note(p, typography, about));
    let words = typography.text(text).color(if picked { p.ink } else { p.ink_2 }).wrap();
    row()
        .key(key)
        .w_full()
        .min_h(32.0)
        .px(6.0)
        .py(6.0)
        .gap(8.0)
        .radius(8.0)
        .hover(p.hover)
        .child(mark)
        .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(words).children(about))
        .role("button")
        .focusable(enabled)
        .disabled(!enabled)
        .opacity(if enabled { 1.0 } else { 0.5 })
}

/// Lets a press, or Enter from the browser, run `handler` once; a disabled control takes neither.
pub(super) fn press<S: 'static>(el: El, typography: Typography, enabled: bool, handler: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    if !enabled {
        return el;
    }
    el.native_activation().press(typography.press).press_scale(theme::PRESS_SCALE).on_press_tx(handler)
}

/// What the agent will do, in its words, and whether the reader lets it.
pub(super) fn plan<S: 'static>(
    plan: &crate::model::TaskPlanView,
    enabled: bool,
    shown: &Shown,
    p: &Palette,
    typography: Typography,
    decide: fn(&mut S, crate::model::TaskPlanView, bool, &mut Tx),
) -> El {
    use crate::model::PlanState;
    let steps = plan.intended_effects.iter().map(|effect| {
        let ring = row().size(12.0, 12.0).radius(6.0).border(1.5, p.ink_3);
        let line = typography.text(effect).wrap().shrink().min_w(0.0);
        row().w_full().gap(8.0).child(col().pt(3.5).child(ring)).child(line).role("listitem")
    });
    let card = theme::card(p)
        .key(format!("task-plan:{}", plan.run.as_str()))
        .role("group")
        .label("Task plan")
        .child(note(p, typography, format!("Plan by {}", plan.proposer)))
        .child(title(typography, &plan.goal))
        .child(col().w_full().py(4.0).gap(8.0).role("list").children(steps))
        .child(note(p, typography, format!("Scope: {}", plan.scope)));
    match plan.state {
        PlanState::Approved => card.child(state(p, typography, p.green, "Approved")),
        PlanState::Declined => card.child(state(p, typography, p.ink_3, "Declined")),
        PlanState::Proposed => card.child(choices([(true, "Approve"), (false, "Decline")].map(|(approve, label)| {
            let (shown, asked) = (shown.clone(), plan.clone());
            let answer = move |state: &mut S, tx: &mut Tx| {
                if !shown.early(approve) {
                    decide(state, asked.clone(), approve, tx);
                }
            };
            let pill = pill(p, typography, label, plan_key(plan, approve), enabled, approve);
            press(pill, typography, enabled, answer.clone()).on_key(move |state: &mut S, key, tx| {
                if key.key != ::rune::Key::Enter {
                    return false;
                }
                if !tx.key_repeat() {
                    answer(state, tx);
                }
                true
            })
        }))),
    }
}

/// A page action: what it does and where, then its choices while it waits, or how it ended.
pub(super) fn action<S: 'static>(
    row: &browser_actions::UiBrowserAction,
    shown: &Shown,
    p: &Palette,
    typography: Typography,
    decide: fn(&mut S, browser_actions::DecisionKey, &mut Tx),
) -> El {
    let (action, display) = (&row.action, &row.display);
    let pending = action.phase == crate::model::BrowserActionPhase::Pending;
    let place = !display.details.iter().any(|detail| matches!(detail.part, "source" | "destination"));
    let rows = place.then(|| fact(p, typography, "Page", &action.url));
    let rows = rows.into_iter().chain(display.details.iter().map(|detail| fact(p, typography, detail.label, &detail.value)));
    let mut card = theme::card(p)
        .key(format!("browser-action:{}", action.id.as_str()))
        .child(title(typography, display.title))
        .child(facts(p, rows));
    if !pending || action.reason.is_some() {
        let settled = action.phase == crate::model::BrowserActionPhase::Settled;
        let lamp = if !settled { p.orange } else if display.receipt { p.green } else { p.red };
        card = card.child(state(p, typography, lamp, &display.status));
    }
    if !pending {
        return card;
    }
    if row.decline && !row.approve {
        card = card.child(note(p, typography, "Approval needs access to the original page. You can still decline this action."));
    }
    card.child(choices([(true, row.approve, "Approve"), (false, row.decline, "Decline")].map(|(approve, enabled, label)| {
        let decision = browser_actions::DecisionKey { id: action.id.clone(), revision: action.revision, approve };
        let mut target = action.url.clone();
        for detail in display.details.iter().filter(|detail| detail.part == "frame") {
            target.push_str(", frame ");
            target.push_str(&detail.value);
        }
        let pill = pill(p, typography, label, decision.element_key(), enabled, approve).label(format!("{label} browser action at {target}"));
        let shown = shown.clone();
        press(pill, typography, enabled, move |state: &mut S, tx| {
            if !shown.early(approve) {
                decide(state, decision.clone(), tx);
            }
        })
    })))
}
