//! The search store: pages, emails and PDFs cut into chunks for search, kept in the cache under
//! the extension's schema (`rag:` entries, the saved vectors, one hash per source), and the
//! searches over them. Nothing here creates the cache.
//!
//! Storing a source touches only its own records. The index over every stored chunk is built in
//! memory for the first search a worker answers, and follows what is stored from then on.

use super::*;
use super::page_summary::PAGES;
use std::{
    cell::Cell,
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
};
use web_sys::{IdbKeyRange, IdbTransactionMode};

pub(super) const HASHES: &str = "rag_metadata";
const VECTORS: &str = "system:vectors";
/// How long a chunk is meant to last, as the cache records it: 60 days.
const CHUNK_KEEP_MS: f64 = 60.0 * 24.0 * 3_600_000.0;
/// Chunks added to a loaded index before the worker takes other work.
const BATCH: usize = 32;
/// Stored chunks read at a time.
const READ: u32 = 256;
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
    fn add(&mut self, entry: &Value) {
        let meta = &entry["metadata"];
        let chunk = metldr_retrieval::Chunk {
            id: entry["id"].as_str().unwrap_or_default(),
            kind: entry["type"].as_str().unwrap_or_default(),
            title: meta["title"].as_str().unwrap_or_default(),
            content: entry["content"].as_str().unwrap_or_default(),
            source_url: meta["sourceUrl"].as_str().unwrap_or_default(),
            source_id: meta["sourceId"].as_str().unwrap_or_default(),
            summary: meta["isSummary"] == true,
        };
        self.keywords.add(&chunk);
        self.dense.add(chunk.id, chunk.content);
    }

    fn remove(&mut self, id: &str) {
        self.keywords.remove(id);
        self.dense.remove(id);
    }
}

#[derive(Clone)]
pub(super) struct Source {
    pub stop: Rc<StreamCancel>,
    pub id: String,
    pub url: String,
    pub kind: &'static str,
    pub title: String,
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
    saving: Cell<bool>,
}

thread_local! {
    // Captured before a summary queues, including for the search copy of an email.
    pub(super) static WORK: RefCell<Rc<StreamCancel>> = RefCell::default();
    static STORE: RefCell<Option<Rc<Store>>> = const { RefCell::new(None) };
    static LOADING: Cell<bool> = const { Cell::new(false) };
    static NEXT_PRUNE: Cell<f64> = const { Cell::new(0.0) };
    /// One writer per source. Keep only its latest pending revision.
    static INDEXING: RefCell<HashMap<String, Option<(String, Source)>>> = RefCell::default();
}

pub(super) fn reset() {
    WORK.take().stop();
    STORE.take();
}

fn now() -> f64 {
    js_sys::Date::now()
}

async fn sleep(ms: i32) {
    let _ = JsFuture::from(super::timer(ms)).await;
}

/// An edit anywhere in the source invalidates its cached chunks, even at the same length.
fn fingerprint(text: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(text.as_bytes()))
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
            let rows = js_sys::Array::from(&idb::done(&next).await.ok()?);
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

/// Serialize maintenance with loading and the in-memory part of a write. A worker can
/// stay alive past a deadline, including while the model expands a query.
async fn prune() -> bool {
    loaded().await;
    while now() > NEXT_PRUNE.get() {
        LOADING.set(true);
        let next = sweep().await;
        LOADING.set(false);
        let Some(next) = next else {
            STORE.take();
            return false;
        };
        NEXT_PRUNE.set(next);
    }
    true
}

