//! The Stats page's numbers in the service worker: the per-day records in `metldr-analytics`,
//! summarized for a period, and each answered gateway chat added to today's record.

use super::*;
use crate::stats::{self, Day};
use web_sys::{IdbDatabase, IdbKeyRange, IdbTransactionMode};

/// The analytics database the extension's tracker opens at this version, with these stores.
const DATABASE: &str = "metldr-analytics";
const VERSION: u32 = 2;
const PRUNED: &str = "activityPrunedHour";
const DAYS: &str = "daily_stats";
const STORES: [(&str, &str, &str); 3] = [
    (DAYS, "date", "timeInPanel"),
    ("sessions", "id", "startTime"),
    ("events", "id", "timestamp"),
];

const UNDO_MS: i32 = 30_000;
const EXPIRED: &str = "Undo expired. The reset still applies.";

struct Undo {
    id: String,
    document: String,
    until: f64,
    days: Vec<JsValue>,
}

thread_local! {
    static UNDO: RefCell<Option<Undo>> = const { RefCell::new(None) };
    static CHANGES: RefCell<Option<js_sys::Promise>> = const { RefCell::new(None) };
    static ACTIVE: RefCell<Option<web_sys::IdbTransaction>> = const { RefCell::new(None) };
}

pub(super) fn clear_undo() {
    UNDO.take();
    if let Some(tx) = ACTIVE.take() {
        let _ = tx.abort();
    }
}

// A date alone holds older totals and actions outside chat. New conversations
// use a separate row per UTC day so they can be removed without subtraction.
fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn day_key(key: &str) -> Option<(&str, Option<&str>)> {
    let (date, chat) = match key.split_once('~') {
        Some((date, chat)) if valid_id(chat) => (date, Some(chat)),
        _ => (key, None),
    };
    stats::day_number(date).map(|_| (date, chat))
}

fn dates(from: &str, to: &str) -> Result<IdbKeyRange, Error> {
    IdbKeyRange::bound(&from.into(), &format!("{to}~~").into()).map_err(err)
}

fn marker(chat: &str) -> JsValue {
    JsValue::from_str(&format!("excluded:{chat}"))
}

async fn read_row(store: &web_sys::IdbObjectStore, key: &JsValue) -> Result<JsValue, Error> {
    let request = store.get(key).map_err(err)?;
    idb::done(&request).await
}

async fn excluded(store: &web_sys::IdbObjectStore, chat: &str) -> Result<bool, Error> {
    let found = read_row(store, &marker(chat)).await?;
    Ok(!found.is_undefined())
}

fn hide(store: &web_sys::IdbObjectStore, chat: &str) -> Result<(), Error> {
    store.put(&to_js(&json!({"date":format!("excluded:{chat}")}))).map_err(err)?;
    Ok(())
}

