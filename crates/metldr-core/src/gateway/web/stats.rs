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
    let Ok(range) = IdbKeyRange::bound(&first.into(), &end.into()) else { return JsValue::NULL };
    let all: Option<Vec<Day>> = match database().await {
        Ok(db) => {
            let read = async {
                let store = db
                    .transaction_with_str(DAYS)
                    .and_then(|tx| tx.object_store(DAYS))
                    .map_err(err)?;
                idb::done(&store.get_all_with_key(&range).map_err(err)?).await
            };
            let found = read.await;
            db.close();
            found.ok().and_then(|records| decode_js(&records))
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
    let cost = match remote {
        Some(true) => metldr_conversation::price(model).and_then(|price| usage.cost(price)),
        Some(false) => Some(0.0),
        None => None,
    };
    stats::Meter { input: usage.input, output: usage.output, cost }
}

pub(super) async fn record_chat(usage: Usage, ms: f64, model: &str, remote: Option<bool>) {
    let meter = meter(usage, model, remote);
    record(&stats::Event::Chat { meter, ms, model }).await;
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

/// `event` added to today's record in one read and one write; a failure only loses the count.
pub(super) async fn record(event: &stats::Event<'_>) {
    let hour = utc_hour();
    let date = stats::iso(hour.div_euclid(24));
    let Ok(db) = database().await else { return };
    let recorded = async {
        let tx = db
            .transaction_with_str_and_mode(DAYS, IdbTransactionMode::Readwrite)
            .map_err(err)?;
        let store = tx.object_store(DAYS).map_err(err)?;
        let day = from_js(&idb::done(&store.get(&date.as_str().into()).map_err(err)?).await?);
        let due = day[PRUNED].as_i64().is_none_or(|last| last < hour);
        let updated = stats::record(day, &date, hour.rem_euclid(24) as usize, event);
        store.put(&to_js(&updated)).map_err(err)?;
        idb::finished(&tx).await.map(|_| due)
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
            record_chat(usage, number("ms"), text("model"), event["remote"].as_bool()).await;
        }
        // Panels still open during an update send counts without route information.
        "run" => {
            let meter = stats::Meter { input: event["input"].as_u64(), output: event["output"].as_u64(), cost: None };
            record(&stats::Event::Chat { meter, ms: number("ms"), model: text("model") }).await;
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
        let current = idb::done(&store.get(&date.into()).map_err(err)?).await?;
        let marked = get(&current, PRUNED).as_f64();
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
                if stats::day_number(&date).is_some() {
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
        let rows: js_sys::Array = if marked.is_none() {
            let range = IdbKeyRange::bound(&first.into(), &edge.as_str().into()).map_err(err)?;
            let records = store.get_all_with_key(&range).map_err(err)?;
            idb::done(&records).await?.unchecked_into()
        } else {
            let boundary = store.get(&edge.as_str().into()).map_err(err)?;
            js_sys::Array::of1(&idb::done(&boundary).await?)
        };
        consent.check()?;
        let cutoff = hour.rem_euclid(24) as u32 + 1;
        for row in rows.iter() {
            let Some(key) = get(&row, "date").as_string() else { continue };
            if stats::day_number(&key).is_none() {
                continue;
            }
            let hours = get(&row, "hourlyActivity");
            let object = row.unchecked_ref::<js_sys::Object>();
            let marker = !get(&row, PRUNED).is_undefined();
            if marker {
                js_sys::Reflect::delete_property(object, &PRUNED.into()).map_err(err)?;
            }
            if let Ok(hours) = hours.dyn_into::<js_sys::Array>() {
                if key == edge && cutoff < 24 {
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