/// Deletes every cache record past its own lifetime: page summaries after a
/// week, search chunks after 60 days with their vectors. A source that lost chunks loses its hash
/// too, so reading it again indexes it again. A chunk is written no later than its source's hash,
/// so the hash dates it; only a chunk without a dated hash is read for its own lifetime.
async fn sweep() -> Option<f64> {
    let db = page_summary::cache().await?;
    let at = now();
    // Notice the next deadline in this scan. Later writes update it on commit.
    let mut next = f64::INFINITY;
    let mut chunk_expired = |record: &Value, ttl: f64| {
        let Some(start) = record["timestamp"].as_f64() else { return true };
        let end = start + ttl;
        if end < at { return true }
        next = next.min(end);
        false
    };
    let run = async {
        let names = js_sys::Array::of2(&PAGES.into(), &HASHES.into());
        let tx = db.transaction_with_str_sequence_and_mode(&names, IdbTransactionMode::Readwrite).ok()?;
        let pages = tx.object_store(PAGES).ok()?;
        for range in [keys_between("", "rag:")?, keys_between("rag;", "system:")?, IdbKeyRange::lower_bound(&"system;".into()).ok()?.into()] {
            let found = idb::done(&pages.get_all_with_key(&range).ok()?).await.ok()?;
            for record in found.dyn_into::<js_sys::Array>().ok()?.iter() {
                if !page_summary::fresh(&record) {
                    pages.delete(&get(&record, "url")).ok()?;
                }
            }
        }
        let hashes = tx.object_store(HASHES).ok()?;
        let dated = from_js(&idb::done(&hashes.get_all().ok()?).await.ok()?);
        let dated: HashMap<&str, (bool, f64)> = dated
            .as_array()?
            .iter()
            .filter(|hash| hash["chunkCount"].as_f64() > Some(0.0) && hash["timestamp"].is_number())
            .filter_map(|hash| {
                let chunks = hash["chunkCount"].as_f64()?;
                Some((hash["sourceId"].as_str()?, (chunk_expired(hash, CHUNK_KEEP_MS), chunks)))
            })
            .collect();
        let range = keys_between("rag:", "rag;")?;
        let count = idb::done(&pages.count_with_key(&range).ok()?).await.ok()?;
        // Every chunk belongs to a source still in its time, so there is nothing to look for.
        if !dated.values().any(|(gone, _)| *gone) && count.as_f64() == Some(dated.values().map(|(_, chunks)| chunks).sum()) {
            return idb::finished(&tx).await.ok();
        }
        let chunks = idb::done(&pages.get_all_keys_with_key(&range).ok()?).await.ok()?;
        let (mut kept, mut emptied, mut removed) = (HashSet::new(), HashSet::new(), Vec::new());
        for mut key in chunks.dyn_into::<js_sys::Array>().ok()?.iter().filter_map(|key| key.as_string()) {
            let source = source_of_key(&key).unwrap_or_default();
            let gone = match dated.get(source) {
                Some((gone, _)) => *gone,
                None => {
                    let record = from_js(&idb::done(&pages.get(&key.as_str().into()).ok()?).await.ok()?);
                    let ttl = record["ttl"].as_f64().unwrap_or(CHUNK_KEEP_MS);
                    chunk_expired(&record, ttl.min(CHUNK_KEEP_MS))
                }
            };
            if gone {
                pages.delete(&key.as_str().into()).ok()?;
                emptied.insert(source.to_owned());
                removed.push(key);
            } else {
                // Keep the chunk id in place for both the saved vectors and warm results.
                key.drain(.."rag:".len());
                kept.insert(key);
            }
        }
        for (&source, &(gone, _)) in &dated {
            if gone { emptied.insert(source.to_owned()); }
        }
        for source in &emptied {
            hashes.delete(&source.as_str().into()).ok()?;
        }
        if !emptied.is_empty() {
            let record = idb::done(&pages.get(&VECTORS.into()).ok()?).await.ok()?;
            if let Ok(value) = js_sys::Reflect::get(&record, &"value".into())
                && let Ok(blob) = value.dyn_into::<js_sys::Uint8Array>()
            {
                if let Some(live) = crate::dense::retain(&blob.to_vec(), |id| kept.contains(id)) {
                    let value = js_sys::Uint8Array::from(live.as_slice());
                    js_sys::Reflect::set(&record, &"value".into(), &value).ok()?;
                    pages.put(&record).ok()?;
                } else {
                    pages.delete(&VECTORS.into()).ok()?;
                }
            }
        }
        idb::finished(&tx).await.ok()?;
        if !removed.is_empty() && let Some(store) = STORE.with_borrow(Clone::clone) {
            let mut index = store.index.borrow_mut();
            for key in removed {
                if let Some(id) = key.strip_prefix("rag:") { index.remove(id); }
            }
            store.queries.borrow_mut().retain(|(_, _, found)| {
                found.dense.iter().all(|id| kept.contains(id))
            });
        }
        Some(())
    };
    let done = run.await;
    db.close();
    done.map(|()| next)
}

