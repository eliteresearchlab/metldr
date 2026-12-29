//! Each page's record key carries its byte count and last picture ID. A small ordered
//! list of those references lives in the same transaction as the records.
use super::*;
use metldr_core::gateway::idb;
use web_sys::{IdbObjectStore, IdbTransaction, IdbTransactionMode};

const DATABASE: &str = "metldr-pictures";
const STORE: &str = "pages";
const TOTAL: usize = 64 << 20;
// Picture keys are strings. The numeric key holds the list, oldest first.
const REFERENCES: u32 = 0;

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

async fn references(store: &IdbObjectStore) -> Result<Vec<String>, JsValue> {
    let value = idb::done(&store.get(&REFERENCES.into())?).await?;
    // Preserve records from before the list existed. A failed read must abort pruning.
    if value.is_undefined() {
        return records(store).await;
    }
    let refs: Vec<String> = serde_json::from_str(&value.as_string().ok_or(JsValue::NULL)?)
        .map_err(|_| JsValue::NULL)?;
    if refs.iter().any(|key| parts(key).is_none()) { return Err(JsValue::NULL); }
    Ok(refs)
}

fn parts(record: &str) -> Option<(usize, &str)> {
    let (size, rest) = record.split_once(':')?;
    let (_, page) = rest.split_once(':')?;
    Some((size.parse().ok()?, page))
}

/// Rename the reference and its bytes in one transaction. A retry after commit
/// finds no source. Moving a chat never pushes other pictures out of the archive.
pub(in super::super) async fn move_chat(from: &str, to: &str) -> Result<(), JsValue> {
    let (tx, store) = open(IdbTransactionMode::Readwrite).await?;
    let mut refs = references(&store).await?;
    let Some(key) = refs.iter_mut().find(|k| parts(k).is_some_and(|(_, page)| page == from)) else {
        return Ok(());
    };
    let old = JsValue::from_str(key);
    let bytes = idb::done(&store.get(&old)?).await?;
    if !js_sys::Array::is_array(&bytes) { return Err(JsValue::NULL); }
    key.truncate(key.len() - from.len());
    key.push_str(to);
    let new = JsValue::from_str(key);
    let index = serde_json::to_string(&refs).map_err(|_| JsValue::NULL)?;
    let rename = || -> Result<(), JsValue> {
        store.delete(&old)?;
        store.add_with_key(&bytes, &new)?;
        store.put_with_key(&index.into(), &REFERENCES.into())?;
        Ok(())
    };
    if let Err(error) = rename() {
        let _ = tx.abort();
        return Err(error);
    }
    idb::finished(&tx).await?;
    Ok(())
}

pub(in super::super) enum Change<'a> {
    /// Actual chat keys found in local storage under the writer lock.
    Sweep(&'a gateway::LiveChats),
    Save(&'a str, &'a [Batch]),
    Remove,
}

/// Only explicit removals, confirmed orphans and the oldest whole pages over budget
/// can lose their references. Return the key of a new payload, if one is needed.
fn revise(refs: &mut Vec<String>, change: &Change<'_>, removed: &[String]) -> Option<String> {
    refs.retain(|key| {
        let Some((_, url)) = parts(key) else { return true };
        !removed.iter().any(|page| page == url)
            && !matches!(change, Change::Sweep(live) if !live.contains(url))
    });
    let mut new = None;
    if let Change::Save(page, batches) = *change {
        let previous = refs.iter().position(|k| parts(k).is_some_and(|(_, url)| url == page))
            .map(|i| refs.remove(i));
        let files = batches.iter().flat_map(|b| b.files.iter());
        if files.clone().any(|p| p.unread) {
            // A text save can still move this chat to the front after a transient read failure.
            refs.extend(previous);
        } else if let Some(last) = files.clone().rfind(|file| !file.data.is_empty()) {
            let bytes: usize = files.map(Picture::bytes).sum();
            let key = format!("{bytes}:{}:{page}", last.id);
            if previous.as_ref() != Some(&key) { new = Some(key.clone()); }
            refs.push(key);
        }
    }
    let mut left = TOTAL;
    for i in (0..refs.len()).rev() {
        let Some((size, _)) = parts(&refs[i]) else { continue };
        let Some(room) = left.checked_sub(size) else {
            refs.drain(..=i);
            break;
        };
        left = room;
    }
    new
}

