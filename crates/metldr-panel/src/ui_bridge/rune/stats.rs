//! The Stats screen: what metldr did for the reader over a period, from the extension's local
//! records. It reads once when opened or when the period changes, never on a timer.

use super::*;
use crate::pins::files::project as destination;
use ::rune::{El, col, row};
use metldr_core::stats::{DAYS_KEPT, Export, Summary, civil, day_number, iso, range_days};
use serde_json::json;
use std::cell::Cell;

const PERIODS: [(u32, &str, &str); 6] = [
    (1, "Today", "Today"), (7, "7 days", "7d"), (30, "30 days", "30d"), (90, "90 days", "90d"),
    (DAYS_KEPT, "All time", "All"), (0, "Custom dates", "Custom"),
];
const CHART_HEIGHT: f32 = 104.0;
/// More bars than this become weeks, so each stays wide enough to read and point at.
const MOST_BARS: usize = 90;

/// What the chart and the facts under it are about.
#[derive(Clone, Copy, Default, PartialEq)]
enum Metric { #[default] Activity, Tokens, Cost }

struct Dates {
    from: TextEdit,
    to: TextEdit,
    submitted: Option<(String, String)>,
    error: Option<&'static str>,
}

fn utc_today() -> i64 {
    crate::schedule::now().div_euclid(86_400_000)
}

#[derive(Clone, Copy, PartialEq)]
enum Format { Csv, Json }

type SaveOutcome = Result<Option<String>, &'static str>;
type Receipt = RefCell<Option<SaveOutcome>>;

async fn current_export(inbox: &std::rc::Weak<Receipt>, consent: &Cell<u64>, epoch: u64) -> Result<(), &'static str> {
    if !store::accepted().await || consent.get() != epoch {
        return Err("Data access changed. Reopen the panel.");
    }
    if inbox.strong_count() == 0 {
        return Err("The selected period changed. Export it again.");
    }
    Ok(())
}

struct ChatSetting {
    chat: Rc<pins::Chat>,
    included: Option<bool>,
    pending: bool,
    inbox: Rc<Cell<Option<Option<bool>>>>,
}

impl ChatSetting {
    fn request(&mut self, action: &'static str, wake: Option<::rune::Waker>) {
        let chat = self.chat.clone();
        let inbox = Rc::downgrade(&self.inbox);
        self.pending = true;
        spawn_local(async move {
            let result = gateway::locked(async move {
                let owner = chat.owner(action == "exclude").await?;
                let id = super::super::stats_id(&owner);
                let message = json!({"type":"STATS_CHAT","chat":id,"action":action});
                let reply = gateway::ask_extension(&message).await.ok_or(JsValue::NULL)?;
                if reply["ok"] != true { return Err(JsValue::NULL); }
                let excluded = reply["excluded"].as_bool().ok_or(JsValue::NULL)?;
                Ok(!excluded)
            }).await;
            if let Some(inbox) = inbox.upgrade() {
                inbox.set(Some(result.ok()));
                if let Some(wake) = wake { wake(); }
            }
        });
    }

    fn control(&self, state: &State, enabled: bool) -> El {
        let known = self.included.is_some();
        if !known && !self.pending {
            return rows::status(state, "Couldn’t check this chat. Reopen Stats to retry.", true);
        }
        // The row keeps its place while the answer is on its way, so nothing below it moves.
        let (on, enabled) = (self.included.unwrap_or(true), enabled && known);
        let hint = "When off, Stats hides this chat and skips new replies. Older combined totals stay.";
        let toggle = rows::switch(state, "stats-chat", "Include this chat", on, enabled, |s, include, _| {
            if let Some(setting) = &mut s.stats.chat {
                setting.request(if include { "include" } else { "exclude" }, s.stats.wake.clone());
                s.stats.invalidate_export();
            }
        }).description(hint).busy(!known);
        col().w_full().pb(d::EDGE).child(toggle).child(rows::hint(state, hint))
    }
}

pub(super) fn sync_chat(state: &mut State, visible: bool) -> bool {
    if !visible {
        state.stats.chat = None;
        return false;
    }
    if state.stats.chat.as_ref().is_some_and(|setting| setting.chat.current(state)) {
        return false;
    }
    let changed = state.stats.chat.take().is_some();
    if changed { state.stats.load(); }
    let Some(chat) = pins::Chat::selected(state) else { return changed };
    let mut setting = ChatSetting {
        chat: Rc::new(chat), included: None, pending: false, inbox: Rc::default(),
    };
    setting.request("status", state.stats.wake.clone());
    state.stats.chat = Some(setting);
    true
}

