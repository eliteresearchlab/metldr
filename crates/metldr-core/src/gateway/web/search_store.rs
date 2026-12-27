//! The search store: pages, emails and PDFs cut into chunks for search, kept in the cache under
//! the extension's schema (`rag:` entries, the saved vectors, one hash per source), and the
//! searches over them. Nothing here creates the cache.
//!
//! Storing a source touches only its own records. The index over every stored chunk is built in
//! memory for the first search a worker answers, and follows what is stored from then on.

use super::*;
use std::{
    cell::Cell,
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
};
use web_sys::{IdbKeyRange, IdbTransactionMode};

const PAGES: &str = "page_cache";
const HASHES: &str = "rag_metadata";
const VECTORS: &str = "system:vectors";
/// How long a chunk is meant to last, as the cache records it: 60 days.
const CHUNK_KEEP_MS: f64 = 60.0 * 24.0 * 3_600_000.0;
/// Chunks added to a loaded index before the worker takes other work.
const BATCH: usize = 32;
/// Stored chunks read at a time.
const READ: u32 = 256;
const MODEL_RETRY_MS: f64 = 30_000.0;
const SAVE_DELAY_MS: i32 = 300;
/// Recent searches' slow half (expansion, dense neighbours): at most this many, this long.
const QUERIES: usize = 100;
const QUERY_KEEP_MS: f64 = 300_000.0;
const EXPAND: &str = "You are a search query optimizer. Output ONLY comma-separated search \
    terms, no explanation.\nRULES:\n1. If user asks about what they \"read\", \"saw\", \"forgot\" \
    - extract the TOPIC keywords only\n2. Ignore personal phrases like \"what was the pdf i read \
    about\" - focus on the subject\n3. Generate 8-12 diverse terms: synonyms, related concepts, \
    different phrasings\nExample: \"what was the pdf i read about islam and ummah\" → \"islam, \
    ummah, muslim, islamic, community, faith, prophetic, religion\"";

/// Search over the stored chunks: keywords (`metldr_retrieval`), the static embeddings
/// (`crate::dense`) and their fusion.
#[derive(Default)]
struct SearchIndex {
    keywords: metldr_retrieval::Index,
    dense: crate::dense::Dense,
}

impl SearchIndex {
    /// Takes the search model fetched by `search_model_fetch`; false when none is ready.
    pub fn use_search_model(&mut self) -> bool {
        model::take_search_model().is_some_and(|bytes| self.dense.load_model(bytes))
    }

    pub fn has_model(&self) -> bool {
        self.dense.has_model()
    }

    /// Embeds an already added chunk, for chunks added before the model was ready.
    pub fn embed(&mut self, id: &str, content: &str) {
        self.dense.add(id, content);
    }

    /// Keeps a saved vector blob for the chunks added next (see `Dense::restore`).
    pub fn restore_vectors(&mut self, blob: &[u8]) {
        self.dense.restore(blob);
    }

    /// Whether the saved vectors no longer match the added chunks (see `Dense::settle`).
    pub fn settle(&mut self) -> bool {
        self.dense.settle()
    }

    /// Every chunk's vector, to save.
    pub fn vectors(&self) -> Vec<u8> {
        self.dense.blob()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        id: &str,
        kind: &str,
        title: &str,
        content: &str,
        source_url: &str,
        source_id: &str,
        summary: bool,
    ) {
        let chunk = metldr_retrieval::Chunk {
            id,
            kind,
            title,
            content,
            source_url,
            source_id,
            summary,
        };
        self.keywords.add(&chunk);
        self.dense.add(id, content);
    }

    pub fn remove(&mut self, id: &str) {
        self.keywords.remove(id);
        self.dense.remove(id);
    }

    /// The ids of the `limit` chunks nearest `query` by meaning, nearest first.
    pub fn dense(&mut self, query: &str, limit: u32) -> Vec<String> {
        self.dense.search(query, limit as usize)
    }

    /// `{context, sources: [{index, title, url, type, score, snippet}]}` as JSON.
    pub fn sources(
        &self,
        question: &str,
        focused: &str,
        dense: Vec<String>,
        limit: u32,
    ) -> Option<String> {
        let sources = self
            .keywords
            .sources(question, focused, &dense, limit as usize);
        serde_json::to_string(&sources).ok()
    }
}

