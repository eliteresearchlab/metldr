//! Local project attachments in their own IndexedDB store.
//! Callers hold the project writer lock and check the catalog before adding or sweeping.

use metldr_core::gateway::idb;
use std::collections::HashSet;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Blob, IdbObjectStore, IdbTransaction, IdbTransactionMode};

const DATABASE: &str = "metldr-project-attachments";
const STORE: &str = "blobs";

/// Length-prefixed pairs cannot collide when a project or revision contains punctuation.
fn key(project: &str, revision: &str) -> String {
    format!("{}:{}:{}{}", project.len(), revision.len(), project, revision)
}

async fn open(mode: IdbTransactionMode) -> Result<(IdbTransaction, IdbObjectStore), JsValue> {
    let db = idb::open(DATABASE, 1, |db, _| {
        let _ = db.create_object_store(STORE);
    }).await?;
    let transaction = db.transaction_with_str_and_mode(STORE, mode);
    db.close();
    let tx = transaction?;
    let store = tx.object_store(STORE)?;
    Ok((tx, store))
}

async fn existing(mode: IdbTransactionMode) -> Result<Option<(IdbTransaction, IdbObjectStore)>, JsValue> {
    let Some(db) = idb::existing(DATABASE).await else { return Ok(None) };
    let transaction = db.transaction_with_str_and_mode(STORE, mode);
    db.close();
    let tx = transaction?;
    let store = tx.object_store(STORE)?;
    Ok(Some((tx, store)))
}

/// Stores `blob` under the project/revision pair. An existing record is rejected, never replaced.
pub(crate) async fn add(project: &str, revision: &str, blob: &Blob) -> Result<(), JsValue> {
    let (tx, store) = open(IdbTransactionMode::Readwrite).await?;
    let key = key(project, revision);
    if let Err(error) = store.add_with_key(blob.as_ref(), &JsValue::from_str(&key)) {
        let _ = tx.abort();
        return Err(error);
    }
    idb::finished(&tx).await?;
    Ok(())
}

/// Reads the immutable Blob stored for the project/revision pair.
pub(crate) async fn read(project: &str, revision: &str) -> Result<Blob, JsValue> {
    let Some((_tx, store)) = existing(IdbTransactionMode::Readonly).await? else {
        return Err(JsValue::from_str("This project file is no longer here."));
    };
    let key = key(project, revision);
    let value = idb::done(&store.get(&JsValue::from_str(&key))?).await?;
    value.dyn_into::<Blob>().map_err(|_| JsValue::from_str("This project file is no longer here."))
}

/// Deletes only keys not in `live`, in one read/write transaction without reading any Blob body.
pub(crate) async fn sweep(live: &[(String, String)]) -> Result<(), JsValue> {
    let Some((tx, store)) = existing(IdbTransactionMode::Readwrite).await? else { return Ok(()) };
    let keep: HashSet<String> = live.iter().map(|(project, revision)| key(project, revision)).collect();
    let request = match store.get_all_keys() {
        Ok(request) => request,
        Err(error) => {
            let _ = tx.abort();
            return Err(error);
        }
    };
    let keys = match idb::done(&request).await {
        Ok(keys) if js_sys::Array::is_array(&keys) => js_sys::Array::from(&keys),
        Ok(_) => {
            let _ = tx.abort();
            return Err(JsValue::from_str("The saved project files could not be checked."));
        }
        Err(error) => {
            let _ = tx.abort();
            return Err(JsValue::from_str(&error));
        }
    };
    for value in keys.iter() {
        let Some(key) = value.as_string() else {
            let _ = tx.abort();
            return Err(JsValue::from_str("The saved project files could not be checked."));
        };
        if !keep.contains(&key) && let Err(error) = store.delete(&value) {
            let _ = tx.abort();
            return Err(error);
        }
    }
    idb::finished(&tx).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unambiguous_for_any_pair_of_strings() {
        assert_ne!(key("a:b", "c"), key("a", "b:c"));
        assert_ne!(key("ab", "c"), key("a", "bc"));
        assert_ne!(key("é", "x"), key("e", "x"));
        assert_eq!(key("project", "revision"), key("project", "revision"));
    }
}
