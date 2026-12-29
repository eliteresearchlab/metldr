//! The service worker's messages from the extension's pages, its in-page frames and its content
//! scripts, answered here in one place. Opening the side panel stays in the worker's script: it
//! must run while the click that asked for it still counts as the reader's gesture.

use super::*;
use crate::email::thread;
use std::cell::Cell;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_namespace = ["chrome", "tabs"], js_name = sendMessage)]
    fn tabs_send(tab: i32, message: &JsValue, options: &JsValue) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(catch, js_namespace = ["chrome", "tabs"], js_name = get)]
    fn tabs_get(tab: i32) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(catch, js_namespace = ["chrome", "tabs"], js_name = query)]
    fn tabs_query(query: &JsValue) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(catch, js_namespace = ["chrome", "webNavigation"], js_name = getFrame)]
    fn get_frame(target: &JsValue) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(catch, js_namespace = ["chrome", "runtime"], js_name = getContexts)]
    fn get_contexts(filter: &JsValue) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(js_namespace = console, js_name = warn)]
    fn console_warn(message: &str, error: &JsValue);
}

/// The cache's version and stores; its schema is exactly these (`cache_ready`).
const CACHE_VERSION: u32 = 9;
const CACHE_STORES: [(&str, &str); 5] = [
    (email::SESSIONS, "emailId"),
    (email::SUMMARIES, "emailId"),
    (email::REPLIES, "emailId"),
    (page_summary::PAGES, "url"),
    (search_store::HASHES, "sourceId"),
];

thread_local! {
    static CACHE_OPEN: Cell<bool> = const { Cell::new(false) };
    /// The last summary in line: summaries run one at a time, in the order asked.
    static SUMMARY_TAIL: RefCell<Option<js_sys::Promise>> = const { RefCell::new(None) };
}

async fn promise(made: Result<js_sys::Promise, JsValue>) -> Result<JsValue, String> {
    JsFuture::from(made.map_err(err)?).await.map_err(err)
}

/// Opens the cache with its schema once per worker: stores it no longer names are deleted, no
/// store keeps an index, and missing stores are made. The core's readers never create it.
async fn cache_ready() -> Result<(), String> {
    if CACHE_OPEN.get() {
        return Ok(());
    }
    let db = idb::open(page_summary::CACHE, CACHE_VERSION, |db, tx| {
        let names = db.object_store_names();
        for name in (0..names.length()).filter_map(|i| names.get(i)) {
            if !CACHE_STORES.iter().any(|(wanted, _)| *wanted == name) {
                let _ = db.delete_object_store(&name);
            } else if let Ok(store) = tx.object_store(&name) {
                let indexes = store.index_names();
                let indexes: Vec<String> = (0..indexes.length()).filter_map(|i| indexes.get(i)).collect();
                for index in indexes {
                    let _ = store.delete_index(&index);
                }
            }
        }
        for (name, key) in CACHE_STORES {
            idb::add_store(db, name, key);
        }
    })
    .await?;
    db.close();
    CACHE_OPEN.set(true);
    email::prune().await;
    Ok(())
}

pub(super) use idb::in_line;

pub(super) fn extension_id() -> String {
    let chrome = get(&js_sys::global(), "chrome");
    get(&get(&chrome, "runtime"), "id").as_string().unwrap_or_default()
}

pub(super) fn chat_page(sender: &Value) -> bool {
    let id = extension_id();
    !id.is_empty() && sender["id"] == id
        && sender["url"] == format!("chrome-extension://{id}/chat.html")
        && (sender["frameId"].is_null() || sender["frameId"] == 0)
}

pub(super) fn accepted(value: &Value) -> bool {
    value.as_f64() == Some(crate::gateway::DATA_USE.1)
}

pub(super) async fn consented() -> bool {
    read(crate::gateway::DATA_USE.0).await.is_ok_and(|value| accepted(&value))
}