/// A source as the extension names it.
#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Source {
    source_id: String,
    source_url: String,
    source_type: String,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Clone)]
struct Found {
    focused: String,
    dense: Vec<String>,
}

#[derive(Default)]
struct Store {
    index: RefCell<SearchIndex>,
    queries: RefCell<VecDeque<(String, f64, Found)>>,
    model_tried: Cell<f64>,
    saving: Cell<bool>,
}

thread_local! {
    static STORE: RefCell<Option<Rc<Store>>> = const { RefCell::new(None) };
    static LOADING: Cell<bool> = const { Cell::new(false) };
    static PRUNED: Cell<bool> = const { Cell::new(false) };
    /// Whether the search model is being read or downloaded now.
    static FETCHING: Cell<bool> = const { Cell::new(false) };
    /// When storing a source next checks that the search model is kept.
    static MODEL_DUE: Cell<f64> = const { Cell::new(0.0) };
    /// The sources being stored now.
    static INDEXING: RefCell<HashSet<String>> = RefCell::default();
}

fn now() -> f64 {
    js_sys::Date::now()
}

async fn sleep(ms: i32) {
    let _ = JsFuture::from(super::timer(ms)).await;
}

/// The cache's content fingerprint as the extension wrote it: length, first and last 200
/// UTF-16 units.
fn fingerprint(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let head = String::from_utf16_lossy(&units[..units.len().min(200)]);
    let tail = String::from_utf16_lossy(&units[units.len().saturating_sub(200)..]);
    format!("{}:{head}:{tail}", units.len())
}

fn remember(index: &mut SearchIndex, entry: &Value) {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let meta = &entry["metadata"];
    index.add(
        &text(&entry["id"]),
        &text(&entry["type"]),
        &text(&meta["title"]),
        &text(&entry["content"]),
        &text(&meta["sourceUrl"]),
        &text(&meta["sourceId"]),
        meta["isSummary"] == true,
    );
}

/// The keys from `from` up to, not including, `to`.
fn keys_between(from: &str, to: &str) -> Option<JsValue> {
    IdbKeyRange::bound_with_lower_open_and_upper_open(&from.into(), &to.into(), false, true)
        .ok()
        .map(JsValue::from)
}

/// The source a chunk key names: `rag:<type>:<source>:chunk:<n>`, or `rag:<type>:<source>` for a
/// summary, whose source ends in `:summary`.
fn source_of_key(key: &str) -> Option<&str> {
    let (_, rest) = key.strip_prefix("rag:")?.split_once(':')?;
    Some(rest.rsplit_once(":chunk:").map_or(rest, |(source, _)| source))
}

fn expired(record: &Value, keep: Option<f64>) -> bool {
    matches!((record["timestamp"].as_f64(), keep), (Some(at), Some(keep)) if now() - at > keep)
}

/// Hands every stored chunk entry to `each`, a batch at a time so the worker takes other work in
/// between. The next batch is read while this one is handled.
async fn each_stored(mut each: impl FnMut(&Value)) {
    let Some(db) = page_summary::cache().await else {
        return;
    };
    let read = async {
        let pages = db.transaction_with_str(PAGES).and_then(|tx| tx.object_store(PAGES)).ok()?;
        let mut next = pages.get_all_with_key_and_limit(&keys_between("rag:", "rag;")?, READ).ok()?;
        loop {
            let rows = js_sys::Array::from(&keys::done(&next).await.ok()?);
            let more = rows.length() == READ;
            if more {
                let last = get(&rows.get(READ - 1), "url");
                let rest = IdbKeyRange::bound_with_lower_open_and_upper_open(&last, &"rag;".into(), true, true);
                next = pages.get_all_with_key_and_limit(&rest.ok()?.into(), READ).ok()?;
            }
            from_js(&rows).as_array()?.iter().for_each(&mut each);
            if !more {
                return Some(());
            }
        }
    };
    let _ = read.await;
    db.close();
}