/// Let the next query rebuild a lexical-only index from committed chunks and the new model.
/// An in-flight save commits before it patches the index, so its chunks survive the reload.
pub(super) async fn model_stored() {
    loaded().await;
    STORE.with_borrow_mut(|slot| {
        if slot.as_ref().is_some_and(|s| !s.index.borrow().dense.has_model()) {
            *slot = None;
        }
    });
}

async fn load() -> Rc<Store> {
    let store = Rc::new(Store::default());
    if let Some(bytes) = model::stored_pinned(&model::SEARCH).await {
        store.index.borrow_mut().dense.load_model(bytes);
    }
    if let Some(db) = page_summary::cache().await {
        let read = async {
            let pages = db.transaction_with_str(PAGES).and_then(|tx| tx.object_store(PAGES)).ok()?;
            idb::done(&pages.get(&VECTORS.into()).ok()?).await.ok()
        };
        if let Some(vectors) = read.await
            && let Ok(value) = js_sys::Reflect::get(&vectors, &"value".into())
            && let Ok(blob) = value.dyn_into::<js_sys::Uint8Array>()
        {
            store.index.borrow_mut().dense.restore(&blob.to_vec());
        }
        db.close();
    }
    each_stored(|entry| store.index.borrow_mut().add(entry)).await;
    if store.index.borrow_mut().dense.settle() {
        save_soon(&store);
    }
    store
}

/// The store, loaded once from cached chunks and any already-cached search model.
async fn store(stop: &StreamCancel) -> Option<Rc<Store>> {
    if !prune().await || stop.is_stopped() { return None; }
    Some(match STORE.with_borrow(Clone::clone) {
        Some(store) => store,
        None => {
            LOADING.set(true);
            let store = load().await;
            if !stop.is_stopped() {
                STORE.with_borrow_mut(|slot| *slot = Some(Rc::clone(&store)));
            }
            LOADING.set(false);
            if !prune().await || stop.is_stopped() { return None; }
            store
        }
    })
}

/// Waits for a load that is running.
async fn loaded() {
    while LOADING.get() {
        sleep(20).await;
    }
}

async fn save(store: &Rc<Store>) {
    let Some(db) = page_summary::cache().await else {
        return;
    };
    // A delayed save can wake after a clear, even while opening the database.
    if LOADING.get() || now() > NEXT_PRUNE.get()
        || !STORE.with_borrow(|slot| slot.as_ref().is_some_and(|current| Rc::ptr_eq(current, store))) {
        db.close();
        return;
    }
    let blob = js_sys::Uint8Array::from(store.index.borrow().dense.blob().as_slice());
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
        idb::finished(&tx).await
    };
    let _ = written.await;
    db.close();
}

/// Saves the vectors once after a burst of changes.
fn save_soon(store: &Rc<Store>) {
    if store.saving.replace(true) {
        return;
    }
    let store = Rc::downgrade(store);
    spawn_local(async move {
        sleep(SAVE_DELAY_MS).await;
        let Some(store) = store.upgrade() else { return };
        store.saving.set(false);
        save(&store).await;
    });
}

/// The saved hash and, for a chunked source, the number of stored chunks.
async fn kept_hash(db: &web_sys::IdbDatabase, id: &str, chunk_kind: Option<&str>) -> Option<(Value, usize)> {
    let tx = if chunk_kind.is_some() {
        let names = js_sys::Array::of2(&PAGES.into(), &HASHES.into());
        db.transaction_with_str_sequence(&names).ok()?
    } else {
        db.transaction_with_str(HASHES).ok()?
    };
    let request = tx.object_store(HASHES).ok()?.get(&id.into()).ok()?;
    let hash = from_js(&idb::done(&request).await.ok()?);
    let count = if let Some(kind) = chunk_kind {
        let prefix = format!("rag:{kind}:{id}:chunk");
        let chunks = keys_between(&format!("{prefix}:"), &format!("{prefix};"))?;
        let request = tx.object_store(PAGES).ok()?.count_with_key(&chunks).ok()?;
        idb::done(&request).await.ok()?.as_f64()? as usize
    } else {
        0
    };
    let hash = hash["timestamp"].as_f64()
        .filter(|at| now() - at <= CHUNK_KEEP_MS)
        .map_or(Value::Null, |_| hash);
    Some((hash, count))
}