/// Read the latest references, change them and remove only unreferenced data, all
/// in one read/write transaction shared by every panel on this extension origin.
pub(in super::super) async fn update(change: Change<'_>, removed: &[String]) -> Result<(), JsValue> {
    let (tx, store) = open(IdbTransactionMode::Readwrite).await?;
    let mut refs = references(&store).await?;
    let old = if matches!(change, Change::Sweep(_)) { records(&store).await? } else { refs.clone() };
    // Retry an interrupted read inside this transaction. Rebuild from the
    // retained IDs only, so an older question can expire independently.
    let mut retained;
    let change = match change {
        Change::Save(page, batches) if batches.iter().any(Batch::unread) => {
            retained = batches.to_vec();
            read_page(&store, &refs, page, &mut retained).await?;
            Change::Save(page, &retained)
        }
        other => other,
    };
    let new = revise(&mut refs, &change, removed);
    let encoded = serde_json::to_string(&refs).map_err(|_| JsValue::NULL)?;
    let writes = || -> Result<(), JsValue> {
        if let (Some(key), Change::Save(_, batches)) = (new, change) {
            let values = js_sys::Array::new();
            for file in batches.iter().flat_map(|b| b.files.iter()).filter(|p| !p.data.is_empty()) {
                values.push(&js_sys::Array::of3(&file.id.as_str().into(), &file.data.as_str().into(), &file.preview.as_str().into()));
            }
            store.put_with_key(&values, &key.into())?;
        }
        store.put_with_key(&encoded.into(), &REFERENCES.into())?;
        for key in old {
            if !refs.contains(&key) { store.delete(&key.into())?; }
        }
        Ok(())
    };
    if let Err(error) = writes() {
        let _ = tx.abort();
        return Err(error);
    }
    idb::finished(&tx).await?;
    Ok(())
}

pub(in super::super) async fn restore(page: &str, batches: &mut [Batch]) -> Result<(), JsValue> {
    let (_tx, store) = open(IdbTransactionMode::Readonly).await?;
    read_page(&store, &references(&store).await?, page, batches).await
}

async fn read_page(store: &IdbObjectStore, refs: &[String], page: &str, batches: &mut [Batch]) -> Result<(), JsValue> {
    let Some(key) = refs.iter().find(|k| parts(k).is_some_and(|(_, url)| url == page)) else { return Ok(()) };
    let values = idb::done(&store.get(&key.as_str().into())?).await?;
    if !js_sys::Array::is_array(&values) { return Err(JsValue::NULL); }
    let mut by_id = std::collections::HashMap::new();
    for item in js_sys::Array::from(&values) {
        if !js_sys::Array::is_array(&item) { return Err(JsValue::NULL); }
        let record = js_sys::Array::from(&item);
        let id = record.get(0).as_string().ok_or(JsValue::NULL)?;
        by_id.insert(id, record);
    }
    for batch in batches {
        for file in Rc::make_mut(&mut batch.files) {
            file.unread = false;
            if let Some(record) = by_id.remove(&file.id) {
                file.data = record.get(1).as_string().ok_or(JsValue::NULL)?;
                file.preview = record.get(2).as_string().ok_or(JsValue::NULL)?;
            }
        }
    }
    Ok(())
}

#[test]
fn another_panels_text_save_and_a_failed_read_keep_the_current_picture() {
    let mut refs = vec!["100:photo-a:page-a".to_owned()];
    let original = refs.clone();
    assert_eq!(revise(&mut refs, &Change::Save("page-b", &[]), &[]), None);
    assert_eq!(refs, original);
    let batches: Vec<Batch> = serde_json::from_str(
        r#"[{"shown":0,"turn":0,"files":[{"id":"photo-a","name":"a.png"}]}]"#,
    ).unwrap();
    let mut batches = batches;
    super::unread(&mut batches);
    assert_eq!(revise(&mut refs, &Change::Save("page-a", &batches), &[]), None);
    assert_eq!(refs, original);
    // Only the second question is still present when the record can be read again.
    let mut refs = vec!["200:photo-a:page-a".to_owned()];
    let file = &mut Rc::make_mut(&mut batches[0].files)[0];
    file.unread = false;
    file.data = "a".repeat(100);
    assert_eq!(revise(&mut refs, &Change::Save("page-a", &batches), &[]), Some(original[0].clone()));
    assert_eq!(refs, original);
    revise(&mut refs, &Change::Remove, &["page-a".into()]);
    assert!(refs.is_empty());
}

#[test]
fn a_full_store_evicts_the_oldest_pictures_and_sweeps_orphans_without_reading_them() {
    let pages: Vec<_> = (0..17).map(|i| format!("page:{i}")).collect();
    let keys: Vec<_> = pages.iter().map(|page| format!("{STORED}:id:{page}")).collect();
    let mut refs = keys.clone();
    refs.push("100:id:orphan".into());
    revise(&mut refs, &Change::Sweep(&gateway::LiveChats::new(pages)), &[]);
    assert_eq!(refs, keys[1..]);
}