pub(super) struct Stats {
    chat: Option<ChatSetting>,
    reset: Reset,
    reset_inbox: Rc<RefCell<Option<Reset>>>,
    dates: Option<Box<Dates>>,
    days: u32,
    metric: Metric,
    /// The bar under the pointer.
    at: Option<usize>,
    summary: Option<Summary>,
    inbox: Rc<RefCell<Option<Summary>>>,
    save_inbox: Rc<Receipt>,
    pub(super) consent: Rc<Cell<u64>>,
    verify: bool,
    saving: Option<Format>,
    export_status: Option<(bool, String)>,
    wake: Option<::rune::Waker>,
}

impl Default for Stats {
    fn default() -> Self {
        Self {
            chat: None,
            reset: Reset::Idle,
            reset_inbox: Rc::default(),
            dates: None,
            days: 30,
            metric: Metric::default(),
            at: None,
            summary: None,
            inbox: Rc::default(),
            save_inbox: Rc::default(),
            consent: Rc::default(),
            verify: false,
            saving: None,
            export_status: None,
            wake: None,
        }
    }
}

impl Stats {
    pub(super) fn setup(&mut self, wake: ::rune::Waker) {
        self.wake = Some(wake);
    }

    /// Reads the summary for the current period.
    pub(super) fn load(&mut self) {
        // Reopening Stats must not submit a draft.
        if self.dates.as_deref().is_none_or(Dates::applied) {
            self.apply();
        }
    }

    fn apply(&mut self) {
        // Retire the previous request before it can overwrite a newer period.
        if Rc::weak_count(&self.inbox) != 0 {
            self.inbox = Rc::default();
        }
        self.inbox.borrow_mut().take();
        self.at = None;
        self.invalidate_export();
        let request = if let Some(dates) = self.dates.as_mut() {
            let from = dates.from.text.trim();
            let to = dates.to.text.trim();
            dates.submitted = Some((from.into(), to.into()));
            match range_days(from, to, utc_today()) {
                Err(error) => {
                    dates.error = Some(error);
                    return;
                }
                Ok(days) => self.days = days,
            }
            dates.error = None;
            json!({"type": "STATS_SUMMARY", "from": from, "to": to})
        } else {
            json!({"type": "STATS_SUMMARY", "days": self.days})
        };
        let (inbox, wake, days) = (Rc::downgrade(&self.inbox), self.wake.clone(), self.days);
        spawn_local(async move {
            let reply = gateway::ask_extension(&request).await;
            let Some(inbox) = inbox.upgrade() else { return };
            let summary = reply
                .and_then(|r| serde_json::from_value::<Summary>(r).ok())
                .filter(|s| s.days == days)
                .unwrap_or_default();
            *inbox.borrow_mut() = Some(summary);
            if let Some(wake) = &wake {
                wake();
            }
        });
    }

    pub(super) fn invalidate_export(&mut self) {
        if self.saving.take().is_some() {
            self.save_inbox = Rc::default();
        }
        self.export_status = None;
    }

    pub(super) fn poll(&mut self, visible: bool, tx: &mut Tx) -> bool {
        let outcome = self.reset_inbox.borrow_mut().take();
        let mut updated = outcome.is_some();
        if let Some(setting) = &mut self.chat
            && let Some(included) = setting.inbox.take()
        {
            let changed = setting.included.is_some();
            setting.included = included;
            setting.pending = false;
            updated = true;
            if changed && self.dates.as_deref().is_none_or(Dates::applied) {
                self.apply();
            }
        }
        if let Some(next) = outcome {
            self.reset = next;
            self.inbox = Rc::default();
            self.load();
            if visible && matches!(self.reset, Reset::Undo { .. }) {
                tx.focus("stats-undo");
            }
        }
        if !visible && matches!(self.reset, Reset::Confirm) {
            self.reset = Reset::Idle;
        }
        if let Reset::Undo { until, .. } = &self.reset {
            let left = until.saturating_sub(crate::schedule::now());
            if left > 0 {
                if updated {
                    tx.wake_after(std::time::Duration::from_millis(left as u64 + 16));
                }
            } else {
                self.reset = Reset::Idle;
                updated = true;
            }
        }
        if !visible || self.dates.as_deref().is_some_and(|d| !d.applied()) {
            self.invalidate_export();
        }
        let next = self.inbox.borrow_mut().take();
        let changed = updated || next.is_some();
        if next.is_some() {
            self.summary = next;
        }
        let Some(outcome) = self.save_inbox.borrow_mut().take() else { return changed };
        self.saving = None;
        self.export_status = match outcome {
            Ok(Some(message)) => Some((false, message)),
            Ok(None) => None,
            Err(error) => Some((true, error.into())),
        };
        true
    }

