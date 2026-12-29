//! The worker and panels share a Web Lock for each draft and one for schedule navigation.
use crate::{await_call, chrome_api, get, prompt_suffix};
use js_sys::{Object, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;

async fn locked(name: JsValue, work: impl Future<Output = Result<JsValue, JsValue>> + 'static) -> Result<JsValue, JsValue> {
    let locks = get(&get(&js_sys::global(), "navigator")?, "locks")?;
    let run = Closure::once(move || future_to_promise(work));
    await_call(&locks, "request", &[name, run.as_ref().clone()]).await
}

fn hidden() -> bool {
    web_sys::window().and_then(|w| w.document()).is_none_or(|d| d.hidden())
}

const DRAFT: &str = "metldr.omnibox.";

#[cfg(feature = "rune-ui")]
#[wasm_bindgen]
pub fn draft_prefix() -> String {
    DRAFT.into()
}

#[wasm_bindgen]
pub async fn address_bar_draft(tab: i32, question: Option<String>) -> Result<JsValue, JsValue> {
    let key = format!("{DRAFT}{tab}");
    locked(JsValue::from_str(&key), edit(key, tab, question)).await
}

async fn active(tab: i32) -> Result<bool, JsValue> {
    let query = crate::object(&[("active", true.into()), ("currentWindow", true.into())])?;
    let matches = await_call(&chrome_api("tabs")?, "query", &[query]).await?;
    let first = Reflect::get_u32(&matches, 0)?;
    Ok(get(&first, "id")?.as_f64() == Some(f64::from(tab)) && !hidden())
}

async fn edit(key: String, tab: i32, question: Option<String>) -> Result<JsValue, JsValue> {
    let session = get(&chrome_api("storage")?, "session")?;
    let saved = await_call(&session, "get", &[JsValue::from_str(&key)]).await?;
    let draft = get(&saved, &key)?.as_string().unwrap_or_default();
    if let Some(question) = question {
        let (suffix, _) = prompt_suffix(&draft, question);
        if !suffix.is_empty() {
            let draft = crate::append_suffix(draft, suffix);
            let pair = Object::new();
            Reflect::set(&pair, &key.into(), &draft.into())?;
            await_call(&session, "set", &[pair.into()]).await?;
        }
    } else if !draft.is_empty() {
        // The panel could have gone into the background while waiting for the writer.
        if hidden() {
            return Ok(JsValue::UNDEFINED);
        }
        await_call(&session, "remove", &[key.into()]).await?;
        // The original tab still owns the question if the user switched during removal.
        if !hidden() && active(tab).await.unwrap_or(false) {
            return Ok(draft.into());
        }
        await_call(&session, "set", &[saved]).await?;
    }
    Ok(JsValue::UNDEFINED)
}

/// A notification click opens the schedule in one visible panel in the chosen window.
#[cfg(feature = "rune-ui")]
#[wasm_bindgen]
pub async fn take_schedule_open() -> Result<JsValue, JsValue> {
    const KEY: &str = "metldr.scheduleOpen";
    locked(KEY.into(), async {
        if hidden() {
            return Ok(JsValue::UNDEFINED);
        }
        let session = get(&chrome_api("storage")?, "session")?;
        let saved = await_call(&session, "get", &[KEY.into()]).await?;
        let open = get(&saved, KEY)?;
        let Some(name) = get(&open, "name").ok().and_then(|v| v.as_string()).filter(|s| !s.is_empty()) else {
            return Ok(JsValue::UNDEFINED);
        };
        let at = get(&open, "at")?.as_f64();
        let expired = || at.is_some_and(|at| js_sys::Date::now() - at > 120_000.);
        if !expired() && let Some(target) = get(&open, "windowId")?.as_f64() {
            let window = await_call(&chrome_api("windows")?, "getCurrent", &[]).await.ok();
            let current = window.and_then(|w| get(&w, "id").ok()).and_then(|id| id.as_f64());
            if current.is_some_and(|id| id != target) {
                return Ok(JsValue::UNDEFINED);
            }
        }
        if hidden() {
            return Ok(JsValue::UNDEFINED);
        }
        await_call(&session, "remove", &[KEY.into()]).await?;
        if expired() {
            return Ok(JsValue::UNDEFINED);
        }
        // A tab hidden during removal yields the click before releasing the writer lock.
        if hidden() {
            await_call(&session, "set", &[saved]).await?;
            return Ok(JsValue::UNDEFINED);
        }
        Ok(name.into())
    }).await
}
