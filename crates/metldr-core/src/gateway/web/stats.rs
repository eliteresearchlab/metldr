//! The Stats page's numbers in the service worker: the per-day records in `metldr-analytics`,
//! summarized for a period, and each answered gateway chat added to today's record.

use super::*;
use crate::stats::{self, Day};
use web_sys::{IdbDatabase, IdbTransactionMode};

/// The analytics database the extension's tracker opens at this version, with these stores.
const DATABASE: &str = "metldr-analytics";
const VERSION: u32 = 2;
const DAYS: &str = "daily_stats";
const STORES: [(&str, &str, &str); 3] = [
    (DAYS, "date", "timeInPanel"),
    ("sessions", "id", "startTime"),
    ("events", "id", "timestamp"),
];

/// Keep earlier days for streaks, but exclude activity after a custom end date.
pub(super) async fn stats_summary(request: &Value) -> JsValue {
    let today = date_key(&js_sys::Date::new_0());
    let Some(now) = stats::day_number(&today) else { return JsValue::NULL };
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
    let Ok(range) = web_sys::IdbKeyRange::bound(&first.into(), &end.into()) else { return JsValue::NULL };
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
    let Some(all) = all else { return JsValue::NULL };
    to_js(&json!(stats::summarize(&all, end, days)))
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

/// `event` added to today's record in one read and one write; a failure only loses the count.
pub(super) async fn record(event: &stats::Event<'_>) {
    let now = js_sys::Date::new_0();
    let Ok(db) = database().await else { return };
    let recorded = async {
        let tx = db
            .transaction_with_str_and_mode(DAYS, IdbTransactionMode::Readwrite)
            .map_err(err)?;
        let store = tx.object_store(DAYS).map_err(err)?;
        let date = date_key(&now);
        let day = from_js(&idb::done(&store.get(&date.as_str().into()).map_err(err)?).await?);
        store
            .put(&to_js(&stats::record(day, &date, now.get_utc_hours() as usize, event)))
            .map_err(err)?;
        idb::finished(&tx).await
    };
    let _ = recorded.await;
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

/// UTC date used as the IndexedDB key.
fn date_key(now: &js_sys::Date) -> String {
    let mut date = String::from(now.to_iso_string());
    date.truncate(10);
    date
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