async fn change_chat(msg: &Value, stop: &StreamCancel) -> Result<Value, Error> {
    let id = |field: &str| {
        let value = msg[field].as_str().unwrap_or_default();
        valid_id(value).then_some(value).ok_or("Invalid chat.")
    };
    let chat = id("chat")?;
    let action = msg["action"].as_str().ok_or("Missing action.")?;
    let target = match action {
        "move" => {
            let target = id("target")?;
            if target == chat { return Err("Same chat.".into()); }
            Some(target)
        }
        "status" | "exclude" | "include" | "delete" | "close" => None,
        _ => return Err("Invalid action.".into()),
    };
    let db = database().await?;
    let transaction = db.transaction_with_str_and_mode(DAYS, IdbTransactionMode::Readwrite);
    db.close();
    let tx = transaction.map_err(err)?;
    ACTIVE.replace(Some(tx.clone()));
    let suffix = format!("~{chat}");
    let mut hidden = false;
    // A closed chat leaves its counts in the day's own totals, unless it was excluded.
    let destination = |date: &str, hidden: bool| match target {
        Some(to) => Some(format!("{date}~{to}")),
        None => (action == "close" && !hidden).then(|| date.to_owned()),
    };
    let work: Result<bool, Error> = async {
        stop.check()?;
        let store = tx.object_store(DAYS).map_err(err)?;
        hidden = excluded(&store, chat).await?;
        match action {
            "status" => return Ok(hidden),
            "exclude" => {
                hide(&store, chat)?;
                return Ok(true);
            }
            "include" => {}
            _ => {
                let range = dates("0000-01-01", "9999-12-31")?;
                let keys = store.get_all_keys_with_key(&range).map_err(err)?;
                let keys: js_sys::Array = idb::done(&keys).await?.unchecked_into();
                for key in keys.iter() {
                    let Some(name) = key.as_string() else { continue };
                    let Some(date) = name.strip_suffix(&suffix) else { continue };
                    if stats::day_number(date).is_none() { continue; }
                    if let Some(new) = destination(date, hidden) {
                        let row = read_row(&store, &key).await?;
                        let key = JsValue::from_str(&new);
                        js_sys::Reflect::set(&row, &"date".into(), &key).map_err(err)?;
                        let current = read_row(&store, &key).await?;
                        store.put(&combine(&row, &current)?).map_err(err)?;
                    }
                    store.delete(&key).map_err(err)?;
                }
                if let Some(to) = target.filter(|_| hidden) {
                    hide(&store, to)?;
                }
            }
        }
        store.delete(&marker(chat)).map_err(err)?;
        Ok(false)
    }.await;
    let result = finish(&tx, work).await?;
    if matches!(action, "delete" | "move" | "close") {
        // A reset snapshot must never bring a deleted chat back.
        UNDO.with_borrow_mut(|slot| {
            if let Some(snapshot) = slot {
                snapshot.days.retain(|row| {
                    let Some(key) = get(row, "date").as_string() else { return true };
                    let Some(date) = key.strip_suffix(&suffix) else { return true };
                    let Some(new) = destination(date, hidden) else { return false };
                    js_sys::Reflect::set(row, &"date".into(), &new.into()).unwrap_or(false)
                });
            }
        });
    }
    Ok(json!({"ok":true,"excluded":result}))
}

async fn finish<T>(tx: &web_sys::IdbTransaction, result: Result<T, Error>) -> Result<T, Error> {
    let result = match result {
        Ok(value) => idb::finished(tx).await.map(|_| value),
        Err(error) => {
            let _ = tx.abort();
            Err(error)
        }
    };
    ACTIVE.take();
    result
}

// Page through values in key order. Leave non-date records in place.
async fn daily_rows(store: &web_sys::IdbObjectStore, stop: &StreamCancel) -> Result<Vec<JsValue>, Error> {
    const BATCH: u32 = 128;
    let mut rows = Vec::new();
    let mut lower = JsValue::from_str("0000-01-01");
    let mut exclusive = false;
    let mut units = 0;
    loop {
        let range = IdbKeyRange::bound_with_lower_open_and_upper_open(
            &lower, &"9999-12-31~~".into(), exclusive, false,
        ).map_err(err)?;
        let request = store.get_all_with_key_and_limit(&range, BATCH).map_err(err)?;
        let page: js_sys::Array = idb::done(&request).await?.unchecked_into();
        stop.check()?;
        for row in page.iter() {
            let Some(key) = get(&row, "date").as_string() else { continue };
            if day_key(&key).is_some() {
                units += js_sys::JSON::stringify(&row).map_err(err)?.length() as u64;
                if units > 2 * 1024 * 1024 || rows.len() >= 8192 {
                    return Err("Too much activity to keep an undo copy. Nothing changed.".into());
                }
                rows.push(row);
            }
        }
        if page.length() < BATCH {
            return Ok(rows);
        }
        lower = get(&page.get(BATCH - 1), "date");
        exclusive = true;
    }
}

fn combine(old: &JsValue, new: &JsValue) -> Result<JsValue, Error> {
    if new.is_undefined() { return Ok(old.clone()); }
    let combined = stats::merge_day(from_js(old), from_js(new))?;
    Ok(to_js(&combined))
}

