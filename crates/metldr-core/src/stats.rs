//! Local usage stats: the summary the Stats page shows, made from the per-day records the
//! extension keeps in IndexedDB (`metldr-analytics`, store `daily_stats`). Nothing leaves the
//! device.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Reading speed behind "time saved": words read for the reader, at this many a minute.
const WORDS_PER_MINUTE: f64 = 200.0;
const TOP: usize = 5;
pub const DAYS_KEPT: u32 = 400;

/// Both UTC endpoints count. A bad date must never fall back to a different period.
pub fn range_days(from: &str, to: &str, today: i64) -> Result<u32, &'static str> {
    let (Some(first), Some(last)) = (day_number(from), day_number(to)) else {
        return Err("Use YYYY-MM-DD for both dates.");
    };
    if first > last {
        return Err("The start date must be on or before the end date.");
    }
    if last > today || first <= today - i64::from(DAYS_KEPT) {
        return Err("Choose dates within the last 400 days, including today.");
    }
    Ok((last - first + 1) as u32)
}

/// One day's record, as [`record`] writes it (older ones from the TypeScript tracker too). Unknown
/// fields are kept by the writer and ignored here.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Day {
    pub date: String,
    pub time_in_panel: f64,
    pub summaries_generated: f64,
    pub chat_messages_sent: f64,
    pub chat_messages_received: f64,
    pub words_looked_up: f64,
    pub tokens_input: f64,
    pub tokens_output: f64,
    /// API cost in USD of the priced answers, at the time each was answered.
    pub cost_usd: Option<f64>,
    pub priced_chats: f64,
    pub measured_chats: f64,
    pub measured_summaries: f64,
    pub priced_summaries: f64,
    pub model_calls: f64,
    pub measured_calls: f64,
    pub priced_calls: f64,
    pub emails_processed: f64,
    pub pages_processed: f64,
    pub pdfs_processed: f64,
    pub total_words_read: f64,
    pub avg_response_time_ms: f64,
    pub response_time_samples: f64,
    /// Stored as Infinity until a response is timed, which reads back as null.
    pub fastest_response_ms: Option<f64>,
    pub hourly_activity: Vec<f64>,
    pub top_domains: HashMap<String, f64>,
    pub model_usage: HashMap<String, f64>,
}

impl Day {
    fn interactions(&self) -> f64 {
        self.summaries_generated
            + self.chat_messages_sent
            + self.chat_messages_received
            + self.words_looked_up
    }

