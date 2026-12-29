//! One local original per spreadsheet, independent of chats and pins.
//! Stored handles are identity witnesses only. Never read or write through them.
use super::{check_kind, object, save};
use crate::{await_call, call, get, pins::{new_id, sheets::MAX_INPUT}, string_property};
use js_sys::{Array, Date};
use metldr_core::gateway::idb;
use std::future::Future;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::future_to_promise;
use web_sys::{Blob, IdbObjectStore, IdbTransaction};

const DATABASE: &str = "metldr-sheet-backups";
const STORE: &str = "originals";
const FAILED: &str = "Could not save and verify the backup. The original was not updated.";
const UNAVAILABLE: &str = "Could not read the local backup.";
const REMOVE: &str = "Could not remove that backup. Refresh the list and try again.";

#[derive(Clone)]
pub(crate) struct Backup {
    pub id: String,
    pub name: String,
    pub size: u32,
    pub saved_ms: f64,
}

struct Record {
    value: JsValue,
    info: Backup,
    handle: JsValue,
    body: Blob,
    crc: u32,
}

/// Hold the lock throughout source revalidation, backup, update and verification.
/// No permission prompt or file picker belongs inside the lock.
pub(crate) async fn locked(work: impl Future<Output = Result<String, String>> + 'static) -> Result<String, String> {
    let locks = get(&js_sys::global(), "navigator").and_then(|n| get(&n, "locks"))
        .map_err(|_| UNAVAILABLE)?;
    let run = Closure::once(move || future_to_promise(async move {
        work.await.map(JsValue::from).map_err(JsValue::from)
    }));
    await_call(&locks, "request", &[DATABASE.into(), run.as_ref().clone()]).await
        .map_err(|e| e.as_string().unwrap_or_else(|| UNAVAILABLE.into()))?
        .as_string().ok_or_else(|| UNAVAILABLE.into())
}

async fn open(write: bool) -> Result<(IdbTransaction, IdbObjectStore), JsValue> {
    let db = idb::open(DATABASE, 1, |db, tx| {
        if idb::add_store(db, STORE, "id").is_none() { let _ = tx.abort(); }
    }).await?;
    let transaction = if write {
        let options = object(&[("durability", "strict".into())])?;
        call(&db, "transaction", &[STORE.into(), "readwrite".into(), options]).and_then(JsCast::dyn_into)
    } else { db.transaction_with_str(STORE) };
    db.close();
    let tx = transaction?;
    let store = tx.object_store(STORE)?;
    Ok((tx, store))
}

fn decode(value: JsValue) -> Result<Record, JsValue> {
    let id = string_property(&value, "id")?;
    let name = string_property(&value, "name")?;
    let saved_ms = get(&value, "saved")?.as_f64().ok_or(JsValue::NULL)?;
    let size = get(&value, "size")?.as_f64().ok_or(JsValue::NULL)?;
    let crc = get(&value, "crc")?.as_f64().ok_or(JsValue::NULL)?;
    let handle = get(&value, "handle")?;
    check_kind(&handle, "file")?;
    let body = get(&value, "body")?.dyn_into::<Blob>()?;
    if id.is_empty() || name.is_empty() || name.contains(['/', '\\']) || name.chars().any(char::is_control)
        || !get(&handle, "isSameEntry")?.is_function() || body.is_instance_of::<web_sys::File>()
        || !saved_ms.is_finite() || saved_ms <= 0.0 || saved_ms.fract() != 0.0
        || size != body.size() || size > MAX_INPUT as f64 || crc != f64::from(crc as u32) {
        return Err(JsValue::NULL);
    }
    let info = Backup { id, name, size: size as u32, saved_ms };
    Ok(Record { value, info, handle, body, crc: crc as u32 })
}

async fn records() -> Result<Vec<Record>, JsValue> {
    let (_tx, store) = open(false).await?;
    let saved = idb::done(&store.get_all()?).await?.dyn_into::<Array>()?;
    saved.iter().map(decode).collect()
}

async fn read(id: &str) -> Result<Record, JsValue> {
    let (_tx, store) = open(false).await?;
    let record = decode(idb::done(&store.get(&id.into())?).await?)?;
    if record.info.id != id { return Err(JsValue::NULL); }
    Ok(record)
}

