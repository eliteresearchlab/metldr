//! The downloaded dictionaries in the service worker: one IndexedDB store per language, filled
//! one letter file at a time so a download resumes where it stopped, and what the settings show.

use super::*;
use crate::dictionary::{self, LANGUAGES, LETTERS};
use std::collections::BTreeMap;
use web_sys::{AbortController, AbortSignal, IdbDatabase, IdbTransactionMode};

/// The database the word lookup reads, one store per language and `meta`.
pub(super) const DATABASE: &str = "metldr-dictionary";
const VERSION: u32 = 3;
const META: &str = "meta";
const SELECTED: &str = "selectedLanguages";
// Earlier installations included English in the list without a download request.
const ENGLISH: &str = "englishDictionaryRequested";
/// Each unfinished download as `{code: {nextIndex, entriesProcessed}}`.
const PROGRESS: &str = "dictDownloadProgress";
const DOWNLOADING: &str = "downloadingLanguages";
const LETTER_MS: u32 = 120_000;
/// The largest letter file read, in bytes; English `s` is the largest at about 14 MB.
const LETTER_BOUND: usize = 48 << 20;

#[derive(Default)]
struct Downloads {
    /// The unfinished downloads: the next letter and the records stored so far.
    progress: BTreeMap<&'static str, (usize, u32)>,
    /// The ones running in this worker.
    running: BTreeMap<&'static str, AbortController>,
    /// The ones that stopped, say offline: the reader choosing one again, or the next worker,
    /// goes on from the letter that failed.
    failed: Vec<&'static str>,
    loaded: bool,
}

thread_local! {
    static REQUESTS: RefCell<Option<js_sys::Promise>> = const { RefCell::new(None) };
    static DOWNLOADS: RefCell<Downloads> = RefCell::default();
}

/// `{action: "state" | "select" | "delete", code, on}` to the dictionaries as settings show
/// them: `{languages: [{code, name}], selected, downloaded, progress: {code: percent}}`.
/// Before consent only reading state is allowed, with no downloads, resumes or deletes.
pub(super) async fn dictionary_request(request: JsValue) -> Result<JsValue, JsValue> {
    idb::in_line(&REQUESTS, request_in_order(from_js(&request))).await
}

async fn request_in_order(request: Value) -> Result<JsValue, JsValue> {
    let action = request["action"].as_str();
    let code = request["code"].as_str().and_then(dictionary::language);
    let mut downloaded = downloaded().await;
    let settings = settings().await.map_err(js_error)?;
    let allowed = consented(&settings);
    if !allowed && action != Some("state") {
        return Err(js_error("Accept how metldr uses your data first."));
    }
    let mut selected: Vec<String> = choices(&settings).map(String::from).collect();
    if downloaded.iter().any(|c| c == "en") {
        if settings[SELECTED].is_null() { selected.push("en".into()); }
    } else if settings[ENGLISH] != true {
        selected.retain(|c| c != "en");
    }
    match (action, code) {
        (Some("state"), _) => {}
        (Some("select" | "delete"), Some(code)) => {
            let remove_files = action == Some("delete");
            let on = !remove_files && request["on"] == true;
            selected.retain(|c| c != code);
            if on { selected.push(code.into()); }
            let mut values = json!({SELECTED: selected});
            if code == "en" { values[ENGLISH] = on.into(); }
            JsFuture::from(storage_set(&to_js(&values))?).await?;
            if on {
                DOWNLOADS.with_borrow_mut(|d| d.failed.retain(|c| *c != code));
            } else {
                stop_downloads(Some(code));
            }
            if remove_files {
                remove(code).await.map_err(js_error)?;
                downloaded.retain(|c| c != code);
            }
        }
        _ => return Err(js_error("That dictionary request is not valid.")),
    }
    if allowed {
        for code in selected.iter().filter_map(|c| dictionary::language(c)) {
            if !downloaded.iter().any(|d| d == code) {
                start(code);
            }
        }
    }
    let progress: serde_json::Map<String, Value> = DOWNLOADS.with_borrow(|d| {
        selected.iter().filter_map(|code| {
            let (next, _) = d.progress.get(code.as_str())?;
            (allowed && !downloaded.contains(code) && !d.failed.contains(&code.as_str()))
                .then(|| (code.clone(), json!(next * 100 / LETTERS.len())))
        }).collect()
    });
    let languages: Vec<Value> = LANGUAGES
        .iter()
        .map(|(code, name, _)| json!({"code": code, "name": name}))
        .collect();
    Ok(to_js(&json!({
        "languages": languages,
        "selected": selected,
        "downloaded": downloaded,
        "progress": progress,
    })))
}

fn consented(settings: &Value) -> bool {
    background::accepted(&settings[crate::gateway::DATA_USE.0])
}

