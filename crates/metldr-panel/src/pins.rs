//! Per-chat file and folder pins. Handles stay in IndexedDB; read confirmation is session-only.
pub(crate) mod files;
use js_sys::{Array, Object, Reflect};
use metldr_core::gateway::idb;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{IdbObjectStore, IdbTransaction, IdbTransactionMode};

const DATABASE: &str = "metldr-pins";
const STORE: &str = "pins";
const VERSION: u32 = 1;
const PERMIT: &str = "metldr.pin.permit:";

#[derive(Clone, Debug)]
pub(crate) struct Pin {
    pub id: String, pub name: String, pub folder: bool, pub enabled: bool, pub confirmed: bool,
}

pub(crate) fn page_owner(key: &str) -> String { format!("page:{key}") }
fn refused() -> JsValue { JsValue::from_str("This file or folder cannot be read.") }
fn invalid() -> JsValue { JsValue::from_str("A saved file or folder reference is not valid.") }
fn text(value: &JsValue, field: &str) -> Result<String, JsValue> {
    crate::get(value, field)?.as_string().ok_or_else(invalid)
}
fn boolean(value: &JsValue, field: &str) -> Result<bool, JsValue> {
    crate::get(value, field)?.as_bool().ok_or_else(invalid)
}
fn set_field(value: &JsValue, field: &str, content: &JsValue) -> Result<(), JsValue> {
    Reflect::set(value, &JsValue::from_str(field), content).map(|_| ())
}
fn handle_info(handle: &JsValue) -> Result<(String, bool), JsValue> {
    if !handle.is_object() { return Err(invalid()); }
    let name = crate::get(handle, "name")?.as_string().filter(|name| !name.is_empty()).ok_or_else(invalid)?;
    let folder = match crate::get(handle, "kind")?.as_string().as_deref() {
        Some("file") => false,
        Some("directory") => true,
        _ => return Err(invalid()),
    };
    Ok((name, folder))
}
fn new_id() -> Result<String, JsValue> {
    let crypto = crate::get(&js_sys::global(), "crypto")?;
    crate::call(&crypto, "randomUUID", &[])?.as_string().filter(|id| !id.is_empty()).ok_or_else(invalid)
}
async fn open(mode: IdbTransactionMode) -> Result<(IdbTransaction, IdbObjectStore), JsValue> {
    let db = idb::open(DATABASE, VERSION, |db, _| { idb::add_store(db, STORE, "owner"); }).await?;
    let tx = db.transaction_with_str_and_mode(STORE, mode)?;
    db.close();
    let store = tx.object_store(STORE)?;
    Ok((tx, store))
}
async fn record(store: &IdbObjectStore, owner: &str) -> Result<Option<JsValue>, JsValue> {
    let found = idb::done(&store.get(&JsValue::from_str(owner))?).await?;
    Ok((!found.is_undefined() && !found.is_null()).then_some(found))
}
fn pins(record: &JsValue) -> Result<Array, JsValue> {
    let found = crate::get(record, "pins")?;
    if !Array::is_array(&found) { return Err(invalid()); }
    found.dyn_into::<Array>().map_err(|_| invalid())
}
fn find(values: &Array, id: &str) -> Result<Option<JsValue>, JsValue> {
    for value in values.iter() { if text(&value, "id")? == id { return Ok(Some(value)); } }
    Ok(None)
}
fn permit_key(id: &str) -> String { format!("{PERMIT}{id}") }
fn session() -> Result<JsValue, JsValue> { crate::get(&crate::chrome_api("storage")?, "session") }
async fn permits(keys: &[String]) -> Result<Vec<bool>, JsValue> {
    if keys.is_empty() { return Ok(Vec::new()); }
    let query: Array = keys.iter().map(|key| JsValue::from_str(key)).collect();
    let found = crate::await_call(&session()?, "get", &[query.into()]).await?;
    let mut held = Vec::with_capacity(keys.len());
    for key in keys { held.push(crate::get(&found, key)?.as_bool() == Some(true)); }
    Ok(held)
}
async fn set_permit(id: &str) -> Result<(), JsValue> {
    let items: JsValue = Object::new().into();
    set_field(&items, &permit_key(id), &JsValue::TRUE)?;
    crate::await_call(&session()?, "set", &[items]).await.map(|_| ())
}
async fn remove_permits(keys: &[String]) -> Result<(), JsValue> {
    if keys.is_empty() { return Ok(()); }
    let list: Array = keys.iter().map(|key| JsValue::from_str(key)).collect();
    crate::await_call(&session()?, "remove", &[list.into()]).await.map(|_| ())
}
pub(crate) async fn invalidate(id: &str) -> Result<(), JsValue> { remove_permits(&[permit_key(id)]).await }
async fn permission(handle: &JsValue, method: &str) -> Result<String, JsValue> {
    let options: JsValue = Object::new().into();
    set_field(&options, "mode", &JsValue::from_str("read"))?;
    crate::await_call(handle, method, &[options]).await?.as_string().ok_or_else(refused)
}
pub(crate) async fn list(owner: &str) -> Result<Vec<Pin>, JsValue> {
    let (tx, store) = open(IdbTransactionMode::Readonly).await?;
    let Some(record) = record(&store, owner).await? else { return Ok(Vec::new()) };
    let mut found = Vec::new();
    let mut handles = Vec::new();
    let mut keys = Vec::new();
    for value in pins(&record)?.iter() {
        let id = text(&value, "id")?;
        let enabled = boolean(&value, "enabled")?;
        let handle = crate::get(&value, "handle")?;
        let (name, folder) = handle_info(&handle)?;
        keys.push(permit_key(&id));
        handles.push(handle);
        found.push(Pin { id, name, folder, enabled, confirmed: false });
    }
    drop(store);
    drop(tx);
    let held = permits(&keys).await.unwrap_or_else(|_| vec![false; keys.len()]);
    let mut denied = Vec::new();
    for ((pin, handle), held) in found.iter_mut().zip(&handles).zip(held) {
        if !held { continue; }
        if !pin.enabled { denied.push(permit_key(&pin.id)); continue; }
        let granted = permission(handle, "queryPermission").await.map(|state| state == "granted").unwrap_or(false);
        if granted { pin.confirmed = true; } else { denied.push(permit_key(&pin.id)); }
    }
    if !denied.is_empty() { let _ = remove_permits(&denied).await; }
    Ok(found)
}
pub(crate) async fn add(owner: &str, handle: &JsValue) -> Result<(), JsValue> {
    handle_info(handle)?;
    if !crate::get(handle, "queryPermission")?.is_function()
        || !crate::get(handle, "requestPermission")?.is_function() { return Err(refused()); }
    let id = new_id()?;
    let (tx, store) = open(IdbTransactionMode::Readwrite).await?;
    let previous = record(&store, owner).await?;
    let values = match &previous { Some(record) => pins(record)?, None => Array::new() };
    let pin: JsValue = Object::new().into();
    set_field(&pin, "id", &JsValue::from_str(&id))?;
    set_field(&pin, "enabled", &JsValue::TRUE)?;
    set_field(&pin, "handle", handle)?;
    values.push(&pin);
    let record = match previous {
        Some(record) => { set_field(&record, "pins", &values.into())?; record }
        None => {
            let record: JsValue = Object::new().into();
            set_field(&record, "owner", &JsValue::from_str(owner))?;
            set_field(&record, "pins", &values.into())?;
            record
        }
    };
    if let Err(error) = store.put(&record).map(|_| ()) { let _ = tx.abort(); return Err(error); }
    idb::finished(&tx).await?;
    let _ = set_permit(&id).await;
    Ok(())
}
enum Edit { Keep, Delete, Save(Array) }
async fn modify(owner: &str, edit: impl FnOnce(Array) -> Result<Edit, JsValue>) -> Result<(), JsValue> {
    let (tx, store) = open(IdbTransactionMode::Readwrite).await?;
    let Some(record) = record(&store, owner).await? else { return Ok(()) };
    let change = edit(pins(&record)?)?;
    let result = (|| -> Result<bool, JsValue> {
        match change {
            Edit::Keep => Ok(false),
            Edit::Delete => { store.delete(&JsValue::from_str(owner))?; Ok(true) }
            Edit::Save(kept) => { set_field(&record, "pins", &kept.into())?; store.put(&record)?; Ok(true) }
        }
    })();
    match result {
        Ok(true) => Ok(idb::finished(&tx).await?),
        Ok(false) => Ok(()),
        Err(error) => { let _ = tx.abort(); Err(error) }
    }
}
pub(crate) async fn remove(owner: &str, id: &str) -> Result<(), JsValue> {
    invalidate(id).await?;
    modify(owner, |values| {
        let kept = Array::new();
        let mut found = false;
        for value in values.iter() {
            if text(&value, "id")? == id { found = true; } else { kept.push(&value); }
        }
        Ok(match (found, kept.length()) {
            (false, _) => Edit::Keep,
            (true, 0) => Edit::Delete,
            _ => Edit::Save(kept),
        })
    }).await
}
pub(crate) async fn enable(owner: &str, id: &str, enabled: bool) -> Result<(), JsValue> {
    invalidate(id).await?;
    modify(owner, |values| {
        let Some(value) = find(&values, id)? else { return Ok(Edit::Keep) };
        if boolean(&value, "enabled")? == enabled { return Ok(Edit::Keep); }
        set_field(&value, "enabled", &enabled.into())?;
        if enabled { set_field(&value, "id", &JsValue::from_str(&new_id()?))?; }
        Ok(Edit::Save(values))
    }).await
}
async fn enabled(owner: &str, id: &str) -> Result<JsValue, JsValue> {
    let (tx, store) = open(IdbTransactionMode::Readonly).await?;
    let Some(record) = record(&store, owner).await? else { return Err(refused()) };
    let Some(pin) = find(&pins(&record)?, id)? else { return Err(refused()) };
    if !boolean(&pin, "enabled")? { return Err(refused()); }
    let handle = crate::get(&pin, "handle")?;
    handle_info(&handle).map_err(|_| refused())?;
    drop(store);
    drop(tx);
    Ok(handle)
}
pub(crate) async fn candidate(owner: &str, id: &str) -> Result<JsValue, JsValue> { enabled(owner, id).await }
pub(crate) async fn handle(owner: &str, id: &str) -> Result<JsValue, JsValue> {
    let handle = candidate(owner, id).await?;
    if permits(&[permit_key(id)]).await?.first().copied() != Some(true) { return Err(refused()); }
    let granted = permission(&handle, "queryPermission").await.map(|state| state == "granted").unwrap_or(false);
    if !granted { let _ = invalidate(id).await; return Err(refused()); }
    Ok(handle)
}
pub(crate) async fn request(handle: &JsValue) -> Result<(), JsValue> {
    let state = permission(handle, "requestPermission").await.map_err(|_| refused())?;
    if state == "granted" { Ok(()) } else { Err(refused()) }
}
pub(crate) async fn confirm(owner: &str, id: &str, requested: &JsValue) -> Result<(), JsValue> {
    let handle = candidate(owner, id).await?;
    let same = crate::await_call(&handle, "isSameEntry", &[requested.clone()]).await
        .ok().and_then(|value| value.as_bool()) == Some(true);
    if !same { return Err(refused()); }
    let granted = permission(&handle, "queryPermission").await.map(|state| state == "granted").unwrap_or(false);
    if !granted { let _ = invalidate(id).await; return Err(refused()); }
    set_permit(id).await
}
pub(crate) async fn forget_pages(keys: &[String]) -> Result<(), JsValue> {
    if keys.is_empty() { return Ok(()); }
    let mut owners: Vec<String> = keys.iter().map(|key| page_owner(key)).collect();
    owners.sort();
    owners.dedup();
    let (tx, store) = open(IdbTransactionMode::Readonly).await?;
    let mut gone = Vec::new();
    let mut permits = Vec::new();
    for owner in &owners {
        let Some(entry) = record(&store, owner).await? else { continue };
        for pin in pins(&entry)?.iter() { permits.push(permit_key(&text(&pin, "id")?)); }
        gone.push(owner.clone());
    }
    drop(store);
    drop(tx);
    if gone.is_empty() { return Ok(()); }
    remove_permits(&permits).await?;
    let (tx, store) = open(IdbTransactionMode::Readwrite).await?;
    let result = (|| -> Result<(), JsValue> {
        for owner in &gone { store.delete(&JsValue::from_str(owner))?; }
        Ok(())
    })();
    if let Err(error) = result { let _ = tx.abort(); return Err(error); }
    Ok(idb::finished(&tx).await?)
}
pub(crate) async fn move_page(old: &str, new: &str) -> Result<(), JsValue> {
    let (from, to) = (page_owner(old), page_owner(new));
    if from == to { return Ok(()); }
    let (tx, store) = open(IdbTransactionMode::Readwrite).await?;
    let Some(source) = record(&store, &from).await? else { return Ok(()) };
    if record(&store, &to).await?.is_some() { return Err(invalid()); }
    let result = (|| -> Result<(), JsValue> {
        set_field(&source, "owner", &JsValue::from_str(&to))?;
        store.add(&source)?;
        store.delete(&JsValue::from_str(&from))?;
        Ok(())
    })();
    if let Err(error) = result { let _ = tx.abort(); return Err(error); }
    Ok(idb::finished(&tx).await?)
}
