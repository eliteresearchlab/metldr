//! Copy destinations are temporary. Updating a source requires fresh approval and a verified backup.
use super::{bytes, file, object};
use crate::{await_call, call, string_property};
use std::future::Future;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::Blob;

const CHANGED: &str = "The file changed. Preview it again.";
const TARGET: &str = "Choose a new file for this copy.";
const DENIED: &str = "Could not write the copy. Check access and try again.";
const VERIFY: &str = "The copy was written but could not be verified. Check the saved file.";
const REFUSED: &str = "Allow editing this file to update the original.";
const UPDATE_FAILED: &str = "Could not update the original. Check the file and its recovery copy.";

fn write_access() -> Result<JsValue, JsValue> {
    object(&[("mode", "readwrite".into())])
}

pub(crate) fn request_write(handle: &JsValue) -> Result<JsValue, JsValue> {
    call(handle, "requestPermission", &[write_access()?])
}

pub(super) async fn writable(handle: &JsValue) -> bool {
    let Ok(access) = write_access() else { return false };
    await_call(handle, "queryPermission", &[access]).await.is_ok_and(|state| state == "granted")
}

// Call inside the button press so Chrome receives the original user activation.
pub(crate) fn choose(name: &str) -> Result<JsValue, JsValue> {
    let (base, suffix) = name.rsplit_once('.').ok_or(JsValue::NULL)?;
    let options = object(&[("suggestedName", format!("{base} copy.{suffix}").into())])?;
    call(&js_sys::global(), "showSaveFilePicker", &[options])
}

struct CopyTo {
    handle: JsValue,
    name: String,
}

