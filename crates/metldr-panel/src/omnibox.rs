//! A question can arrive while the side panel is opening or another question is being saved.
//! The worker appends and the visible panel takes the draft under the same per-tab Web Lock.
use crate::{await_call, chrome_api, get, prompt_suffix};
use js_sys::{Object, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;

#[wasm_bindgen]
pub async fn address_bar_draft(tab: i32, question: Option<String>) -> Result<JsValue, JsValue> {
    let locks = get(&get(&js_sys::global(), "navigator")?, "locks")?;
    let key = format!("metldr.omnibox.{tab}");
    let name = JsValue::from_str(&key);
    let run = Closure::once(move || future_to_promise(edit(key, question)));
    await_call(&locks, "request", &[name, run.as_ref().clone()]).await
}

async fn edit(key: String, question: Option<String>) -> Result<JsValue, JsValue> {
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
        if web_sys::window().and_then(|w| w.document()).is_none_or(|d| d.hidden()) {
            return Ok(JsValue::UNDEFINED);
        }
        await_call(&session, "remove", &[key.into()]).await?;
        return Ok(draft.into());
    }
    Ok(JsValue::UNDEFINED)
}