    fn export(&mut self, format: Format) {
        if !self.ready() || self.dates.as_deref().is_some_and(|d| !d.applied()) {
            return;
        }
        self.export_status = None;
        if let Err(error) = self.start_export(format) {
            self.export_status = Some((true, error.into()));
        }
    }

    fn start_export(&mut self, format: Format) -> Result<(), &'static str> {
        const BUILD: &str = "Could not build the export. Reopen Stats and try again.";
        let summary = self.summary.as_ref().filter(|s| s.days > 0).ok_or(BUILD)?;
        let end = day_number(&summary.through).ok_or(BUILD)?;
        let start = iso(end + 1 - i64::from(summary.days));
        let export = Export::new(&start, &summary.through, self.dates.is_some(), summary);
        let (ext, mime, body) = match format {
            Format::Csv => ("csv", "text/csv", export.csv()),
            Format::Json => ("json", "application/json", export.json().map_err(|_| BUILD)?),
        };
        let name = export.filename(ext);
        let blob = activities::text_blob(mime, &body).map_err(|_| BUILD)?;
        // The picker needs the original click. Recheck consent and the period before writing.
        let picker = self.verify.then(|| destination::choose(&name)).transpose()?;
        let inbox = Rc::downgrade(&self.save_inbox);
        let consent = self.consent.clone();
        let epoch = consent.get();
        let wake = self.wake.clone();
        self.saving = Some(format);
        spawn_local(async move {
            let outcome = if let Some(picker) = picker {
                destination::save(picker, &blob, || current_export(&inbox, &consent, epoch)).await
                    .map(|saved| saved.map(|file| format!("Saved and verified {file}")))
            } else {
                current_export(&inbox, &consent, epoch).await.and_then(|()| {
                    activities::download_blob(&name, &blob)
                        .map(|()| Some(format!("Started download {name}")))
                        .map_err(|_| "Could not start the download.")
                })
            };
            let Some(inbox) = inbox.upgrade() else { return };
            *inbox.borrow_mut() = Some(outcome);
            if let Some(wake) = wake { wake(); }
        });
        Ok(())
    }

    fn period(&mut self, days: u32) {
        if days == 0 {
            if self.dates.is_none() {
                let now = utc_today();
                self.invalidate_export();
                self.dates = Some(Box::new(Dates {
                    from: TextEdit::new(&iso(now + 1 - i64::from(self.days))),
                    to: TextEdit::new(&iso(now)),
                    submitted: None,
                    error: None,
                }));
            }
        } else if self.dates.take().is_some() || self.days != days {
            self.days = days;
            self.load();
        }
    }

    fn selected(&self) -> u32 {
        if self.dates.is_some() { 0 } else { self.days }
    }

    pub(super) fn selected_key(&self) -> String {
        format!("stats-period-{}", self.selected())
    }

    pub(super) fn view(&self, state: &State) -> El {
        let mut out = col().w_full().gap(d::GROUP).child(self.report(state));
        // Everything below the report arrives with it, so Reset is never where another control lands.
        if self.summary.is_none() { return out; }
        if self.summary.as_ref().is_some_and(|s| s.days > 0 && !blank(s)) && self.dates.as_deref().is_none_or(Dates::applied) {
            out = out.child(self.keep(state));
        }
        out.child(rows::list(state, [self.reset_controls(state)]))
            .child(rows::hint(state, format!("Only in this browser. Daily totals stay for {DAYS_KEPT} days and hourly activity for 48 hours. Days start at midnight UTC.")))
    }

    fn periods(&self, state: &State) -> El {
        let (p, t) = (state.preferences.palette(), state.preferences.typography());
        let radius = if p.crafted() { p.action_radius() } else { theme::chat::ROW };
        let selected = self.selected();
        let choices = PERIODS.map(|(days, label, short)| {
            let checked = selected == days;
            let words = t.legend(short).font(d::segment(t)).color(if checked { p.ink } else { p.ink_2 });
            let el = row().key(format!("stats-period-{days}")).label(label).center()
                .grow(1.0).px(d::HINT).min_h(d::TARGET).radius(radius).child(words);
            let el = if checked { el.fill(p.surface).border(d::RULE, p.line_strong) } else { el.hover(p.hover) };
            metldr_ui::choice::radio(el, false, checked, move |state: &mut State, _| state.stats.period(days)).press(p.press)
        });
        let group = metldr_ui::choice::GroupProps { axis: ::rune::FocusAxis::Horizontal, ..Default::default() };
        let track = row().key("stats-period").w_full().padding(d::FOCUS).radius(radius + d::FOCUS).fill(p.field);
        metldr_ui::choice::radio_group(track, "Period", group).children(choices)
    }

    fn report(&self, state: &State) -> El {
        let mut out = col().w_full().gap(d::INSET).child(self.periods(state));
        if let Some(dates) = self.dates.as_deref() {
            out = out.child(dates.form(state));
            if !dates.applied() { return out; }
        }
        let Some(s) = &self.summary else {
            return out.child(rows::status(state, "Loading stats…", false).key("stats-status"));
        };
        if s.days == 0 {
            return out.child(rows::status(state, "Couldn’t load stats. Reopen Stats to try again.", true));
        }
        if blank(s) {
            let t = state.preferences.typography();
            let empty = col().w_full().gap(d::HINT).py(d::INSET).role("status")
                .child(t.text("Nothing in this period yet").font(d::action(t)).wrap())
                .child(rows::hint(state, "Ask about a page, summarize one or look up a word, and it shows up here."));
            return out.child(rows::card(state, empty));
        }
        let (p, t) = (state.preferences.palette(), state.preferences.typography());
        let points = |list: &[(String, f64)]| list.iter()
            .map(|(name, n)| chart::Point { label: name.clone(), value: *n, shown: count(*n) }).collect::<Vec<_>>();
        let ranked = [("Replies by model", &s.models), ("Summaries by site", &s.top_domains)].into_iter()
            .filter(|(_, list)| !list.is_empty())
            .map(|(title, list)| {
                let bars = chart::bars(&points(list), t, p).py(d::EDGE);
                rows::group(state, title, 2, rows::card(state, bars)).w(0.0).min_w(d::FACT).grow(1.0)
            });
        out.child(self.lead(state, s)).child(row().w_full().gap(d::GROUP).pt(d::EDGE).flex_wrap().children(ranked))
    }

    /// The three totals, the chosen one drawn over the period, and what it is made of.
    fn lead(&self, state: &State, s: &Summary) -> El {
        let (p, t) = (state.preferences.palette(), state.preferences.typography());
        let panel = "stats-panel";
        let totals = [
            (Metric::Activity, "Activity", count(s.per_day.iter().sum())),
            (Metric::Tokens, if s.tokens_partial { "Tokens, partial" } else { "Tokens" },
                if s.unknown_tokens() { "Unknown".into() } else { count(s.tokens_input + s.tokens_output) }),
            (Metric::Cost, if s.cost_partial { "Cost, partial" } else { "Est. cost" }, cost(s)),
        ];
        let name = totals.iter().find(|x| x.0 == self.metric).map_or("", |x| x.1);
        let tabs = totals.map(|(metric, label, value)| {
            let on = self.metric == metric;
            let mark = ::rune::el().w_full().h(d::FOCUS).fill(if on { p.accent } else { p.line });
            let words = col().w_full().px(d::EDGE).pt(d::EDGE).pb(d::PAD).gap(d::FOCUS)
                .child(t.legend(label).font(d::hint(t)).color(p.ink_2).single_line().truncate().a11y_hidden())
                .child(t.legend(value.as_str()).font(d::total(t)).color(if on { p.ink } else { p.ink_2 }).single_line().a11y_hidden());
            let el = col().key(format!("stats-metric-{label}")).label(format!("{label}, {value}"))
                .w(0.0).grow(1.0).min_h(d::LIST_ROW).justify_between().child(words).child(mark)
                .hover(p.hover).press(p.press);
            metldr_ui::tabs::tab(el, on, false, Some(panel), move |s: &mut State, _| {
                s.sound(Cue::Tick);
                s.stats.metric = metric;
                s.stats.at = None;
            })
        });
        let tabs = metldr_ui::tabs::list(row().w_full(), "Total", Default::default()).children(tabs);
        let body = col().key(panel).w_full().gap(d::INSET).px(d::EDGE).py(d::INSET)
            .children(self.chart(state, s)).child(facts(state, self.metric, s));
        rows::surface(state).clip_rounded(if p.crafted() { d::RADIUS } else { theme::chat::MENU }).child(tabs).child(metldr_ui::tabs::panel(body, name))
    }

    fn chart(&self, state: &State, s: &Summary) -> Option<El> {
        let (p, t) = (state.preferences.palette(), state.preferences.typography());
        let hourly = s.days == 1;
        let values = match self.metric {
            Metric::Activity if hourly => &s.per_hour,
            Metric::Activity => &s.per_day,
            Metric::Tokens => &s.tokens_per_day,
            Metric::Cost => &s.cost_per_day,
        };
        // Only activity has hours, and one bar is no chart.
        if values.len() < 2 || values.iter().all(|&n| n <= 0.0) { return None; }
        // All time starts at the first recorded day, not at 400 days ago.
        let idle = if s.days == DAYS_KEPT { s.per_day.iter().take_while(|&&n| n <= 0.0).count().min(values.len() - 7) } else { 0 };
        let values = &values[idle..];
        let size = if values.len() > MOST_BARS { 7 } else { 1 };
        // Weeks end today, so only the oldest can be short.
        let short = values.len() % size;
        let (head, rest) = values.split_at(short);
        let bars: Vec<f64> = (!head.is_empty()).then_some(head).into_iter().chain(rest.chunks(size))
            .map(|part| part.iter().sum::<f64>() / part.len() as f64).collect();
        let last = day_number(&s.through)?;
        let first = last + 1 - values.len() as i64;
        let name = |i: usize| match (hourly, size) {
            (true, _) => format!("{i:02}:00"),
            (_, 1) => short_day(first + i as i64),
            _ => format!("Week of {}", short_day((last + 1 - 7 * (bars.len() - i) as i64).max(first))),
        };
        let shown = |n: f64| match self.metric {
            Metric::Activity => format!("{} {}", count(n), if n == 1.0 { "action" } else { "actions" }),
            Metric::Tokens => format!("{} tokens", count(n)),
            Metric::Cost => crate::run_display::usd(n),
        };
        let say = |i: usize| format!("{}, {}{}", name(i), shown(bars[i]), if size > 1 { " a day" } else { "" });
        let top = (0..bars.len()).max_by(|&a, &b| bars[a].total_cmp(&bars[b]))?;
        let most = bars[top];
        let missing = if hourly && s.hourly_partial() { ". Some actions have no hour" } else { "" };
        let peak = format!("Most: {}{missing}", say(top));
        let caption = self.at.filter(|&i| i < bars.len()).map_or_else(|| peak.clone(), say);
        let gap = if bars.len() > 31 { d::RULE } else { d::FOCUS };
        let plot = row().key("stats-chart").w_full().items_end().role("img").label(format!("Chart. {peak}"))
            .children(bars.iter().enumerate().map(|(i, &n)| {
                let bar = ::rune::el().w_full().radius(d::FOCUS)
                    .h(if n > 0.0 { ((n / most) as f32 * CHART_HEIGHT).max(d::FOCUS) } else { d::RULE })
                    .fill(if self.at == Some(i) { p.ink } else if n > 0.0 { p.accent } else { p.line_strong });
                // The whole column answers the pointer, gaps included.
                col().w(0.0).grow(1.0).h(CHART_HEIGHT).px(gap / 2.0).justify_end().child(bar).a11y_hidden()
                    .on_hover_change(move |s: &mut State, inside, _| {
                        if inside { s.stats.at = Some(i); } else if s.stats.at == Some(i) { s.stats.at = None; }
                    })
            }));
        let end = |text: String| t.legend(text).font(d::hint(t)).color(p.ink_2);
        let ends = row().w_full().justify_between().a11y_hidden()
            .child(end(if hourly { name(0) } else { short_day(first) }))
            .child(end(if hourly { name(23) } else if last == utc_today() { "Today".into() } else { short_day(last) }));
        Some(col().w_full().gap(d::HINT)
            .child(t.legend(caption).font(d::hint(t)).color(p.ink_2).single_line().truncate().a11y_hidden())
            .child(plot).child(ends))
    }

    /// What the reader can do with these numbers: leave this chat out, or take a copy.
    fn keep(&self, state: &State) -> El {
        let ready = self.ready() && !matches!(self.reset, Reset::Pending | Reset::Confirm);
        let button = |format, key: &str| {
            let label = match (format, self.verify) {
                (Format::Csv, false) => "Download CSV",
                (Format::Csv, true) => "Save CSV",
                (Format::Json, false) => "Download JSON",
                (Format::Json, true) => "Save JSON",
            };
            rows::pending(rows::command(state, key, label, &glyphs::DOWNLOAD, ready,
                move |s, _| s.stats.export(format)), self.saving == Some(format))
        };
        let verify = rows::switch(state, "stats-verify", "Save and verify", self.verify, ready, |s, on, _| {
            s.stats.verify = on;
            s.stats.export_status = None;
        });
        let mut export = col().w_full().gap(d::HINT).child(rows::list(state,
            [button(Format::Csv, "stats-csv"), button(Format::Json, "stats-json"), verify]));
        if self.verify {
            export = export.child(rows::hint(state, "Choose a new file. metldr reads it back to check the contents."));
        }
        if let Some((error, message)) = &self.export_status {
            export = export.child(rows::status(state, message.as_str(), *error));
        }
        let chat = self.chat.as_ref().map(|chat| rows::group(state, "This chat", 2, rows::list(state, [chat.control(state, ready)])));
        col().w_full().gap(d::GROUP).children(chat).child(rows::group(state, "Export this period", 2, export))
    }
}

