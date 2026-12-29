//! What metldr keeps in `chrome.storage.local`: one place that reads and writes it.
use wasm_bindgen::JsValue;

/// The version of the data notice the reader accepted; the content scripts read it too
/// (`src/content-ui/accepted.ts`).
pub(crate) use metldr_core::gateway::DATA_USE as ACCEPTED;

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

#[cfg(feature = "rune-ui")]
use {js_sys::{Array, Uint8Array}, wasm_bindgen_futures::JsFuture, web_sys::Blob};

#[cfg(feature = "rune-ui")]
pub(crate) async fn blob_slice(blob: &Blob, start: u32, len: u32) -> Result<Uint8Array, JsValue> {
    let part = blob.slice_with_i32_and_i32(start as i32, (start + len) as i32)?;
    Ok(Uint8Array::new(&JsFuture::from(part.array_buffer()).await?))
}

/// Check stored contents in bounded chunks. Optional parts detach a backup from a live file.
#[cfg(feature = "rune-ui")]
pub(crate) async fn checksum(blob: &Blob, limit: u32, parts: Option<&Array>) -> Result<u32, JsValue> {
    const CHUNK: u32 = 1 << 20;
    if blob.size() > limit as f64 { return Err(JsValue::NULL); }
    let size = blob.size() as u32;
    let mut crc = crc32fast::Hasher::new();
    let mut buffer = vec![0; size.min(CHUNK) as usize];
    for start in (0..size).step_by(CHUNK as usize) {
        let len = (size - start).min(CHUNK);
        let chunk = blob_slice(blob, start, len).await?;
        if chunk.length() != len { return Err(JsValue::NULL); }
        let slice = &mut buffer[..len as usize];
        chunk.copy_to(slice);
        crc.update(slice);
        if let Some(parts) = parts {
            let saved = Blob::new_with_u8_array_sequence(&Array::of1(&chunk))?;
            parts.push(&saved);
        }
    }
    Ok(crc.finalize())
}