async fn swap(add: Option<&JsValue>, remove: Option<&str>) -> Result<(), JsValue> {
    let (tx, store) = open(true).await?;
    if let Some(value) = add { store.add(value)?; }
    if let Some(id) = remove && let Err(error) = store.delete(&id.into()) {
        let _ = tx.abort();
        return Err(error);
    }
    idb::finished(&tx).await?;
    Ok(())
}

/// The previous row stays in memory only until the write is cancelled or close starts.
pub(super) struct Pending {
    id: String,
    crc: u32,
    prior: Option<JsValue>,
}

async fn replace(selected: &JsValue, snapshot: &Blob) -> Result<Pending, JsValue> {
    check_kind(selected, "file")?;
    let mut prior = None;
    for row in records().await? {
        let same = await_call(selected, "isSameEntry", std::slice::from_ref(&row.handle)).await?;
        if same.as_bool().ok_or(JsValue::NULL)? && prior.replace(row).is_some() {
            return Err(JsValue::NULL);
        }
    }
    let parts = Array::new();
    let crc = crate::store::checksum(snapshot, MAX_INPUT as u32, Some(&parts)).await?;
    let body = Blob::new_with_blob_sequence(&parts)?;
    if !save::same_bytes(snapshot, &body).await { return Err(JsValue::NULL); }
    let id = new_id()?;
    let value = object(&[
        ("id", id.as_str().into()), ("handle", selected.clone()), ("name", get(selected, "name")?),
        ("size", body.size().into()), ("saved", Date::now().into()), ("crc", crc.into()), ("body", body.into()),
    ])?;
    decode(value.clone())?;
    // A new key makes an old confirmation harmless. No intermediate row survives a crash.
    swap(Some(&value), prior.as_ref().map(|r| r.info.id.as_str())).await?;
    Ok(Pending { id, crc, prior: prior.map(|r| r.value) })
}

/// Call inside locked(), before touching the original.
pub(super) async fn store(selected: &JsValue, snapshot: &Blob) -> Result<Pending, String> {
    replace(selected, snapshot).await.map_err(|_| FAILED.into())
}

impl Pending {
    pub(super) async fn verify(&self, selected: &JsValue, snapshot: &Blob) -> Result<(), String> {
        let saved = read(&self.id).await.map_err(|_| FAILED)?;
        if saved.crc != self.crc || await_call(selected, "isSameEntry", &[saved.handle]).await.ok() != Some(JsValue::TRUE)
            || !save::same_bytes(snapshot, &saved.body).await {
            return Err(FAILED.into());
        }
        Ok(())
    }

    pub(super) async fn restore(self) -> Result<(), String> {
        swap(self.prior.as_ref(), Some(&self.id)).await
            .map_err(|_| "The original was not updated. Could not restore the previous backup.".into())
    }
}

pub(crate) async fn list() -> Result<Vec<Backup>, String> {
    let records = records().await.map_err(|_| UNAVAILABLE)?;
    let mut rows: Vec<_> = records.into_iter().map(|r| r.info).collect();
    rows.sort_by(|a, b| b.saved_ms.total_cmp(&a.saved_ms));
    Ok(rows)
}

/// Only the local bytes leave storage, never a handle.
pub(crate) async fn export(id: &str) -> Result<(String, Blob), String> {
    let row = read(id).await.map_err(|_| UNAVAILABLE)?;
    let crc = crate::store::checksum(&row.body, MAX_INPUT as u32, None).await.map_err(|_| UNAVAILABLE)?;
    if crc != row.crc { return Err(UNAVAILABLE.into()); }
    Ok((row.info.name, row.body))
}

/// Takes the same lock as updates. A stale row cannot remove a newer backup.
pub(crate) async fn remove(id: &str) -> Result<(), String> {
    let id = id.to_owned();
    locked(async move {
        read(&id).await.map_err(|_| REMOVE)?;
        swap(None, Some(&id)).await.map_err(|_| REMOVE)?;
        Ok(String::new())
    }).await.map(|_| ())
}