impl CopyTo {
    fn new(handle: JsValue, ext: &str) -> Result<Self, String> {
        let name = string_property(&handle, "name").map_err(|_| TARGET)?;
        if !name.rsplit_once('.').is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(ext)) {
            return Err(format!("Choose a new .{ext} file."));
        }
        Ok(Self { handle, name })
    }

    async fn check(&self, original: &JsValue) -> Result<(), String> {
        let same = await_call(&self.handle, "isSameEntry", std::slice::from_ref(original)).await;
        if same.ok() != Some(JsValue::FALSE)
            || file(&self.handle).await?.size() != 0.0
            || string_property(&self.handle, "name").as_deref() != Ok(self.name.as_str())
        {
            return Err(TARGET.into());
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) enum Original {
    Sheet { format: String, snapshot: Blob },
    Pdf(Blob),
}

impl Original {
    pub(crate) async fn update<F: Future<Output = bool>>(
        &self, source: &JsValue, name: &str, edited: &Blob, current: impl Fn() -> F,
    ) -> Result<String, String> {
        let Self::Sheet { snapshot, .. } = self else { return Err(REFUSED.into()) };
        if edited.size() > super::super::sheets::MAX_INPUT as f64 { return Err(DENIED.into()); }
        let unchanged = || async {
            if !current().await || string_property(source, "name").as_deref() != Ok(name) { return Err(CHANGED); }
            if !writable(source).await { return Err(REFUSED); }
            let live = file(source).await.map_err(|_| CHANGED)?;
            if !self.verify(snapshot, &live).await { return Err(CHANGED); }
            if !writable(source).await { return Err(REFUSED); }
            if !current().await { return Err(CHANGED); }
            Ok(())
        };
        unchanged().await?;
        let exclusive = object(&[("mode", "exclusive".into())]).map_err(|_| REFUSED)?;
        let stream = await_call(source, "createWritable", &[exclusive]).await.map_err(|_| REFUSED)?;
        let mut pending = None;
        let result = async {
            if !current().await { return Err(CHANGED.to_owned()); }
            await_call(&stream, "write", &[edited.clone().into()]).await.map_err(|_| UPDATE_FAILED)?;
            // Stage the write first so a rejected write leaves the previous backup intact.
            unchanged().await?;
            let backup = super::backup::store(source, snapshot).await?;
            pending.insert(backup).verify(source, snapshot).await?;
            unchanged().await?;
            Ok(())
        }.await;
        if let Err(error) = result {
            let _ = await_call(&stream, "abort", &[]).await;
            if let Some(backup) = pending {
                backup.restore().await?;
            }
            return Err(error);
        }
        // Once close starts the file may have changed, even if the promise rejects.
        drop(pending);
        await_call(&stream, "close", &[]).await.map_err(|_| UPDATE_FAILED)?;
        let saved = file(source).await.map_err(|_| UPDATE_FAILED)?;
        if !self.verify(edited, &saved).await { return Err(UPDATE_FAILED.into()); }
        Ok(name.to_owned())
    }

    // A page is generated from the preview. Compare File metadata without reading the PDF again.
    pub(crate) async fn metadata_current(&self, source: &JsValue) -> bool {
        let Self::Pdf(snapshot) = self else { return true };
        let Ok(now) = file(source).await else { return false };
        let Some(before) = snapshot.dyn_ref::<web_sys::File>() else { return false };
        let Some(after) = now.dyn_ref::<web_sys::File>() else { return false };
        snapshot.size() == now.size()
            && before.name() == after.name()
            && before.last_modified() == after.last_modified()
    }

    pub(crate) async fn save<F: Future<Output = bool>>(
        &self, destination: JsValue, source: &JsValue, edited: &Blob, current: impl Fn() -> F,
    ) -> Result<String, String> {
        let handle = crate::promise(destination).map_err(|_| super::READ_ERROR)?.await.map_err(|e| {
            if string_property(&e, "name").as_deref() == Ok("AbortError") { String::new() }
            else { "Could not choose a new file.".to_string() }
        })?;
        if !current().await { return Err("Access changed. Choose the file again.".into()); }
        let ext = match self {
            Self::Sheet { format, .. } => format.as_str(),
            Self::Pdf(_) if edited.size() == 0.0 => return Err(DENIED.into()),
            Self::Pdf(_) => "pdf",
        };
        let target = CopyTo::new(handle, ext)?;
        target.check(source).await?;
        let exclusive = object(&[("mode", "exclusive".into())]).map_err(|_| DENIED)?;
        let stream = await_call(&target.handle, "createWritable", &[exclusive]).await.map_err(|_| DENIED)?;
        let result = async {
            target.check(source).await?;
            if !current().await { return Err(CHANGED.into()); }
            await_call(&stream, "write", &[edited.clone().into()]).await.map_err(|_| DENIED)?;
            if !current().await { return Err(CHANGED.into()); }
            if let Self::Sheet { snapshot, .. } = self
                && !self.verify(snapshot, &file(source).await?).await
            {
                return Err(CHANGED.to_owned());
            }
            target.check(source).await?;
            if !current().await { return Err(CHANGED.into()); }
            await_call(&stream, "close", &[]).await.map_err(|_| DENIED)?;
            Ok(())
        }.await;
        if let Err(error) = result {
            let _ = await_call(&stream, "abort", &[]).await;
            return Err(error);
        }
        let saved = file(&target.handle).await.map_err(|_| VERIFY)?;
        if !self.verify(edited, &saved).await { return Err(VERIFY.into()); }
        Ok(target.name)
    }

    async fn verify(&self, expected: &Blob, actual: &Blob) -> bool {
        if matches!(self, Self::Sheet { .. }) && expected.size() > super::super::sheets::MAX_INPUT as f64 {
            return false;
        }
        same_bytes(expected, actual).await
    }
}

pub(super) async fn same_bytes(expected: &Blob, actual: &Blob) -> bool {
    let size = expected.size();
    if size != actual.size() { return false; }
    // The file can exceed wasm32's address space. Only a slice needs to fit in memory.
    const PART: f64 = (1 << 20) as f64;
    let mut start = 0.0;
    while start < size {
        let end = (start + PART).min(size);
        let chunk = |blob: &Blob| blob.slice_with_f64_and_f64(start, end);
        let (Ok(x), Ok(y)) = (chunk(expected), chunk(actual)) else { return false };
        let (Ok(x), Ok(y)) = (bytes(&x).await, bytes(&y).await) else { return false };
        if x.len() != (end - start) as usize || x != y { return false; }
        start = end;
    }
    true
}
