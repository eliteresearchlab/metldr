//! A destination is short lived. No picker result is added to the persistent pins.
use super::{bytes, file, object};
use crate::{await_call, call, string_property};
use std::future::Future;
use wasm_bindgen::JsValue;
use web_sys::Blob;

const CHANGED: &str = "The file changed. Preview it again.";
const TARGET: &str = "Choose a new file for this copy.";
const DENIED: &str = "Could not write the copy. Check access and try again.";
const VERIFY: &str = "The copy was written but could not be verified. Check the saved file.";

// Call inside the button press so Chrome receives the original user activation.
pub(crate) fn choose(name: &str) -> Result<JsValue, JsValue> {
    let (base, suffix) = name.rsplit_once('.').ok_or(JsValue::NULL)?;
    let options = object(&[("suggestedName", format!("{base} copy.{suffix}").into())])?;
    call(&js_sys::global(), "showSaveFilePicker", &[options])
}

pub(crate) struct CopyTo {
    handle: JsValue,
    pub name: String,
}

impl CopyTo {
    pub(crate) async fn new(handle: JsValue, original: &JsValue, ext: &str) -> Result<Self, String> {
        let name = string_property(&handle, "name").map_err(|_| TARGET)?;
        if !name.rsplit_once('.').is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(ext)) {
            return Err(format!("Choose a new .{ext} file."));
        }
        let destination = Self { handle, name };
        destination.check(original).await?;
        Ok(destination)
    }

    async fn check(&self, original: &JsValue) -> Result<(), String> {
        let same = await_call(&self.handle, "isSameEntry", std::slice::from_ref(original)).await;
        if same.ok() != Some(JsValue::FALSE) || file(&self.handle).await?.size() != 0.0 {
            return Err(TARGET.into());
        }
        Ok(())
    }

    pub(crate) async fn save<F: Future<Output = bool>>(
        self, source: &JsValue, snapshot: &Blob, edited: &Blob, current: impl Fn() -> F,
    ) -> Result<String, String> {
        if !current().await { return Err(CHANGED.into()); }
        self.check(source).await?;
        let exclusive = object(&[("mode", "exclusive".into())]).map_err(|_| DENIED)?;
        let stream = await_call(&self.handle, "createWritable", &[exclusive]).await.map_err(|_| DENIED)?;
        let result = async {
            self.check(source).await?;
            if !current().await { return Err(CHANGED.into()); }
            await_call(&stream, "write", &[edited.clone().into()]).await.map_err(|_| DENIED)?;
            if !current().await || !same_bytes(snapshot, &file(source).await?).await {
                return Err(CHANGED.to_owned());
            }
            self.check(source).await?;
            if !current().await { return Err(CHANGED.into()); }
            await_call(&stream, "close", &[]).await.map_err(|_| DENIED)?;
            Ok(())
        }.await;
        if let Err(error) = result {
            let _ = await_call(&stream, "abort", &[]).await;
            return Err(error);
        }
        let saved = file(&self.handle).await.map_err(|_| VERIFY)?;
        if !same_bytes(edited, &saved).await { return Err(VERIFY.into()); }
        Ok(self.name)
    }
}

async fn same_bytes(a: &Blob, b: &Blob) -> bool {
    if a.size() != b.size() || a.size() > super::super::sheets::MAX_INPUT as f64 { return false; }
    const PART: usize = 1 << 20;
    for start in (0..a.size() as usize).step_by(PART) {
        let chunk = |blob: &Blob| blob.slice_with_f64_and_f64(start as f64, (start + PART) as f64);
        let (Ok(x), Ok(y)) = (chunk(a), chunk(b)) else { return false };
        let (Ok(x), Ok(y)) = (bytes(&x).await, bytes(&y).await) else { return false };
        if x != y { return false; }
    }
    true
}