/// Deletes every cache record past its own lifetime, once per worker: page summaries after a
/// week, search chunks after 60 days with their vectors. A source that lost chunks loses its hash
/// too, so reading it again indexes it again. A chunk is written no later than its source's hash,
/// so the hash dates it; only a chunk without a dated hash is read for its own lifetime.
async fn prune() {
    if PRUNED.replace(true) {
        return;
    }
    let Some(db) = page_summary::cache().await else {
        return;
    };
    let run = async {
        let names = js_sys::Array::of2(&PAGES.into(), &HASHES.into());
        let tx = db.transaction_with_str_sequence_and_mode(&names, IdbTransactionMode::Readwrite).ok()?;
        let pages = tx.object_store(PAGES).ok()?;
        for range in [keys_between("", "rag:")?, keys_between("rag;", "system:")?, IdbKeyRange::lower_bound(&"system;".into()).ok()?.into()] {
            let found = keys::done(&pages.get_all_with_key(&range).ok()?).await.ok()?;
            for record in from_js(&found).as_array().into_iter().flatten() {
                if expired(record, record["ttl"].as_f64()) {
                    let _ = pages.delete(&record["url"].as_str().unwrap_or_default().into());
                }
            }
        }
        let hashes = tx.object_store(HASHES).ok()?;
        let dated = from_js(&keys::done(&hashes.get_all().ok()?).await.ok()?);
        let dated: HashMap<&str, (bool, f64)> = dated
            .as_array()?
            .iter()
            .filter(|hash| hash["chunkCount"].as_f64() > Some(0.0) && hash["timestamp"].is_number())
            .filter_map(|hash| {
                let chunks = hash["chunkCount"].as_f64()?;
                Some((hash["sourceId"].as_str()?, (expired(hash, Some(CHUNK_KEEP_MS)), chunks)))
            })
            .collect();
        let range = keys_between("rag:", "rag;")?;
        let count = keys::done(&pages.count_with_key(&range).ok()?).await.ok()?;
        // Every chunk belongs to a source still in its time, so there is nothing to look for.
        if !dated.values().any(|(gone, _)| *gone) && count.as_f64() == Some(dated.values().map(|(_, chunks)| chunks).sum()) {
            return dictionary::finished(&tx).await.ok();
        }
        let chunks = keys::done(&pages.get_all_keys_with_key(&range).ok()?).await.ok()?;
        let (mut kept, mut emptied) = (HashSet::new(), HashSet::new());
        for key in js_sys::Array::from(&chunks).iter().filter_map(|key| key.as_string()) {
            let source = source_of_key(&key).unwrap_or_default();
            let gone = match dated.get(source) {
                Some((gone, _)) => *gone,
                None => {
                    let record = from_js(&keys::done(&pages.get(&key.as_str().into()).ok()?).await.ok()?);
                    expired(&record, record["ttl"].as_f64())
                }
            };
            if gone {
                let _ = pages.delete(&key.as_str().into());
                emptied.insert(source.to_owned());
            } else {
                kept.insert(key);
            }
        }
        for source in &emptied {
            let _ = hashes.delete(&source.as_str().into());
        }
        if !emptied.is_empty() {
            let record = keys::done(&pages.get(&VECTORS.into()).ok()?).await.ok()?;
            if let Ok(value) = js_sys::Reflect::get(&record, &"value".into())
                && let Ok(blob) = value.dyn_into::<js_sys::Uint8Array>()
                && let Some(blob) = crate::dense::retain(&blob.to_vec(), |id| kept.contains(&format!("rag:{id}")))
            {
                let _ = js_sys::Reflect::set(&record, &"value".into(), &js_sys::Uint8Array::from(blob.as_slice()));
                let _ = pages.put(&record);
            }
        }
        dictionary::finished(&tx).await.ok()
    };
    let _ = run.await;
    db.close();
}

/// Reads the search model into memory, after a download that is already running.
async fn fetch_model() -> bool {
    while FETCHING.get() {
        sleep(20).await;
    }
    FETCHING.set(true);
    let ready = model::search_model_fetch().await;
    FETCHING.set(false);
    ready
}

/// Downloads the search model in the background once something is stored to search, so the first
/// search does not wait for it. Neither the model nor the index is loaded.
fn keep_model() {
    if FETCHING.get() || now() < MODEL_DUE.get() {
        return;
    }
    FETCHING.set(true);
    spawn_local(async {
        let kept = model::ensure(&model::SEARCH).await;
        MODEL_DUE.set(if kept { f64::INFINITY } else { now() + MODEL_RETRY_MS });
        FETCHING.set(false);
    });
}

