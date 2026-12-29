//! When a taught task runs without the reader, and what they allowed it to do. No Chrome here:
//! the worker keeps the list, opens the tab and reports what happened.
use std::collections::{BTreeMap, BTreeSet};

use metldr_core::stats::day_number;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::taught::{Action, Saved, Step, Task};

pub const KEY: &str = "metldr.schedules";
/// Whether the reader opted in to desktop notifications for pending approvals and run results.
pub const NOTIFY_KEY: &str = "metldr.scheduleNotifications";
pub const EDITED: &str = "You edited the task. Review the schedule to allow it again.";
const MAX_RUNS: usize = 20;
const MAX_FAILURES: u8 = 3;
const CLEARED_SKIP: &str = "Skipped before the schedule changed.";
/// How often a page that does not load is opened for one occurrence.
const MAX_TRIES: u8 = 3;
const MINUTE: i64 = 60_000;
const DAY: i64 = 1_440 * MINUTE;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum Repeat {
    Once,
    #[default]
    Daily,
    Weekdays,
    Weekly,
    Monthly,
}

/// How a page-title change may start an already approved task.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum TitleMode {
    #[default]
    Ask,
    Automatic,
}

/// One matching title change waiting for fresh consent.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct TitlePending {
    pub at: i64,
    pub version: u32,
}

/// An exact-title trigger. Only the digest of the approved title is stored; observed titles
/// are hashed transiently and never written or logged.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct TitleTrigger {
    pub digest: String,
    pub mode: TitleMode,
    /// Explicit minimum elapsed minutes between automatic runs; required for Automatic, with no default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<u64>,
    /// The last matching title was already seen; cleared only by a non-matching title.
    #[serde(default)]
    pub matched: bool,
    /// When an automatic title run was last claimed; bounds automatic repeats across restarts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<i64>,
    /// An Ask-each-time match waiting for a fresh explicit approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<TitlePending>,
}

pub fn title_digest(title: &str) -> String {
    format!("{:x}", Sha256::digest(title.as_bytes()))
}

fn valid_title_digest(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
}

fn interval_ms(minutes: u64) -> Option<i64> {
    if minutes == 0 {
        return None;
    }
    minutes.checked_mul(MINUTE as u64).and_then(|ms| i64::try_from(ms).ok())
}

/// Parse an arbitrary positive whole number of minutes, rejecting overflow.
pub fn read_interval(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let minutes = text.parse::<u64>().ok()?;
    interval_ms(minutes).map(|_| minutes)
}

impl TitleTrigger {
    pub fn configured(digest: String, mode: TitleMode, interval: Option<u64>) -> Self {
        Self { digest, mode, interval, matched: false, last: None, pending: None }
    }

    pub fn blocked(&self) -> Option<String> {
        if !valid_title_digest(&self.digest) {
            return Some("The saved page title is invalid.".into());
        }
        if self.interval.is_some_and(|minutes| interval_ms(minutes).is_none())
            || self.mode == TitleMode::Automatic && self.interval.is_none()
        {
            return Some("Enter a positive whole number of minutes for automatic title runs.".into());
        }
        None
    }

    pub fn same_config(&self, other: &Self) -> bool {
        self.digest == other.digest && self.mode == other.mode && self.interval == other.interval
    }

    /// See one observed title at this schedule's exact start address. Returns true only on a
    /// new match rising from a non-matching title. Only the boolean transition is stored.
    pub fn see(&mut self, digest: &str) -> bool {
        if digest != self.digest {
            self.matched = false;
            return false;
        }
        if self.matched {
            return false;
        }
        self.matched = true;
        true
    }

    /// Whether an automatic title occurrence may start now under its minimum elapsed interval.
    /// Clock rollback and arithmetic overflow reject the attempt.
    pub fn can_auto(&self, now: i64) -> bool {
        let Some(minutes) = self.interval else { return false; };
        let Some(ms) = interval_ms(minutes) else { return false; };
        let Some(last) = self.last else { return true; };
        let Some(next) = last.checked_add(ms) else { return false; };
        now >= next
    }
}

/// Days are counted from 1970-01-01 in the reader's own time zone.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Plan {
    pub repeat: Repeat,
    pub from: i64,
    pub until: Option<i64>,
    pub minute: i64,
    pub zone: String,
}

/// The day `at` falls on, for a zone's offset at an instant.
fn day(at: i64, offset: &impl Fn(i64) -> i64) -> i64 {
    (at + offset(at)).div_euclid(DAY)
}