fn restore(store: &web_sys::IdbObjectStore, fresh: Vec<JsValue>, document: &str, id: &str) -> Result<(), Error> {
    let by_date = |day: JsValue| (get(&day, "date").as_string(), day);
    let mut recent: HashMap<_, _> = fresh.into_iter().map(by_date).collect();
    UNDO.with_borrow(|slot| {
        let saved = slot.as_ref().ok_or(EXPIRED)?;
        if saved.id != id || saved.document != document || js_sys::Date::now() >= saved.until {
            return Err(EXPIRED.into());
        }
        for row in &saved.days {
            let key = get(row, "date").as_string();
            // A move during the undo window can bring two saved rows to the same key.
            let new = recent.entry(key).or_insert(JsValue::UNDEFINED);
            *new = combine(row, new)?;
            store.put(new).map_err(err)?;
        }
        Ok(())
    })
}

async fn change(document: &str, undo: Option<&str>, stop: &StreamCancel) -> Result<Value, Error> {
    let db = database().await?;
    let transaction = db.transaction_with_str_and_mode(DAYS, IdbTransactionMode::Readwrite);
    db.close();
    let tx = transaction.map_err(err)?;
    ACTIVE.replace(Some(tx.clone()));
    let work: Result<_, Error> = async {
        stop.check()?;
        let store = tx.object_store(DAYS).map_err(err)?;
        let days = daily_rows(&store, stop).await?;
        if let Some(id) = undo {
            restore(&store, days, document, id)?;
            return Ok(None);
        }
        let crypto = get(&js_sys::global(), "crypto").dyn_into::<web_sys::Crypto>().map_err(err)?;
        let id = crypto.random_uuid();
        for row in &days {
            store.delete(&get(row, "date")).map_err(err)?;
        }
        Ok(Some((id, days)))
    }.await;
    let saved = finish(&tx, work).await?;
    UNDO.take();
    stop.check()?;
    let Some((id, days)) = saved else {
        return Ok(json!({"ok": true}));
    };
    if days.is_empty() {
        return Ok(json!({"ok": true, "removed": 0}));
    }
    let until = js_sys::Date::now() + f64::from(UNDO_MS);
    let reply = json!({"ok": true, "removed": days.len(), "undoId": id, "until": until});
    UNDO.replace(Some(Undo { id: id.clone(), document: document.into(), until, days }));
    spawn_local(async move {
        let _ = JsFuture::from(timer(UNDO_MS)).await;
        UNDO.with_borrow_mut(|slot| { slot.take_if(|saved| saved.id == id); });
    });
    Ok(reply)
}

pub(super) async fn edit(sender: &Value, msg: &Value, stop: &StreamCancel) -> Value {
    // Chrome can omit documentId in the side panel. Bind undo to that
    // panel's in-memory nonce without accepting a tab's claimed identity.
    let document = match sender["documentId"].as_str() {
        Some(id) if !id.is_empty() => Some(id.to_owned()),
        None if sender["tab"].is_null() => msg["panelId"].as_str()
            .filter(|id| valid_id(id)).map(|id| format!("panel:{id}")),
        _ => None,
    };
    idb::in_line(&CHANGES, async {
        if !stop.consented().await {
            return json!({"ok": false, "error": "Data access is required."});
        }
        let result = match (msg["type"].as_str(), document.as_deref()) {
            (Some("STATS_CHAT"), _) => change_chat(msg, stop).await,
            (Some("STATS_RESET" | "STATS_UNDO"), None) => Err("Open Stats in a new panel.".into()),
            (Some("STATS_RESET"), Some(id)) => change(id, None, stop).await,
            (Some("STATS_UNDO"), Some(id)) => change(id, Some(msg["undoId"].as_str().unwrap_or_default()), stop).await,
            _ => return Value::Null,
        };
        match result {
            Ok(reply) => reply,
            Err(error) => json!({"ok": false, "error": error}),
        }
    }).await
}