async fn load() -> Rc<Store> {
    prune().await;
    let store = Rc::new(Store::default());
    store.model_tried.set(now());
    if fetch_model().await {
        store.index.borrow_mut().use_search_model();
    }
    if let Some(db) = page_summary::cache().await {
        let read = async {
            let pages = db.transaction_with_str(PAGES).and_then(|tx| tx.object_store(PAGES)).ok()?;
            keys::done(&pages.get(&VECTORS.into()).ok()?).await.ok()
        };
        if let Some(vectors) = read.await
            && let Ok(value) = js_sys::Reflect::get(&vectors, &"value".into())
            && let Ok(blob) = value.dyn_into::<js_sys::Uint8Array>()
        {
            store.index.borrow_mut().restore_vectors(&blob.to_vec());
        }
        db.close();
    }
    each_stored(|entry| remember(&mut store.index.borrow_mut(), entry)).await;
    if store.index.borrow_mut().settle() {
        save_soon(&store);
    }
    store
}

/// The store, loaded once; a search model that was missing is tried again now and then.
async fn store() -> Rc<Store> {
    loaded().await;
    let store = match STORE.with_borrow(Clone::clone) {
        Some(store) => store,
        None => {
            LOADING.set(true);
            let store = load().await;
            STORE.with_borrow_mut(|slot| *slot = Some(Rc::clone(&store)));
            LOADING.set(false);
            store
        }
    };
    if !store.index.borrow().has_model() && now() - store.model_tried.get() > MODEL_RETRY_MS {
        store.model_tried.set(now());
        let later = Rc::clone(&store);
        spawn_local(async move {
            if fetch_model().await && later.index.borrow_mut().use_search_model() {
                each_stored(|entry| {
                    let text = |key: &str| entry[key].as_str().unwrap_or_default();
                    later.index.borrow_mut().embed(text("id"), text("content"));
                })
                .await;
                save_soon(&later);
            }
        });
    }
    store
}

/// Waits for a load that is running.
async fn loaded() {
    while LOADING.get() {
        sleep(20).await;
    }
}

async fn save(store: &Store) {
    let Some(db) = page_summary::cache().await else {
        return;
    };
    let blob = js_sys::Uint8Array::from(store.index.borrow().vectors().as_slice());
    let record = js_sys::Object::new();
    for (key, value) in [
        ("url", JsValue::from(VECTORS)),
        ("value", blob.into()),
        ("timestamp", now().into()),
    ] {
        let _ = js_sys::Reflect::set(&record, &key.into(), &value);
    }
    let written = async {
        let tx = db
            .transaction_with_str_and_mode(PAGES, IdbTransactionMode::Readwrite)
            .map_err(err)?;
        tx.object_store(PAGES)
            .and_then(|s| s.put(&record))
            .map_err(err)?;
        dictionary::finished(&tx).await
    };
    let _ = written.await;
    db.close();
}

/// Saves the vectors once after a burst of changes.
fn save_soon(store: &Rc<Store>) {
    if store.saving.replace(true) {
        return;
    }
    let store = Rc::clone(store);
    spawn_local(async move {
        sleep(SAVE_DELAY_MS).await;
        store.saving.set(false);
        save(&store).await;
    });
}

/// The hash kept for `source` while its chunks last, and how many of its chunks are stored.
async fn kept_hash(db: &web_sys::IdbDatabase, source: &Source) -> Option<(Value, usize)> {
    let names = js_sys::Array::of2(&PAGES.into(), &HASHES.into());
    let tx = db.transaction_with_str_sequence(&names).ok()?;
    let hash = tx.object_store(HASHES).ok()?.get(&source.source_id.as_str().into()).ok()?;
    let hash = from_js(&keys::done(&hash).await.ok()?);
    let prefix = format!("rag:{}:{}:chunk", source.source_type, source.source_id);
    let chunks = keys_between(&format!("{prefix}:"), &format!("{prefix};"))?;
    let chunks = keys::done(&tx.object_store(PAGES).ok()?.count_with_key(&chunks).ok()?).await.ok()?;
    let hash = if expired(&hash, Some(CHUNK_KEEP_MS)) { Value::Null } else { hash };
    Some((hash, chunks.as_f64()? as usize))
}