/// Stores `entries` as all of source `id` with its content `hash`, deleting the chunk ids in
/// `removed`: in one transaction, so a worker stopped halfway leaves the source as it was. A
/// loaded index follows.
async fn keep(
    db: &web_sys::IdbDatabase,
    source: &Source,
    hash: &str,
    entries: &[Value],
    removed: &[String],
) -> Result<(), Error> {
    let id = &source.id;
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
    let at = now();
    let record = json!({"sourceId": id, "contentHash": hash, "chunkCount": entries.len(), "timestamp": at});
    tx.object_store(HASHES)
        .and_then(|s| s.put(&to_js(&record)))
        .map_err(err)?;
    idb::finished(&tx).await?;
    // A load or model activation that began before the write may have missed it.
    loaded().await;
    let deadline = at + CHUNK_KEEP_MS;
    NEXT_PRUNE.set(NEXT_PRUNE.get().min(deadline));
    if source.stop.is_stopped() || now() > deadline { return Ok(()); }
    let Some(store) = STORE.with_borrow(Clone::clone) else {
        return Ok(());
    };
    for gone in removed {
        store.index.borrow_mut().remove(gone);
    }
    for part in entries.chunks(BATCH) {
        if source.stop.is_stopped() || now() > deadline { return Ok(()); }
        for entry in part {
            store.index.borrow_mut().add(entry);
        }
        sleep(0).await;
    }
    store.queries.borrow_mut().clear();
    if store.index.borrow().dense.has_model() {
        save_soon(&store);
    }
    Ok(())
}

fn entry(id: String, source: &Source, content: String, meta: Value) -> Value {
    Value::Object([
        ("url".into(), format!("rag:{id}").into()),
        ("id".into(), id.into()),
        ("type".into(), source.kind.into()),
        ("content".into(), content.into()),
        ("metadata".into(), meta),
        ("timestamp".into(), now().into()),
        ("ttl".into(), CHUNK_KEEP_MS.into()),
    ].into_iter().collect())
}

/// Stores `text` from `source` for search unless the same text is stored already.
async fn index(db: &web_sys::IdbDatabase, text: &str, source: &Source) -> Result<(), Error> {
    let id = &source.id;
    let hash = fingerprint(text);
    let (known, before) = kept_hash(db, id, Some(source.kind)).await.unwrap_or_default();
    if source.stop.is_stopped() { return Ok(()); }
    let whole = known["chunkCount"].as_u64().unwrap_or(0).max(1) as usize;
    if known["contentHash"] == *hash && before >= whole {
        return Ok(());
    }
    let kind = match source.kind {
        "email" => crate::ContentType::Email,
        "pdf" => crate::ContentType::Pdf,
        _ => crate::ContentType::Article,
    };
    let chunk_id = |n| format!("{}:{id}:chunk:{n}", source.kind);
    let chunks = crate::chunk_for_embedding(text, kind);
    let total = chunks.len();
    if total == 0 {
        return Ok(());
    }
    let entries: Vec<Value> = chunks
        .into_iter()
        .map(|chunk| {
            let meta = json!({"sourceId": id, "sourceUrl": source.url,
                "title": source.title,
                "chunkIndex": chunk.index, "totalChunks": total});
            entry(chunk_id(chunk.index), source, chunk.text, meta)
        })
        .collect();
    // A page that now cuts into fewer chunks drops the ones past its new end.
    let stale: Vec<String> = (total..before.max(whole)).map(chunk_id).collect();
    keep(db, source, &hash, &entries, &stale).await
}

/// Background captures can arrive while a write is pending. The current writer drains
/// the latest capture even if the previous transaction failed.
pub(super) async fn search_index(text: String, source: Source) -> Result<(), JsValue> {
    use std::collections::hash_map::Entry;
    if source.stop.is_stopped() { return Ok(()); }
    let mut next = INDEXING.with_borrow_mut(|all| match all.entry(source.id.clone()) {
        Entry::Occupied(mut active) => {
            active.insert(Some((text, source)));
            None
        }
        Entry::Vacant(slot) => {
            slot.insert(None);
            Some((text, source))
        }
    });
    if next.is_none() {
        return Ok(());
    }
    let mut done = Ok(());
    while let Some((text, source)) = next {
        if !source.stop.is_stopped() && let Some(db) = page_summary::cache().await {
            done = index(&db, &text, &source).await;
            db.close();
        }
        next = INDEXING.with_borrow_mut(|all| {
            let pending = all.get_mut(&source.id)?.take();
            if pending.is_none() {
                all.remove(&source.id);
            }
            pending
        });
    }
    prune().await;
    done.map_err(js_error)
}