/// The answer to one message, or `None` when the worker's script handles that type.
#[wasm_bindgen]
pub fn background_message(message: JsValue, sender: JsValue) -> js_sys::Promise {
    // Capture before the first poll, even for messages buffered while the worker loaded.
    let stop = CONTENT.with_borrow(Rc::clone);
    let cache = search_store::WORK.with_borrow(Rc::clone);
    wasm_bindgen_futures::future_to_promise(async move { Ok(answer(message, sender, &stop, &cache).await) })
}

async fn answer(message: JsValue, sender: JsValue, stop: &Rc<StreamCancel>, cache: &Rc<StreamCancel>) -> JsValue {
    // An already open tab can still send a message while its listeners are being removed.
    // Check before copying a selection or mail thread into the worker.
    let kind = get(&message, "type").as_string().unwrap_or_default();
    let stop = if matches!(kind.as_str(), "SUMMARIZE_PAGE" | "GLOBAL_CHAT") { cache } else { stop };
    let content = matches!(kind.as_str(), "SUMMARIZE_EMAIL" | "GENERATE_REPLY_SUGGESTIONS" | "INSERT_REPLY"
        | "SUMMARIZE_PAGE" | "INPAGE_PULL" | "WORD_LOOKUP" | "GET_EMAIL_CACHE" | "GLOBAL_CHAT"
    );
    if content && !stop.consented().await
        || matches!(kind.as_str(), "MODEL_STATUS" | "MODEL_DOWNLOAD") && !consented().await
    {
        return JsValue::NULL;
    }
    let answer = dispatch(&kind, message, sender, stop, cache).await;
    if content && stop.is_stopped() { JsValue::NULL } else { answer }
}

async fn dispatch(
    kind: &str, message: JsValue, sender: JsValue, stop: &Rc<StreamCancel>, cache: &Rc<StreamCancel>,
) -> JsValue {
    if kind == "INPAGE_PULL" {
        return inpage_pull(&sender).await;
    }
    if kind == "WORD_LOOKUP" {
        return to_js(&word_answer(&message, &sender, stop).await);
    }
    if kind == "GET_EMAIL_CACHE" {
        let id = get(&message, "emailId");
        if !id.is_string() || cache_ready().await.is_err() {
            return to_js(&json!({"cached": null, "emailCount": 0}));
        }
        return email::email_cache(&id, get(&message, "count").as_f64()).await;
    }
    let msg = from_js(&message);
    let sender = from_js(&sender);
    let tab = sender["tab"]["id"].as_i64().map(|id| id as i32);
    let text = |key: &str| msg[key].as_str().unwrap_or_default().to_owned();
    let answer = match kind {
        "OPENROUTER_SIGN_IN" | "OPENROUTER_EXPIRE" => openrouter::request(&msg, &sender).await,
        "MODEL_STATUS" if chat_page(&sender) => model::status().await,
        "MODEL_DOWNLOAD" if chat_page(&sender) => match model::download_named(&text("model")).await {
            Ok(()) => json!({"ok": true}),
            Err(error) => json!({"ok": false, "error": error}),
        },
        "SUMMARIZE_EMAIL" => email_summary_answer(msg, stop, cache).await,
        "GENERATE_REPLY_SUGGESTIONS" | "INSERT_REPLY" => match replies_answer(&msg, &sender, stop).await {
            Ok(answer) => answer,
            Err(error) => json!({"success": false, "error": error}),
        },
        "SUMMARIZE_PAGE" => match msg["tabId"].as_i64().map(|id| id as i32).or(tab) {
            Some(tab) => in_line(&SUMMARY_TAIL, summarize(tab, msg, stop)).await,
            None => json!({"success": false, "error": "no tab"}),
        },
        "DICTIONARY" if chat_page(&sender) => {
            return dictionary::dictionary_request(message).await.unwrap_or_else(|e| to_js(&json!({"error": err(e)})));
        }
        "STATS_RECORD" if chat_page(&sender) && stop.consented().await => {
            stats::stats_record(&msg["event"]).await;
            json!(true)
        }
        "STATS_SUMMARY" if chat_page(&sender) && stop.consented().await => {
            let summary = stats::stats_summary(&msg).await;
            return if stop.is_stopped() { JsValue::NULL } else { summary };
        }
        "STATS_CHAT" | "STATS_RESET" | "STATS_UNDO" if chat_page(&sender) => stats::edit(&sender, &msg, stop).await,
        "CLEAR_SUMMARY_CACHE" => match page_summary::summary_cache_clear().await {
            Ok(()) => json!({"ok": true}),
            Err(e) => json!({"ok": false, "error": err(e)}),
        },
        "GLOBAL_CHAT" => global_chat_answer(&msg, stop).await,
        _ => return JsValue::UNDEFINED,
    };
    to_js(&answer)
}