/// Stores `entries` as all of source `id` with its content `hash`, deleting the chunk ids in
/// `removed`: in one transaction, so a worker stopped halfway leaves the source as it was. A
/// loaded index follows.
async fn keep(
    db: &web_sys::IdbDatabase,
    id: &str,
    hash: &str,
    entries: &[Value],
    removed: &[String],
) -> Result<(), Error> {
    let names = js_sys::Array::of2(&PAGES.into(), &HASHES.into());
    let tx = db
        .transaction_with_str_sequence_and_mode(&names, IdbTransactionMode::Readwrite)
        .map_err(err)?;
    let pages = tx.object_store(PAGES).map_err(err)?;
    for entry in entries {
        pages.put(&to_js(entry)).map_err(err)?;
    }
    for id in removed {
        pages.delete(&format!("rag:{id}").into()).map_err(err)?;
    }
    let record = json!({"sourceId": id, "contentHash": hash, "chunkCount": entries.len(), "timestamp": now()});
    tx.object_store(HASHES)
        .and_then(|s| s.put(&to_js(&record)))
        .map_err(err)?;
    dictionary::finished(&tx).await?;
    keep_model();
    // A load that began before the write may have missed it.
    loaded().await;
    let Some(store) = STORE.with_borrow(Clone::clone) else {
        return Ok(());
    };
    for gone in removed {
        store.index.borrow_mut().remove(gone);
    }
    for part in entries.chunks(BATCH) {
        for entry in part {
            remember(&mut store.index.borrow_mut(), entry);
        }
        sleep(0).await;
    }
    store.queries.borrow_mut().clear();
    Ok(())
}

fn entry(id: String, source: &Source, content: &str, meta: Value) -> Value {
    json!({"url": format!("rag:{id}"), "id": id, "type": source.source_type, "content": content,
        "metadata": meta, "timestamp": now(), "ttl": CHUNK_KEEP_MS})
}

/// Stores `text` from `source` for search unless the same text is stored already.
async fn index(db: &web_sys::IdbDatabase, text: &str, source: &Source) -> Result<(), Error> {
    let id = &source.source_id;
    let hash = fingerprint(text);
    let (known, before) = kept_hash(db, source).await.unwrap_or_default();
    let whole = known["chunkCount"].as_u64().unwrap_or(0).max(1) as usize;
    if known["contentHash"] == *hash && before >= whole {
        return Ok(());
    }
    let kind = match source.source_type.as_str() {
        "email" => crate::ContentType::Email,
        "pdf" => crate::ContentType::Pdf,
        _ => crate::ContentType::Article,
    };
    let chunk_id = |n| format!("{}:{id}:chunk:{n}", source.source_type);
    let chunks = crate::chunk_for_embedding(text, kind);
    let total = chunks.len();
    if total == 0 {
        return Ok(());
    }
    let entries: Vec<Value> = chunks
        .iter()
        .map(|chunk| {
            let meta = json!({"sourceId": id, "sourceUrl": source.source_url,
                "title": source.title.as_deref().unwrap_or_default(),
                "chunkIndex": chunk.index, "totalChunks": total});
            entry(chunk_id(chunk.index), source, &chunk.text, meta)
        })
        .collect();
    // A page that now cuts into fewer chunks drops the ones past its new end.
    let stale: Vec<String> = (total..before.max(whole)).map(chunk_id).collect();
    keep(db, id, &hash, &entries, &stale).await
}

fn source(value: JsValue) -> Result<Source, JsValue> {
    serde_json::from_value(from_js(&value)).map_err(|_| js_error("That source is not valid."))
}