/// Indexes a source's summary as its own searchable entry, in place of an earlier one.
pub(super) async fn search_index_summary(text: String, mut source: Source) -> Result<(), JsValue> {
    if source.stop.is_stopped() || text.trim().is_empty() {
        return Ok(());
    }
    let Some(db) = page_summary::cache().await else {
        return Ok(());
    };
    source.id.push_str(":summary");
    let id = &source.id;
    let title = if source.title.is_empty() { &source.url } else { &source.title };
    let meta = json!({"sourceId": id, "sourceUrl": source.url, "sourceType": source.kind,
        "title": format!("Summary: {title}"), "isSummary": true});
    let mut done = Ok(());
    let hash = fingerprint(&text);
    if kept_hash(&db, id, None).await.is_none_or(|(kept, _)| kept["contentHash"] != *hash)
        && !source.stop.is_stopped()
    {
        let summary = entry(format!("{}:{id}", source.kind), &source, text, meta);
        done = keep(&db, &source, &hash, &[summary], &[]).await;
    }
    db.close();
    prune().await;
    done.map_err(js_error)
}

/// The words to search for: `query` with the model's expansion, or a local one without a model.
async fn focus(query: &str, stop: &StreamCancel) -> String {
    if stop.is_stopped() { return String::new(); }
    let expanded = match target(None, None).await {
        Ok(target) if stop.consented().await => {
            let model = target.model.clone();
            let remote = target.remote();
            let found = ask(target, EXPAND, format!("Query: \"{query}\""), stop).await.ok();
            if let Some((_, usage)) = &found {
                stats::record_usage(*usage, model, remote);
            }
            found
        }
        _ => None,
    };
    let terms = expanded.map(|(text, _)| metldr_retrieval::query::suggested_terms(&text).join(" "));
    let expanded = match terms.filter(|terms| !terms.is_empty()) {
        Some(terms) => format!("{query} {terms}"),
        None => metldr_retrieval::query::expand_locally(query),
    };
    metldr_retrieval::query::focus(&expanded)
}

/// The slow half of a search for `query`: its `focus`, which may have started `early`, then the
/// dense neighbours of `5 × candidates` hits; kept a while for repeats.
async fn found(active: &mut Rc<Store>, query: &str, candidates: u32, early: Option<js_sys::Promise>, stop: &StreamCancel) -> Option<Found> {
    let key = format!("{query}:{candidates}");
    let fresh = |at: f64| now() - at < QUERY_KEEP_MS;
    if let Some((_, _, found)) = active
        .queries
        .borrow()
        .iter()
        .find(|(k, at, _)| *k == key && fresh(*at))
    {
        return Some(found.clone());
    }
    let focused = match early {
        Some(early) => JsFuture::from(early).await.ok().and_then(|text| text.as_string()).unwrap_or_default(),
        None => focus(query, stop).await,
    };
    *active = store(stop).await?;
    let dense = active.index.borrow_mut().dense.search(&focused, (candidates * 5) as usize);
    let found = Found { focused, dense };
    let mut queries = active.queries.borrow_mut();
    queries.retain(|(k, at, _)| *k != key && fresh(*at));
    if queries.len() == QUERIES {
        queries.pop_front();
    }
    queries.push_back((key, now(), found.clone()));
    Some(found)
}

/// Global search: `{context, sources}` for `query`, one chunk per page, scored up by the
/// question's words.
pub(super) async fn sources(query: &str, limit: u32, stop: &Rc<StreamCancel>) -> Value {
    if stop.is_stopped() { return Value::Null; }
    // A search that waits for the store asks the model meanwhile.
    let early = STORE.with_borrow(Option::is_none).then(|| {
        let query = query.to_owned();
        let stop = stop.clone();
        wasm_bindgen_futures::future_to_promise(async move { Ok(focus(&query, &stop).await.into()) })
    });
    let Some(mut store) = store(stop).await else { return Value::Null };
    if stop.is_stopped() { return Value::Null; }
    let Some(Found { focused, dense }) = found(&mut store, query, limit * 4, early, stop).await else { return Value::Null };
    if stop.is_stopped() { return Value::Null; }
    let index = store.index.borrow();
    serde_json::to_value(index.keywords.sources(query, &focused, &dense, limit as usize))
        .unwrap_or_else(|_| json!({"context": "", "sources": []}))
}