/// Monday is 0.
fn weekday(day: i64) -> usize {
    (day + 3).rem_euclid(7) as usize
}

/// Year, month and day of the month (Howard Hinnant's civil-from-days).
pub(crate) fn civil(day: i64) -> (i64, i64, i64) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, doy - (153 * mp + 2) / 5 + 1)
}

impl Plan {
    fn on(&self, day: i64) -> bool {
        day >= self.from
            && self.until.is_none_or(|last| day <= last)
            && match self.repeat {
                Repeat::Once => day == self.from,
                Repeat::Daily => true,
                Repeat::Weekdays => weekday(day) < 5,
                Repeat::Weekly => (day - self.from) % 7 == 0,
                // The 31st is the last day of a shorter month.
                Repeat::Monthly => {
                    let (wanted, today) = (civil(self.from).2, civil(day).2);
                    today == wanted || today < wanted && civil(day + 1).2 == 1
                }
            }
    }

    /// The plan's time on `day`. An hour the clock repeats counts once, the first time. A time the
    /// clock skips comes as long after midnight as on any other day.
    fn at(&self, day: i64, offset: &impl Fn(i64) -> i64) -> i64 {
        let wall = day * DAY + self.minute * MINUTE;
        let [before, after] = [wall - DAY, wall + DAY].map(offset);
        let late = wall - after;
        if offset(wall - before) != before && offset(late) == after { late } else { wall - before }
    }

    /// The first time after `now`.
    pub fn next(&self, now: i64, offset: &impl Fn(i64) -> i64) -> Option<i64> {
        let first = day(now, offset).max(self.from);
        (first..first + 63).filter(|&day| self.on(day)).map(|day| self.at(day, offset)).find(|&at| at > now)
    }

    pub fn words(&self) -> String {
        let time = clock(self.minute);
        match self.repeat {
            Repeat::Once => format!("{} at {time}", date(self.from)),
            Repeat::Daily => format!("Every day at {time}"),
            Repeat::Weekdays => format!("Monday to Friday at {time}"),
            Repeat::Weekly => format!("Every {} at {time}", WEEKDAYS[weekday(self.from)]),
            Repeat::Monthly => match civil(self.from).2 {
                day @ 29.. => format!("Day {day} of each month, or its last day, at {time}"),
                day => format!("Day {day} of each month at {time}"),
            },
        }
    }
}

const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

pub fn clock(minute: i64) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

pub fn date(day: i64) -> String {
    let (y, m, d) = civil(day);
    format!("{} {d} {} {y}", &WEEKDAYS[weekday(day)][..3], MONTHS[m as usize - 1])
}

/// An instant as the reader's clock shows it.
pub fn moment(at: i64, offset: &impl Fn(i64) -> i64) -> String {
    let local = at + offset(at);
    format!("{}, {}", date(local.div_euclid(DAY)), clock(local.rem_euclid(DAY) / MINUTE))
}

