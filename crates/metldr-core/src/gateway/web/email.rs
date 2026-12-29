//! Email summaries and reply suggestions for the Gmail tools: kept in the cache by email id,
//! written by the preferred route, indexed for search and counted in stats (see `crate::email`).

use super::*;
use super::background::ReplyOpening;
use crate::{email, stats as counts};
use web_sys::IdbTransactionMode;

pub(super) const SUMMARIES: &str = "email_summaries";
pub(super) const REPLIES: &str = "email_replies";
pub(super) const SESSIONS: &str = "email_sessions";
/// How long an email's summary, replies and message count are kept: 30 days.
const KEEP_MS: f64 = 30.0 * 24.0 * 3_600_000.0;

/// Deletes email records older than [`KEEP_MS`], or written before records had a time.
pub(super) async fn prune() {
    let Some(db) = page_summary::cache().await else { return };
    let run = async {
        let names = js_sys::Array::of3(&SUMMARIES.into(), &REPLIES.into(), &SESSIONS.into());
        let tx = db.transaction_with_str_sequence_and_mode(&names, IdbTransactionMode::Readwrite).ok()?;
        for name in [SUMMARIES, REPLIES, SESSIONS] {
            let store = tx.object_store(name).ok()?;
            let all = idb::done(&store.get_all().ok()?).await.ok()?;
            for record in all.dyn_into::<js_sys::Array>().ok()?.iter() {
                if !fresh_record(&record, KEEP_MS) {
                    let _ = store.delete(&get(&record, "emailId"));
                }
            }
        }
        idb::finished(&tx).await.ok()
    };
    let _ = run.await;
    db.close();
}

fn kept(record: &JsValue, field: &str) -> Option<JsValue> {
    fresh_record(record, KEEP_MS).then(|| get(record, field))
}

pub(super) fn cached_field(record: &JsValue, field: &str) -> Option<Value> {
    kept(record, field).map(|value| from_js(&value))
}

async fn record(store: &str, id: &JsValue) -> Option<JsValue> {
    let db = page_summary::cache().await?;
    let found = async {
        let store = db.transaction_with_str(store).and_then(|tx| tx.object_store(store)).ok()?;
        idb::done(&store.get(id).ok()?).await.ok()
    };
    let record = found.await;
    db.close();
    record
}

/// One field from the record kept for `id` in `store`.
async fn read(store: &str, id: &str, field: &str) -> Option<Value> {
    cached_field(&record(store, &id.into()).await?, field)
}

/// Keeps `value` for `id` in `store` as `{emailId, value}`; `None` deletes it.
async fn write(
    store: &str, id: &str, value: Option<&Value>, edit: Option<&ReplyEdit<'_>>, job: Option<&ReplyOpening<'_>>,
    stop: &StreamCancel,
) -> Result<(), Error> {
    let db = page_summary::cache().await.ok_or("The email cache is unavailable.")?;
    let written = async {
        if let Some(job) = job { job.check().await?; }
        if let Some(edit) = edit { edit.check()?; }
        stop.check()?;
        let tx = db.transaction_with_str_and_mode(store, IdbTransactionMode::Readwrite).map_err(err)?;
        let files = tx.object_store(store).map_err(err)?;
        match value {
            Some(value) => files.put(&to_js(&json!({"emailId": id, "value": value, "timestamp": js_sys::Date::now()}))),
            None => files.delete(&id.into()),
        }
        .map_err(err)?;
        idb::finished(&tx).await
    };
    let result = written.await;
    db.close();
    result
}

/// The model's JSON answer to `prompt` on the preferred route, and the model.
async fn answer(
    system: &str, prompt: String, schema: &Value,
    reply_job: Option<(&ReplyOpening<'_>, &ReplyEdit<'_>)>, stop: &StreamCancel,
) -> Result<(Value, String, counts::Meter), Error> {
    stop.check()?;
    let target = target(None, None).await?;
    let model = target.model.clone();
    let remote = target.remote();
    let system = &crate::page::with_notes(system, &notes().await?);
    let messages = [Message { pictures: Vec::new(), role: Role::User, content: prompt }];
    crate::gateway::check_conversation(system, &messages).map_err(str::to_owned)?;
    if let Some((job, edit)) = reply_job {
        job.check().await?;
        edit.check()?;
    }
    let (text, usage) = reply(target, system, &messages, Some(schema), stop, &mut |_| {}).await?;
    let meter = stats::meter(usage.unwrap_or_default(), &model, Some(remote));
    let Some(parsed) = email::parse_json(&text) else {
        stats::record_meter(meter, model, 0);
        return Err("The model did not answer with JSON.".into());
    };
    Ok((parsed, model, meter))
}

fn source(id: &str, title: &str, stop: &Rc<StreamCancel>) -> search_store::Source {
    search_store::Source { stop: stop.clone(), id: id.into(), url: format!("email://{id}"), kind: "email", title: title.into() }
}