async fn email_summary_answer(mut msg: Value, stop: &StreamCancel, cache: &Rc<StreamCancel>) -> Value {
    let content = match msg["emailContent"].take() {
        Value::String(text) => text,
        _ => String::new(),
    };
    let force = msg["forceRegenerate"].as_bool().unwrap_or(false);
    let metadata = msg["metadata"].take();
    let id = msg["emailId"].as_str();
    let summary = match cache_ready().await {
        Ok(()) => email::email_summary(content, id, metadata, force, stop, cache).await,
        Err(error) => Err(error),
    };
    match summary {
        Ok(summary) => json!({"summary": summary}),
        Err(error) => json!({
            "error": error,
            "summary": {"summary": format!("error: {error}"), "action_items": [], "dates": [], "confidence": "low"},
        }),
    }
}

// Use the same browser grammar as the synchronous guards in the content script.
fn gmail_thread(url: &web_sys::Url) -> Option<String> {
    let route: Value = serde_json::from_str(include_str!("../../email/gmail.json")).ok()?;
    let hash = js_sys::RegExp::new(route["hash"].as_str()?, "");
    if let Some(found) = hash.exec(&url.hash()) { return found.get(1).as_string(); }
    let params = url.search_params();
    route["query"].as_array()?.iter().find_map(|key| params.get(key.as_str()?))
}

const CHANGED: &str = "The email or reply changed.";

/// Only an open compose view can request suggestions. Pin its top document for
/// both the thread read and the final consent and opening checks.
pub(super) struct ReplyOpening<'a> {
    pub id: &'a str,
    pub stop: &'a StreamCancel,
    opening: u64,
    tab: i32,
    target: JsValue,
    request: Value,
}

