//! A project export owns its destination only until the readback finishes.
use super::{file, object, save::same_bytes};
use crate::{await_call, call, string_property};
use std::future::Future;
use wasm_bindgen::JsValue;
use web_sys::Blob;

const PICK: &str = "Could not choose a destination. Try Download instead.";
const WRITE: &str = "Could not save the file. Check write access and try again.";
const VERIFY: &str = "The file was saved but could not be verified. Check it before deleting anything.";

// Open synchronously on the reader's click, after the export and warning are ready.
pub(crate) fn choose(name: &str) -> Result<JsValue, &'static str> {
    let options = object(&[("suggestedName", name.into())]).map_err(|_| PICK)?;
    call(&js_sys::global(), "showSaveFilePicker", &[options]).map_err(|_| PICK)
}

async fn empty(handle: &JsValue, name: &str) -> Result<(), &'static str> {
    let access = object(&[("mode", "readwrite".into())]).map_err(|_| WRITE)?;
    let permission = await_call(handle, "queryPermission", &[access]).await.map_err(|_| WRITE)?;
    if permission != "granted" { return Err(WRITE); }
    let current = file(handle).await.map_err(|_| WRITE)?;
    if current.size() != 0.0 || string_property(handle, "name").as_deref() != Ok(name) {
        return Err("The destination changed or contains data. Choose a different name.");
    }
    Ok(())
}

pub(crate) async fn save<F: Future<Output = Result<(), &'static str>>>(
    picker: JsValue, body: &Blob, current: impl Fn() -> F,
) -> Result<Option<String>, &'static str> {
    let handle = match crate::promise(picker).map_err(|_| PICK)?.await {
        Ok(handle) => handle,
        Err(e) if string_property(&e, "name").as_deref() == Ok("AbortError") => return Ok(None),
        Err(_) => return Err(PICK),
    };
    let name = string_property(&handle, "name").map_err(|_| PICK)?;
    current().await?;
    empty(&handle, &name).await?;
    let exclusive = object(&[("mode", "exclusive".into())]).map_err(|_| WRITE)?;
    let stream = await_call(&handle, "createWritable", &[exclusive]).await.map_err(|_| WRITE)?;
    let result = async {
        empty(&handle, &name).await?;
        current().await?;
        await_call(&stream, "write", &[body.clone().into()]).await.map_err(|_| WRITE)?;
        empty(&handle, &name).await?;
        current().await?;
        await_call(&stream, "close", &[]).await.map_err(|_| WRITE)?;
        Ok(())
    }.await;
    if let Err(error) = result {
        let _ = await_call(&stream, "abort", &[]).await;
        return Err(error);
    }
    let saved = file(&handle).await.map_err(|_| VERIFY)?;
    if !same_bytes(body, &saved).await { return Err(VERIFY); }
    Ok(Some(name))
}