#[derive(Default)]
enum Reset {
    #[default]
    Idle,
    Confirm,
    Pending,
    Undo { id: String, until: i64 },
    Notice(String, bool),
}

impl Stats {
    fn change(&mut self) {
        thread_local! {
            static PANEL_ID: Option<String> = identity().ok();
        }
        let mut request = match &self.reset {
            Reset::Confirm => json!({"type": "STATS_RESET"}),
            Reset::Undo { id, .. } => json!({"type": "STATS_UNDO", "undoId": id}),
            _ => return,
        };
        PANEL_ID.with(|id| request["panelId"] = json!(id));
        self.invalidate_export();
        self.reset = Reset::Pending;
        let inbox = Rc::downgrade(&self.reset_inbox);
        let wake = self.wake.clone();
        spawn_local(async move {
            let reply = gateway::ask_extension(&request).await.unwrap_or_default();
            let Some(inbox) = inbox.upgrade() else { return };
            let next = if reply["ok"] != true {
                let error = reply["error"].as_str().unwrap_or("Couldn’t confirm the change. Check Stats again.");
                Reset::Notice(error.into(), true)
            } else if let (Some(id), Some(until)) = (reply["undoId"].as_str(), reply["until"].as_f64()) {
                Reset::Undo { id: id.into(), until: until as i64 }
            } else if reply["removed"] == 0 {
                Reset::Notice("There were no stats to reset.".into(), false)
            } else {
                Reset::Notice("Stats restored.".into(), false)
            };
            *inbox.borrow_mut() = Some(next);
            if let Some(wake) = wake { wake(); }
        });
    }

