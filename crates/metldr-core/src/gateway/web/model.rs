//! The model store: each model the extension runs on its own is downloaded once from a pinned
//! Hugging Face revision, checked by SHA-256 and kept in IndexedDB (compressed ones stay
//! compressed and expand on load). A new version of a model replaces its old one in the same write.

use super::*;
use web_sys::{IdbDatabase, IdbTransactionMode};

const DATABASE: &str = "metldr-models";
const STORE: &str = "files";

/// One model at a pinned revision.
pub(crate) struct Pinned {
    /// The model, as its keys start; one version of it is kept.
    pub name: &'static str,
    pub version: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    /// The file is gzip, expanded by the browser on load.
    pub gzip: bool,
}

impl Pinned {
    fn key(&self) -> String {
        format!("{}:{}", self.name, self.version)
    }
}

/// The search model (see `crate::dense`): blink-8M as int8, chosen on four retrieval benchmarks.
pub(crate) const SEARCH: Pinned = Pinned {
    name: "search",
    version: "blink-8M-int8@2358eb5a",
    url: "https://huggingface.co/WhiteHades/blink-8M-int8/resolve/2358eb5a8035a4e87f66e32024824f7481dbca88/blink-8M-int8.metldr",
    sha256: "a099b59e55dfd91474e3979c05727c2c8a6cc622a83907f6d7252b06b91a04a2",
    gzip: false,
};

/// The language detector (see `language.rs`): py3langid in compact form.
pub(crate) const LANGUAGES: Pinned = Pinned {
    name: "languages",
    version: "py3langid-compact@21f3535a",
    url: "https://huggingface.co/WhiteHades/py3langid-compact/resolve/21f3535ae230fc811e02a3b72696417d7dd3d866/py3langid-compact.lidc.gz",
    sha256: "f76f8dab751f43eeea3877784629b000c87bb49dceaa61ffa21010a80681d3a2",
    gzip: true,
};

thread_local! {
    // Chrome can stall a second open while the first aborts creation of a missing database.
    static OPENING: RefCell<Option<js_sys::Promise>> = const { RefCell::new(None) };
    static DOWNLOADING: RefCell<HashMap<&'static str, js_sys::Promise>> = RefCell::default();
}

async fn cached(model: &Pinned) -> Option<js_sys::Uint8Array> {
    let db = idb::in_line(&OPENING, idb::existing(DATABASE)).await?;
    let kept = stored(&db, &model.key()).await;
    db.close();
    let kept = kept?;
    verify(&kept, model).await.ok()?;
    Some(kept)
}

pub(super) async fn status() -> Value {
    json!({"search": cached(&SEARCH).await.is_some(), "languages": cached(&LANGUAGES).await.is_some()})
}

/// Normal use reads only verified local data. A missing file leaves the fallback in place.
pub(super) async fn stored_pinned(model: &Pinned) -> Option<Vec<u8>> {
    let kept = cached(model).await?;
    if model.gzip { gunzip(&kept).await.ok() } else { Some(kept.to_vec()) }
}

/// Two panels requesting the same file share one transfer, including any error.
pub(super) async fn download_named(name: &str) -> Result<(), Error> {
    let model = match name {
        "search" => &SEARCH,
        "languages" => &LANGUAGES,
        _ => return Err("Unknown model.".into()),
    };
    let pending = DOWNLOADING.with_borrow_mut(|all| {
        all.entry(model.name).or_insert_with(|| {
            wasm_bindgen_futures::future_to_promise(async move {
                let result = install(model).await;
                DOWNLOADING.with_borrow_mut(|all| all.remove(model.name));
                result.map(|_| JsValue::TRUE).map_err(JsValue::from)
            })
        }).clone()
    });
    JsFuture::from(pending).await.map(|_| ()).map_err(err)
}

async fn install(model: &Pinned) -> Result<(), Error> {
    if cached(model).await.is_none() {
        if !background::consented().await { return Err("Download cancelled.".into()); }
        let bytes = download(model).await?;
        if !background::consented().await { return Err("Download cancelled.".into()); }
        let db = idb::in_line(&OPENING, database()).await?;
        let saved = if background::consented().await {
            store(&db, model.name, &model.key(), &bytes).await
        } else {
            Err("Download cancelled.".into())
        };
        db.close();
        saved?;
    }
    if model.name == LANGUAGES.name {
        language::model_stored();
    } else {
        search_store::model_stored().await;
    }
    Ok(())
}