/// The form's own way to write a day, and back.
pub fn iso(day: i64) -> String {
    let (y, m, d) = civil(day);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn read_day(text: &str) -> Option<i64> {
    let text = text.trim();
    text.is_ascii().then(|| day_number(text)).flatten().filter(|&day| iso(day) == text)
}

pub fn read_minute(text: &str) -> Option<i64> {
    let (hour, minute) = text.trim().split_once(':')?;
    let part = |s: &str, end| s.parse::<u8>().ok().filter(|&n| s.len() <= 2 && n < end).map(i64::from);
    Some(part(hour, 24)? * 60 + part(minute, 60).filter(|_| minute.len() == 2)?)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Failed,
    Stopped,
    Missed,
    Skipped,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Record {
    pub due: i64,
    pub outcome: Outcome,
    #[serde(default)]
    pub why: String,
}

/// The run in progress. Stored before its tab opens, so it can never start twice.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Attempt {
    pub due: i64,
    pub step: usize,
    /// The reader pressed Run now.
    #[serde(default)]
    pub by_hand: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Schedule {
    /// The exact version the reader allowed. Another one never runs.
    pub task: Task,
    /// What to type in the steps that ask each time, by step.
    pub values: BTreeMap<usize, String>,
    /// The steps that would ask, and that the reader allowed one by one.
    pub allowed: BTreeSet<usize>,
    pub plan: Plan,
    /// Page-title trigger; absent on timed schedules, which stay unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<TitleTrigger>,
    pub next: Option<i64>,
    /// Why it is paused; empty when the reader paused it.
    pub paused: Option<String>,
    pub failures: u8,
    /// How often the page did not load for the time due now.
    #[serde(default)]
    pub tries: u8,
    pub running: Option<Attempt>,
    pub runs: Vec<Record>,
}

/// Whether `step` needs its own yes on the consent screen. "Run without asking" was said of runs
/// the reader watches, so it counts for nothing here.
pub fn asks(step: &Step) -> bool {
    step.needs_consent(&step.target)
}

/// Why a task can only be run by hand. Step numbers count the opening address as step 1.
pub fn barred(task: &Task) -> Option<String> {
    if task.shortened {
        return Some("This task cannot run on a schedule because its saved address may be incomplete.".into());
    }
    let steps = &task.steps;
    steps.iter().enumerate().find_map(|(i, step)| {
        let n = i + 2;
        if step.manual() {
            return Some(format!("Step {n} needs you, so this task cannot run on a schedule. You can still run it yourself."));
        }
        if step.target.fingerprint.is_empty() {
            return Some(format!("Step {n} has no saved target fingerprint. Teach the task again on pages without a query or fragment to schedule it. You can still run it yourself."));
        }
        // A second press on the same control right after the first always needs the reader. A form
        // or a link that opens another page leaves a new control to press.
        let last = i.checked_sub(1).map(|i| &steps[i]);
        let again = step.action == Action::Click
            && !step.target.submit
            && !step.target.navigates
            && last.is_some_and(|s| (s.action, &s.origin, &s.target) == (step.action, &step.origin, &step.target));
        again.then(|| {
            format!("Step {n} presses the same control again. That needs you, so this task cannot run on a schedule. You can still run it yourself.")
        })
    })
}

impl Schedule {
    /// Trimming the history can reveal an older result. Do not announce it again.
    pub fn fresh_run(&self, previous: &Schedule) -> Option<&Record> {
        let run = self.runs.first()?;
        (!previous.runs.iter().any(|old| old.due == run.due && old.outcome == run.outcome)).then_some(run)
    }

    /// Whether the saved task is no longer the one the reader allowed.
    pub fn ended(&self, tasks: &[Saved]) -> bool {
        !tasks.iter().any(|saved| saved.current == self.task)
    }

    /// What keeps this task from running alone.
    pub fn refused(&self) -> Option<String> {
        let open = self.task.steps.iter().enumerate().find_map(|(i, step)| {
            let n = i + 2;
            if step.action == Action::Type
                && step.ask
                && self.values.get(&i).is_none_or(|value| value.is_empty() || value.len() > 4_096)
            {
                Some(format!("Fill in “{}”.", step.target.label))
            } else if asks(step) && !self.allowed.contains(&i) {
                Some(format!("Allow step {n}, or remove it from the task."))
            } else {
                None
            }
        });
        barred(&self.task)
            .or_else(|| self.title.as_ref().and_then(TitleTrigger::blocked))
            .or(open)
    }

    pub fn clear_title_pending(&mut self) {
        if let Some(title) = &mut self.title {
            title.pending = None;
        }
    }

    /// Takes the occurrence due now, or records why it does not run. Of the times that passed only
    /// the last can run, and only on its own day. While Chrome is not `ready`, it stays due.
    pub fn claim(&mut self, now: i64, offset: &impl Fn(i64) -> i64, ready: bool) -> bool {
        const MISSED: &str = "Chrome was closed or offline.";
        if self.title.is_some() {
            return false;
        }
        let Some(mut due) = self.next.filter(|&at| at <= now && self.paused.is_none()) else { return false };
        let mut next = self.next_unclaimed(due, offset);
        while let Some(later) = next.filter(|&at| at <= now) {
            self.record(due, Outcome::Missed, MISSED);
            due = later;
            next = self.next_unclaimed(due, offset);
        }
        let today = day(due, offset) == day(now, offset);
        if today && self.running.is_none() && !ready {
            self.next = Some(due);
            return false;
        }
        self.next = next;
        if !today {
            self.record(due, Outcome::Missed, MISSED);
        } else if self.running.is_some() {
            self.record(due, Outcome::Skipped, "The run before it was still going.");
        } else {
            self.running = Some(Attempt { due, step: 1, by_hand: false });
            return true;
        }
        false
    }

    /// Skips the displayed occurrence, pinned to its due time and task version.
    pub fn skip_next(
        &mut self,
        due: i64,
        version: u32,
        tasks: &[Saved],
        offset: &impl Fn(i64) -> i64,
    ) -> Result<(), String> {
        if self.ended(tasks) {
            return Err(EDITED.into());
        }
        if self.task.version != version {
            return Err("The schedule changed. Check it again.".into());
        }
        if self.paused.is_some() {
            return Err("The schedule is paused.".into());
        }
        if self.running.is_some() {
            return Err("This task is running. Wait until it ends.".into());
        }
        if self.title.is_some() {
            return Err("This schedule is triggered by a page title.".into());
        }
        if self.next != Some(due) {
            return Err("The next run changed. Check the schedule again.".into());
        }
        self.next = self.next_unclaimed(due, offset);
        self.record(due, Outcome::Skipped, "");
        Ok(())
    }

    /// A backwards clock change can put a claimed occurrence in the future.
    pub fn next_unclaimed(&self, mut after: i64, offset: &impl Fn(i64) -> i64) -> Option<i64> {
        if let Some(skip) = self.runs.iter().find(|run| run.outcome == Outcome::Skipped && run.why.is_empty())
        {
            after = after.max(skip.due);
        }
        loop {
            let at = self.plan.next(after, offset)?;
            let recorded = self.runs.iter().any(|run| {
                run.due == at && !(run.outcome == Outcome::Skipped && run.why == CLEARED_SKIP)
            });
            if !self.running.as_ref().is_some_and(|run| run.due == at) && !recorded {
                return Some(at);
            }
            after = at;
        }
    }

    /// A changed plan or task version starts without an old explicit skip floor.
    pub fn forget_skips(&mut self) {
        for run in &mut self.runs {
            if run.outcome == Outcome::Skipped && run.why.is_empty() {
                run.why = CLEARED_SKIP.into();
            }
        }
    }

    /// Bring an implausibly distant time back to the next unclaimed occurrence.
    pub fn correct(&mut self, now: i64, offset: &impl Fn(i64) -> i64) {
        if let Some(at) = self.next.filter(|&at| at > now && self.paused.is_none())
            && let Some(first) = self.next_unclaimed(now, offset)
            && first < at
        {
            self.next = Some(first);
        }
    }

    /// Ends a run whose page never loaded. Nothing was done, so it stays due a few times and never
    /// counts towards the pause. Says whether it stays due.
    pub fn unloaded(&mut self, why: &str) -> bool {
        let Some(run) = self.running.take() else { return false };
        if self.title.is_some() {
            self.record(run.due, Outcome::Failed, &format!("Could not start. {why}"));
            return false;
        }
        let again = !run.by_hand && self.tries + 1 < MAX_TRIES;
        if again {
            self.tries += 1;
            self.next = Some(run.due);
        } else {
            self.record(run.due, Outcome::Failed, &format!("Could not start. {why}"));
        }
        again
    }

    pub fn finish(&mut self, outcome: Outcome, why: &str) {
        let Some(run) = self.running.take() else { return };
        self.record(run.due, outcome, why);
        match outcome {
            Outcome::Done => self.failures = 0,
            Outcome::Failed => {
                self.failures += 1;
                if self.failures >= MAX_FAILURES && self.paused.is_none() {
                    self.paused = Some(format!("Three runs in a row failed. {why}"));
                }
            }
            _ => {}
        }
    }

    /// Ends a run whose worker is gone. What it did is not known, so it never starts again.
    pub fn interrupted(&mut self) {
        if let Some(run) = &self.running {
            let why = format!("Chrome or metldr closed during step {}. It was not repeated.", run.step);
            self.finish(Outcome::Failed, &why);
        }
    }

    fn record(&mut self, due: i64, outcome: Outcome, why: &str) {
        self.tries = 0;
        self.runs.insert(0, Record { due, outcome, why: why.into() });
        while self.runs.len() > MAX_RUNS {
            // Keep the newest outcome and the latest explicit skip; trim older history.
            let marker = self.runs.iter().position(|run| run.outcome == Outcome::Skipped && run.why.is_empty());
            let last = self.runs.len() - 1;
            self.runs.remove(if marker == Some(last) { last - 1 } else { last });
        }
    }
}

/// Minutes and hours of a time zone come from Chrome, which keeps its rules current.
pub fn offset(zone: &str) -> impl Fn(i64) -> i64 + use<> {
    thread_local! {
        static LAST: std::cell::RefCell<Option<(String, js_sys::Function)>> = Default::default();
    }
    let format = LAST.with_borrow_mut(|last| match last {
        Some((name, format)) if name == zone => format.clone(),
        _ => {
            let options = js_sys::Object::new();
            for (key, value) in [("timeZone", zone), ("timeZoneName", "longOffset")] {
                let _ = js_sys::Reflect::set(&options, &key.into(), &value.into());
            }
            let format = js_sys::Intl::DateTimeFormat::new(&js_sys::Array::of1(&"en-US".into()), &options).format();
            last.insert((zone.into(), format)).1.clone()
        }
    });
    move |at| {
        let shown = format.call1(&wasm_bindgen::JsValue::UNDEFINED, &(at as f64).into());
        read_offset(&shown.ok().and_then(|text| text.as_string()).unwrap_or_default())
    }
}

/// `12/27/2026, GMT+05:30` in milliseconds; plain `GMT` is zero.
fn read_offset(text: &str) -> i64 {
    let name = text.rsplit("GMT").next().unwrap_or_default();
    let (sign, digits) = if let Some(rest) = name.strip_prefix(['-', '\u{2212}']) { (-1, rest) } else { (1, name) };
    read_minute(digits.trim_start_matches('+')).unwrap_or(0) * sign * MINUTE
}

pub fn local_zone() -> String {
    let format = js_sys::Intl::DateTimeFormat::new(&js_sys::Array::new(), &js_sys::Object::new());
    let zone = js_sys::Reflect::get(&format.resolved_options(), &"timeZone".into());
    zone.ok().and_then(|zone| zone.as_string()).unwrap_or_else(|| "UTC".into())
}

pub fn today(zone: &str) -> i64 {
    day(now(), &offset(zone))
}

pub fn now() -> i64 {
    js_sys::Date::now() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::taught::Control;

    const HOUR: i64 = 60 * MINUTE;

    fn utc(date: &str, time: &str) -> i64 {
        read_day(date).unwrap() * DAY + read_minute(time).unwrap() * MINUTE
    }

    /// London in 2026: one hour ahead from 29 March 01:00 UTC to 25 October 01:00 UTC.
    fn london(at: i64) -> i64 {
        if (utc("2026-03-29", "01:00")..utc("2026-10-25", "01:00")).contains(&at) { HOUR } else { 0 }
    }

    fn plan(repeat: Repeat, from: &str, time: &str) -> Plan {
        let minute = read_minute(time).unwrap();
        Plan { repeat, from: read_day(from).unwrap(), until: None, minute, zone: "Europe/London".into() }
    }

    #[test]
    fn a_local_time_comes_once_a_day_across_both_clock_changes() {
        let night = plan(Repeat::Daily, "2026-03-28", "01:30");
        let mut at = utc("2026-03-27", "12:00");
        let mut next = || {
            at = night.next(at, &london).unwrap();
            moment(at, &london)
        };
        assert_eq!(next(), "Sat 28 Mar 2026, 01:30");
        assert_eq!(next(), "Sun 29 Mar 2026, 02:30", "01:30 does not exist that day");
        assert_eq!(next(), "Mon 30 Mar 2026, 01:30");
        let first = night.next(utc("2026-10-24", "12:00"), &london).unwrap();
        assert_eq!(first, utc("2026-10-25", "00:30"), "the first of the two 01:30s");
        assert_eq!(night.next(first, &london), Some(utc("2026-10-26", "01:30")), "never the second");
        // West of Greenwich the change comes later in the UTC day: New York, 8 March 07:00 UTC.
        let york = |at| if at < utc("2026-03-08", "07:00") { -5 * HOUR } else { -4 * HOUR };
        let nine = plan(Repeat::Daily, "2026-03-07", "09:00");
        let before = nine.next(utc("2026-03-07", "00:00"), &york).unwrap();
        assert_eq!(nine.next(before, &york).unwrap() - before, 23 * HOUR);
        assert_eq!(read_offset("3/8/2026, GMT-04:00"), -4 * HOUR);
        assert_eq!(read_offset("3/8/2026, GMT+05:30"), 330 * MINUTE);
        assert_eq!(read_offset("3/8/2026, GMT"), 0);
    }

    #[test]
    fn months_weekdays_and_the_end_date_pick_the_right_days() {
        let mut month = plan(Repeat::Monthly, "2026-01-31", "09:00");
        let end = month.next(utc("2026-02-01", "00:00"), &london).unwrap();
        assert_eq!(moment(end, &london), "Sat 28 Feb 2026, 09:00");
        assert_eq!(moment(month.next(end, &london).unwrap(), &london), "Tue 31 Mar 2026, 09:00");
        month.until = read_day("2026-03-30");
        assert_eq!(month.next(end, &london), None);
        let work = plan(Repeat::Weekdays, "2026-01-01", "09:00");
        let friday = utc("2026-01-02", "09:00");
        assert_eq!(moment(work.next(friday, &london).unwrap(), &london), "Mon 5 Jan 2026, 09:00");
        assert_eq!(read_day("2026-02-31"), None);
        assert_eq!(read_minute("9:5"), None);
    }

    #[test]
    fn an_occurrence_is_claimed_once_and_late_ones_run_only_on_their_day() {
        let mut s = Schedule { plan: plan(Repeat::Daily, "2026-01-01", "09:00"), ..Default::default() };
        s.next = Some(utc("2026-01-01", "09:00"));
        assert!(s.claim(utc("2026-01-03", "21:00"), &london, true));
        assert_eq!(s.running.as_ref().unwrap().due, utc("2026-01-03", "09:00"));
        assert_eq!(s.runs.iter().filter(|r| r.outcome == Outcome::Missed).count(), 2);
        assert!(!s.claim(utc("2026-01-03", "21:01"), &london, true), "claimed");
        assert!(!s.claim(utc("2026-01-04", "09:00"), &london, true));
        assert_eq!(s.runs[0].outcome, Outcome::Skipped);
        // The stored claim is all a new worker sees.
        let mut s: Schedule = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        s.interrupted();
        assert_eq!((s.runs[0].outcome, s.failures), (Outcome::Failed, 1));
        assert!(!s.claim(utc("2026-01-04", "09:01"), &london, true));
        assert!(!s.claim(utc("2026-01-06", "00:10"), &london, true), "yesterday's is missed");
        for n in 2..=3 {
            assert!(s.paused.is_none());
            assert!(s.claim(utc("2026-01-04", "09:00") + n * DAY, &london, true));
            s.finish(Outcome::Failed, "No matching control.");
        }
        assert_eq!(s.paused.as_deref(), Some("Three runs in a row failed. No matching control."));
        assert!(!s.claim(utc("2026-01-09", "09:00"), &london, true));
    }

    #[test]
    fn a_run_that_cannot_start_stays_due_and_never_pauses() {
        let mut s = Schedule { plan: plan(Repeat::Daily, "2026-01-01", "09:00"), ..Default::default() };
        let due = utc("2026-01-02", "09:00");
        s.next = Some(utc("2026-01-01", "09:00"));
        assert!(!s.claim(due + MINUTE, &london, false));
        assert_eq!((s.next, s.runs.len()), (Some(due), 1), "yesterday's is missed, today's waits");
        for again in [true, true, false] {
            assert!(s.claim(due + HOUR, &london, true));
            assert_eq!(s.unloaded("The page did not load."), again);
        }
        assert_eq!((s.runs[0].outcome, s.failures, s.tries), (Outcome::Failed, 0, 0));
        assert_eq!(s.runs[0].why, "Could not start. The page did not load.");
        assert_eq!(s.next, Some(due + DAY));
        s.correct(due - MINUTE, &london);
        assert_eq!(s.next, Some(due + DAY), "a small step back repeats nothing");
        s.next = Some(due + 90 * DAY);
        s.correct(due + HOUR, &london);
        assert_eq!(s.next, Some(due + DAY));
        s.next = Some(due + 2 * DAY);
        s.correct(due + HOUR, &london);
        assert_eq!(s.next, Some(due + DAY));
    }

    #[test]
    fn consent_names_every_asking_step_and_ends_with_an_edit() {
        let step = |action, role: &str, label: &str| Step {
            origin: "https://shop.test".into(),
            action,
            target: Control { label: label.into(), role: role.into(), fingerprint: "0".repeat(64), ..Default::default() },
            value: String::new(),
            ask: action == Action::Type,
            skip: false,
        };
        let mut saved = Saved::default();
        let steps = vec![step(Action::Type, "text", "Note"), step(Action::Click, "button", "Send order")];
        saved.save(Task { steps, ..Default::default() });
        let mut s = Schedule { task: saved.current.clone(), ..Default::default() };
        assert_eq!(s.refused().as_deref(), Some("Fill in “Note”."));
        s.values.insert(0, "Leave at the door".into());
        assert_eq!(s.refused().as_deref(), Some("Allow step 3, or remove it from the task."));
        s.allowed.insert(1);
        assert_eq!(s.refused(), None);
        s.task.steps[1].target.label = "Show more".into();
        s.task.steps[1].skip = true;
        s.allowed.clear();
        assert_eq!(s.refused().as_deref(), Some("Allow step 3, or remove it from the task."), "run without asking");
        s.task = saved.current.clone();
        assert!(!s.ended(std::slice::from_ref(&saved)));
        saved.save(saved.current.clone());
        assert!(s.ended(&[saved]), "the same steps in a new version");
        s.task.steps[0].target.label = "One-time code".into();
        assert!(s.refused().is_some_and(|why| why.contains("needs you")));
        let next = step(Action::Click, "button", "Next");
        let mut task = Task { steps: vec![next.clone(), step(Action::Type, "text", "Note"), next], ..Default::default() };
        assert_eq!(barred(&task), None, "a step in between");
        task.steps.remove(1);
        assert!(barred(&task).is_some_and(|why| why.starts_with("Step 3 presses the same control again")));
        for step in &mut task.steps {
            step.target.navigates = true;
        }
        assert_eq!(barred(&task), None);
        task.shortened = true;
        assert!(barred(&task).is_some());
        let mut old = serde_json::to_value(&task).unwrap();
        old.as_object_mut().unwrap().remove("shortened");
        assert!(barred(&serde_json::from_value(old).unwrap()).is_some());
        task.shortened = false;
        task.steps[0].target.fingerprint.clear();
        let legacy = serde_json::from_value(serde_json::to_value(task).unwrap()).unwrap();
        assert!(barred(&legacy).is_some_and(|why| why.contains("Teach the task again")));
    }

    #[test]
    fn a_changed_page_or_link_changes_the_saved_target() {
        let target = |page: &str, link: &str| -> Control {
            let fingerprint = serde_json::to_string(&(page, link, "")).unwrap();
            serde_json::from_value(serde_json::json!({"fingerprint":fingerprint})).unwrap()
        };
        let taught = target("/invoices", "/invoice/42");
        let saved = serde_json::to_string(&taught).unwrap();
        assert!(!saved.contains("invoice"));
        assert_eq!(serde_json::from_str::<Control>(&saved).unwrap(), taught);
        assert_ne!(target("/archive", "/invoice/42"), taught);
        assert_ne!(target("/invoices", "/invoice/99"), taught);
    }

    #[test]
    fn skip_next_pins_due_and_version_and_survives_history() {
        let task = Task { version: 1, ..Default::default() };
        let tasks = vec![Saved { current: task.clone(), ..Default::default() }];
        let mut s = Schedule {
            task,
            plan: plan(Repeat::Daily, "2026-01-01", "09:00"),
            next: Some(utc("2026-01-02", "09:00")),
            ..Default::default()
        };
        let due = s.next.unwrap();
        assert!(s.skip_next(due, 2, &tasks, &london).is_err(), "task version is pinned");
        assert!(s.skip_next(due + 1, 1, &tasks, &london).is_err(), "displayed due is pinned");
        s.paused = Some(String::new());
        assert!(s.skip_next(due, 1, &tasks, &london).is_err(), "paused");
        s.paused = None;
        s.running = Some(Attempt { due, step: 1, by_hand: false });
        assert!(s.skip_next(due, 1, &tasks, &london).is_err(), "running");
        s.running = None;
        s.skip_next(due, 1, &tasks, &london).unwrap();
        assert_eq!(s.next, Some(due + DAY));
        assert_eq!((s.runs[0].due, s.runs[0].outcome), (due, Outcome::Skipped));
        assert!(s.skip_next(due, 1, &tasks, &london).is_err(), "stale skip");
        for _ in 0..30 {
            s.record(due + 2 * DAY, Outcome::Done, "");
        }
        assert_eq!(s.runs.len(), MAX_RUNS);
        s.correct(due - MINUTE, &london);
        assert_eq!(s.next, Some(due + DAY), "eviction cannot rearm the skipped time");
        assert_eq!(s.next_unclaimed(utc("2026-01-01", "08:00"), &london), Some(due + DAY));
        let mut changed_plan = s.clone();
        changed_plan.forget_skips();
        assert_eq!(changed_plan.next_unclaimed(utc("2026-01-01", "08:00"), &london), Some(utc("2026-01-01", "09:00")));
        assert_eq!(changed_plan.next_unclaimed(due - DAY, &london), Some(due), "new plan may use the same due time");
        let changed = vec![Saved { current: Task { version: 2, ..Default::default() }, ..Default::default() }];
        assert!(s.skip_next(due + DAY, 1, &changed, &london).is_err(), "ended");
        let mut many = Schedule {
            task: tasks[0].current.clone(),
            plan: plan(Repeat::Daily, "2026-01-01", "09:00"),
            next: Some(utc("2026-01-02", "09:00")),
            ..Default::default()
        };
        for _ in 0..25 {
            let at = many.next.unwrap();
            many.skip_next(at, 1, &tasks, &london).unwrap();
        }
        assert_eq!(many.runs.len(), MAX_RUNS);
        assert!(many.runs.iter().all(|run| run.outcome == Outcome::Skipped));
        let last = many.next.unwrap();
        many.record(last, Outcome::Done, "");
        assert_eq!((many.runs.len(), many.runs[0].due, many.runs[0].outcome), (MAX_RUNS, last, Outcome::Done));
        assert_eq!(many.runs.iter().filter(|run| run.outcome == Outcome::Skipped).count(), MAX_RUNS - 1);
        let once_due = utc("2026-01-01", "09:00");
        let mut once = Schedule {
            task: tasks[0].current.clone(),
            plan: plan(Repeat::Once, "2026-01-01", "09:00"),
            next: Some(once_due),
            ..Default::default()
        };
        once.skip_next(once_due, 1, &tasks, &london).unwrap();
        assert_eq!(once.next, None, "final occurrence");
    }
    #[test]
    fn title_trigger_matches_exactly_dedupes_and_survives_restart() {
        let approved = title_digest("Inbox (3)");
        let other = title_digest("Inbox (2)");
        let mut title = TitleTrigger::configured(approved.clone(), TitleMode::Ask, None);
        assert_eq!(title.blocked(), None);
        assert!(!title.see(&other));
        assert!(title.see(&approved));
        assert!(!title.see(&approved), "duplicate matching event");
        title.pending = Some(TitlePending { at: 1_700_000_000_000, version: 1 });
        let stored = serde_json::to_string(&title).unwrap();
        assert!(!stored.contains("Inbox"));
        let mut restarted: TitleTrigger = serde_json::from_str(&stored).unwrap();
        assert!(!restarted.see(&approved), "duplicate after restart");
        assert!(!restarted.see(&other));
        assert!(restarted.see(&approved), "a fresh match after a different title");
    }

    #[test]
    fn automatic_title_trigger_requires_minutes_and_enforces_elapsed_interval() {
        assert_eq!(read_interval("0"), None);
        assert_eq!(read_interval("-5"), None);
        assert_eq!(read_interval("999999999999999999999"), None);
        assert_eq!(read_interval("10"), Some(10));
        let digest = title_digest("Done");
        let mut title = TitleTrigger::configured(digest, TitleMode::Automatic, None);
        assert!(title.blocked().is_some());
        title.interval = Some(0);
        assert!(title.blocked().is_some());
        title.interval = Some(u64::MAX);
        assert!(title.blocked().is_some());
        assert!(!title.can_auto(0));
        title.interval = Some(10);
        assert_eq!(title.blocked(), None);
        assert!(title.can_auto(utc("2026-01-01", "23:55")));
        title.last = Some(utc("2026-01-01", "23:55"));
        assert!(!title.can_auto(utc("2026-01-01", "23:59")));
        assert!(!title.can_auto(utc("2026-01-02", "00:00")), "midnight is not ten minutes later");
        assert!(title.can_auto(utc("2026-01-02", "00:05")));
        assert!(!title.can_auto(utc("2026-01-01", "23:54")), "clock rollback");
        title.interval = Some(u64::MAX);
        assert!(!title.can_auto(utc("2026-01-02", "00:05")), "overflow");
    }

    #[test]
    fn timed_schedules_stay_unchanged_and_title_storage_keeps_only_digest() {
        let timed = Schedule {
            plan: plan(Repeat::Daily, "2026-01-01", "09:00"),
            next: Some(utc("2026-01-02", "09:00")),
            ..Default::default()
        };
        let json = serde_json::to_string(&timed).unwrap();
        assert!(!json.contains("\"title\""));
        assert!(serde_json::from_str::<Schedule>(&json).unwrap().title.is_none());
        let mut s = Schedule {
            task: Task { url: "https://mail.example/inbox".into(), version: 1, ..Default::default() },
            title: Some(TitleTrigger::configured(title_digest("Inbox (3)"), TitleMode::Automatic, Some(15))),
            ..Default::default()
        };
        assert_eq!(s.refused(), None);
        s.title.as_mut().unwrap().pending = Some(TitlePending { at: 1, version: 1 });
        let stored = serde_json::to_string(&s).unwrap();
        assert!(!stored.contains("Inbox"));
        let value: serde_json::Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(value["title"]["interval"], serde_json::json!(15));
        assert!(value["title"].get("repeat").is_none());
    }

}