    fn active(&self) -> bool {
        self.time_in_panel > 0.0 || self.interactions() > 0.0
    }
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Summary {
    pub days: u32,
    pub summaries: f64,
    pub chat_messages: f64,
    pub lookups: f64,
    pub words_read: f64,
    pub time_saved_seconds: f64,
    pub pages: f64,
    pub pdfs: f64,
    pub emails: f64,
    pub tokens_input: f64,
    pub tokens_output: f64,
    pub cost_usd: Option<f64>,
    pub cost_partial: bool,
    pub tokens_partial: bool,
    pub avg_response_ms: Option<f64>,
    pub fastest_response_ms: Option<f64>,
    pub current_streak: u32,
    pub longest_streak: u32,
    /// The hour with the most activity, 0 to 23, when any hour has some.
    pub peak_hour: Option<u8>,
    /// Interactions on each day of the period, oldest first.
    pub per_day: Vec<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub per_hour: Vec<f64>,
    pub top_domains: Vec<(String, f64)>,
    pub models: Vec<(String, f64)>,
}

/// The summary of the `period` days up to `today` (YYYY-MM-DD, UTC), from every stored day;
/// streaks look at all of them.
pub fn summarize(all: &[Day], today: &str, period: u32) -> Summary {
    let Some(today) = day_number(today) else {
        return Summary::default();
    };
    let period = period.clamp(1, DAYS_KEPT);
    let first = today - i64::from(period) + 1;
    let mut out = Summary {
        days: period,
        per_day: vec![0.0; period as usize],
        ..Summary::default()
    };
    let mut weighted = 0.0;
    let mut samples = 0.0;
    let mut hours = [0.0; 24];
    let mut domains: HashMap<&str, f64> = HashMap::new();
    let mut models: HashMap<&str, f64> = HashMap::new();
    let mut active: Vec<i64> = Vec::with_capacity(all.len());
    for day in all {
        let Some(n) = day_number(&day.date) else {
            continue;
        };
        if n <= today && day.active() {
            active.push(n);
        }
        if n < first || n > today {
            continue;
        }
        out.per_day[(n - first) as usize] += day.interactions();
        out.summaries += day.summaries_generated;
        out.chat_messages += day.chat_messages_sent + day.chat_messages_received;
        out.lookups += day.words_looked_up;
        out.words_read += day.total_words_read;
        out.pages += day.pages_processed;
        out.pdfs += day.pdfs_processed;
        out.emails += day.emails_processed;
        out.tokens_input += day.tokens_input;
        out.tokens_output += day.tokens_output;
        if let Some(cost) = day.cost_usd {
            *out.cost_usd.get_or_insert(0.0) += cost;
        }
        out.cost_partial |= day.priced_chats < day.chat_messages_received
            || day.priced_summaries < day.summaries_generated
            || day.priced_calls < day.model_calls;
        out.tokens_partial |= day.measured_chats < day.chat_messages_received
            || day.measured_summaries < day.summaries_generated
            || day.measured_calls < day.model_calls;
        if day.response_time_samples > 0.0 {
            weighted += day.avg_response_time_ms * day.response_time_samples;
            samples += day.response_time_samples;
            if let Some(fastest) = day.fastest_response_ms.filter(|ms| ms.is_finite()) {
                out.fastest_response_ms =
                    Some(out.fastest_response_ms.map_or(fastest, |f| f.min(fastest)));
            }
        }
        for (slot, value) in hours.iter_mut().zip(&day.hourly_activity) {
            *slot += value;
        }
        for (name, count) in &day.top_domains {
            *domains.entry(name).or_default() += count;
        }
        for (name, count) in &day.model_usage {
            *models.entry(name).or_default() += count;
        }
    }
    out.time_saved_seconds = out.words_read / WORDS_PER_MINUTE * 60.0;
    out.avg_response_ms = (samples > 0.0).then(|| weighted / samples);
    out.peak_hour = hours
        .iter()
        .enumerate()
        .filter(|(_, v)| **v > 0.0)
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(h, _)| h as u8);
    if period == 1 {
        out.per_hour = hours.to_vec();
    }
    out.top_domains = top(domains);
    out.models = top(models);
    (out.current_streak, out.longest_streak) = streaks(active, today);
    out
}

/// The largest counts first, at most [`TOP`], ties by name.
fn top(counts: HashMap<&str, f64>) -> Vec<(String, f64)> {
    let mut list: Vec<_> = counts.into_iter().filter(|(_, c)| *c > 0.0).collect();
    list.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    list.into_iter()
        .take(TOP)
        .map(|(n, c)| (n.to_owned(), c))
        .collect()
}

/// The run of active days ending today or yesterday, and the longest run.
fn streaks(mut active: Vec<i64>, today: i64) -> (u32, u32) {
    active.sort_unstable();
    active.dedup();
    let (mut longest, mut run, mut last) = (0u32, 0u32, i64::MIN);
    for &n in &active {
        run = if n == last + 1 { run + 1 } else { 1 };
        longest = longest.max(run);
        last = n;
    }
    let current = if last >= today - 1 { run } else { 0 };
    (current, longest)
}

/// Year, month and day of the month (Howard Hinnant's civil-from-days).
pub fn civil(day: i64) -> (i64, i64, i64) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, doy - (153 * mp + 2) / 5 + 1)
}