/// Replies kept for `id` that are worth sending, if any.
async fn kept_replies(id: &str) -> Option<Vec<Value>> {
    let Value::Array(mut replies) = read(REPLIES, id, "value").await? else { return None };
    replies.retain(email::cacheable_reply);
    (!replies.is_empty()).then_some(replies)
}

// Keep only outstanding edits. A refresh supersedes an older model answer,
// including while IndexedDB opens, without blocking work on other threads.
#[derive(PartialEq)]
enum Edit { Summary, Replies, Insert }

thread_local! {
    static EDITS: RefCell<HashMap<String, Rc<Edit>>> = RefCell::default();
}

pub(super) struct ReplyEdit<'a> {
    id: &'a str,
    owner: Rc<Edit>,
}

impl<'a> ReplyEdit<'a> {
    fn begin(id: &'a str, kind: Edit) -> Result<Self, Error> {
        EDITS.with_borrow_mut(|edits| {
            if let Some(old) = edits.get(id)
                && (kind == Edit::Insert || kind != Edit::Summary && **old == Edit::Summary)
            {
                return Err("This thread is refreshing. Try again.".into());
            }
            let owner = Rc::new(kind);
            edits.insert(id.to_owned(), owner.clone());
            Ok(Self { id, owner })
        })
    }

    fn current(&self) -> bool {
        EDITS.with_borrow(|edits| edits.get(self.id).is_some_and(|owner| Rc::ptr_eq(owner, &self.owner)))
    }

    fn check(&self) -> Result<(), Error> {
        if self.current() { Ok(()) } else { Err("The email changed.".into()) }
    }
}

impl Drop for ReplyEdit<'_> {
    fn drop(&mut self) {
        if self.current() { EDITS.with_borrow_mut(|edits| edits.remove(self.id)); }
    }
}

/// Recheck the exact text on the card even if its opening is unchanged:
/// refreshing the summary in another tab invalidates the old suggestions.
pub(super) async fn check_pick<'a>(job: &ReplyOpening<'a>, body: &str) -> Result<ReplyEdit<'a>, Error> {
    let edit = ReplyEdit::begin(job.id, Edit::Insert)?;
    let visible = email::thread::suggestions(kept_replies(job.id).await.unwrap_or_default());
    let items = visible["suggestions"].as_array().ok_or("No reply suggestions.")?;
    if !items.iter().any(|reply| reply["body"] == body) {
        return Err("The reply changed.".into());
    }
    job.check().await?;
    edit.check()?;
    Ok(edit)
}

/// The summary of email `content`: `{summary, action_items, dates, key_facts, tags, domain,
/// intent, reasoning, urgency, model, time_ms, cached}`, the kept one unless `force`. With an
/// `id` the email and its summary are indexed for search.
pub(super) async fn email_summary(
    content: String,
    id: Option<&str>,
    metadata: Value,
    force: bool,
    stop: &StreamCancel,
    cache: &Rc<StreamCancel>,
) -> Result<Value, Error> {
    stop.check()?;
    let started = js_sys::Date::now();
    // A requested partial summary is for display only. Keep the thread's cache, replies and search entries.
    let partial = metadata["partial"] == true;
    let id = id.filter(|id| !id.is_empty() && !partial);
    let subject = metadata["subject"].as_str().filter(|s| !s.is_empty());
    let refresh = match id {
        Some(id) if force => Some(ReplyEdit::begin(id, Edit::Summary)?),
        _ => None,
    };
    if let Some(id) = id.filter(|_| !content.is_empty()) {
        let (text, source) = (content.clone(), source(id, subject.unwrap_or("Email Thread"), cache));
        spawn_local(async move {
            let _ = search_store::search_index(text, source).await;
        });
    }
    if let Some(id) = id {
        if force {
            write(REPLIES, id, None, refresh.as_ref(), None, stop).await?;
        } else if let Some(mut kept) = read(SUMMARIES, id, "value").await.filter(Value::is_object) {
            kept["time_ms"] = json!((js_sys::Date::now() - started).round());
            kept["cached"] = json!(true);
            return Ok(kept);
        }
    }
    let facts = email::facts(&content);
    let prompt = email::summary_prompt(&metadata, &email::snippet(&content), &facts);
    let schema = email::summary_schema();
    let (parsed, model, meter) = answer(email::SUMMARY_SYSTEM, prompt, &schema, None, stop).await?;
    let mut summary = email::summary_from(&parsed, &facts, &model);
    let ms = (js_sys::Date::now() - started).round();
    summary["time_ms"] = json!(ms);
    summary["cached"] = json!(false);
    let words_in = content.split_whitespace().count() as f64;
    let text = summary["summary"].as_str().unwrap_or_default();
    if let Some(id) = id {
        let _ = write(SUMMARIES, id, Some(&summary), refresh.as_ref(), None, stop).await;
        stop.check()?;
        if let Some(refresh) = &refresh { refresh.check()?; }
        if let Some(count) = metadata["emailCount"].as_u64() {
            keep_count(id, count, stop).await;
            stop.check()?;
        }
        let actions = summary["action_items"].as_array().into_iter().flatten().filter_map(Value::as_str);
        let indexed = std::iter::once(text).filter(|t| !t.is_empty())
            .chain(actions).collect::<Vec<_>>().join("\n");
        let source = source(id, subject.unwrap_or("Email"), cache);
        spawn_local(async move {
            let _ = search_store::search_index_summary(indexed, source).await;
        });
    }
    let event = counts::Event::Summary {
        of: counts::Read::Email,
        words_in,
        words_out: text.split_whitespace().count() as f64,
        meter,
        ms,
        model: &model,
        site: "",
    };
    stats::record(&event).await;
    if partial {
        summary["summary"] = format!("Some messages haven’t loaded. This summary covers only the available text.\n\n{text}").into();
    }
    Ok(summary)
}

