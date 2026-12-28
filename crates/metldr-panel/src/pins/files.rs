#![cfg(feature = "rune-ui")]

use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, Url};

pub(crate) const READ_ERROR: &str = "This file could not be read.";
pub(crate) const PERMISSION: &str = "Allow read access to this file again before reading it.";
const BINARY: &str = "Only text and PDF files can be read.";
const LARGE: &str = "This file is too large for the prompt.";
const EMPTY: &str = "This file is empty.";
const SCANNED: &str = "This PDF has no text to read. Scanned pages need text recognition, which is not available yet.";
const OUTSIDE: &str = "The chosen file is not inside this folder.";

fn object(fields: &[(&str, JsValue)]) -> Result<JsValue, JsValue> {
    let options = js_sys::Object::new();
    for (name, value) in fields {
        js_sys::Reflect::set(&options, &(*name).into(), value)?;
    }
    Ok(options.into())
}

fn kind(handle: &JsValue) -> Option<String> {
    crate::get(handle, "kind").ok()?.as_string()
}

fn check_kind(handle: &JsValue, expected: &str) -> Result<(), JsValue> {
    if handle.is_null() || handle.is_undefined() {
        return Err(crate::err("The picker returned nothing."));
    }
    if kind(handle).as_deref() != Some(expected) {
        return Err(crate::err("The picker returned the wrong item."));
    }
    Ok(())
}

async fn open_file(start: Option<&JsValue>) -> Result<JsValue, JsValue> {
    let mut fields: Vec<(&str, JsValue)> = vec![("multiple", false.into())];
    if let Some(root) = start {
        fields.push(("startIn", root.clone()));
    }
    let options = object(&fields)?;
    let chosen = crate::await_call(&js_sys::global(), "showOpenFilePicker", &[options]).await?;
    let chosen = chosen.dyn_into::<js_sys::Array>()
        .map_err(|_| crate::err("The file picker returned no file."))?;
    if chosen.length() != 1 {
        return Err(crate::err("Choose one file."));
    }
    let file = chosen.get(0);
    check_kind(&file, "file")?;
    Ok(file)
}

pub(crate) async fn pick(folder: bool) -> Result<JsValue, JsValue> {
    if folder {
        let options = object(&[("mode", "read".into())])?;
        let handle = crate::await_call(&js_sys::global(), "showDirectoryPicker", &[options]).await?;
        check_kind(&handle, "directory")?;
        Ok(handle)
    } else {
        open_file(None).await
    }
}

pub(crate) async fn select(root: &JsValue) -> Result<JsValue, JsValue> {
    if root.is_null() || root.is_undefined() {
        return Err(crate::err("Choose a file or folder first."));
    }
    match kind(root).as_deref() {
        Some("file") => Ok(root.clone()),
        Some("directory") => {
            let file = open_file(Some(root)).await?;
            let relative = crate::await_call(root, "resolve", &[file.clone()]).await
                .map_err(|_| crate::err(OUTSIDE))?;
            let relative = relative.dyn_into::<js_sys::Array>().map_err(|_| crate::err(OUTSIDE))?;
            if relative.length() == 0
                || (0..relative.length()).any(|i| relative.get(i).as_string().is_none_or(|part| part.is_empty()))
            {
                return Err(crate::err(OUTSIDE));
            }
            Ok(file)
        }
        _ => Err(crate::err("Choose a file or folder first.")),
    }
}

async fn bytes(blob: &Blob) -> Result<Vec<u8>, String> {
    let buffer = JsFuture::from(blob.array_buffer()).await.map_err(|_| READ_ERROR.to_string())?;
    Ok(js_sys::Uint8Array::new(&buffer).to_vec())
}

async fn pdf_text(blob: &Blob) -> Result<String, String> {
    let url = Url::create_object_url_with_blob(blob).map_err(|_| READ_ERROR.to_string())?;
    let result = crate::flow::read_pdf(&url).await
        .map_err(|_| "That PDF could not be read.".to_string());
    let _ = Url::revoke_object_url(&url);
    result
}

pub(crate) async fn read(handle: &JsValue) -> Result<String, String> {
    check_kind(handle, "file").map_err(|_| "Choose a file to read.".to_string())?;
    let permission = object(&[("mode", "read".into())]).map_err(|_| READ_ERROR.to_string())?;
    let state = crate::await_call(handle, "queryPermission", &[permission]).await
        .map_err(|_| READ_ERROR.to_string())?;
    if state.as_string().as_deref() != Some("granted") {
        return Err(PERMISSION.into());
    }
    let file = crate::await_call(handle, "getFile", &[]).await
        .map_err(|_| READ_ERROR.to_string())?;
    if file.is_null() || file.is_undefined() {
        return Err(READ_ERROR.into());
    }
    let name = crate::get(&file, "name").ok().and_then(|value| value.as_string()).unwrap_or_default();
    let blob: Blob = file.dyn_into().map_err(|_| READ_ERROR.to_string())?;
    let pdf = blob.type_().eq_ignore_ascii_case("application/pdf")
        || name.to_ascii_lowercase().ends_with(".pdf");
    let pdf = if pdf {
        true
    } else {
        let head = blob.slice_with_f64_and_f64(0.0, 5.0).map_err(|_| READ_ERROR.to_string())?;
        bytes(&head).await?.starts_with(b"%PDF-")
    };
    if pdf {
        let text = pdf_text(&blob).await?;
        if text.trim().is_empty() {
            return Err(SCANNED.into());
        }
        if text.len() > metldr_conversation::MAX_QUESTION_BYTES {
            return Err(LARGE.into());
        }
        return Ok(text);
    }
    if blob.size() > metldr_conversation::MAX_QUESTION_BYTES as f64 {
        return Err(LARGE.into());
    }
    let bytes = bytes(&blob).await?;
    if bytes.contains(&0) {
        return Err(BINARY.into());
    }
    let text = String::from_utf8(bytes).map_err(|_| BINARY.to_string())?;
    if text.trim().is_empty() {
        return Err(EMPTY.into());
    }
    if text.len() > metldr_conversation::MAX_QUESTION_BYTES {
        return Err(LARGE.into());
    }
    Ok(text)
}
