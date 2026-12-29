//! metldr's databases in this browser: one way to open one, wait on a request and wait on a
//! transaction.

use std::{cell::{Cell, RefCell}, rc::Rc};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{IdbDatabase, IdbFactory, IdbObjectStoreParameters, IdbOpenDbRequest, IdbRequest, IdbTransaction};

const FAILED: &str = "metldr's storage in this browser did not answer.";

/// Opens `name`; `upgrade` makes the schema when the browser holds an older `version` or none.
pub async fn open(
    name: &str,
    version: u32,
    upgrade: impl FnOnce(&IdbDatabase, &IdbTransaction) + 'static,
) -> Result<IdbDatabase, String> {
    let request = factory()?.open_with_u32(name, version).map_err(|_| FAILED.to_owned())?;
    opened(request, upgrade).await
}

/// Opens `name` only when it is there: a database that would be new is given up before it exists.
pub async fn existing(name: &str) -> Option<IdbDatabase> {
    try_existing(name).await.ok().flatten()
}

/// With no requested version, an upgrade means the database would be new.
/// Only our own refusal to create it counts as absent.
pub(super) async fn try_existing(name: &str) -> Result<Option<IdbDatabase>, String> {
    let request = factory()?.open(name).map_err(|_| FAILED.to_owned())?;
    let missing = Rc::new(Cell::new(false));
    let refused = missing.clone();
    let result = opened(request, move |_, tx| refused.set(tx.abort().is_ok())).await;
    if missing.get() { Ok(None) } else { result.map(Some) }
}

fn factory() -> Result<IdbFactory, String> {
    js_sys::Reflect::get(&js_sys::global(), &"indexedDB".into()).ok()
        .and_then(|v| v.dyn_into().ok()).ok_or_else(|| FAILED.into())
}

async fn opened(
    request: IdbOpenDbRequest,
    upgrade: impl FnOnce(&IdbDatabase, &IdbTransaction) + 'static,
) -> Result<IdbDatabase, String> {
    let upgrade = Closure::once_into_js({
        let request = request.clone();
        move || {
            let db = request.result().ok().and_then(|db| db.dyn_into().ok());
            if let (Some(db), Some(tx)) = (db, request.transaction()) {
                upgrade(&db, &tx);
            }
        }
    });
    request.set_onupgradeneeded(Some(upgrade.unchecked_ref()));
    done(&request).await?.dyn_into().map_err(|_| FAILED.into())
}

/// Makes the store `name`, its records keyed by their own field `key`, unless it is there.
pub fn add_store(db: &IdbDatabase, name: &str, key: &str) -> Option<web_sys::IdbObjectStore> {
    if db.object_store_names().contains(name) {
        return None;
    }
    let parameters = IdbObjectStoreParameters::new();
    parameters.set_key_path(&key.into());
    db.create_object_store_with_optional_parameters(name, &parameters).ok()
}

/// What `request` answers.
pub async fn done(request: &IdbRequest) -> Result<JsValue, String> {
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        let ok = request.clone();
        let success = Closure::once_into_js(move || {
            let _ = resolve.call1(&JsValue::NULL, &ok.result().unwrap_or(JsValue::UNDEFINED));
        });
        let failure = Closure::once_into_js(move || {
            let _ = reject.call1(&JsValue::NULL, &FAILED.into());
        });
        request.set_onsuccess(Some(success.unchecked_ref()));
        request.set_onerror(Some(failure.unchecked_ref()));
    });
    JsFuture::from(promise).await.map_err(|_| FAILED.to_owned())
}

/// Waits for `tx` to commit.
pub async fn finished(tx: &IdbTransaction) -> Result<(), String> {
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        tx.set_oncomplete(Some(&resolve));
        tx.set_onerror(Some(&reject));
        tx.set_onabort(Some(&reject));
    });
    JsFuture::from(promise).await.map(|_| ()).map_err(|_| "This browser could not save that.".to_owned())
}

/// Runs each task after the previous one in the same queue.
pub async fn in_line<T>(
    queue: &'static std::thread::LocalKey<RefCell<Option<js_sys::Promise>>>,
    task: impl std::future::Future<Output = T>,
) -> T {
    let done: Rc<RefCell<Option<js_sys::Function>>> = Rc::default();
    let ours = js_sys::Promise::new(&mut |resolve, _| *done.borrow_mut() = Some(resolve));
    let before = queue.with_borrow_mut(|tail| tail.replace(ours));
    if let Some(before) = before {
        let _ = JsFuture::from(before).await;
    }
    let result = task.await;
    if let Some(resolve) = done.borrow_mut().take() {
        let _ = resolve.call0(&JsValue::NULL);
    }
    result
}