    fn ready(&self) -> bool {
        self.saving.is_none() && !self.chat.as_ref().is_some_and(|s| s.pending)
            && Rc::weak_count(&self.inbox) == 0 && self.inbox.borrow().is_none()
    }

    fn reset_controls(&self, s: &State) -> El {
        let ready = self.ready();
        let reset = rows::danger(s, "stats-reset", "Reset stats", ready, |s, tx| {
            s.stats.reset = Reset::Confirm;
            tx.focus("stats-cancel");
        });
        let section = col().w_full().gap(d::HINT).pt(d::EDGE);
        match &self.reset {
            Reset::Idle => reset,
            Reset::Confirm => {
                let cancel = rows::action(s, "stats-cancel", "Cancel", false, true, Cue::Press, |s, tx| {
                    s.stats.reset = Reset::Idle;
                    tx.focus("stats-reset");
                });
                let accept = rows::danger(s, "stats-clear", "Reset all stats", ready, |s, _| s.stats.change());
                section.child(rows::hint(s, "Clear every date in this browser? Chats and exported files stay. You can undo for 30 seconds while this panel stays open."))
                    .child(rows::actions(cancel, accept))
            }
            Reset::Pending => rows::status(s, "Updating stats…", false).busy(true),
            Reset::Undo { .. } => {
                let undo = rows::action(s, "stats-undo", "Undo reset", false, ready, Cue::Press, |s, _| s.stats.change());
                rows::actions(rows::status(s, "Stats reset.", false), undo)
            }
            Reset::Notice(message, error) => section.child(rows::status(s, message.as_str(), *error)).child(reset),
        }
    }
}