impl ReplyOpening<'_> {
    async fn send(&self, message: &Value) -> Result<Value, Error> {
        self.stop.check()?;
        let reply = promise(tabs_send(self.tab, &to_js(message), &self.target)).await.map_err(|_| CHANGED)?;
        Ok(from_js(&reply))
    }

    pub(super) async fn check(&self) -> Result<(), Error> {
        let job = self.send(&json!({"type":"INPAGE_PULL","frame":"replies"})).await?;
        if job["thread"] != self.id || job["opening"] != self.opening || !self.stop.consented().await {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub(super) async fn read(&self) -> Result<Value, Error> {
        let raw = self.send(&self.request).await?;
        if !raw.is_null() && raw["thread"] != self.id { return Err(CHANGED.into()); }
        Ok(thread::reply(&raw, &self.request).unwrap_or_default())
    }
}

// Chrome exposes the top document through webNavigation and the extension
// frame through runtime. Pin the parent first, then reject a retired child.
async fn reply_parent(sender: &Value, tab: i32, url: &str) -> Result<String, Error> {
    let extension = extension_id();
    let frame = sender["frameId"].as_u64().ok_or(CHANGED)?;
    let document = sender["documentId"].as_str().ok_or(CHANGED)?;
    let card = format!("chrome-extension://{extension}/inpage/replies.html");
    if extension.is_empty() || sender["id"] != extension || sender["url"] != card
        || frame == 0 || document.is_empty()
    {
        return Err(CHANGED.into());
    }
    let parent = main_document(tab, url).await.ok_or(CHANGED)?;
    let filter = to_js(&json!({
        "documentIds":[document], "frameIds":[frame], "tabIds":[tab], "documentUrls":[card]
    }));
    let contexts = promise(get_contexts(&filter)).await.map_err(|_| CHANGED)?;
    if get(&contexts, "length").as_f64() != Some(1.0) { return Err(CHANGED.into()); }
    Ok(parent)
}

async fn replies_answer(msg: &Value, sender: &Value, stop: &StreamCancel) -> Result<Value, Error> {
    let id = msg["emailId"].as_str().ok_or(CHANGED)?;
    let opening = msg["opening"].as_u64().ok_or(CHANGED)?;
    if id.is_empty() || opening == 0 || opening > u32::MAX as u64 { return Err(CHANGED.into()); }
    let tab = &sender["tab"];
    let address = tab["url"].as_str().ok_or(CHANGED)?;
    let url = web_sys::Url::new(address).map_err(|_| CHANGED)?;
    if url.origin() != "https://mail.google.com" { return Err(CHANGED.into()); }
    let request = thread::request(id, gmail_thread(&url).as_deref()).ok_or(CHANGED)?;
    let tab = i32::try_from(tab["id"].as_u64().ok_or(CHANGED)?).map_err(|_| CHANGED)?;
    let parent = reply_parent(sender, tab, address).await?;
    let job = ReplyOpening { id, stop, opening, tab, target: to_js(&json!({"documentId":parent})), request };
    cache_ready().await?;
    job.check().await?;
    if msg["type"] == "INSERT_REPLY" {
        let body = msg["body"].as_str().ok_or(CHANGED)?;
        let _edit = email::check_pick(&job, body).await?;
        let inserted = job.send(&json!({"type":"INSERT_REPLY","emailId":id,"opening":opening,"body":body})).await?;
        return Ok(json!({"success": inserted == true}));
    }
    let replies = email::email_replies(&job, msg["forceRegenerate"] == true).await?;
    Ok(thread::suggestions(replies))
}

fn tab_id(tab: &JsValue) -> Option<i32> {
    let id = get(tab, "id").as_f64()?;
    ((0.0..=i32::MAX as f64).contains(&id) && id.fract() == 0.0).then_some(id as i32)
}

/// Chrome identifies the extension frame and its tab. Only the PDF tools need the tab URL.
async fn inpage_pull(sender: &JsValue) -> JsValue {
    let extension = extension_id();
    if extension.is_empty() || get(sender, "id") != extension { return JsValue::NULL; }
    let tab = get(sender, "tab");
    let Some(id) = tab_id(&tab) else { return JsValue::NULL };
    let url = get(sender, "url").as_string().unwrap_or_default();
    let prefix = format!("chrome-extension://{extension}/inpage/");
    let frame = url.strip_prefix(&prefix).and_then(|file| file.strip_suffix(".html"));
    match frame {
        Some("pdf") => {
            let Some(url) = get(&tab, "url").as_string() else { return JsValue::NULL };
            let Some(document) = main_document(id, &url).await else { return JsValue::NULL };
            let read_at_url = crate::gateway::can_fetch_pdf(&url);
            to_js(&json!({"url":url, "documentId":document, "readAtUrl":read_at_url}))
        }
        Some(kind @ ("word" | "replies" | "summary")) => {
            // Each frame's script answers only for its own frame.
            let ask = to_js(&json!({"type": "INPAGE_PULL", "frame": kind}));
            let job = promise(tabs_send(id, &ask, &to_js(&json!({"frameId": 0})))).await.unwrap_or(JsValue::NULL);
            if kind != "summary" {
                return job;
            }
            thread::from_inbox(&from_js(&job)).as_ref().map_or(JsValue::NULL, to_js)
        }
        _ => JsValue::NULL,
    }
}

pub(super) struct WordSource {
    tab: i32,
    document: String,
    id: String,
}

const SENTENCE_LIMIT: u32 = 1024;

fn bounded(value: &JsValue, limit: u32) -> Option<String> {
    value.dyn_ref::<js_sys::JsString>().filter(|s| s.length() <= limit)?.as_string()
}

impl WordSource {
    // Never retry a lost document in the tab's new page. After detection, only
    // check that the same selection is live before using its sentence again.
    pub(super) async fn pull(&self, check: bool, stop: &StreamCancel) -> Option<String> {
        if !stop.consented().await { return None; }
        let ask = to_js(&json!({"type": "WORD_CONTEXT", "id": self.id, "check": check}));
        let target = to_js(&json!({"documentId": self.document}));
        let reply = promise(tabs_send(self.tab, &ask, &target)).await.ok()?;
        if !stop.consented().await { return None; }
        bounded(&reply, SENTENCE_LIMIT)
    }
}

async fn word_answer(msg: &JsValue, sender: &JsValue, stop: &StreamCancel) -> Value {
    let Some(word) = bounded(&get(msg, "word"), 30) else {
        return json!({"success": false, "error": "invalid word"});
    };
    let tab = get(sender, "tab");
    let key = get(msg, "contextId");
    let source = if key.is_undefined() {
        None
    } else {
        if get(sender, "frameId").as_f64() != Some(0.0) || get(sender, "id") != extension_id() {
            return Value::Null;
        }
        let (Some(tab), Some(document), Some(id)) = (
            tab_id(&tab),
            get(sender, "documentId").as_string().filter(|s| !s.is_empty()),
            bounded(&key, 32).filter(|s| !s.is_empty()),
        ) else { return Value::Null };
        Some(WordSource { tab, document, id })
    };
    let page = get(msg, "context");
    // Only older content scripts sent a sentence and a resolved language in the lookup.
    let legacy = |field: &str, limit| {
        if source.is_some() { return String::new(); }
        bounded(&get(&page, field), limit).unwrap_or_default()
    };
    let page_lang = match get(&page, "documentLang").dyn_ref::<js_sys::JsString>() {
        // Two letters and a possible subtag boundary suffice even for an older, full tag.
        Some(tag) => crate::word::page_language(&String::from(tag.slice(0, 3)), || {
            let Some(url) = get(&tab, "url").as_string() else { return String::new() };
            web_sys::Url::new(&url).map(|url| url.hostname()).unwrap_or_default()
        }),
        None => legacy("pageLang", 2),
    };
    let context = crate::word::Context { page_lang, full_sentence: legacy("fullSentence", SENTENCE_LIMIT) };
    match word::gateway_word_lookup(&word, context, source, stop).await {
        Ok(result) => {
            spawn_local(stats::record(&crate::stats::Event::Lookup));
            json!({"success": true, "result": result})
        }
        Err(error) => json!({"success": false, "error": error}),
    }
}

async fn global_chat_answer(msg: &Value, stop: &Rc<StreamCancel>) -> Value {
    let Some(messages) = msg["messages"].as_array().filter(|m| !m.is_empty()) else {
        return json!({"ok": false, "error": "no messages provided"});
    };
    if let Err(error) = cache_ready().await {
        return json!({"ok": false, "error": error});
    }
    let mut result = global_chat::gateway_global_chat(messages, stop).await;
    if let Some(object) = result.as_object_mut() {
        object.entry("timing").or_insert(Value::Null);
    }
    result
}

/// The page tools' summary of tab `tab`'s page, as an extension page read it (`page`: its main
/// content as markdown, or a PDF's text, with the summary settings' signals and byline). The
/// address is the tab's own. Gated by the reader's settings, cached by address, indexed for search.
async fn summarize(tab: i32, mut msg: Value, stop: &Rc<StreamCancel>) -> Value {
    if !stop.consented().await { return Value::Null; }
    let force = msg["force"].as_bool().unwrap_or(false);
    let manual = force || msg["trigger"].as_str() == Some("manual");
    let Some(mut page) = page_of(tab, msg["page"].take(), &msg["source"]).await else {
        let error = if msg["source"].is_null() {
            "That page is not valid."
        } else {
            "The page changed or closed. Return to the page and try again."
        };
        return json!({"success": false, "error": error});
    };
    let gate = summary_gate::summary_gate(&page, manual).await;
    match gate.action {
        "auto" => {}
        "prompt" => return json!({"success": false, "prompt": true, "reason": gate.reason}),
        _ => return json!({"success": false, "skip": true, "reason": gate.reason}),
    }
    // A picked file can differ from the open document. Never cache or index it under the tab.
    let pdf = page["contentType"] == "application/pdf";
    if pdf && (msg["source"]["picked"] == true || !crate::gateway::can_fetch_pdf(page["url"].as_str().unwrap_or_default())) {
        page["url"] = Value::Null;
        page["title"] = json!("Selected PDF");
    } else if let Err(error) = cache_ready().await {
        return json!({"success": false, "error": error});
    }
    if stop.is_stopped() { return Value::Null; }
    let url = page["url"].as_str().unwrap_or_default();
    let title = page["title"].as_str().filter(|t| !t.is_empty()).unwrap_or(url);
    let kind = if pdf { "pdf" } else { "article" };
    let source = search_store::Source { stop: stop.clone(), id: url.into(), url: url.into(), kind, title: title.into() };
    if let Some(content) = page["content"].as_str().filter(|c| !url.is_empty() && !c.is_empty()) {
        spawn_local(index(search_store::search_index(content.to_owned(), source.clone())));
    }
    let summary = match page_summary::gateway_page_summary(page, force, stop).await {
        Ok(summary) => summary,
        Err(error) => return json!({"success": false, "error": error}),
    };
    if stop.is_stopped() { return Value::Null; }
    if !source.url.is_empty() && summary["timing"]["cached"] != true {
        let bullets: Vec<&str> = summary["bullets"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        spawn_local(index(search_store::search_index_summary(bullets.join("\n"), source)));
    }
    json!({"success": true, "summary": summary})
}

/// Indexing for search runs beside the answer; a failure costs only the search entry.
async fn index(task: impl std::future::Future<Output = Result<(), JsValue>>) {
    if let Err(error) = task.await {
        console_warn("metldr: search indexing failed", &error);
    }
}

async fn main_document(tab: i32, url: &str) -> Option<String> {
    let target = to_js(&json!({"tabId":tab, "frameId":0}));
    let frame = from_js(&promise(get_frame(&target)).await.ok()?);
    if frame["url"] != url || frame["errorOccurred"] == true {
        return None;
    }
    frame["documentId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned)
}

/// `page` as tab `tab` shows it: its address from the tab, its title from the page or else the
/// tab (a PDF's file name at worst), and its word count and reading time.
async fn page_of(tab: i32, mut page: Value, source: &Value) -> Option<Value> {
    // The summary may have waited behind another request. Never relabel old text with a new URL.
    let tab = if !source.is_null() || page["contentType"] == "application/pdf" {
        let url = source["url"].as_str()?;
        let document = source["documentId"].as_str()?;
        let active = to_js(&json!({"active":true, "lastFocusedWindow":true}));
        let current = from_js(&promise(tabs_query(&active)).await.ok()?).get_mut(0)?.take();
        if current["id"] != tab || current["url"] != url
            || current["pendingUrl"].as_str().is_some_and(|u| !u.is_empty())
            || main_document(tab, url).await? != document
        {
            return None;
        }
        current
    } else {
        from_js(&promise(tabs_get(tab)).await.ok()?)
    };
    let url = tab["url"].as_str()?;
    let words = page["content"].as_str()?.split_whitespace().count();
    if page["title"].as_str().is_none_or(str::is_empty) {
        let file = url.split(['?', '#']).next().unwrap_or_default().rsplit('/').next().unwrap_or_default();
        let named = js_sys::decode_uri_component(file).ok().and_then(|f| f.as_string()).unwrap_or_else(|| file.to_owned());
        let title = tab["title"].as_str().filter(|t| !t.is_empty()).map(str::to_owned);
        page["title"] = json!(title.unwrap_or(if named.is_empty() { "Untitled".into() } else { named }));
    }
    page["url"] = json!(url);
    page["wordCount"] = json!(words);
    page["readTime"] = json!(format!("{} min", words.div_ceil(200).max(1)));
    Some(page)
}
