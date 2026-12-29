//! The word popup's lookup in the service worker: the dictionaries the reader downloaded, then
//! the free dictionary API, then the model the reader chose for page tools.

use super::*;
use super::dictionary::group_key;
use crate::{dictionary, word::{self, Context, Lookup}};
use web_sys::{IdbDatabase, IdbKeyRange};

const API_MS: u32 = 8_000;

/// `word` and its page context to `{definitions, synonyms, language, source}`.
pub(super) async fn gateway_word_lookup(
    word: &str,
    mut context: Context,
    source: Option<background::WordSource>,
    stop: &StreamCancel,
) -> Result<Lookup, Error> {
    let word = word::normalize(word);
    if word.is_empty() || word.len() > 100 {
        return Err("That word cannot be looked up.".into());
    }
    let stored = from_js(
        &JsFuture::from(storage_get(&to_js(&json!(["selectedLanguages"]))).map_err(err)?)
            .await
            .unwrap_or(JsValue::NULL),
    );
    let chosen = word::chosen(&stored["selectedLanguages"]);
    // Downloaded dictionaries first: they answer offline and at once, before any detection.
    let first = if context.page_lang.is_empty() {
        &chosen[0]
    } else {
        &context.page_lang
    };
    if let Some(found) = local(&word, &word::priority(first, &chosen)).await {
        return Ok(found);
    }
    stop.check()?;
    let detected = if context.page_lang.is_empty() {
        if let Some(source) = &source {
            context.full_sentence = source.pull(false, stop).await.ok_or("The selection changed.")?;
        }
        detect_language(word::detection_text(&word, &context))
            .await
            .unwrap_or_else(|_| "en".into())
    } else {
        context.page_lang.clone()
    };
    let languages = word::priority(&detected, &chosen);
    let found = match api(&word, &languages, stop).await {
        Some(found) => Some(found),
        None => model(&word, &languages[0], context, source, stop).await,
    };
    found.ok_or_else(|| "That word was not found.".into())
}

async fn api(word: &str, languages: &[String], stop: &StreamCancel) -> Option<Lookup> {
    let encoded = String::from(js_sys::encode_uri_component(word));
    for language in languages {
        if !stop.consented().await { return None; }
        let url = format!("https://api.dictionaryapi.dev/api/v2/entries/{language}/{encoded}");
        if let Ok(body) = get_json(&url, &[], API_MS, 1 << 20, Some(&stop.signal().ok()?)).await
            && let Some(found) = word::from_api(&body, language)
        {
            return Some(found);
        }
    }
    None
}

async fn model(
    word: &str,
    language: &str,
    mut context: Context,
    source: Option<background::WordSource>,
    stop: &StreamCancel,
) -> Option<Lookup> {
    if !stop.consented().await { return None; }
    let target = target(None, None).await.ok()?;
    if let Some(source) = source {
        let detected = context.page_lang.is_empty();
        let sentence = source.pull(detected, stop).await?;
        if !detected { context.full_sentence = sentence; }
    } else if !stop.consented().await {
        return None;
    }
    let route = target.route.id;
    let model = target.model.clone();
    let remote = target.remote();
    let messages = [Message {
        pictures: Vec::new(),
        role: Role::User,
        content: word::prompt(word, language, &context),
    }];
    let (text, usage) = reply(
        target,
        word::SYSTEM,
        &messages,
        Some(&word::schema()),
        stop,
        &mut |_| {},
    )
    .await
    .ok()?;
    stats::record_usage(usage, model, remote);
    Some(word::from_model(&text, language, route))
}

/// Reads the downloaded dictionaries in place. It never creates the database: when none was
/// downloaded the open is aborted before the database exists.
async fn local(word: &str, languages: &[String]) -> Option<Lookup> {
    let db = idb::existing(super::dictionary::DATABASE).await?;
    let names = db.object_store_names();
    let mut found = None;
    for language in languages.iter().filter(|code| names.contains(code)) {
        found = read(&db, language, word).await;
        if found.is_some() {
            break;
        }
    }
    db.close();
    found
}

/// One language's record for `word`; any failure reads as absent.
async fn read(db: &IdbDatabase, language: &str, word: &str) -> Option<Lookup> {
    let store = db
        .transaction_with_str(language)
        .and_then(|tx| tx.object_store(language))
        .ok()?;
    let group = dictionary::group(word);
    let letters = IdbKeyRange::bound(&group_key(group, 0), &group_key(group, dictionary::LETTERS.len())).ok()?;
    // Queue the legacy lookup first so its result is ready when the groups arrive.
    let single = store.get(&word.into()).ok()?;
    let groups: js_sys::Array = idb::done(&store.get_all_with_key(&letters).ok()?).await.ok()?.unchecked_into();
    // Later letter files take precedence, as they did when each word had its own record.
    let found = groups.iter().rev().find_map(|group| {
        dictionary::find(&js_sys::Uint8Array::new(&get(&group, "json")).to_vec(), word)
    });
    let record = found.or_else(|| single.result().ok().map(|value| from_js(&value)))?;
    word::from_local(&record, language)
}