impl Dates {
    fn applied(&self) -> bool {
        self.error.is_none() && self.unchanged()
    }

    fn unchanged(&self) -> bool {
        self.submitted.as_ref().is_some_and(|(from, to)| {
            self.from.text.trim() == from && self.to.text.trim() == to
        })
    }

    fn submit(s: &mut State, _: &mut Tx) {
        s.stats.apply();
    }

    fn form(&self, s: &State) -> El {
        let field = |key: &'static str, label: &str, value: &TextEdit, get: fn(&mut Dates) -> &mut TextEdit| {
            let error = self.error.filter(|_| {
                let from = self.from.text.trim();
                self.unchanged() && (key == "stats-from") == range_days(from, from, utc_today()).is_err()
            });
            let input = rows::input(s, key, value, d::TARGET, move |s| {
                get(s.stats.dates.as_deref_mut().unwrap())
            }).on_submit(Self::submit)
                .description(error.unwrap_or("YYYY-MM-DD, UTC"))
                .placeholder("YYYY-MM-DD", s.preferences.palette().ink_2);
            rows::field(s, label, input, d::TARGET, None, error)
                .w(0.0).min_w(d::TARGET * 3.0).grow(1.0)
        };
        let fields = row().w_full().gap(d::GAP).flex_wrap()
            .child(field("stats-from", "From", &self.from, |dates| &mut dates.from))
            .child(field("stats-to", "To", &self.to, |dates| &mut dates.to));
        let apply = rows::action(s, "stats-apply", "Apply", true, true, Cue::Press, Self::submit);
        let footer = row().w_full().items_center().gap(d::GAP)
            .child(rows::hint(s, "YYYY-MM-DD · UTC").grow(1.0)).child(apply);
        col().w_full().gap(d::GAP).child(fields).child(footer)
    }
}