/// Keep earlier days for streaks, but exclude activity after a custom end date.
pub(super) async fn stats_summary(request: &Value) -> JsValue {
    let hour = utc_hour();
    let now = hour.div_euclid(24);
    let today = stats::iso(now);
    let (end, days) = match (request.get("from"), request.get("to")) {
        (None, None) => {
            let days = request["days"].as_u64().unwrap_or(7);
            (today.as_str(), days.clamp(1, stats::DAYS_KEPT.into()) as u32)
        }
        (Some(Value::String(from)), Some(Value::String(to))) => {
            let Ok(days) = stats::range_days(from, to, now) else { return JsValue::NULL };
            (to.as_str(), days)
        }
        _ => return JsValue::NULL,
    };
    let first = stats::iso(now + 1 - i64::from(stats::DAYS_KEPT));
    let Ok(range) = dates(&first, end) else { return JsValue::NULL };
    let all: Option<Vec<Day>> = match database().await {
        Ok(db) => {
            let read = async {
                let store = db
                    .transaction_with_str(DAYS)
                    .and_then(|tx| tx.object_store(DAYS))
                    .map_err(err)?;
                let markers = IdbKeyRange::bound(&"excluded:".into(), &"excluded:~".into()).map_err(err)?;
                let hidden = store.get_all_keys_with_key(&markers).map_err(err)?;
                let data = store.get_all_with_key(&range).map_err(err)?;
                let hidden: Vec<String> = decode_js(&idb::done(&hidden).await?).ok_or("Invalid exclusions.")?;
                let hidden: std::collections::HashSet<_> = hidden.iter()
                    .filter_map(|name| name.strip_prefix("excluded:"))
                    .collect();
                let mut rows: Vec<Day> = decode_js(&idb::done(&data).await?).ok_or("Invalid stats.")?;
                rows.retain_mut(|row| {
                    if let Some((_, Some(id))) = day_key(&row.date) {
                        if hidden.contains(id) { return false; }
                        row.date.truncate(10);
                    }
                    true
                });
                Ok::<_, Error>(rows)
            };
            let found = read.await;
            db.close();
            found.ok()
        }
        Err(_) => None,
    };
    let Some(mut all) = all else { return JsValue::NULL };
    // The last write may have happened before the current hourly window.
    let edge = stats::iso(now - 2);
    let cutoff = hour.rem_euclid(24) as usize + 1;
    for day in &mut all {
        if day.date < edge {
            day.hourly_activity.clear();
        } else if day.date == edge {
            let end = cutoff.min(day.hourly_activity.len());
            day.hourly_activity[..end].fill(0.0);
        } else if day.date == today {
            day.hourly_activity.truncate(cutoff);
        }
    }
    to_js(&stats::summarize(&all, end, days))
}

pub(super) fn meter(usage: Usage, model: &str, remote: Option<bool>) -> stats::Meter {
    let usage = usage.checked_details();
    let cost = match remote {
        Some(true) => metldr_conversation::price(model).and_then(|price| usage.cost(price)),
        Some(false) => Some(0.0),
        None => None,
    };
    stats::Meter {
        input: usage.input, output: usage.output, cost,
        cached: usage.cached, written: usage.written, reasoning: usage.reasoning,
        ..Default::default()
    }
}

pub(super) async fn record_chat(usage: Usage, ms: f64, model: &str, remote: Option<bool>, chat: Option<&str>) {
    let meter = meter(usage, model, remote);
    count(&stats::Event::Chat { meter, ms, model }, chat).await;
}

/// Count a model request separately from the action that prompted it.
pub(super) fn record_usage(usage: Option<Usage>, model: String, remote: bool) {
    let meter = meter(usage.unwrap_or_default(), &model, Some(remote));
    record_meter(meter, model, 0);
}

pub(super) fn record_meter(meter: stats::Meter, model: String, suggestions: usize) {
    spawn_local(async move {
        record(&stats::Event::Usage { meter, model: &model, suggestions }).await;
    });
}

