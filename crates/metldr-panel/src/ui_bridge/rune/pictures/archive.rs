//! One IndexedDB record per page. Its key carries the byte count so pruning never
//! reads other pages' pictures. Names and stable references travel with the chat text.
use super::*;
use metldr_core::gateway::idb;
use web_sys::{IdbObjectStore, IdbTransaction, IdbTransactionMode};

const DATABASE: &str = "metldr-pictures";
const STORE: &str = "pages";
const TOTAL: usize = 64 << 20;

async fn open(mode: IdbTransactionMode) -> Result<(IdbTransaction, IdbObjectStore), JsValue> {
    let db = idb::open(DATABASE, 1, |db, _| { let _ = db.create_object_store(STORE); }).await?;
    let transaction = db.transaction_with_str_and_mode(STORE, mode);
    db.close();
    let tx = transaction?;
    let store = tx.object_store(STORE)?;
    Ok((tx, store))
}

async fn records(store: &IdbObjectStore) -> Result<Vec<String>, JsValue> {
    let keys = idb::done(&store.get_all_keys()?).await?;
    Ok(js_sys::Array::from(&keys).iter().filter_map(|key| key.as_string()).collect())
}

fn parts(record: &str) -> Option<(usize, &str)> {
    let (size, rest) = record.split_once(':')?;
    let (_, page) = rest.split_once(':')?;
    Some((size.parse().ok()?, page))
}

/// Keep the most recent whole chats within the budget. A page absent from the
/// chat index is an orphan. When rewriting a page its old copy also goes.
fn discard(records: &[String], pages: &[String], replace: Option<&str>, incoming: usize) -> Vec<String> {
    let mut left = TOTAL.saturating_sub(incoming);
    let mut kept = Vec::new();
    for page in pages.iter().rev() {
        if replace == Some(page) { continue; }
        if let Some((key, size)) = records.iter().find_map(|record| {
            let (size, url) = parts(record)?;
            (url == page).then_some((record, size))
        }) {
            let Some(room) = left.checked_sub(size) else { break };
            kept.push(key);
            left = room;
        }
    }
    records.iter().filter(|k| !kept.contains(k)).cloned().collect()
}

/// Replace the page's pictures and remove expired pages in the same transaction.
/// At startup, passing no page sweeps only the keys.
pub(in super::super) async fn update(pages: &[String], page: Option<(&str, &[Batch])>) -> Result<(), JsValue> {
    let (tx, store) = open(IdbTransactionMode::Readwrite).await?;
    let keys = records(&store).await?;
    let files = page.into_iter().flat_map(|(_, batches)| batches.iter())
        .flat_map(|batch| batch.files.iter()).filter(|file| !file.data.is_empty());
    let bytes = files.clone().map(Picture::bytes).sum();
    // The latest attachment changes on append and the size changes on expiry.
    // Text replies can leave the previous record in place without copying its bytes.
    let key = page.zip(files.clone().last())
        .map(|((url, _), last)| format!("{bytes}:{}:{url}", last.id));
    let unchanged = key.as_ref().is_some_and(|k| keys.contains(k));
    let replace = page.map(|(url, _)| url).filter(|_| !unchanged);
    let gone = discard(&keys, pages, replace, if unchanged { 0 } else { bytes });
    for key in gone {
        store.delete(&key.into())?;
    }
    if let Some(key) = key && !unchanged {
        let values = js_sys::Array::new();
        for file in files {
            values.push(&js_sys::Array::of3(&file.id.as_str().into(), &file.data.as_str().into(), &file.preview.as_str().into()));
        }
        store.put_with_key(&values, &key.into())?;
    }
    idb::finished(&tx).await?;
    Ok(())
}

pub(in super::super) async fn restore(page: &str, batches: &mut [Batch]) -> Result<(), JsValue> {
    let (_tx, store) = open(IdbTransactionMode::Readonly).await?;
    let Some(key) = records(&store).await?.into_iter().find(|k| parts(k).is_some_and(|(_, url)| url == page))
        else { return Ok(()) };
    let values = idb::done(&store.get(&key.into())?).await?;
    let mut by_id = std::collections::HashMap::new();
    for item in js_sys::Array::from(&values) {
        let record = js_sys::Array::from(&item);
        if let Some(id) = record.get(0).as_string() {
            by_id.insert(id, record);
        }
    }
    for batch in batches {
        for file in Rc::get_mut(&mut batch.files).unwrap() {
            if let Some(record) = by_id.remove(&file.id) {
                file.data = record.get(1).as_string().unwrap_or_default();
                file.preview = record.get(2).as_string().unwrap_or_default();
            }
        }
    }
    Ok(())
}

#[test]
fn a_full_store_evicts_the_oldest_pictures_and_sweeps_orphans_without_reading_them() {
    let pages: Vec<_> = (0..17).map(|i| format!("page:{i}")).collect();
    let keys: Vec<_> = pages.iter().map(|page| format!("{STORED}:id:{page}")).collect();
    assert_eq!(discard(&keys, &pages, None, 0), keys[..1]);
    assert_eq!(discard(&keys, &pages[1..], Some(&pages[2]), STORED), [keys[0].clone(), keys[2].clone()]);
    assert_eq!(discard(&keys, &[], None, 0), keys);
}