pub fn iso(day: i64) -> String {
    let (y, m, d) = civil(day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01 for a `YYYY-MM-DD` date (Howard Hinnant's days-from-civil).
pub fn day_number(date: &str) -> Option<i64> {
    let [a, b, c, d, b'-', e, f, b'-', g, h] = *date.as_bytes() else { return None };
    if ![a, b, c, d, e, f, g, h].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let pair = |x: u8, y: u8| i64::from((x - b'0') * 10 + (y - b'0'));
    let y = pair(a, b) * 100 + pair(c, d);
    let m = pair(e, f);
    let d = pair(g, h);
    let end = match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if d == 0 || d > end {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Usage reported for one response. Costs include zero for a local route.
#[derive(Clone, Copy, Default)]
pub struct Meter {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cost: Option<f64>,
}

/// One thing metldr did, as the day's record counts it.
pub enum Event<'a> {
    /// An answered chat: its tokens when the route reported them, its time and model, and its API
    /// cost when known, including zero for a local route.
    Chat {
        meter: Meter,
        ms: f64,
        model: &'a str,
    },
    /// A page, PDF or email summary: the words read and written, its time, model and site.
    Summary {
        of: Read,
        words_in: f64,
        words_out: f64,
        meter: Meter,
        ms: f64,
        model: &'a str,
        site: &'a str,
    },
    /// A word looked up in the popup.
    Lookup,
    /// Reply suggestions written for an email.
    Replies(f64),
    /// Requests that do not add a chat or summary, including email suggestions.
    Usage {
        suggestions: usize,
        meter: Meter,
        model: &'a str,
    },
}

/// What a summary read, for the count it adds to.
#[derive(Clone, Copy)]
pub enum Read {
    Page,
    Pdf,
    Email,
}

/// `event` added to `day` (a stored record, or null for a new day `date`). Fields the record
/// already holds and this does not touch are kept.
pub fn record(day: serde_json::Value, date: &str, hour: usize, event: &Event) -> serde_json::Value {
    use serde_json::{Map, Value, json};
    let mut map = match day {
        Value::Object(map) => map,
        _ => Map::from_iter([
            ("date".to_owned(), json!(date)),
            ("topDomains".to_owned(), json!({})),
            ("modelUsage".to_owned(), json!({})),
        ]),
    };
    // Fields are found in place; a key is allocated only when the record lacks it.
    fn put(map: &mut Map<String, Value>, key: &str, value: Value) {
        match map.get_mut(key) {
            Some(slot) => *slot = value,
            None => {
                map.insert(key.to_owned(), value);
            }
        }
    }
    fn number(map: &Map<String, Value>, key: &str) -> f64 {
        map.get(key).and_then(Value::as_f64).unwrap_or(0.0)
    }
    fn add(map: &mut Map<String, Value>, key: &str, by: f64) {
        if let Some(slot) = map.get_mut(key) {
            *slot = Value::from(slot.as_f64().unwrap_or(0.0) + by);
        } else {
            map.insert(key.to_owned(), Value::from(by));
        }
    }
    fn usage(map: &mut Map<String, Value>, meter: Meter, measured: &str, priced: &str) {
        if let Some(input) = meter.input {
            add(map, "tokensInput", input as f64);
        }
        if let Some(output) = meter.output {
            add(map, "tokensOutput", output as f64);
        }
        if meter.input.is_some() && meter.output.is_some() {
            add(map, measured, 1.0);
        }
        if let Some(cost) = meter.cost {
            add(map, priced, 1.0);
            add(map, "costUsd", cost);
        }
    }
    fn timed(map: &mut Map<String, Value>, ms: f64) {
        let samples = number(map, "responseTimeSamples");
        let average = number(map, "avgResponseTimeMs");
        put(map, "avgResponseTimeMs", json!((average * samples + ms) / (samples + 1.0)));
        put(map, "responseTimeSamples", json!(samples + 1.0));
        let fastest = map.get("fastestResponseMs").and_then(Value::as_f64).filter(|f| f.is_finite());
        put(map, "fastestResponseMs", json!(fastest.map_or(ms, |f| f.min(ms))));
        let slowest = number(map, "slowestResponseMs").max(ms);
        put(map, "slowestResponseMs", json!(slowest));
    }
    fn count(map: &mut Map<String, Value>, field: &str, key: &str) {
        if key.is_empty() {
            return;
        }
        if let Some(Value::Object(counts)) = map.get_mut(field) {
            add(counts, key, 1.0);
        } else {
            let mut counts = Map::new();
            counts.insert(key.to_owned(), Value::from(1.0));
            put(map, field, Value::Object(counts));
        }
    }
    let interactions = match *event {
        Event::Chat { meter, ms, model } => {
            add(&mut map, "chatMessagesSent", 1.0);
            add(&mut map, "chatMessagesReceived", 1.0);
            usage(&mut map, meter, "measuredChats", "pricedChats");
            timed(&mut map, ms);
            put(&mut map, "usedChat", json!(true));
            count(&mut map, "modelUsage", model);
            2.0
        }
        Event::Summary {
            of,
            words_in,
            words_out,
            meter,
            ms,
            model,
            site,
        } => {
            add(&mut map, "summariesGenerated", 1.0);
            let processed = match of {
                Read::Page => "pagesProcessed",
                Read::Pdf => "pdfsProcessed",
                Read::Email => "emailsProcessed",
            };
            add(&mut map, processed, 1.0);
            add(&mut map, "totalWordsRead", words_in);
            add(&mut map, "totalWordsSummarized", words_out);
            usage(&mut map, meter, "measuredSummaries", "pricedSummaries");
            timed(&mut map, ms);
            put(&mut map, "usedSummary", json!(true));
            count(&mut map, "modelUsage", model);
            count(&mut map, "topDomains", site);
            1.0
        }
        Event::Lookup => {
            add(&mut map, "wordsLookedUp", 1.0);
            put(&mut map, "usedWordLookup", json!(true));
            1.0
        }
        Event::Replies(n) => {
            add(&mut map, "replySuggestionsGenerated", n);
            0.0
        }
        Event::Usage { meter, model, suggestions } => {
            if suggestions != 0 {
                add(&mut map, "replySuggestionsGenerated", suggestions as f64);
            }
            add(&mut map, "modelCalls", 1.0);
            usage(&mut map, meter, "measuredCalls", "pricedCalls");
            count(&mut map, "modelUsage", model);
            0.0
        }
    };
    if interactions > 0.0 && hour < 24 {
        if !map.get("hourlyActivity").is_some_and(Value::is_array) {
            put(&mut map, "hourlyActivity", json!([]));
        }
        if let Some(Value::Array(hours)) = map.get_mut("hourlyActivity") {
            hours.resize_with(24, || json!(0));
            hours[hour] = json!(hours[hour].as_f64().unwrap_or_default() + interactions);
        }
    }
    Value::Object(map)
}

/// The site of `url` as stats count it: its host without `www.`.
pub fn site(url: &str) -> &str {
    let host = metldr_retrieval::web_address(url).split('/').next().unwrap_or_default();
    host.strip_prefix("www.").unwrap_or(host)
}

#[cfg(test)]
mod checks {
    use super::*;
    use serde_json::json;

    fn day(value: serde_json::Value) -> Day {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn custom_dates_count_both_ends_within_the_saved_window() {
        let today = day_number("2024-03-01").unwrap();
        assert_eq!(range_days("2024-02-28", "2024-03-01", today), Ok(3));
        assert_eq!(range_days(&iso(today - 399), &iso(today), today), Ok(400));
        for (from, to) in [(-400, 0), (0, -1), (0, 1)] {
            assert!(range_days(&iso(today + from), &iso(today + to), today).is_err());
        }
    }

    #[test]
    fn a_period_sums_its_days_and_streaks_count_every_day() {
        let all = [
            day(json!({"date":"2026-11-10","summariesGenerated":1})),
            day(
                json!({"date":"2026-11-16","chatMessagesSent":2,"chatMessagesReceived":2,
                "totalWordsRead":400,"avgResponseTimeMs":900,"responseTimeSamples":2,
                "fastestResponseMs":null,"modelUsage":{"m":2}}),
            ),
            day(
                json!({"date":"2026-11-17","wordsLookedUp":3,"avgResponseTimeMs":300,
                "responseTimeSamples":1,"fastestResponseMs":250,"hourlyActivity":[0,5]}),
            ),
        ];
        let s = summarize(&all, "2026-11-18", 7);
        assert_eq!(s.per_day, [0.0, 0.0, 0.0, 0.0, 4.0, 3.0, 0.0]);
        assert_eq!((s.chat_messages, s.lookups, s.summaries), (4.0, 3.0, 0.0));
        assert_eq!(s.time_saved_seconds, 120.0);
        assert_eq!(s.avg_response_ms, Some(700.0));
        assert_eq!(s.fastest_response_ms, Some(250.0));
        assert_eq!(
            (s.current_streak, s.longest_streak, s.peak_hour),
            (2, 2, Some(1))
        );
        assert_eq!(s.models, [("m".to_owned(), 2.0)]);
        assert_eq!(day_number("1970-01-01"), Some(0));
        assert_eq!(day_number("2000-03-01"), Some(11_017));
        assert_eq!(day_number("2000-02-29"), Some(11_016));
        assert_eq!(day_number("1900-02-29"), None);
        assert_eq!(day_number("2026-04-31"), None);
    }

    #[test]
    fn events_add_to_the_day_and_keep_its_other_fields() {
        let chat = Event::Chat {
            meter: Meter { input: Some(100), output: Some(20), cost: Some(0.25) },
            ms: 800.0,
            model: "m",
        };
        let new = record(json!(null), "2026-11-18", 13, &chat);
        assert_eq!(new["date"], "2026-11-18");
        assert_eq!(
            (
                new["chatMessagesSent"].as_f64(),
                new["tokensInput"].as_f64(),
                new["costUsd"].as_f64()
            ),
            (Some(1.0), Some(100.0), Some(0.25))
        );
        let today = summarize(&[day(new.clone())], "2026-11-18", 1);
        assert_eq!(today.peak_hour, Some(13));
        assert_eq!(today.per_hour[13], 2.0);
        assert_eq!(today.per_hour.iter().sum::<f64>(), today.per_day[0]);
        let totals = |entry| summarize(&[day(entry)], "2026-11-18", 7);
        let priced = totals(new.clone());
        assert_eq!(priced.cost_usd, Some(0.25));
        assert!(!priced.cost_partial && !priced.tokens_partial);
        let prior = json!({"date":"2026-11-18","chatMessagesReceived":1});
        assert_eq!(totals(prior.clone()).cost_usd, None);
        let mixed = totals(record(prior, "2026-11-18", 13, &chat));
        assert_eq!(mixed.cost_usd, Some(0.25));
        assert!(mixed.cost_partial && mixed.tokens_partial);
        let mut old = new.clone();
        old["timeInGmail"] = json!(12);
        let summary = Event::Summary {
            of: Read::Page,
            words_in: 900.0,
            words_out: 60.0,
            meter: Meter { input: Some(200), output: Some(80), cost: Some(0.125) },
            ms: 400.0,
            model: "m",
            site: "example.com",
        };
        let legacy = totals(json!({"date":"2026-11-18", "summariesGenerated":1, "tokensOutput":7}));
        assert!(legacy.cost_partial && legacy.tokens_partial);
        let combined = totals(record(old.clone(), "2026-11-18", 13, &summary));
        assert_eq!((combined.tokens_input, combined.tokens_output), (300.0, 100.0));
        assert_eq!(combined.cost_usd, Some(0.375));
        assert!(!combined.cost_partial && !combined.tokens_partial);
        let day = record(
            record(old, "2026-11-18", 13, &summary),
            "2026-11-18",
            14,
            &Event::Lookup,
        );
        assert_eq!(day["avgResponseTimeMs"], 600.0);
        assert_eq!(
            (
                day["fastestResponseMs"].as_f64(),
                day["modelUsage"]["m"].as_f64()
            ),
            (Some(400.0), Some(2.0))
        );
        assert_eq!(
            (
                day["pagesProcessed"].as_f64(),
                day["wordsLookedUp"].as_f64(),
                day["timeInGmail"].as_f64()
            ),
            (Some(1.0), Some(1.0), Some(12.0))
        );
        assert_eq!(day["topDomains"]["example.com"], 1.0);
        let local = Meter { cost: Some(0.0), ..Meter::default() };
        let replies = Event::Usage { meter: local, model: "local", suggestions: 2 };
        let free_aux = record(json!(null), "2026-11-18", 14, &replies);
        assert_eq!(free_aux["replySuggestionsGenerated"].as_f64(), Some(2.0));
        let free_sum = totals(free_aux.clone());
        assert_eq!(free_sum.per_day, [0.0; 7]);
        assert_eq!(free_sum.cost_usd, Some(0.0));
        assert!(!free_sum.cost_partial && free_sum.tokens_partial);
        let meter = Meter { input: Some(12), ..Meter::default() };
        let remote = Event::Usage { meter, model: "remote", suggestions: 0 };
        let missing_sum = totals(record(free_aux, "2026-11-18", 14, &remote));
        assert_eq!((missing_sum.tokens_input, missing_sum.tokens_output), (12.0, 0.0));
        assert!(missing_sum.cost_partial && missing_sum.tokens_partial);
        assert_eq!(site("https://user:pass@www.example.com/a?b#c"), "example.com");
        assert_eq!(site("file://host/path"), "");
    }
}