/// Record an action outside a chat. A failed write only loses the count.
pub(super) async fn record(event: &stats::Event<'_>) {
    count(event, None).await;
}

async fn count(event: &stats::Event<'_>, chat: Option<&str>) {
    if chat.is_some_and(|id| !valid_id(id)) { return; }
    let consent = CONTENT.with_borrow(Rc::clone);
    let hour = utc_hour();
    idb::in_line(&CHANGES, async {
        if consent.consented().await {
            write(event, chat, hour, &consent).await;
        }
    }).await
}

async fn write(event: &stats::Event<'_>, chat: Option<&str>, hour: i64, consent: &StreamCancel) {
    let date = stats::iso(hour.div_euclid(24));
    let Ok(db) = database().await else { return };
    let recorded = async {
        let tx = db
            .transaction_with_str_and_mode(DAYS, IdbTransactionMode::Readwrite)
            .map_err(err)?;
        let store = tx.object_store(DAYS).map_err(err)?;
        let key = if let Some(id) = chat {
            if excluded(&store, id).await? { return Ok(false); }
            format!("{date}~{id}")
        } else { date.clone() };
        let day = from_js(&read_row(&store, &key.as_str().into()).await?);
        let marked = if chat.is_some() {
            let base = read_row(&store, &date.as_str().into()).await?;
            get(&base, PRUNED).as_f64()
        } else {
            day[PRUNED].as_f64()
        };
        let due = marked.is_none_or(|last| last < hour as f64);
        consent.check()?;
        let updated = stats::record(day, &key, hour.rem_euclid(24) as usize, event);
        store.put(&to_js(&updated)).map_err(err)?;
        ACTIVE.replace(Some(tx.clone()));
        finish(&tx, Ok(due)).await
    };
    if let Ok(true) = recorded.await {
        let _ = retain_activity(&db, &date, hour).await;
    }
    db.close();
}

/// Counts what the extension's page tools did: `{kind: "summary", email, wordsIn, wordsOut,
/// ms, model, url}`, `{kind: "lookup"}` or `{kind: "replies", count}`; and a finished
/// companion run, `{kind: "run", usage, remote, ms, model}`, as one chat.
pub(super) async fn stats_record(event: &Value) {
    let chat = event["chat"].as_str();
    let number = |key: &str| event[key].as_f64().unwrap_or(0.0);
    let text = |key: &str| event[key].as_str().unwrap_or_default();
    match text("kind") {
        "summary" => {
            let summary = stats::Event::Summary {
                of: if event["email"] == true { stats::Read::Email } else { stats::Read::Page },
                words_in: number("wordsIn"),
                words_out: number("wordsOut"),
                meter: stats::Meter::default(),
                ms: number("ms"),
                model: text("model"),
                site: stats::site(text("url")),
            };
            record(&summary).await;
        }
        "run" if event.get("usage").is_some() => {
            let usage = serde::Deserialize::deserialize(&event["usage"]).unwrap_or_default();
            let model = text("model");
            let mut meter = meter(usage, model, event["remote"].as_bool());
            // Older panels sent totals without saying which steps reported details.
            meter.partial = serde::Deserialize::deserialize(&event["partial"]).unwrap_or([true; 3]);
            count(&stats::Event::Chat { meter, ms: number("ms"), model }, chat).await;
        }
        // Panels still open during an update send counts without route information.
        "run" => {
            let meter = stats::Meter {
                input: event["input"].as_u64(),
                output: event["output"].as_u64(),
                ..Default::default()
            };
            count(&stats::Event::Chat { meter, ms: number("ms"), model: text("model") }, chat).await;
        }
        "lookup" => record(&stats::Event::Lookup).await,
        "replies" => record(&stats::Event::Replies(number("count"))).await,
        _ => {}
    }
}

/// Whole hours since the Unix epoch.
fn utc_hour() -> i64 {
    (js_sys::Date::now() as i64).div_euclid(3_600_000)
}