/// Indexes `text` from `source` `{sourceId, sourceUrl, sourceType, title?}` for search. A second
/// call for a source being indexed waits for the first.
pub(super) async fn search_index(text: String, source_of: JsValue) -> Result<(), JsValue> {
    let source = source(source_of)?;
    let id = &source.source_id;
    if INDEXING.with_borrow(|all| all.contains(id)) {
        while INDEXING.with_borrow(|all| all.contains(id)) {
            sleep(100).await;
        }
        return Ok(());
    }
    INDEXING.with_borrow_mut(|all| all.insert(id.clone()));
    let mut done = Ok(());
    if let Some(db) = page_summary::cache().await {
        done = index(&db, &text, &source).await;
        db.close();
    }
    INDEXING.with_borrow_mut(|all| all.remove(id));
    prune().await;
    done.map_err(js_error)
}

/// Indexes a source's summary as its own searchable entry, in place of an earlier one.
pub(super) async fn search_index_summary(text: String, source_of: JsValue) -> Result<(), JsValue> {
    let mut source = source(source_of)?;
    if text.trim().is_empty() {
        return Ok(());
    }
    let Some(db) = page_summary::cache().await else {
        return Ok(());
    };
    let id = format!("{}:summary", source.source_id);
    let title = format!(
        "Summary: {}",
        source
            .title
            .as_deref()
            .filter(|t| !t.is_empty())
            .unwrap_or(&source.source_url)
    );
    let meta = json!({"sourceId": id, "sourceUrl": source.source_url, "sourceType": source.source_type,
        "title": title, "isSummary": true});
    source.source_id = id.clone();
    let mut done = Ok(());
    let hash = fingerprint(&text);
    if kept_hash(&db, &source).await.is_none_or(|(kept, _)| kept["contentHash"] != *hash) {
        let summary = entry(format!("{}:{id}", source.source_type), &source, &text, meta);
        done = keep(&db, &id, &hash, &[summary], &[]).await;
    }
    db.close();
    prune().await;
    done.map_err(js_error)
}

/// The words to search for: `query` with the model's expansion, or a local one without a model.
async fn focus(query: &str) -> String {
    let expanded = match target(None, None).await {
        Ok(target) => ask(target, EXPAND, format!("Query: \"{query}\""))
            .await
            .ok(),
        Err(_) => None,
    };
    let terms = expanded.map(|text| metldr_retrieval::query::suggested_terms(&text).join(" "));
    let expanded = match terms.filter(|terms| !terms.is_empty()) {
        Some(terms) => format!("{query} {terms}"),
        None => metldr_retrieval::query::expand_locally(query),
    };
    metldr_retrieval::query::focus(&expanded)
}

/// The slow half of a search for `query`: its `focus`, which may have started `early`, then the
/// dense neighbours of `5 × candidates` hits; kept a while for repeats.
async fn found(store: &Store, query: &str, candidates: u32, early: Option<js_sys::Promise>) -> Found {
    let key = format!("{query}:{candidates}");
    let fresh = |at: f64| now() - at < QUERY_KEEP_MS;
    if let Some((_, _, found)) = store
        .queries
        .borrow()
        .iter()
        .find(|(k, at, _)| *k == key && fresh(*at))
    {
        return found.clone();
    }
    let focused = match early {
        Some(early) => JsFuture::from(early).await.ok().and_then(|text| text.as_string()).unwrap_or_default(),
        None => focus(query).await,
    };
    let dense = store.index.borrow_mut().dense(&focused, candidates * 5);
    let found = Found { focused, dense };
    let mut queries = store.queries.borrow_mut();
    queries.retain(|(k, at, _)| *k != key && fresh(*at));
    if queries.len() == QUERIES {
        queries.pop_front();
    }
    queries.push_back((key, now(), found.clone()));
    found
}

/// Global search: `{context, sources}` for `query`, one chunk per page, scored up by the
/// question's words.
pub(super) async fn sources(query: &str, limit: u32) -> Value {
    // A search that waits for the store asks the model meanwhile.
    let early = STORE.with_borrow(Option::is_none).then(|| {
        let query = query.to_owned();
        wasm_bindgen_futures::future_to_promise(async move { Ok(focus(&query).await.into()) })
    });
    let store = store().await;
    let Found { focused, dense } = found(&store, query, limit * 4, early).await;
    let sources = store.index.borrow().sources(query, &focused, dense, limit);
    let sources = sources.and_then(|json| serde_json::from_str(&json).ok());
    sources.unwrap_or_else(|| json!({"context": "", "sources": []}))
}
