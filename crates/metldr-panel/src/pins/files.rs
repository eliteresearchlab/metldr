use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::Blob;
pub(crate) mod backup;
pub(crate) mod project;
pub(crate) mod save;

pub(crate) const READ_ERROR: &str = "This file could not be read.";
pub(crate) const PERMISSION: &str = "Allow read access to this file again before reading it.";
const BINARY: &str = "Choose text, DOCX, ODT, PDF, CSV, TSV, XLSX or ODS.";
const LARGE: &str = "This file is too large for the prompt.";
const EMPTY: &str = "This file is empty.";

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
        Some("directory") => open_file(Some(root)).await,
        _ => Err(crate::err("Choose a file or folder first.")),
    }
}

pub(crate) async fn current(root: &JsValue, file: &JsValue) -> bool {
    contains(root, file).await && super::granted(file).await
}

pub(crate) async fn contains(root: &JsValue, file: &JsValue) -> bool {
    if kind(root).as_deref() == Some("file") {
        return crate::await_call(root, "isSameEntry", std::slice::from_ref(file)).await.ok() == Some(JsValue::TRUE);
    }
    let Ok(relative) = crate::await_call(root, "resolve", std::slice::from_ref(file)).await else { return false };
    let Ok(parts) = relative.dyn_into::<js_sys::Array>() else { return false };
    parts.length() > 0 && parts.iter().all(|p| p.as_string().is_some_and(|s| !s.is_empty()))
}

pub(super) async fn bytes(blob: &Blob) -> Result<Vec<u8>, String> {
    let buffer = JsFuture::from(blob.array_buffer()).await.map_err(|_| READ_ERROR.to_string())?;
    Ok(js_sys::Uint8Array::new(&buffer).to_vec())
}

pub(crate) async fn file(handle: &JsValue) -> Result<Blob, String> {
    check_kind(handle, "file").map_err(|_| "Choose a file to read.".to_string())?;
    if !super::granted(handle).await {
        return Err(PERMISSION.into());
    }
    let file = crate::await_call(handle, "getFile", &[]).await
        .map_err(|_| READ_ERROR.to_string())?;
    file.dyn_into().map_err(|_| READ_ERROR.to_string())
}

pub(crate) struct Reading {
    pub text: String,
    pub pdf: Option<Blob>,
    pub notice: Option<&'static str>,
}

pub(crate) async fn read(handle: &JsValue, owner: std::rc::Weak<crate::flow::PdfRead>) -> Result<Reading, String> {
    let blob = file(handle).await?;
    let name = crate::string_property(&blob, "name").map_err(|_| READ_ERROR)?;
    let pdf = blob.type_().eq_ignore_ascii_case("application/pdf")
        || name.to_ascii_lowercase().ends_with(".pdf");
    let pdf = if pdf {
        true
    } else {
        let head = blob.slice_with_f64_and_f64(0.0, 5.0).map_err(|_| READ_ERROR.to_string())?;
        bytes(&head).await?.starts_with(b"%PDF-")
    };
    if pdf {
        let Ok(text) = crate::flow::read_pdf(&blob, Some(owner)).await else {
            return Ok(Reading { text: String::new(), pdf: Some(blob), notice: Some("Could not extract text. Try viewing the pages.") });
        };
        let notice = if text.trim().is_empty() {
            Some(crate::flow::SCANNED)
        } else if text.len() > metldr_conversation::MAX_QUESTION_BYTES {
            Some(LARGE)
        } else { None };
        let text = if notice.is_some() { String::new() } else { text };
        return Ok(Reading { text, pdf: Some(blob), notice });
    }
    Ok(Reading { text: text(&blob).await?, pdf: None, notice: None })
}

pub(crate) async fn text(blob: &Blob) -> Result<String, String> {
    if blob.size() > metldr_conversation::MAX_QUESTION_BYTES as f64 {
        return Err(LARGE.into());
    }
    let bytes = bytes(blob).await?;
    if bytes.contains(&0) {
        return Err(BINARY.into());
    }
    let text = String::from_utf8(bytes).map_err(|_| BINARY.to_string())?;
    if text.trim().is_empty() {
        return Err(EMPTY.into());
    }
    Ok(text)
}