/// Only an explicit opening or retry can send the thread for reply suggestions.
pub(super) async fn email_replies(job: &ReplyOpening<'_>, force: bool) -> Result<Vec<Value>, Error> {
    let id = job.id;
    let edit = ReplyEdit::begin(id, Edit::Replies)?;
    if force {
        write(REPLIES, id, None, Some(&edit), Some(job), job.stop).await?;
    } else if let Some(kept) = kept_replies(id).await {
        job.check().await?;
        edit.check()?;
        return Ok(kept);
    }
    let summary = read(SUMMARIES, id, "value").await.unwrap_or_default();
    let read = job.read().await?;
    let content = read["content"].as_str().filter(|text| !text.trim().is_empty())
        .or_else(|| summary["summary"].as_str()).unwrap_or_default();
    if content.trim().is_empty() { return Ok(Vec::new()); }
    let prompt = email::reply_prompt(&read["metadata"], &summary, content);
    let schema = email::reply_schema();
    let opening = Some((job, &edit));
    let (parsed, model, meter) = answer(email::REPLY_SYSTEM, prompt, &schema, opening, job.stop).await?;
    let replies = email::replies_from(&parsed);
    stats::record_meter(meter, model, replies.len());
    if !replies.is_empty() {
        write(REPLIES, id, Some(&json!(replies)), Some(&edit), Some(job), job.stop).await?;
    }
    job.check().await?;
    edit.check()?;
    Ok(replies)
}

/// Return the stored summary directly to the frame. A zero count means unknown.
pub(super) async fn email_cache(id: &JsValue, current: Option<f64>) -> JsValue {
    let cached = async {
        let db = page_summary::cache().await?;
        let names = js_sys::Array::of2(&SUMMARIES.into(), &SESSIONS.into());
        let tx = db.transaction_with_str_sequence(&names);
        db.close();
        let tx = tx.ok()?;
        let summary = tx.object_store(SUMMARIES).ok()?.get(id).ok()?;
        let count = tx.object_store(SESSIONS).ok()?.get(id).ok()?;
        // Requests finish in order, so the summary is ready when the count arrives.
        let count = idb::done(&count).await.ok()?;
        Some((summary.result().ok()?, count))
    };
    let (summary, count) = match cached.await {
        Some(pair) => pair,
        None => (
            record(SUMMARIES, id).await.unwrap_or(JsValue::NULL),
            record(SESSIONS, id).await.unwrap_or(JsValue::NULL),
        ),
    };
    let summary = kept(&summary, "value").unwrap_or(JsValue::NULL);
    let known = |n: f64| n > 0.0 && n.fract() == 0.0;
    let count = kept(&count, "emailCount")
        .and_then(|v| v.as_f64())
        .filter(|&n| known(n))
        .unwrap_or(0.0);
    let (key, value) = match current {
        Some(n) => {
            let changed = summary.is_truthy() && count > 0.0 && known(n) && count != n;
            ("changed", JsValue::from_bool(changed))
        }
        // Older frames compare the counts themselves.
        None => ("emailCount", JsValue::from_f64(count)),
    };
    let reply = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&reply, &"cached".into(), &summary);
    let _ = js_sys::Reflect::set(&reply, &key.into(), &value);
    reply.into()
}

/// Keeps how many messages thread `id` had when it was summarized, so a thread that grew is
/// summarized again.
async fn keep_count(id: &str, count: u64, stop: &StreamCancel) {
    let Some(db) = page_summary::cache().await else { return };
    let written = async {
        stop.check()?;
        let tx = db.transaction_with_str_and_mode(SESSIONS, IdbTransactionMode::Readwrite).map_err(err)?;
        let record = to_js(&json!({"emailId": id, "emailCount": count, "timestamp": js_sys::Date::now()}));
        tx.object_store(SESSIONS).and_then(|s| s.put(&record)).map_err(err)?;
        idb::finished(&tx).await
    };
    let _ = written.await;
    db.close();
}
