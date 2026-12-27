//! What the panel keeps in `chrome.storage.local`: one place that reads and writes it.
use super::*;

pub(super) fn local() -> Result<JsValue, JsValue> {
    crate::get(&crate::chrome_api("storage")?, "local")
}

/// The value kept under `key`; undefined when nothing is.
pub(super) async fn value(key: &str) -> Result<JsValue, JsValue> {
    crate::get(&crate::await_call(&local()?, "get", &[key.into()]).await?, key)
}

pub(super) async fn text(key: &str) -> Option<String> {
    value(key).await.ok()?.as_string()
}

/// Keeps all `pairs` in one write.
pub(super) async fn keep(pairs: &[(&str, JsValue)]) -> Result<(), JsValue> {
    let items = js_sys::Object::new();
    for (key, value) in pairs {
        js_sys::Reflect::set(&items, &(*key).into(), value)?;
    }
    crate::await_call(&local()?, "set", &[items.into()]).await.map(|_| ())
}
