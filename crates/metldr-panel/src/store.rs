//! What metldr keeps in `chrome.storage.local`: one place that reads and writes it.
use wasm_bindgen::JsValue;

/// The version of the data notice the reader accepted; the content scripts read it too
/// (`src/content-ui/accepted.ts`).
pub(crate) const ACCEPTED: (&str, f64) = ("dataUse", 1.0);

/// Whether the reader accepted this version. A store that cannot be read has no answer.
pub(crate) async fn accepted() -> bool {
    value(ACCEPTED.0).await.is_ok_and(|kept| kept.as_f64() == Some(ACCEPTED.1))
}

pub(crate) fn local() -> Result<JsValue, JsValue> {
    crate::get(&crate::chrome_api("storage")?, "local")
}

/// The value kept under `key`; undefined when nothing is.
pub(crate) async fn value(key: &str) -> Result<JsValue, JsValue> {
    crate::get(&crate::await_call(&local()?, "get", &[key.into()]).await?, key)
}

#[cfg(feature = "rune-ui")]
pub(crate) async fn text(key: &str) -> Option<String> {
    value(key).await.ok()?.as_string()
}

/// Keeps all `pairs` in one write.
pub(crate) async fn keep(pairs: &[(&str, JsValue)]) -> Result<(), JsValue> {
    let items = js_sys::Object::new();
    for (key, value) in pairs {
        js_sys::Reflect::set(&items, &(*key).into(), value)?;
    }
    crate::await_call(&local()?, "set", &[items.into()]).await.map(|_| ())
}
