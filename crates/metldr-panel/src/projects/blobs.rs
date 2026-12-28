//! Local project attachments in their own IndexedDB store.
//! Callers hold the project writer lock and check the catalog before adding or sweeping.

use metldr_core::gateway::idb;
use std::collections::HashSet;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Blob, IdbDatabase, IdbObjectStore, IdbTransaction, IdbTransactionMode};

const DATABASE: &str = "metldr-project-attachments";
const STORE: &str = "blobs";

/// Length-prefixed pairs cannot collide when a project or revision contains punctuation.
fn key(project: &str, revision: &str) -> String {
    format!("{}:{}:{}{}", project.len(), revision.len(), project, revision)
}

fn open(db: IdbDatabase, mode: IdbTransactionMode) -> Result<(IdbTransaction, IdbObjectStore), JsValue> {
    let transaction = db.transaction_with_str_and_mode(STORE, mode);
    db.close();
    let tx = transaction?;
    let store = tx.object_store(STORE)?;
    Ok((tx, store))
}

/// Stores `blob` under the project/revision pair. An existing record is rejected, never replaced.
pub(crate) async fn add(project: &str, revision: &str, blob: &Blob) -> Result<(), JsValue> {
    let db = idb::open(DATABASE, 1, |db, _| {
        let _ = db.create_object_store(STORE);
    }).await?;
    let (tx, store) = open(db, IdbTransactionMode::Readwrite)?;
    store.add_with_key(blob, &key(project, revision).into())?;
    idb::finished(&tx).await?;
    Ok(())
}

/// Reads the immutable Blob stored for the project/revision pair.
pub(crate) async fn read(project: &str, revision: &str) -> Result<Blob, JsValue> {
    let db = idb::existing(DATABASE).await.ok_or(JsValue::NULL)?;
    let (_tx, store) = open(db, IdbTransactionMode::Readonly)?;
    let value = idb::done(&store.get(&key(project, revision).into())?).await?;
    value.dyn_into::<Blob>()
}

/// Deletes only keys not in `live`, in one read/write transaction without reading any Blob body.
pub(crate) async fn sweep(live: &[(String, String)]) -> Result<(), JsValue> {
    let Some(db) = idb::existing(DATABASE).await else { return Ok(()) };
    let (tx, store) = open(db, IdbTransactionMode::Readwrite)?;
    let keep: HashSet<String> = live.iter().map(|(project, revision)| key(project, revision)).collect();
    let keys = idb::done(&store.get_all_keys()?).await?.dyn_into::<js_sys::Array>()?;
    if keys.iter().any(|k| !k.is_string()) { return Err(JsValue::NULL); }
    for value in keys.iter() {
        let key = value.as_string().ok_or(JsValue::NULL)?;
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