fn blank(s: &Summary) -> bool {
    s.per_day.iter().all(|&n| n <= 0.0) && s.models.is_empty() && s.tokens_input + s.tokens_output <= 0.0
}

fn cost(s: &Summary) -> String {
    match s.cost_usd {
        Some(amount) if amount > 0.0 || !s.cost_partial => crate::run_display::usd(amount),
        None if !s.cost_partial && s.models.is_empty() => crate::run_display::usd(0.0),
        _ => "Unpriced".into(),
    }
}

/// `3 Dec`, with the year when it is not this one.
fn short_day(day: i64) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (year, month, day) = civil(day);
    let month = MONTHS[month as usize - 1];
    if year == civil(utc_today()).0 { format!("{day} {month}") } else { format!("{day} {month} {year}") }
}

/// What the chosen total is made of. A zero that says nothing is left out; an unknown is named.
fn facts(state: &State, metric: Metric, s: &Summary) -> El {
    let (p, t) = (state.preferences.palette(), state.preferences.typography());
    let mut note = None;
    let items: Vec<(&str, String)> = match metric {
        Metric::Activity => {
            let counts = [
                ("Chat messages", s.chat_messages), ("Summaries", s.summaries), ("Words looked up", s.lookups),
                ("Pages read", s.pages), ("PDFs read", s.pdfs), ("Emails read", s.emails), ("Words read", s.words_read),
            ];
            let mut items: Vec<_> = counts.into_iter().filter(|x| x.1 > 0.0).map(|(name, n)| (name, count(n))).collect();
            if s.time_saved_seconds >= 60.0 { items.push(("Reading time saved", estimate(s.time_saved_seconds))); }
            items.extend(s.avg_response_ms.map(|ms| ("Average answer", duration(ms))));
            items.extend(s.fastest_response_ms.map(|ms| ("Fastest answer", duration(ms))));
            if s.current_streak > 0 { items.push(("Days in a row", s.current_streak.to_string())); }
            if s.longest_streak > s.current_streak { items.push(("Most days in a row", s.longest_streak.to_string())); }
            items
        }
        Metric::Tokens => {
            let value = |n: Option<f64>, partial| match n {
                None => "Unknown".into(),
                Some(n) if partial => format!("{} (partial)", count(n)),
                Some(n) => count(n),
            };
            let hit = match s.cache_hit_percent {
                Some(n) if n > 0.0 && n < 0.1 => "<0.1%".into(),
                Some(n) => format!("{n:.1}%"),
                None => "Unknown".into(),
            };
            if s.tokens_partial { note = Some("Some replies did not report their tokens."); }
            let known = !s.unknown_tokens();
            vec![
                ("Input", value(known.then_some(s.tokens_input), s.tokens_partial)),
                ("Output", value(known.then_some(s.tokens_output), s.tokens_partial)),
                ("Cached input", value(s.tokens_cached, s.cached_partial)),
                ("Uncached input", value(s.tokens_uncached, false)),
                ("Cache hit", hit),
                ("Cache writes", value(s.tokens_written, s.written_partial)),
                ("Reasoning", value(s.tokens_reasoning, s.reasoning_partial)),
            ]
        }
        Metric::Cost => {
            note = Some(if s.cost_partial { "Some replies have no known price, so the real cost can be higher. Your provider’s bill is the exact figure." }
                else { "From each model’s listed price. Local models cost nothing. Your provider’s bill is the exact figure." });
            let answers = s.chat_messages / 2.0 + s.summaries;
            let busy = s.cost_per_day.iter().filter(|&&n| n > 0.0).count();
            match s.cost_usd.filter(|&n| n > 0.0 && !s.cost_partial && answers >= 1.0) {
                Some(total) => vec![
                    ("Average per answer", small_usd(total / answers)),
                    ("Average per paid day", crate::run_display::usd(total / busy.max(1) as f64)),
                ],
                None => Vec::new(),
            }
        }
    };
    let odd = items.len() % 2 == 1;
    let line = |name: &str, value: &str| row().w(0.0).min_w(d::FACT).grow(1.0).min_h(d::FOOT)
        .items_center().justify_between().gap(d::GAP).label(format!("{name}: {value}"))
        .child(t.legend(name).w(0.0).grow(1.0).font(d::label(t)).color(p.ink_2).wrap().a11y_hidden())
        .child(t.legend(value).font(d::number(t)).a11y_hidden());
    // Two columns where they fit; an empty last cell keeps an odd one in its column.
    let list = row().w_full().gaps(0.0, d::GROUP).flex_wrap()
        .children(items.iter().map(|(name, value)| line(name, value)))
        .children(odd.then(|| ::rune::el().w(0.0).min_w(d::FACT).grow(1.0)));
    col().w_full().gap(d::HINT).child(list).children(note.map(|text| rows::hint(state, text)))
}