fn choices(settings: &Value) -> impl Iterator<Item = &str> {
    let selected = settings[SELECTED].as_array().map_or(&[][..], Vec::as_slice);
    selected.iter().filter_map(Value::as_str)
}

// Read the choice and notice version together. Restore progress once per worker.
async fn settings() -> Result<Value, Error> {
    let key = crate::gateway::DATA_USE.0;
    let keys = if DOWNLOADS.with_borrow(|d| d.loaded) {
        json!([key, SELECTED, ENGLISH])
    } else {
        json!([key, SELECTED, ENGLISH, PROGRESS, DOWNLOADING])
    };
    let items = JsFuture::from(storage_get(&to_js(&keys)).map_err(err)?).await.map_err(err)?;
    let settings = from_js(&items);
    DOWNLOADS.with_borrow_mut(|d| {
        if d.loaded { return; }
        d.loaded = true;
        let stored = &settings[PROGRESS];
        let started = settings[DOWNLOADING]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        for code in started.filter_map(dictionary::language) {
            let saved = &stored[code];
            let next = saved["nextIndex"].as_u64().unwrap_or(0) as usize;
            let records = saved["entriesProcessed"].as_u64().unwrap_or(0) as u32;
            d.progress.insert(code, (next.min(LETTERS.len()), records));
        }
    });
    Ok(settings)
}

/// Saves the unfinished downloads in one write, so a closed worker resumes them.
async fn save() -> Result<(), Error> {
    let (progress, downloading) = DOWNLOADS.with_borrow(|d| {
        let map: serde_json::Map<String, Value> = d
            .progress
            .iter()
            .map(|(code, (next, records))| {
                (
                    (*code).into(),
                    json!({"nextIndex": next, "entriesProcessed": records}),
                )
            })
            .collect();
        (map, d.progress.keys().copied().collect::<Vec<_>>())
    });
    let items = to_js(&json!({PROGRESS: progress, DOWNLOADING: downloading}));
    JsFuture::from(storage_set(&items).map_err(err)?)
        .await
        .map_err(err)?;
    Ok(())
}

pub(super) fn stop_downloads(code: Option<&str>) {
    DOWNLOADS.with_borrow_mut(|d| {
        d.running.retain(|name, controller| {
            if code.is_some_and(|c| c != *name) { return true; }
            controller.abort();
            false
        });
    });
}

fn start(code: &'static str) {
    let signal = DOWNLOADS.with_borrow_mut(|d| {
        if d.running.contains_key(code) || d.failed.contains(&code) { return None; }
        let controller = AbortController::new().ok()?;
        let signal = controller.signal();
        d.running.insert(code, controller);
        d.progress.entry(code).or_insert((0, 0));
        Some(signal)
    });
    if let Some(signal) = signal {
        spawn_local(async move {
            let failed = download(code, &signal).await.is_err();
            if signal.aborted() { return; }
            DOWNLOADS.with_borrow_mut(|d| {
                d.running.remove(code);
                if failed { d.failed.push(code); }
            });
        });
    }
}

async fn active(code: &str) -> Result<bool, Error> {
    let stored = settings().await?;
    let requested = code != "en" || stored[ENGLISH] == true;
    Ok(requested && consented(&stored) && choices(&stored).any(|item| item == code))
}

/// Resume at the saved letter. A failed transfer stays paused until the reader retries.
async fn download(code: &'static str, signal: &AbortSignal) -> Result<(), Error> {
    let db = database().await?;
    let filled = fill(&db, code, signal).await;
    db.close();
    filled
}

async fn fill(db: &IdbDatabase, code: &'static str, signal: &AbortSignal) -> Result<(), Error> {
    let progress = || DOWNLOADS.with_borrow(|d| d.progress.get(code).copied());
    while let Some((next, records)) = progress().filter(|(next, _)| *next < LETTERS.len()) {
        if !active(code).await? || signal.aborted() {
            return Ok(());
        }
        let url = dictionary::letter_url(code, next).ok_or("No such letter.")?;
        let body = match get_json(&url, &[], LETTER_MS, LETTER_BOUND, Some(signal)).await {
            Ok(body) => Some(body),
            Err(404) => None,
            Err(status) => return Err(format!("The dictionary download stopped ({status}).")),
        };
        if !active(code).await? || signal.aborted() {
            return Ok(());
        }
        let stored = match body {
            Some(body) => store(db, code, next, &body, signal).await?,
            None => 0,
        };
        if signal.aborted() { return Ok(()); }
        DOWNLOADS.with_borrow_mut(|d| d.progress.insert(code, (next + 1, records + stored)));
        save().await?;
    }
    if !active(code).await? || signal.aborted() {
        return Ok(());
    }
    let Some((_, records)) = progress() else { return Ok(()) };
    if records == 0 {
        DOWNLOADS.with_borrow_mut(|d| d.failed.push(code));
    } else {
        let meta = to_js(
            &json!({"key": format!("lang-{code}"), "downloaded": true, "timestamp": js_sys::Date::now()}),
        );
        write_batch(db, META, signal, |store| store.put(&meta).map(|_| ())).await?;
        if signal.aborted() { return Ok(()); }
    }
    // A failed commit must resume here without fetching every letter again.
    DOWNLOADS.with_borrow_mut(|d| d.progress.remove(code));
    save().await
}

