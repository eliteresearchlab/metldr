//! The settings and welcome pages follow the same approval, even if Chrome restarts the worker.

use super::sign_in::*;
use js_sys::{Function, Promise, Reflect};
use wasm_bindgen::{JsCast, JsValue, closure::Closure, prelude::wasm_bindgen};
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_namespace = ["chrome", "runtime"], js_name = sendMessage)]
    fn send(message: &JsValue) -> Result<Promise, JsValue>;
    #[wasm_bindgen(catch, js_namespace = ["chrome", "storage", "session"], js_name = get)]
    fn read(key: &str) -> Result<Promise, JsValue>;
    #[wasm_bindgen(js_namespace = ["chrome", "storage", "session", "onChanged"], js_name = addListener)]
    fn listen(callback: &Function);
    #[wasm_bindgen(js_namespace = ["chrome", "storage", "session", "onChanged"], js_name = removeListener)]
    fn unlisten(callback: &Function);
    #[wasm_bindgen(js_name = setTimeout)]
    fn timeout(callback: &Function, ms: i32) -> i32;
    #[wasm_bindgen(js_name = clearTimeout)]
    fn cancel(id: i32);
}

fn field(value: &JsValue, name: &str) -> JsValue {
    Reflect::get(value, &name.into()).unwrap_or(JsValue::UNDEFINED)
}

async fn message(kind: &str, tab: Option<i32>) -> Result<JsValue, JsValue> {
    let msg = js_sys::Object::new();
    Reflect::set(&msg, &"type".into(), &kind.into())?;
    if let Some(tab) = tab {
        Reflect::set(&msg, &"tab".into(), &tab.into())?;
    }
    JsFuture::from(send(&msg)?).await
}

/// Returns only the selected model and the available choices, or a short status for the reader.
pub async fn connect_openrouter() -> Result<JsValue, String> {
    let start = message("OPENROUTER_SIGN_IN", None).await.map_err(|_| FAILED)?;
    let tab = field(&start, "tab").as_f64().ok_or(FAILED)?;
    let mut listener = None;
    let mut timer = 0;
    let changed = Promise::new(&mut |resolve, _| {
        timer = timeout(&resolve, TTL_MS as i32);
        let callback = Closure::<dyn FnMut(JsValue)>::new(move |changes: JsValue| {
            let status = field(&field(&changes, STATUS), "newValue");
            let pending =
                field(&status, "tab").as_f64() == Some(tab) && field(&status, "pending").is_truthy();
            if !status.is_undefined() && !pending {
                let _ = resolve.call1(&JsValue::NULL, &status);
            }
        });
        listen(callback.as_ref().unchecked_ref());
        listener = Some(callback);
    });
    // Read after subscribing so a fast refusal or tab close cannot get lost.
    let current = async {
        let stored = JsFuture::from(read(STATUS)?).await?;
        let status = field(&stored, STATUS);
        if field(&status, "tab").as_f64() == Some(tab) && field(&status, "pending").is_truthy() {
            JsFuture::from(changed).await
        } else {
            Ok(status)
        }
    }
    .await;
    cancel(timer);
    if let Some(callback) = listener {
        unlisten(callback.as_ref().unchecked_ref());
    }
    let mut status = current.map_err(|_| FAILED)?;
    if status.is_undefined() {
        status = message("OPENROUTER_EXPIRE", Some(tab as i32))
            .await
            .map_err(|_| EXPIRED)?;
    }
    if field(&status, "tab").as_f64() != Some(tab) {
        return Err("Another OpenRouter sign-in started.".into());
    }
    if let Some(error) = field(&status, "error").as_string() {
        return Err(error);
    }
    field(&status, "model").as_string().ok_or(FAILED)?;
    Ok(status)
}
