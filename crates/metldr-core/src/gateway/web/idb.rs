//! metldr's databases in this browser: one way to open one, wait on a request and wait on a
//! transaction.

use super::{Error, err, get};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{IdbDatabase, IdbFactory, IdbObjectStoreParameters, IdbOpenDbRequest, IdbRequest, IdbTransaction};

const FAILED: &str = "metldr's storage in this browser did not answer.";

/// Opens `name`; `upgrade` makes the schema when the browser holds an older `version` or none.
pub(super) async fn open(
    name: &str,
    version: u32,
    upgrade: impl FnOnce(&IdbDatabase, &IdbTransaction) + 'static,
) -> Result<IdbDatabase, Error> {
    let request = factory()?.open_with_u32(name, version).map_err(err)?;
    opened(request, upgrade).await
}

/// Opens `name` only when it is there: a database that would be new is given up before it exists.
pub(super) async fn existing(name: &str) -> Option<IdbDatabase> {
    let request = factory().ok()?.open(name).ok()?;
    let refuse = |_: &IdbDatabase, tx: &IdbTransaction| {
        let _ = tx.abort();
    };
    opened(request, refuse).await.ok()
}

fn factory() -> Result<IdbFactory, Error> {
    get(&js_sys::global(), "indexedDB").dyn_into().map_err(|_| FAILED.into())
}

async fn opened(
    request: IdbOpenDbRequest,
    upgrade: impl FnOnce(&IdbDatabase, &IdbTransaction) + 'static,
) -> Result<IdbDatabase, Error> {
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
pub(super) fn add_store(db: &IdbDatabase, name: &str, key: &str) -> Option<web_sys::IdbObjectStore> {
    if db.object_store_names().contains(name) {
        return None;
    }
    let parameters = IdbObjectStoreParameters::new();
    parameters.set_key_path(&key.into());
    db.create_object_store_with_optional_parameters(name, &parameters).ok()
}

/// What `request` answers.
pub(super) async fn done(request: &IdbRequest) -> Result<JsValue, Error> {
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
    JsFuture::from(promise).await.map_err(err)
}

/// Waits for `tx` to commit.
pub(super) async fn finished(tx: &IdbTransaction) -> Result<(), Error> {
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        let complete = Closure::once_into_js(move || {
            let _ = resolve.call0(&JsValue::NULL);
        });
        let failed = Closure::once_into_js(move || {
            let _ = reject.call1(&JsValue::NULL, &"This browser could not save that.".into());
        });
        tx.set_oncomplete(Some(complete.unchecked_ref()));
        tx.set_onerror(Some(failed.unchecked_ref()));
        tx.set_onabort(Some(failed.unchecked_ref()));
    });
    JsFuture::from(promise).await.map(|_| ()).map_err(err)
}