async fn verify(buffer: &JsValue, model: &Pinned) -> Result<(), Error> {
    if subtle_digest(buffer).await? != model.sha256 {
        return Err("A model did not match its pinned hash.".into());
    }
    Ok(())
}

async fn download(model: &Pinned) -> Result<js_sys::Uint8Array, Error> {
    let init = web_sys::RequestInit::new();
    init.set_credentials(web_sys::RequestCredentials::Omit);
    let response: web_sys::Response = JsFuture::from(fetch(model.url, &init))
        .await
        .map_err(err)?
        .unchecked_into();
    if !response.ok() {
        return Err(format!("A model could not download: {}", response.status()));
    }
    let buffer = JsFuture::from(response.array_buffer().map_err(err)?)
        .await
        .map_err(err)?;
    verify(&buffer, model).await?;
    Ok(js_sys::Uint8Array::new(&buffer))
}

/// `bytes` expanded by the browser's own gzip decoder.
async fn gunzip(bytes: &js_sys::Uint8Array) -> Result<Vec<u8>, Error> {
    let global = js_sys::global();
    let construct = |name: &str, args: &js_sys::Array| -> Result<JsValue, Error> {
        let class: js_sys::Function = get(&global, name)
            .dyn_into()
            .map_err(|_| format!("No {name} here."))?;
        js_sys::Reflect::construct(&class, args).map_err(err)
    };
    let source = construct(
        "Response",
        &js_sys::Array::of1(bytes),
    )?;
    let decoder = construct("DecompressionStream", &js_sys::Array::of1(&"gzip".into()))?;
    let body = get(&source, "body");
    let pipe: js_sys::Function = get(&body, "pipeThrough")
        .dyn_into()
        .map_err(|_| "No streams here.")?;
    let piped = pipe.call1(&body, &decoder).map_err(err)?;
    let expanded: web_sys::Response =
        construct("Response", &js_sys::Array::of1(&piped))?.unchecked_into();
    let buffer = JsFuture::from(expanded.array_buffer().map_err(err)?)
        .await
        .map_err(err)?;
    Ok(js_sys::Uint8Array::new(&buffer).to_vec())
}

/// The SHA-256 of `buffer` in lowercase hex, by WebCrypto.
async fn subtle_digest(buffer: &JsValue) -> Result<String, Error> {
    let crypto: web_sys::Crypto = get(&js_sys::global(), "crypto")
        .dyn_into()
        .map_err(|_| "No WebCrypto here.")?;
    let object: js_sys::Object = buffer.clone().unchecked_into();
    let digest = crypto
        .subtle()
        .digest_with_str_and_buffer_source("SHA-256", &object)
        .map_err(err)?;
    let digest = js_sys::Uint8Array::new(&JsFuture::from(digest).await.map_err(err)?).to_vec();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

async fn stored(db: &IdbDatabase, key: &str) -> Option<js_sys::Uint8Array> {
    let store = db
        .transaction_with_str(STORE)
        .and_then(|tx| tx.object_store(STORE))
        .ok()?;
    let found = idb::done(&store.get(&key.into()).ok()?).await.ok()?;
    found.dyn_into::<js_sys::Uint8Array>().ok()
}

/// Keeps `bytes` under `key`, removing any other version of model `name` in the same write.
async fn store(db: &IdbDatabase, name: &str, key: &str, bytes: &js_sys::Uint8Array) -> Result<(), Error> {
    let tx = db
        .transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite)
        .map_err(err)?;
    let files = tx.object_store(STORE).map_err(err)?;
    // Every key of this model (`name:` up to `name;`), the old versions among them.
    let versions =
        web_sys::IdbKeyRange::bound(&format!("{name}:").into(), &format!("{name};").into())
            .map_err(err)?;
    files.delete(&versions).map_err(err)?;
    files
        .put_with_key(bytes, &key.into())
        .map_err(err)?;
    idb::finished(&tx).await
}

async fn database() -> Result<IdbDatabase, Error> {
    idb::open(DATABASE, 1, |db, _| {
        if !db.object_store_names().contains(STORE) {
            let _ = db.create_object_store(STORE);
        }
    })
    .await
}