async fn write_batch(
    db: &IdbDatabase,
    name: &str,
    signal: &AbortSignal,
    put: impl FnOnce(web_sys::IdbObjectStore) -> Result<(), JsValue>,
) -> Result<(), Error> {
    let tx = db.transaction_with_str_and_mode(name, IdbTransactionMode::Readwrite).map_err(err)?;
    if let Err(error) = tx.object_store(name).and_then(put) {
        let _ = tx.abort();
        return Err(err(error));
    }
    if signal.aborted() {
        let _ = tx.abort();
        return Ok(());
    }
    // Each download has its own controller and waits for one transaction at a time.
    let pending = tx.clone();
    let cancel = Closure::once(move || { let _ = pending.abort(); });
    signal.set_onabort(Some(cancel.as_ref().unchecked_ref()));
    let result = idb::finished(&tx).await;
    signal.set_onabort(None);
    result
}

/// Puts letter file number `letter` in one transaction as `{word: [group, letter], json}`, a
/// group of words to a record; answers how many words it stored.
async fn store(
    db: &IdbDatabase,
    code: &str,
    letter: usize,
    body: &[u8],
    signal: &AbortSignal,
) -> Result<u32, Error> {
    let (groups, count) = dictionary::letter_records(body)?;
    write_batch(db, code, signal, |store| {
        for (group, json) in groups {
            let record = js_sys::Object::new();
            let json = js_sys::Uint8Array::from(json.as_slice());
            for (name, value) in [("word", group_key(group, letter)), ("json", json.into())] {
                js_sys::Reflect::set(&record, &name.into(), &value)?;
            }
            store.put(&record)?;
        }
        Ok(())
    }).await?;
    Ok(count as u32)
}

/// The key of the words of `group` that letter file number `letter` holds. No word is an array, so
/// it never meets the key of a word stored as its own record, as downloads were before groups.
pub(super) fn group_key(group: u32, letter: usize) -> JsValue {
    js_sys::Array::of2(&group.into(), &(letter as u32).into()).into()
}

/// Stops `code`'s download and deletes its words and its downloaded mark.
async fn remove(code: &'static str) -> Result<(), Error> {
    DOWNLOADS.with_borrow_mut(|d| d.progress.remove(code));
    save().await?;
    let db = database().await?;
    let cleared = clear(&db, code).await;
    db.close();
    cleared
}

/// Deletes `code`'s words and its downloaded mark.
async fn clear(db: &IdbDatabase, code: &str) -> Result<(), Error> {
    let tx = db
        .transaction_with_str_sequence_and_mode(
            &js_sys::Array::of2(&code.into(), &META.into()),
            IdbTransactionMode::Readwrite,
        )
        .map_err(err)?;
    tx.object_store(code).and_then(|s| s.clear()).map_err(err)?;
    tx.object_store(META)
        .and_then(|s| s.delete(&format!("lang-{code}").into()))
        .map_err(err)?;
    idb::finished(&tx).await
}

/// The languages marked downloaded, in offered order.
async fn downloaded() -> Vec<String> {
    let Some(db) = idb::existing(DATABASE).await else {
        return Vec::new();
    };
    let all = db
        .transaction_with_str(META)
        .and_then(|tx| tx.object_store(META))
        .and_then(|store| store.get_all());
    let marks = match all {
        Ok(request) => from_js(&idb::done(&request).await.unwrap_or(JsValue::NULL)),
        Err(_) => Value::Null,
    };
    db.close();
    let marked = |code: &str| {
        let key = format!("lang-{code}");
        marks
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| m["key"] == key && m["downloaded"] == true)
    };
    LANGUAGES
        .iter()
        .map(|(code, ..)| *code)
        .filter(|c| marked(c))
        .map(String::from)
        .collect()
}

/// The dictionary database, with a store for every offered language and `meta`.
async fn database() -> Result<IdbDatabase, Error> {
    idb::open(DATABASE, VERSION, |db, _| {
        for (code, ..) in LANGUAGES.iter() {
            idb::add_store(db, code, "word");
        }
        idb::add_store(db, META, "key");
    })
    .await
}