/// A count as people read it: 980, 1.25K, 12.5M, 125B.
fn count(n: f64) -> String {
    crate::run_display::tokens(n.max(0.0).round() as u64)
}

/// An estimate, no finer than it can be: about 36 min, about 14 h.
fn estimate(seconds: f64) -> String {
    let minutes = (seconds / 60.0).round();
    if minutes < 60.0 { format!("about {minutes} min") } else { format!("about {} h", (minutes / 60.0).round()) }
}

/// One answer often costs less than a cent, so this keeps two significant digits.
fn small_usd(value: f64) -> String {
    if !(1e-6..0.01).contains(&value) { return crate::run_display::usd(value); }
    let places = (1.0 - value.log10().floor()) as usize;
    format!("${value:.places$}")
}

/// A duration as people read it: 850 ms, 4.2 s, 3 min 12 s, 1 h 05 min.
fn duration(ms: f64) -> String {
    let ms = ms.max(0.0);
    if ms < 1000.0 {
        return format!("{} ms", ms.round());
    }
    let s = ms / 1000.0;
    if s < 60.0 {
        return format!("{s:.1} s");
    }
    let s = s.round() as u64;
    if s < 3600 {
        return format!("{} min {} s", s / 60, s % 60);
    }
    format!("{} h {:02} min", s / 3600, s % 3600 / 60)
}

#[cfg(test)]
mod checks {
    use super::*;

    #[test]
    fn numbers_read_as_people_read_them() {
        assert_eq!(
            [
                count(980.0),
                count(1250.0),
                count(12_500_000.0),
                count(125e9)
            ],
            ["980", "1.25K", "12.5M", "125B"]
        );
        assert_eq!(count(2000.0), "2K");
        assert_eq!([estimate(2184.0), estimate(51_180.0)], ["about 36 min", "about 14 h"]);
        assert_eq!([small_usd(0.00137), small_usd(0.25), small_usd(0.0)], ["$0.0014", "$0.25", "$0.00"]);
        assert_eq!(
            [
                duration(850.0),
                duration(4200.0),
                duration(192_000.0),
                duration(3_900_000.0)
            ],
            ["850 ms", "4.2 s", "3 min 12 s", "1 h 05 min"]
        );
    }
}
