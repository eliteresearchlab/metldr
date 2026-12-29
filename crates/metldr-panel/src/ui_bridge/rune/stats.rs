//! The Stats screen: what metldr did for the reader over a period, from the extension's local
//! records. It reads once when opened or when the period changes, never on a timer.

use super::preferences::{Palette, Typography};
use super::*;
use crate::pins::files::project as destination;
use ::rune::{El, col, row};
use metldr_core::stats::{DAYS_KEPT, Export, Summary, day_number, iso, range_days};
use serde_json::json;
use std::cell::Cell;

const PERIODS: [(u32, &str); 6] = [
    (1, "Today"), (7, "7 days"), (30, "30 days"), (90, "90 days"),
    (DAYS_KEPT, "All time"), (0, "Custom"),
];
const CHART_HEIGHT: f32 = 72.0;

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
        let Some(on) = self.included else {
            return if self.pending {
                rows::status(state, "Checking chat settings…", false).busy(true)
            } else {
                rows::status(state, "Couldn’t check this chat. Reopen Stats to retry.", true)
            };
        };
        let hint = if on {
            "Turn off to hide this chat’s counts and skip new replies. Older combined totals stay."
        } else {
            "Earlier counts are hidden. Replies while this is off won’t count."
        };
        let toggle = rows::switch(state, "stats-chat", "Include this chat", on, enabled, |s, include, _| {
            if let Some(setting) = &mut s.stats.chat {
                setting.request(if include { "include" } else { "exclude" }, s.stats.wake.clone());
                s.stats.invalidate_export();
            }
        }).description(hint);
        col().w_full().gap(d::HINT).child(toggle).child(rows::hint(state, hint))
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
            self.apply(false);
        }
    }

    fn apply(&mut self, refresh: bool) {
        // Retire the previous request before it can overwrite a newer period.
        if Rc::weak_count(&self.inbox) != 0 {
            self.inbox = Rc::default();
        }
        self.inbox.borrow_mut().take();
        // Keep the current layout in place while a chat toggle refreshes the same period.
        if !refresh { self.summary = None; }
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
                self.apply(true);
            }
        }
        if let Some(next) = outcome {
            self.reset = next;
            self.summary = None;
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

    pub(super) fn settings(&self, s: &State) -> El {
        let t = s.preferences.typography();
        let p = s.preferences.palette();
        let limits = row().w_full().gap(d::GAP).flex_wrap()
            .child(tile(t, p, "Daily totals", format!("{DAYS_KEPT} days")))
            .child(tile(t, p, "Hourly activity", "48 hours".into()));
        col().w_full().gap(d::GAP)
            .child(rows::group(s, "Kept in this browser", 2, limits))
            .child(self.view(s))
    }

    pub(super) fn view(&self, state: &State) -> El {
        self.report(state).child(self.reset_controls(state))
    }

    fn report(&self, state: &State) -> El {
        let typography = state.preferences.typography();
        let palette = state.preferences.palette();
        let selected = self.selected();
        let choices = PERIODS.into_iter().map(|(days, label)| {
            let checked = selected == days;
            let key = format!("stats-period-{days}");
            let el = row().items_center().justify_center()
                .w(0.0).min_w(d::TARGET * 2.0).grow(1.0)
                .child(typography.legend(label)).label(label).key(key)
                .px(10.0).min_h(super::theme::TARGET).radius(palette.action_radius()).fill(typography.field);
            let el = match (typography.lip, typography.neon) {
                (Some(lip), _) => super::theme::on_lip(el, lip, false),
                (None, Some(accent)) => super::theme::neon_key(el, accent),
                _ => el,
            }.border(
                if checked { 1.5 } else { 1.0 },
                if checked {
                    typography.ink
                } else {
                    typography.line
                },
            );
            metldr_ui::choice::radio(el, false, checked, move |state: &mut State, _| {
                state.stats.period(days)
            })
            .press(typography.press)
        });
        let group = metldr_ui::choice::GroupProps {
            axis: ::rune::FocusAxis::Horizontal,
            ..Default::default()
        };
        let options = row()
            .key("stats-period").w_full()
            .gap(6.0)
            .flex_wrap();
        let periods = metldr_ui::choice::radio_group(options, "Period", group);
        let mut out = col().w_full().gap(12.0).child(periods.children(choices));
        if let Some(dates) = self.dates.as_deref() {
            out = out.child(dates.form(state));
            if !dates.applied() {
                return out;
            }
        } else if self.days == DAYS_KEPT {
            out = out.child(rows::hint(state, "Up to 400 days of local activity (UTC)"));
        }
        let Some(s) = &self.summary else {
            return out.child(
                typography
                    .text("Loading stats.")
                    .key("stats-status")
                    .role("status"),
            );
        };
        if s.days == 0 {
            return out.child(typography.text("Couldn’t load stats. Reopen Stats to retry.").role("status"));
        }
        let tiles = [
            ("Summaries", count(s.summaries)),
            ("Chat messages", count(s.chat_messages)),
            ("Words looked up", count(s.lookups)),
            ("Words read", count(s.words_read)),
            (
                "Reading time saved",
                duration(s.time_saved_seconds * 1000.0),
            ),
            (
                "Pages, PDFs, emails",
                format!("{}, {}, {}", count(s.pages), count(s.pdfs), count(s.emails)),
            ),
            (
                if s.tokens_partial { "Tokens (partial)" } else { "Tokens in, out" },
                if s.unknown_tokens() {
                    "Unknown".into()
                } else {
                    format!("{}, {}", count(s.tokens_input), count(s.tokens_output))
                },
            ),
            api_cost(s),
            (
                "Average answer",
                s.avg_response_ms.map_or("None yet".into(), duration),
            ),
            (
                "Fastest answer",
                s.fastest_response_ms.map_or("None yet".into(), duration),
            ),
            (
                if self.dates.is_some() { "Streak through end date" } else { "Streak" },
                format!("{} {}, longest {}", s.current_streak,
                    if s.current_streak == 1 { "day" } else { "days" }, s.longest_streak),
            ),
        ];
        let tiles = tiles
            .into_iter()
            .map(|(label, value)| tile(typography, palette, label, value));
        out = out.child(
            row()
                .key("stats-tiles")
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .children(tiles),
        );
        out = out.child(chart(typography, palette, s));
        if s.tokens_cached.is_some() || s.tokens_written.is_some() || s.tokens_reasoning.is_some() {
            out = out.child(typography.text("Token details").role("heading"))
                .child(token_details(typography, palette, s));
        }
        for (title, list) in [("Models", &s.models), ("Sites", &s.top_domains)] {
            if list.is_empty() {
                continue;
            }
            let rows = list.iter().map(|(name, n)| {
                row()
                    .w_full()
                    .gap(8.0)
                    .child(typography.text(name.as_str()).grow(1.0).truncate())
                    .child(typography.text(count(*n)).color(palette.ink_2))
            });
            out = out
                .child(typography.text(title).role("heading"))
                .child(col().w_full().gap(4.0).children(rows));
        }
        let ready = self.ready() && !matches!(self.reset, Reset::Pending | Reset::Confirm);
        if let Some(chat) = &self.chat {
            out = out.child(chat.control(state, ready));
        }
        let verify = rows::switch(state, "stats-verify", "Save and verify", self.verify, ready,
            |s, on, _| {
                s.stats.verify = on;
                s.stats.export_status = None;
            });
        let button = |format, key: &str| {
            let label = match (format, self.verify) {
                (Format::Csv, false) => "Download CSV",
                (Format::Csv, true) => "Save CSV",
                (Format::Json, false) => "Download JSON",
                (Format::Json, true) => "Save JSON",
            };
            let control = activities::Activities::export_control(key.into(), label, typography, palette)
                .justify_center().fill(typography.field);
            let action = rows::button(state, control, ready, Cue::Press, move |s, _| s.stats.export(format));
            rows::pending(action.grow(1.0), self.saving == Some(format))
        };
        let buttons = rows::actions(button(Format::Csv, "stats-csv"), button(Format::Json, "stats-json"));
        let mut export = col().w_full().gap(d::HINT)
            .child(verify).child(buttons.min_h(d::TARGET));
        if self.verify {
            export = export.child(rows::hint(state, "Choose a new file. MetLDR reads it back to check the contents."));
        }
        if let Some((error, message)) = &self.export_status {
            export = export.child(rows::status(state, message.as_str(), *error));
        }
        out.child(typography.text("Export").role("heading")).child(export)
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
        let section = col().w_full().gap(d::HINT);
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
        s.stats.apply(false);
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

fn api_cost(s: &Summary) -> (&'static str, String) {
    match s.cost_usd {
        Some(amount) if amount > 0.0 => {
            let cost = crate::run_display::usd(amount);
            let label = if s.cost_partial { "Partial estimate" } else { "Est. API cost" };
            (label, cost)
        }
        Some(_) if !s.cost_partial => ("API cost", crate::run_display::usd(0.0)),
        None if !s.cost_partial && s.chat_messages == 0.0 && s.summaries == 0.0 => {
            ("API cost", "No usage".into())
        }
        _ => ("API cost", "Unpriced".into()),
    }
}

fn token_details(t: Typography, p: &Palette, s: &Summary) -> El {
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
    let mut details = col().w_full().gap(d::HINT);
    if let Some(percent) = s.cache_hit_percent {
        let bar = ::rune::el().h_full().w_frac((percent / 100.0) as f32)
            .radius(d::RADIUS).fill(p.accent);
        let track = row().w_full().h(d::HINT).radius(d::RADIUS).fill(p.line);
        details = details.child(track.a11y_hidden().child(bar));
    }
    let items = [
        ("Cached input", value(s.tokens_cached, s.cached_partial)),
        ("Uncached input", value(s.tokens_uncached, false)),
        ("Cache hit", hit),
        ("Cache writes", value(s.tokens_written, s.written_partial)),
        ("Reasoning", value(s.tokens_reasoning, s.reasoning_partial)),
    ];
    details.children(items.into_iter().map(|(name, amount)| {
        row().w_full().gap(d::GAP).justify_between().flex_wrap()
            .label(format!("{name}: {amount}"))
            .child(t.text(name).color(p.ink_2).a11y_hidden())
            .child(t.text(amount).a11y_hidden())
    }))
}

/// One number with its label.
fn tile(typography: Typography, palette: &Palette, label: &str, value: String) -> El {
    let label_text = format!("{label}: {value}");
    col()
        .min_w(140.0)
        .grow(1.0)
        .gap(2.0)
        .padding(10.0)
        .radius(8.0)
        .fill(palette.field)
        .label(label_text)
        .child(
            typography
                .legend(label)
                .wrap()
                .font(typography.font(11.5, 500.0))
                .color(palette.ink_2)
                .a11y_hidden(),
        )
        .child(
            typography
                .legend(value)
                .wrap()
                .font(typography.font(16.0, 600.0).features("'tnum' 1"))
                .a11y_hidden(),
        )
}

/// Today's bars use UTC hours, the same clock as the daily totals.
fn chart(typography: Typography, palette: &Palette, summary: &Summary) -> El {
    let hourly = summary.days == 1;
    let values = if hourly { &summary.per_hour } else { &summary.per_day };
    // Long ranges need fewer bars to stay legible in the narrow side panel.
    let total: f64 = values.iter().sum();
    let weeks: Vec<f64>;
    let grouped = values.len() > 90;
    let values = if grouped {
        weeks = values.chunks(7).map(|days| {
            days.iter().sum::<f64>() / days.len() as f64
        }).collect();
        &weeks
    } else { values };
    let most = values.iter().copied().fold(0.0, f64::max);
    let bars = values.iter().map(|&n| {
        let h = if most > 0.0 {
            (n / most) as f32 * CHART_HEIGHT
        } else {
            0.0
        };
        col().grow(1.0).h(CHART_HEIGHT).justify_end().child(
            ::rune::el()
                .w_full()
                .h(h.max(if n > 0.0 { 2.0 } else { 1.0 }))
                .radius(2.0)
                .fill(if n > 0.0 {
                    palette.accent
                } else {
                    palette.line
                }),
        )
    });
    let (title, label) = if hourly {
        let missing = summary.hourly_partial();
        let title = if missing { "Hourly activity (partial, UTC)" } else { "Hourly activity (UTC)" };
        let peak = summary.peak_hour.map(|h| format!(", busiest at {h:02}:00 UTC")).unwrap_or_default();
        (title, format!("{} interactions with a recorded hour{peak}", count(total)))
    } else if grouped {
        ("Daily average by week", format!("{} interactions over {} days, daily averages in groups of up to seven days", count(total), summary.days))
    } else {
        let label = format!(
            "Interactions per day over {} days: {} in all, at most {} in a day",
            values.len(), count(total), count(most)
        );
        ("Activity", label)
    };
    let plot = col()
        .w_full()
        .gap(6.0)
        .child(typography.text(title).wrap().role("heading"))
        .child(
            row()
                .key("stats-chart")
                .w_full()
                .gap(2.0)
                .items_end()
                .role("img")
                .label(label)
                .children(bars.map(El::a11y_hidden)),
        );
    if !hourly {
        return plot;
    }
    let labels = ["00:00", "06:00", "12:00", "18:00"].map(|hour| {
        typography.legend(hour).color(palette.ink_2).w_frac(0.25)
    });
    let axis = row().w_full().children(labels);
    plot.child(axis.a11y_hidden())
}

/// A count as people read it: 980, 1.25K, 12.5M, 125B.
fn count(n: f64) -> String {
    let n = n.max(0.0);
    let (value, unit) = [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")]
        .into_iter()
        .find(|(scale, _)| n >= *scale)
        .map_or((n, ""), |(scale, unit)| (n / scale, unit));
    if unit.is_empty() {
        return format!("{}", value.round());
    }
    let digits = if value >= 100.0 {
        0
    } else if value >= 10.0 {
        1
    } else {
        2
    };
    let text = format!("{value:.digits$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    format!("{text}{unit}")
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
