//! A page's summary for the page tools: read from the cache by address, else written by the
//! preferred route, cached and counted in stats. The cache's schema is the extension's; this
//! never creates it.

use super::*;
use crate::{page, stats as counts};
use web_sys::{IdbDatabase, IdbTransactionMode};

pub(super) const CACHE: &str = "metldr_cache";
pub(super) const PAGES: &str = "page_cache";
/// How long a page summary is kept: a week, then the page is summarized again.
const KEEP_MS: f64 = 7.0 * 24.0 * 3_600_000.0;
/// About how many words a summary picked from the page's own sentences holds.
const FIRST_SUMMARY_WORDS: usize = 90;

/// The page as the extension's extractor read it.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    title: String,
    #[serde(default)]
    url: Option<String>,
    content: String,
    author: Option<String>,
    publish_date: Option<String>,
    publication: Option<String>,
    word_count: Option<f64>,
    read_time: Option<String>,
    extraction_time: Option<f64>,
    /// The page's type: `application/pdf` for the text an extension page read from a PDF.
    #[serde(default)]
    content_type: Option<String>,
}

/// The cache, when the extension has made it; opening never creates it.
pub(super) async fn cache() -> Option<IdbDatabase> {
    let db = idb::existing(CACHE).await?;
    if db.object_store_names().contains(PAGES) {
        Some(db)
    } else {
        db.close();
        None
    }
}

pub(super) fn fresh(record: &JsValue) -> bool {
    let keep = get(record, "ttl").as_f64().unwrap_or(KEEP_MS).min(KEEP_MS);
    fresh_record(record, keep)
}

pub(super) fn saved(record: &JsValue) -> Option<Value> {
    fresh(record).then(|| from_js(&get(record, "summary"))).filter(Value::is_object)
}

async fn cached(url: &str) -> Option<Value> {
    let db = cache().await?;
    let read = async {
        let store = db
            .transaction_with_str(PAGES)
            .and_then(|tx| tx.object_store(PAGES))
            .ok()?;
        let record = idb::done(&store.get(&url.into()).ok()?).await.ok()?;
        saved(&record)
    };
    let found = read.await;
    db.close();
    found
}

async fn keep(url: &str, summary: &Value, stop: &StreamCancel) {
    let Some(db) = cache().await else { return };
    let entry =
        json!({"url": url, "summary": summary, "timestamp": js_sys::Date::now(), "ttl": KEEP_MS});
    let written = async {
        stop.check()?;
        let tx = db
            .transaction_with_str_and_mode(PAGES, IdbTransactionMode::Readwrite)
            .map_err(err)?;
        tx.object_store(PAGES)
            .and_then(|store| store.put(&to_js(&entry)))
            .map_err(err)?;
        idb::finished(&tx).await
    };
    let _ = written.await;
    db.close();
}

/// The summary of `page`: `{title, bullets, timing, ...}`, the cached one unless `force`.
pub(super) async fn gateway_page_summary(page: Value, force: bool, stop: &StreamCancel) -> Result<Value, Error> {
    let started = js_sys::Date::now();
    let page: Page = serde_json::from_value(page).map_err(|_| "That page is not valid.")?;
    let url = page.url.as_deref().filter(|url| !url.is_empty());
    if !force
        && let Some(mut summary) = match url {
            Some(url) => cached(url).await,
            None => None,
        }
    {
        summary["timing"]["cached"] = json!(true);
        summary["timing"]["total"] = json!((js_sys::Date::now() - started).round());
        return Ok(summary);
    }
    stop.check()?;
    let asked = js_sys::Date::now();
    let written = summarized(&page.content, &page.title, url.unwrap_or_default(), stop).await;
    stop.check()?;
    let (text, model, meter) = match written {
        Ok(written) => written,
        // With no model to write one, the page's own central sentences, never cached, so the
        // first summary after a model is set up replaces it.
        Err(error) if error == NO_ROUTE => {
            let picked = page::extract::first_summary(&page.content, FIRST_SUMMARY_WORDS);
            if picked.is_empty() {
                return Err(error);
            }
            let timing = json!({"extraction": page.extraction_time.unwrap_or(0.0), "llm": 0,
                "total": (js_sys::Date::now() - started).round(), "cached": false, "model": ""});
            return Ok(json!({"title": page.title, "author": page.author,
                "publishDate": page.publish_date, "publication": page.publication, "bullets": picked,
                "readTime": page.read_time, "wordCount": page.word_count, "quick": true,
                "timestamp": js_sys::Date::now(), "timing": timing}));
        }
        Err(error) => return Err(error),
    };
    let llm = (js_sys::Date::now() - asked).round();
    // An empty reply is an error to try again, not a summary to keep for a week.
    let bullets = page::bullets(&text);
    if bullets.is_empty() {
        stats::record_meter(meter, model, 0);
        return Err("The model wrote no summary.".into());
    }
    let words_out = bullets
        .iter()
        .map(|b| b.split_whitespace().count())
        .sum::<usize>() as f64;
    let timing = json!({"extraction": page.extraction_time.unwrap_or(0.0), "llm": llm,
        "total": (js_sys::Date::now() - started).round(), "cached": false, "model": model});
    let summary = json!({"title": page.title, "author": page.author, "publishDate": page.publish_date,
        "publication": page.publication, "bullets": bullets, "readTime": page.read_time,
        "wordCount": page.word_count, "timestamp": js_sys::Date::now(),
        "timing": timing});
    if let Some(url) = url {
        keep(url, &summary, stop).await;
        stop.check()?;
    }
    let event = counts::Event::Summary {
        of: if page.content_type.as_deref() == Some("application/pdf") { counts::Read::Pdf } else { counts::Read::Page },
        words_in: page.word_count.unwrap_or(0.0),
        words_out,
        meter,
        ms: llm,
        model: &model,
        site: counts::site(url.unwrap_or_default()),
    };
    stats::record(&event).await;
    Ok(summary)
}

/// Page summaries, search chunks and vectors share one store. Clear their source
/// hashes in the same transaction, leaving the separate email stores alone.
pub(super) async fn summary_cache_clear() -> Result<(), JsValue> {
    let Some(db) = idb::try_existing(CACHE).await.map_err(js_error)? else {
        search_store::reset();
        return Ok(());
    };
    let cleared = async {
        let existing = db.object_store_names();
        let stores = [PAGES, search_store::HASHES].into_iter().filter(|name| existing.contains(name));
        let names: js_sys::Array = stores.clone().map(JsValue::from).collect();
        if names.length() == 0 {
            search_store::reset();
            return Ok(());
        }
        let tx = db.transaction_with_str_sequence_and_mode(&names, IdbTransactionMode::Readwrite).map_err(err)?;
        for name in stores {
            if let Err(error) = tx.object_store(name).and_then(|s| s.clear()) {
                let _ = tx.abort();
                return Err(err(error));
            }
        }
        // New reads and writes now queue behind the clear. Retire earlier work
        // before yielding, so it cannot publish a result or refill either store.
        search_store::reset();
        idb::finished(&tx).await
    };
    let cleared = cleared.await;
    db.close();
    cleared.map_err(|_| js_error("The cached summaries could not be cleared."))
}