/// Keep the cleanup marker with today's count so a worker restart cannot repeat a day's scan.
/// A failed cleanup rolls back separately from the user's new count.
async fn retain_activity(db: &IdbDatabase, date: &str, hour: i64) -> Result<(), Error> {
    let consent = CONTENT.with_borrow(Rc::clone);
    if !consent.consented().await {
        return Ok(());
    }
    let tx = db.transaction_with_str_and_mode(DAYS, IdbTransactionMode::Readwrite).map_err(err)?;
    let clean: Result<(), Error> = async {
        let store = tx.object_store(DAYS).map_err(err)?;
        let current = read_row(&store, &date.into()).await?;
        let marked = get(&current, PRUNED).as_f64();
        let current = if current.is_undefined() { to_js(&json!({"date":date})) } else { current };
        if !current.is_object() || marked.is_some_and(|last| last >= hour as f64) {
            return Ok(());
        }
        let today = hour.div_euclid(24);
        let first = stats::iso(today + 1 - i64::from(stats::DAYS_KEPT));
        let edge = stats::iso(today - 2);

        // Preserve unrelated keys and extension fields from earlier versions.
        const BATCH: u32 = 128;
        let mut lower = JsValue::from_str("0000-01-01");
        let upper = JsValue::from_str(&first);
        let mut exclusive = false;
        loop {
            let range = IdbKeyRange::bound_with_lower_open_and_upper_open(
                &lower, &upper, exclusive, true,
            ).map_err(err)?;
            let keys = store.get_all_keys_with_key_and_limit(&range, BATCH).map_err(err)?;
            let keys: js_sys::Array = idb::done(&keys).await?.unchecked_into();
            consent.check()?;
            for key in keys.iter() {
                let Some(date) = key.as_string() else { continue };
                if day_key(&date).is_some() {
                    store.delete(&key).map_err(err)?;
                }
            }
            if keys.length() < BATCH {
                break;
            }
            // Advance past malformed keys too, even if the whole batch was kept.
            lower = keys.get(BATCH - 1);
            exclusive = true;
        }
        let range = dates(if marked.is_none() { &first } else { &edge }, &edge)?;
        let records = store.get_all_with_key(&range).map_err(err)?;
        let rows: js_sys::Array = idb::done(&records).await?.unchecked_into();
        consent.check()?;
        let cutoff = hour.rem_euclid(24) as u32 + 1;
        for row in rows.iter() {
            let Some(key) = get(&row, "date").as_string() else { continue };
            let Some((day, _)) = day_key(&key) else { continue };
            let hours = get(&row, "hourlyActivity");
            let object = row.unchecked_ref::<js_sys::Object>();
            let marker = !get(&row, PRUNED).is_undefined();
            if marker {
                js_sys::Reflect::delete_property(object, &PRUNED.into()).map_err(err)?;
            }
            if let Ok(hours) = hours.dyn_into::<js_sys::Array>() {
                if day == edge && cutoff < 24 {
                    if !marker && (0..cutoff).all(|i| hours.get(i).as_f64() == Some(0.0)) {
                        continue;
                    }
                    hours.fill(&0.into(), 0, cutoff);
                } else {
                    js_sys::Reflect::delete_property(object, &"hourlyActivity".into()).map_err(err)?;
                }
            } else if !marker {
                continue;
            }
            store.put(&row).map_err(err)?;
        }
        js_sys::Reflect::set(&current, &PRUNED.into(), &(hour as f64).into()).map_err(err)?;
        store.put(&current).map_err(err)?;
        Ok(())
    }.await;
    if let Err(error) = clean {
        let _ = tx.abort();
        return Err(error);
    }
    idb::finished(&tx).await
}

/// The analytics database, created with the tracker's stores and indexes when it is missing.
async fn database() -> Result<IdbDatabase, Error> {
    idb::open(DATABASE, VERSION, |db, _| {
        for (name, key, index) in STORES {
            if let Some(store) = idb::add_store(db, name, key) {
                let _ = store.create_index_with_str(index, index);
            }
        }
    })
    .await
}
