//! The gateway in the extension's service worker: the `metldr-gateway` port, route detection,
//! the encrypted key store and the replies streamed from each route.
//!
//! Keys are encrypted with AES-GCM under a non-extractable key that stays in IndexedDB; only the
//! ciphertext, bound to its route, sits in `chrome.storage.local`. Nothing here logs, syncs or
//! returns a key.

use super::chrome;
use super::{Kind, Message, Protocol, ROUTES, Request, Role, Route, RouteState};
use metldr_chat_completions::Chat;
use metldr_conversation::{TextEvent, Usage};
use metldr_google_interactions::Interactions;
use metldr_messages::Messages;
use metldr_responses::Responses;
use metldr_sse::{Turn, Wire};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};
use wasm_bindgen::{JsCast, JsValue, closure::Closure, prelude::wasm_bindgen};
use wasm_bindgen_futures::{JsFuture, spawn_local};

const SETTINGS: &str = "metldr.gateway";
const KEYS: &str = "metldr.gateway.keys";
const PROBE_MS: u32 = 600;
/// How long a ready route waits for Chrome's answer, and a quick `detect` for a local server's.
const GRACE_MS: i32 = 150;
const CONNECT_MS: u32 = 10_000;
const MODELS_BOUND: usize = 4 << 20;

#[wasm_bindgen]
extern "C" {
    pub type Port;
    #[wasm_bindgen(method, catch, js_name = postMessage)]
    fn post_message(this: &Port, message: &JsValue) -> Result<(), JsValue>;
    #[wasm_bindgen(method, getter, js_name = onMessage)]
    fn on_message(this: &Port) -> ChromeEvent;
    #[wasm_bindgen(method, getter, js_name = onDisconnect)]
    fn on_disconnect(this: &Port) -> ChromeEvent;

    type ChromeEvent;
    #[wasm_bindgen(method, js_name = addListener)]
    fn add_listener(this: &ChromeEvent, listener: &js_sys::Function);

    #[wasm_bindgen(catch, js_namespace = ["chrome", "storage", "local"], js_name = get)]
    fn storage_get(keys: &JsValue) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(catch, js_namespace = ["chrome", "storage", "local"], js_name = set)]
    fn storage_set(items: &JsValue) -> Result<js_sys::Promise, JsValue>;

    /// Bytes to and from base64, by Chrome itself.
    type Bytes;
    #[wasm_bindgen(method, js_name = toBase64)]
    fn to_base64(this: &Bytes) -> String;
    #[wasm_bindgen(catch, js_namespace = Uint8Array, js_name = fromBase64)]
    fn from_base64(text: &str) -> Result<js_sys::Uint8Array, JsValue>;

    #[wasm_bindgen(js_name = fetch)]
    fn fetch(input: &str, init: &web_sys::RequestInit) -> js_sys::Promise;
}

type Error = String;

/// The reason a rejected call gives.
fn err(error: JsValue) -> Error {
    error
        .as_string()
        .or_else(|| get(&error, "message").as_string())
        .unwrap_or_else(|| "The browser refused the request.".into())
}

fn to_js(value: &impl serde::Serialize) -> JsValue {
    let Ok(text) = serde_json::to_string(value) else { return JsValue::NULL };
    js_sys::JSON::parse(&text).unwrap_or(JsValue::NULL)
}

fn from_js(value: &JsValue) -> Value {
    decode_js(value).unwrap_or(Value::Null)
}

fn decode_js<T: serde::de::DeserializeOwned>(value: &JsValue) -> Option<T> {
    js_sys::JSON::stringify(value)
        .ok()
        .and_then(|text| text.as_string())
        .and_then(|text| serde_json::from_str(&text).ok())
}

fn get(target: &JsValue, name: &str) -> JsValue {
    js_sys::Reflect::get(target, &name.into()).unwrap_or(JsValue::UNDEFINED)
}

// A service worker can outlive a cache entry. Check the timestamp before decoding its contents.
fn fresh_record(record: &JsValue, lifetime: f64) -> bool {
    get(record, "timestamp").as_f64().is_some_and(|at| {
        (0.0..=lifetime).contains(&(js_sys::Date::now() - at))
    })
}

// ---------- settings in chrome.storage.local ----------

async fn read(key: &str) -> Result<Value, Error> {
    let found = JsFuture::from(storage_get(&key.into()).map_err(err)?)
        .await
        .map_err(err)?;
    Ok(from_js(&get(&found, key)))
}

/// Read the current acceptance with the notes used for each answer.
async fn notes() -> Result<String, Error> {
    let keys = js_sys::Array::of2(&crate::page::NOTES.into(), &super::DATA_USE.0.into());
    let stored = JsFuture::from(storage_get(&keys).map_err(err)?).await.map_err(err)?;
    if !background::accepted(&from_js(&get(&stored, super::DATA_USE.0))) {
        return Err("Data use was declined.".into());
    }
    Ok(get(&stored, crate::page::NOTES).as_string().unwrap_or_default())
}

async fn write(key: &str, value: Value) -> Result<(), Error> {
    let items = to_js(&json!({ key: value }));
    JsFuture::from(storage_set(&items).map_err(err)?)
        .await
        .map_err(err)?;
    Ok(())
}

/// The saved endpoint and model of every route, and the route page tools use.
async fn settings() -> Value {
    let mut settings = read(SETTINGS)
        .await
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if settings["preferred"].is_null() {
        // The settings of the earlier page tools, read in place and left as they are.
        let legacy = from_js(
            &JsFuture::from(
                storage_get(&to_js(&json!(["preferredProvider", "selectedModel"])))
                    .unwrap_or_else(|_| js_sys::Promise::resolve(&JsValue::NULL)),
            )
            .await
            .unwrap_or(JsValue::NULL),
        );
        if legacy["preferredProvider"] == "ollama" {
            settings["preferred"] = json!({"route": "ollama", "model": legacy["selectedModel"]});
        } else if legacy["preferredProvider"] == "chrome-ai" {
            settings["preferred"] = json!({"route": "chrome-ai"});
        }
    }
    settings
}

fn saved<'a>(settings: &'a Value, route: &str, field: &str) -> Option<&'a str> {
    settings["routes"][route][field]
        .as_str()
        .filter(|value| !value.is_empty())
}

mod background;
mod dictionary;
mod bigquery;
mod dictation;
mod email;
mod language;
mod model;
mod openrouter;
mod pictures;
mod stats;
mod global_chat;
use super::idb;
mod page_summary;
mod search_store;
mod summary_gate;
mod word;

// ---------- the key store ----------

mod keys {
    use super::*;
    use web_sys::{IdbDatabase, IdbTransactionMode};

    const DATABASE: &str = "metldr-gateway";
    const STORE: &str = "crypto";
    const KEY: &str = "aes";

    async fn database() -> Result<IdbDatabase, Error> {
        idb::open(DATABASE, 1, |db, _| {
            if !db.object_store_names().contains(STORE) {
                let _ = db.create_object_store(STORE);
            }
        })
        .await
    }

    fn subtle() -> Result<web_sys::SubtleCrypto, Error> {
        let crypto: web_sys::Crypto = get(&js_sys::global(), "crypto")
            .dyn_into()
            .map_err(|_| "No WebCrypto here.")?;
        Ok(crypto.subtle())
    }

    /// The device key: generated once, never extractable, kept in IndexedDB.
    async fn device_key() -> Result<web_sys::CryptoKey, Error> {
        let db = database().await?;
        let store = |mode| {
            db.transaction_with_str_and_mode(STORE, mode)
                .and_then(|tx| tx.object_store(STORE))
                .map_err(err)
        };
        if let Ok(key) = idb::done(
            &store(IdbTransactionMode::Readonly)?
                .get(&KEY.into())
                .map_err(err)?,
        )
        .await?
        .dyn_into()
        {
            return Ok(key);
        }
        let usages = js_sys::Array::of2(&"encrypt".into(), &"decrypt".into());
        let algorithm = to_js(&json!({"name": "AES-GCM", "length": 256}));
        let generate = subtle()?
            .generate_key_with_object(algorithm.unchecked_ref(), false, &usages)
            .map_err(err)?;
        let key: web_sys::CryptoKey = JsFuture::from(generate)
            .await
            .map_err(err)?
            .dyn_into()
            .map_err(|_| "No key.")?;
        // `add` refuses a second key, so two first connects cannot leave a key that sealed
        // nothing; the loser reads the winner's.
        let added = store(IdbTransactionMode::Readwrite)?
            .add_with_key(&key, &KEY.into())
            .map_err(err)?;
        if idb::done(&added).await.is_ok() {
            return Ok(key);
        }
        idb::done(
            &store(IdbTransactionMode::Readonly)?
                .get(&KEY.into())
                .map_err(err)?,
        )
        .await?
        .dyn_into()
        .map_err(|_| "The key store could not be opened.".into())
    }

    fn params(route: &str, iv: &[u8]) -> js_sys::Object {
        let params = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&params, &"name".into(), &"AES-GCM".into());
        let _ = js_sys::Reflect::set(&params, &"iv".into(), &js_sys::Uint8Array::from(iv));
        // The route is bound into the ciphertext, so a key cannot be replayed on another route.
        let _ = js_sys::Reflect::set(
            &params,
            &"additionalData".into(),
            &js_sys::Uint8Array::from(route.as_bytes()),
        );
        params
    }

    pub async fn save(route: &str, secret: &str) -> Result<(), Error> {
        let key = device_key().await?;
        let mut iv = [0u8; 12];
        let crypto: web_sys::Crypto = get(&js_sys::global(), "crypto").unchecked_into();
        crypto
            .get_random_values_with_u8_array(&mut iv)
            .map_err(err)?;
        let data = js_sys::Uint8Array::from(secret.as_bytes());
        let sealed = subtle()?
            .encrypt_with_object_and_buffer_source(&params(route, &iv), &key, &data)
            .map_err(err)?;
        let sealed = js_sys::Uint8Array::new(&JsFuture::from(sealed).await.map_err(err)?);
        // A read that failed is not an empty store: writing over it would lose the other keys.
        let mut all = Some(read(KEYS).await?).filter(Value::is_object).unwrap_or_else(|| json!({}));
        all[route] = json!({"iv": js_sys::Uint8Array::from(&iv[..]).unchecked_ref::<Bytes>().to_base64(), "data": sealed.unchecked_ref::<Bytes>().to_base64()});
        write(KEYS, all).await
    }

    pub async fn load(route: &str) -> Result<Option<String>, Error> {
        let all = read(KEYS).await?;
        let (Some(iv), Some(data)) = (all[route]["iv"].as_str(), all[route]["data"].as_str())
        else {
            return Ok(None);
        };
        let bytes = |text: &str| from_base64(text).map(|b| b.to_vec()).map_err(|_| "A saved key is damaged.");
        let (iv, data) = (bytes(iv)?, bytes(data)?);
        let key = device_key().await?;
        let opened = subtle()?
            .decrypt_with_object_and_u8_array(&params(route, &iv), &key, &data)
            .map_err(err)?;
        let opened = js_sys::Uint8Array::new(
            &JsFuture::from(opened)
                .await
                .map_err(|_| "A saved key could not be opened; connect it again.")?,
        )
        .to_vec();
        String::from_utf8(opened)
            .map(Some)
            .map_err(|_| "A saved key is damaged.".into())
    }

    pub async fn has(route: &str) -> bool {
        read(KEYS).await.is_ok_and(|all| all[route].is_object())
    }

    pub async fn forget(route: &str) -> Result<(), Error> {
        let mut all = read(KEYS).await?;
        if let Some(map) = all.as_object_mut()
            && map.remove(route).is_some()
        {
            write(KEYS, all).await?;
        }
        Ok(())
    }
}

// ---------- reaching a route ----------

/// A route with what it needs to answer: base address, model and key.
#[derive(Clone)]
struct Target {
    route: &'static Route,
    base: String,
    model: String,
    key: Option<String>,
}

impl Target {
    fn remote(&self) -> bool {
        self.route.kind != Kind::Builtin && !super::loopback_base(&self.base)
    }
}

fn auth_headers(route: &Route, key: Option<&str>) -> Vec<(&'static str, String)> {
    let Some(key) = key else { return Vec::new() };
    match route.protocol {
        Protocol::Messages => vec![
            ("x-api-key", key.into()),
            ("anthropic-version", "2023-06-01".into()),
        ],
        Protocol::GoogleInteractions => vec![("x-goog-api-key", key.into())],
        _ => vec![("authorization", format!("Bearer {key}"))],
    }
}

/// GETs a JSON document within `ms`; any failure is the route being unreachable.
async fn get_json(
    url: &str,
    headers: &[(&'static str, String)],
    ms: u32,
    bound: usize,
    stop: Option<&web_sys::AbortSignal>,
) -> Result<Vec<u8>, u16> {
    let init = web_sys::RequestInit::new();
    init.set_method("GET");
    let list = web_sys::Headers::new().map_err(|_| 0u16)?;
    for (name, value) in headers {
        list.set(name, value).map_err(|_| 0u16)?;
    }
    init.set_headers(&list);
    let timeout = web_sys::AbortSignal::timeout_with_u32(ms);
    let signal = match stop {
        Some(signal) => web_sys::AbortSignal::any(&js_sys::Array::of2(signal, &timeout)),
        None => timeout,
    };
    init.set_signal(Some(&signal));
    init.set_redirect(web_sys::RequestRedirect::Manual);
    init.set_credentials(web_sys::RequestCredentials::Omit);
    init.set_cache(web_sys::RequestCache::NoStore);
    let response: web_sys::Response = JsFuture::from(fetch(url, &init))
        .await
        .map_err(|_| 0u16)?
        .unchecked_into();
    if response.status() != 200 {
        return Err(response.status());
    }
    read_bounded(&response, bound).await.map_err(|_| 0)
}

/// Stop reading as soon as the response exceeds its limit, even without Content-Length.
async fn read_bounded(response: &web_sys::Response, bound: usize) -> Result<Vec<u8>, JsValue> {
    let stream = response.body().ok_or(JsValue::NULL)?;
    let reader: web_sys::ReadableStreamDefaultReader = stream.get_reader().unchecked_into();
    let mut body = Vec::new();
    loop {
        let part = JsFuture::from(reader.read()).await?;
        if get(&part, "done").is_truthy() {
            break;
        }
        let chunk = get(&part, "value").dyn_into::<js_sys::Uint8Array>()?;
        let start = body.len();
        let len = chunk.length() as usize;
        if len > bound - start {
            let _ = JsFuture::from(reader.cancel()).await;
            return Err(JsValue::NULL);
        }
        body.resize(start + len, 0);
        chunk.copy_to(&mut body[start..]);
    }
    Ok(body)
}

async fn models(route: &Route, base: &str, key: Option<&str>, ms: u32) -> Result<Vec<String>, u16> {
    let body = get_json(
        &format!("{base}{}", route.models),
        &auth_headers(route, key),
        ms,
        MODELS_BOUND,
        None,
    )
    .await?;
    let list = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if route.id == "openrouter" {
        pictures::remember(&list);
    }
    Ok(super::listed_names(&list))
}

fn timer(ms: i32) -> js_sys::Promise {
    js_sys::Promise::new(&mut |resolve, _| {
        if let Ok(set_timeout) = get(&js_sys::global(), "setTimeout").dyn_into::<js_sys::Function>() {
            let _ = set_timeout.call2(&JsValue::UNDEFINED, &resolve, &ms.into());
        }
    })
}

async fn chrome_ai_state(pictures: bool) -> &'static str {
    let Some(model) = chrome::language_model() else {
        return "absent";
    };
    availability(&model, &chrome::options(pictures), None).await
}

async fn availability(
    api: &JsValue,
    options: &JsValue,
    signal: Option<&web_sys::AbortSignal>,
) -> &'static str {
    let Ok(check) = get(api, "availability")
        .dyn_into::<js_sys::Function>()
        .and_then(|f| f.call1(api, options))
    else {
        return "absent";
    };
    let waits = js_sys::Array::of2(&check, &timer(chrome::WAIT_MS));
    // Each availability wait needs its own onabort, even for concurrent requests
    // sharing the same consent signal.
    let signal = signal.map(|s| web_sys::AbortSignal::any(&js_sys::Array::of1(s)));
    if let Some(signal) = &signal {
        if signal.aborted() {
            return "absent";
        }
        waits.push(&js_sys::Promise::new(&mut |resolve, _| signal.set_onabort(Some(&resolve))));
    }
    let state = JsFuture::from(js_sys::Promise::race(&waits)).await;
    if let Some(signal) = signal {
        signal.set_onabort(None);
    }
    match state.ok().and_then(|v| v.as_string()).as_deref() {
        Some("available") => "ready",
        Some("downloadable") => "downloadable",
        Some("downloading") => "downloading",
        _ => "absent",
    }
}

/// Picks a default model when the user has not: a known small, fast one if offered, else the
/// first listed.
fn default_model(route: &Route, models: &[String]) -> Option<String> {
    const LIKED: &[&str] = &[
        "gpt-5-mini",
        "gpt-4.1-mini",
        "claude-haiku",
        "gemini-2.5-flash",
        "gemini-flash",
    ];
    let liked = LIKED
        .iter()
        .find_map(|prefix| models.iter().find(|m| m.starts_with(prefix)));
    // Embedding models are listed beside chat models on local servers but cannot answer.
    let chat = models.iter().find(|m| {
        !["embed", "minilm", "bge-"]
            .iter()
            .any(|part| m.contains(part))
    });
    match route.protocol {
        Protocol::ChromeAi => None,
        _ => liked.or(chat).cloned(),
    }
}

fn route_details(route: &'static Route, settings: &Value) -> RouteState {
    let saved_endpoint = saved(settings, route.id, "endpoint");
    let base = super::route_base(route, saved_endpoint).ok();
    RouteState {
        route: route.id,
        kind: route.kind,
        state: "absent",
        destination: super::destination(route, base.as_deref().or(saved_endpoint).unwrap_or_default()),
        endpoint: base.filter(|_| route.kind != Kind::Builtin),
        models: Vec::new(),
        model: saved(settings, route.id, "model").map(str::to_owned),
    }
}

async fn state(route: &'static Route, settings: &Value) -> RouteState {
    let mut state = route_details(route, settings);
    let base = &state.endpoint;
    state.state = match route.kind {
        Kind::Builtin => chrome_ai_state(false).await,
        Kind::Local if base.is_some() => {
            match models(route, base.as_deref().unwrap_or_default(), None, PROBE_MS).await {
                Ok(found) => {
                    state.models = found;
                    "ready"
                }
                Err(_) => "absent",
            }
        }
        Kind::Local => "absent",
        Kind::Key if base.is_none() => "needs-key",
        Kind::Key if route.id == "chat" || keys::has(route.id).await => "ready",
        Kind::Key => "needs-key",
    };
    if state.model.is_none() && route.kind == Kind::Local {
        state.model = default_model(route, &state.models);
    }
    state
}

/// Every route's state. Chrome's built-in AI, listed when `chrome` asks for it, can take seconds
/// to answer, or never answer: the wait is short unless it is preferred or nothing else is ready.
/// A panel with a ready preferred route can start from a partial list. The same probes
/// finish the list without contacting any server twice.
async fn detect(chrome: bool, early: Option<(u32, u64)>) -> Value {
    let settings = Rc::new(settings().await);
    let probe = |route: &'static Route| {
        let settings = settings.clone();
        wasm_bindgen_futures::future_to_promise(async move {
            Ok(to_js(&serde_json::to_value(state(route, &settings).await).unwrap_or(Value::Null)))
        })
    };
    let builtin = js_sys::Array::new();
    let others = js_sys::Array::new();
    for route in ROUTES.iter().filter(|route| route.protocol.answers()) {
        if route.kind != Kind::Builtin {
            others.push(&probe(route));
        } else if chrome {
            builtin.push(&probe(route));
        }
    }
    let found = |all: Result<JsValue, JsValue>| match all.map(|value| from_js(&value)) {
        Ok(Value::Array(routes)) => routes,
        _ => Vec::new(),
    };
    let preferred = &settings["preferred"];
    if let Some((connection, id)) = early
        && let Some(route) = preferred["route"].as_str().and_then(super::route)
        && route.kind != Kind::Local
    {
        let grace = timer(GRACE_MS);
        let first = builtin.iter().chain(others.iter())
            .map(|probe| js_sys::Promise::race(&js_sys::Array::of2(&probe, &grace)))
            .collect::<js_sys::Array>();
        let mut routes = found(JsFuture::from(js_sys::Promise::all(&first)).await);
        if routes.iter().all(|r| !r.is_null()) {
            return json!({"routes": routes, "preferred": preferred});
        }
        routes.retain(|r| !r.is_null());
        if routes.iter().any(|r| r["route"] == route.id && r["state"] == "ready") {
            send(connection, json!({"id":id,"ok":true,"partial":true,"routes":routes,"preferred":preferred}));
        }
    }
    let others = found(JsFuture::from(js_sys::Promise::all(&others)).await);
    let mut routes = Vec::new();
    if chrome {
        let builtin = js_sys::Promise::all(&builtin);
        let wait = preferred["route"] == "chrome-ai" || !others.iter().any(|route| route["state"] == "ready");
        let builtin = match wait {
            true => builtin,
            false => js_sys::Promise::race(&js_sys::Array::of2(&builtin, &timer(GRACE_MS))),
        };
        routes = found(JsFuture::from(builtin).await);
    }
    routes.extend(others);
    json!({"routes": routes, "preferred": preferred})
}

fn change_choice() -> u64 {
    let next = CHOICE.get().wrapping_add(1);
    CHOICE.set(next);
    next
}

fn check_choice(choice: u64) -> Result<(), Error> {
    if CHOICE.get() == choice { Ok(()) } else { Err("The selected model changed.".into()) }
}

async fn connect(
    id: &str,
    key: Option<String>,
    endpoint: Option<String>,
    model: Option<String>,
    select: bool,
) -> Result<RouteState, Error> {
    let route = super::route(id).ok_or("Unknown route.")?;
    let choice = change_choice();
    let mut settings = settings().await;
    let base = super::route_base(
        route,
        endpoint.as_deref().or_else(|| saved(&settings, route.id, "endpoint")),
    )?;
    let key = key
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty());
    if route.kind == Kind::Key && route.id != "chat" && key.is_none() {
        return Err("Paste your API key.".into());
    }
    if key
        .as_deref()
        .is_some_and(|key| key.len() > 4096 || !key.bytes().all(|b| b.is_ascii_graphic()))
    {
        return Err("That key has characters a key cannot have.".into());
    }
    let listed = match route.kind {
        Kind::Builtin if chrome_ai_state(false).await != "ready" => {
            return Err(CHROME_NOT_READY.into());
        }
        Kind::Builtin => Vec::new(),
        _ => match models(route, &base, key.as_deref(), CONNECT_MS).await {
            Ok(found) => found,
            Err(401 | 403) => return Err("The service did not accept this key.".into()),
            Err(_) if route.kind == Kind::Local => {
                return Err("Nothing answered at that address. Is the server running?".into());
            }
            Err(_) if route.id == "chat" && model.is_some() => Vec::new(),
            Err(_) => return Err("The service could not be reached.".into()),
        },
    };
    let model = model.or_else(|| default_model(route, &listed));
    if select && model.is_none() {
        return Err("The service listed no chat models.".into());
    }
    check_choice(choice)?;
    if let Some(key) = &key {
        keys::save(route.id, key).await?;
        check_choice(choice)?;
    }
    let custom = route.id == "chat" || route.kind == Kind::Local;
    let entry = json!({"endpoint": custom.then_some(&base), "model": model});
    settings["routes"][route.id] = entry;
    if select || settings["preferred"].is_null() || settings["preferred"]["route"] == route.id {
        settings["preferred"] = json!({"route": route.id, "model": model});
    }
    // The connection check already supplied the result, including local model names.
    let mut state = route_details(route, &settings);
    write(SETTINGS, settings).await?;
    state.state = "ready";
    state.models = listed;
    Ok(state)
}

async fn forget(id: &str) -> Result<(), Error> {
    let route = super::route(id).ok_or("Unknown route.")?;
    change_choice();
    keys::forget(route.id).await?;
    let mut settings = settings().await;
    if let Some(routes) = settings["routes"].as_object_mut() {
        routes.remove(route.id);
    }
    if settings["preferred"]["route"] == route.id {
        settings["preferred"] = Value::Null;
    }
    write(SETTINGS, settings).await
}

async fn prefer(id: &str, model: String) -> Result<(), Error> {
    let route = super::route(id).ok_or("Unknown route.")?;
    if model.len() > 128 || !model.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("That model name is not valid.".into());
    }
    let choice = change_choice();
    if route.kind == Kind::Builtin && chrome_ai_state(false).await != "ready" {
        return Err(CHROME_NOT_READY.into());
    }
    let mut settings = settings().await;
    check_choice(choice)?;
    settings["routes"][route.id]["model"] = json!(model);
    settings["preferred"] = json!({"route": route.id, "model": model});
    write(SETTINGS, settings).await
}

/// The first route that is ready without a key, and its model, for a reader who chose none.
async fn first_ready() -> Option<(&'static Route, Option<String>)> {
    let found = detect(true, None).await;
    found["routes"].as_array()?.iter().filter(|state| state["state"] == "ready").find_map(|state| {
        let route = super::route(state["route"].as_str()?).filter(|route| route.kind != Kind::Key)?;
        Some((route, state["model"].as_str().map(str::to_owned)))
    })
}

/// The error when no route is chosen and none is ready: nothing can write an answer.
pub(super) const NO_ROUTE: &str = "Set up where metldr's AI runs first.";

async fn target(id: Option<&str>, model: Option<String>) -> Result<Target, Error> {
    let settings = settings().await;
    let (route, listed) = match id.or_else(|| settings["preferred"]["route"].as_str()) {
        Some(id) => (super::route(id).ok_or("Unknown route.")?, None),
        None => first_ready().await.ok_or(NO_ROUTE)?,
    };
    let base = super::route_base(route, saved(&settings, route.id, "endpoint"))?;
    let model = model
        .or(listed)
        .or_else(|| saved(&settings, route.id, "model").map(str::to_owned))
        .or_else(|| {
            (settings["preferred"]["route"] == route.id)
                .then(|| settings["preferred"]["model"].as_str().map(str::to_owned))
                .flatten()
        });
    let model = match (route.kind, model) {
        (Kind::Builtin, _) => String::new(),
        (_, Some(model)) => model,
        // A local server that was found but never set up answers with the model detect showed.
        (Kind::Local, None) => {
            let listed = models(route, &base, None, CONNECT_MS)
                .await
                .map_err(|_| "Nothing answered at that address. Is the server running?")?;
            default_model(route, &listed).ok_or("This server has no models yet.")?
        }
        (Kind::Key, None) => return Err("Choose a model first.".into()),
    };
    let key = match route.kind {
        Kind::Key => keys::load(route.id).await?,
        _ => None,
    };
    if route.kind == Kind::Key && route.id != "chat" && key.is_none() {
        return Err("Add your API key for this service first.".into());
    }
    Ok(Target {
        route,
        base,
        model,
        key,
    })
}

/// Streams one reply, calling `emit` with each piece of text; returns the full text and usage.
/// A JSON `schema` constrains Chrome's model directly and is stated in the instructions for
/// every other route.
async fn reply(
    target: Target,
    system: &str,
    messages: &[Message],
    schema: Option<&Value>,
    cancel: &StreamCancel,
    emit: &mut dyn FnMut(&str),
) -> Result<(String, Option<Usage>), Error> {
    // A trimmed history can open with a reply; providers such as Anthropic refuse that.
    let messages = &messages[messages
        .iter()
        .position(|m| m.role == Role::User)
        .unwrap_or(0)..];
    cancel.check()?;
    if target.route.protocol == Protocol::ChromeAi {
        let text = chrome_ai(system, messages, schema, cancel, emit).await?;
        return Ok((text, None));
    }
    let stop = &cancel.stopped;
    let stated;
    let system = match schema {
        Some(schema) => {
            stated = format!(
                "{system}\n\nRespond with only JSON that matches this JSON schema:\n{schema}"
            );
            stated.as_str()
        }
        _ => system,
    };
    let supported = if messages.iter().any(|m| !m.pictures.is_empty()) {
        pictures::supported(&target, stop).await
    } else {
        None
    };
    let pictures = super::send_pictures(messages, supported, &target.model)?;
    if stop.load(Ordering::Acquire) {
        return Err("stopped".into());
    }
    let mut turns: Vec<Turn<'_>> = messages
        .iter()
        .map(|m| Turn {
            assistant: m.role == Role::Assistant,
            text: &m.content,
            pictures: if pictures { &m.pictures } else { &[] },
            shared: 0,
        })
        .collect();
    // The page opens the conversation; what follows it is saved with the latest message.
    if let Some(first) = turns.first_mut() {
        first.shared = crate::page::shared(first.text);
    }
    let mut text = String::new();
    let mut on_event = |event: TextEvent| -> metldr_sse::Result<()> {
        match event {
            TextEvent::Delta(delta) => {
                if stop.load(Ordering::Acquire) {
                    return Err("stopped".into());
                }
                text.push_str(&delta);
                emit(&delta);
            }
            TextEvent::Final(_) => {}
        }
        Ok(())
    };
    let Target {
        route,
        base,
        model,
        key,
    } = target;
    let url = format!("{base}{}", route.stream);
    let usage = match route.protocol {
        Protocol::SystemOne => return Err("A decision route cannot answer.".into()),
        Protocol::ChromeAi => unreachable!("handled before preparing network turns"),
        Protocol::ChatCompletions => {
            provider_reply::<Chat>(&url, &model, key, system, &turns, stop, &mut on_event).await
        }
        Protocol::Messages => {
            provider_reply::<Messages>(&url, &model, key, system, &turns, stop, &mut on_event).await
        }
        Protocol::Responses => {
            provider_reply::<Responses>(&url, &model, key, system, &turns, stop, &mut on_event).await
        }
        Protocol::GoogleInteractions => {
            provider_reply::<Interactions>(&url, &model, key, system, &turns, stop, &mut on_event).await
        }
    }?;
    cancel.check()?;
    drop(on_event);
    // Every count, cached and written prompt tokens too, so the stats can price the answer.
    Ok((text, Some(usage)))
}

/// Streams the provider's reply to `turns`.
async fn provider_reply<W: Wire>(
    url: &str,
    model: &str,
    key: Option<String>,
    system: &str,
    turns: &[Turn<'_>],
    stop: &AtomicBool,
    emit: &mut impl FnMut(TextEvent) -> metldr_sse::Result<()>,
) -> Result<Usage, Error> {
    let client = metldr_sse::Client::<W>::new(url, model, key.as_deref(), None, None);
    let client = client.map_err(|e| e.to_string())?;
    client.turns(system, turns, stop, emit).await.map_err(|e| {
        let message = e.to_string();
        if key.as_ref().is_some_and(|key| message.contains(key)) {
            "The service refused the request.".into()
        } else {
            message
        }
    })
}

const CHROME_NOT_READY: &str = "Chrome's built-in AI is not ready. Check the model in setup.";

/// Only the explicit download action may ask Chrome to install a model.
async fn chrome_ai(
    system: &str,
    messages: &[Message],
    schema: Option<&Value>,
    cancel: &StreamCancel,
    emit: &mut dyn FnMut(&str),
) -> Result<String, Error> {
    let model = chrome::language_model().ok_or("Chrome's built-in AI is not available in this browser.")?;
    let (last, earlier) = messages.split_last().ok_or("Nothing to answer.")?;
    let signal = cancel.signal()?;
    let mut pictures = messages.iter().any(|m| !m.pictures.is_empty());
    let mut options = chrome::options(pictures);
    let state = availability(&model, &options, Some(&signal)).await;
    if state != "ready" {
        cancel.check()?;
        // A text question can follow a picture from an earlier model.
        if !pictures || (!last.pictures.is_empty() && state != "absent") {
            return Err(CHROME_NOT_READY.into());
        }
        pictures = super::send_pictures(messages, Some(false), "Chrome built-in AI")?;
        options = chrome::options(pictures);
        if availability(&model, &options, Some(&signal)).await != "ready" {
            return Err(CHROME_NOT_READY.into());
        }
    }
    cancel.check()?;
    js_sys::Reflect::set(&options, &"signal".into(), &signal).map_err(err)?;
    let prompts = js_sys::Array::of1(&to_js(&json!({"role":"system","content":system})));
    for message in earlier {
        prompts.push(&pictures::prompt(message, pictures)?);
    }
    js_sys::Reflect::set(&options, &"initialPrompts".into(), &prompts).map_err(err)?;
    let input = if last.pictures.is_empty() {
        JsValue::from_str(&last.content)
    } else {
        js_sys::Array::of1(&pictures::prompt(last, pictures)?).into()
    };
    let create: js_sys::Function = get(&model, "create").unchecked_into();
    let session = JsFuture::from(
        create
            .call1(&model, &options)
            .map_err(err)?
            .unchecked_into::<js_sys::Promise>(),
    )
    .await
    .map_err(|_| "Chrome's built-in AI could not start.")?;
    let result = async {
        cancel.check()?;
        let stream: js_sys::Function = get(&session, "promptStreaming").unchecked_into();
        let options =
            to_js(&schema.map_or(json!({}), |schema| json!({"responseConstraint": schema})));
        js_sys::Reflect::set(&options, &"signal".into(), &signal).map_err(err)?;
        let readable: web_sys::ReadableStream = stream
            .call2(&session, &input, &options)
            .map_err(err)?
            .unchecked_into();
        let reader: web_sys::ReadableStreamDefaultReader = readable.get_reader().unchecked_into();
        let mut text = String::new();
        loop {
            let read = JsFuture::from(reader.read())
                .await
                .map_err(|_| "Chrome's built-in AI stopped answering.")?;
            cancel.check()?;
            if get(&read, "done").is_truthy() {
                return Ok(text);
            }
            if let Some(piece) = get(&read, "value").as_string() {
                text.push_str(&piece);
                emit(&piece);
            }
        }
    }
    .await;
    if let Ok(destroy) = get(&session, "destroy").dyn_into::<js_sys::Function>() {
        let _ = destroy.call0(&session);
    }
    result
}

// ---------- the port ----------

#[derive(Default)]
struct StreamCancel {
    stopped: AtomicBool,
    abort: std::cell::OnceCell<web_sys::AbortController>,
}

impl StreamCancel {
    fn signal(&self) -> Result<web_sys::AbortSignal, Error> {
        self.check()?;
        if let Some(controller) = self.abort.get() {
            return Ok(controller.signal());
        }
        let controller = web_sys::AbortController::new().map_err(err)?;
        let signal = controller.signal();
        let _ = self.abort.set(controller);
        Ok(signal)
    }

    async fn consented(&self) -> bool {
        !self.is_stopped() && background::consented().await && !self.is_stopped()
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(abort) = self.abort.get() {
            abort.abort();
        }
    }

    fn check(&self) -> Result<(), Error> {
        if self.is_stopped() { Err("stopped".into()) } else { Ok(()) }
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

struct Connection {
    port: Port,
    query: Option<bigquery::Pending>,
    transcription: Option<web_sys::AbortController>,
    streams: HashMap<u64, Rc<StreamCancel>>,
    _listeners: Vec<Closure<dyn FnMut(JsValue)>>,
}

thread_local! {
    // Background work shares one stop signal until withdrawal. A later acceptance
    // can start new work but cannot revive an earlier request or its queued writes.
    static CONTENT: RefCell<Rc<StreamCancel>> = RefCell::default();
    static CONNECTIONS: RefCell<HashMap<u32, Connection>> = RefCell::new(HashMap::new());
    // A slow Chrome readiness check cannot overwrite a later selection.
    static CHOICE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

pub fn withdraw_consent() {
    change_choice();
    CONTENT.take().stop();
    stats::clear_undo();
    search_store::reset();
    let streams: Vec<_> = CONNECTIONS.with_borrow_mut(|all| {
        for c in all.values_mut() { c.query = None; }
        all.values().flat_map(|c| c.streams.values().cloned()).collect()
    });
    for stream in streams { stream.stop(); }
    dictionary::stop_downloads(None);
}

fn register_stream(connection: u32, id: u64) -> Option<Rc<StreamCancel>> {
    CONNECTIONS.with_borrow_mut(|all| {
        let streams = &mut all.get_mut(&connection)?.streams;
        let std::collections::hash_map::Entry::Vacant(entry) = streams.entry(id) else {
            return None;
        };
        let cancel = Rc::new(StreamCancel::default());
        entry.insert(cancel.clone());
        Some(cancel)
    })
}

fn send(connection: u32, message: Value) {
    CONNECTIONS.with_borrow(|all| {
        if let Some(c) = all.get(&connection) {
            let _ = c.port.post_message(&to_js(&message));
        }
    });
}

/// Serves one `metldr-gateway` port until it disconnects; its streams stop with it. `early`
/// holds the messages that arrived while this module loaded, in order.
#[wasm_bindgen]
pub fn gateway_accept(port: Port, early: js_sys::Array) {
    let connection = NEXT.with(|next| {
        let id = next.get();
        next.set(id.wrapping_add(1));
        id
    });
    let on_message = Closure::<dyn FnMut(JsValue)>::new(move |message: JsValue| {
        handle(connection, from_js(&message))
    });
    let on_disconnect = Closure::<dyn FnMut(JsValue)>::new(move |_| {
        if let Some(gone) = CONNECTIONS.with_borrow_mut(|all| all.remove(&connection)) {
            if let Some(upload) = gone.transcription { upload.abort(); }
            for cancel in gone.streams.values() {
                cancel.stop();
            }
        }
    });
    port.on_message()
        .add_listener(on_message.as_ref().unchecked_ref());
    port.on_disconnect()
        .add_listener(on_disconnect.as_ref().unchecked_ref());
    let state = Connection {
        port,
        streams: HashMap::new(),
        query: None,
        transcription: None,
        _listeners: vec![on_message, on_disconnect],
    };
    CONNECTIONS.with_borrow_mut(|all| all.insert(connection, state));
    for message in early.iter() {
        handle(connection, from_js(&message));
    }
}

fn handle(connection: u32, message: Value) {
    let id = message["id"].as_u64().unwrap_or(0);
    if message["op"] == "bqpreview" { bigquery::discard(connection, None); }
    let Ok(request) = serde_json::from_value::<Request>(message) else {
        return send(
            connection,
            json!({"id": id, "ok": false, "error": "That gateway request is not valid."}),
        );
    };
    let id = request.id();
    if matches!(request, Request::BqPreview { .. } | Request::BqRun { .. }) {
        return bigquery::start(connection, request);
    }
    if let Request::Stop { .. } = request {
        bigquery::discard(connection, Some(id));
        let cancel = CONNECTIONS.with_borrow(|all| all.get(&connection)?.streams.get(&id).cloned());
        if let Some(cancel) = cancel {
            cancel.stop();
        }
        return;
    }
    if let Request::Stream { route, model, system, messages, chat, .. } = request {
        // The next buffered message can be Stop, before the first poll of this stream.
        if let Some(cancel) = register_stream(connection, id) {
            spawn_local(stream(connection, id, cancel, route, model, system, messages, chat));
        }
        return;
    }
    let consent = CONTENT.with_borrow(Rc::clone);
    spawn_local(async move {
        let answer = match request {
            Request::Detect { chrome, quick, .. } => Ok(detect(chrome, quick.then_some((connection, id))).await),
            Request::Pictures { route, model, .. } => match target(Some(&route), model).await {
                Ok(target) => Ok(json!({"supported":pictures::supported(&target, &AtomicBool::new(false)).await})),
                Err(error) => Err(error),
            },
            Request::Dictation { .. } => Ok(dictation::offer().await),
            Request::Transcribe { route, endpoint, model, language, audio, .. } => {
                dictation::transcribe(connection, route, endpoint, model, language, audio, &consent).await
            }
            Request::Connect {
                route,
                key,
                endpoint,
                model,
                ..
            } => connect(&route, key, endpoint, model, false)
                .await
                .map(|state| json!({"route": state})),
            Request::Forget { route, .. } => forget(&route).await.map(|()| json!({})),
            Request::Prefer { route, model, .. } => prefer(&route, model).await.map(|()| json!({})),
            Request::Test { route, model, .. } => test(&route, model).await,
            Request::Stream { .. } | Request::Stop { .. } | Request::BqPreview { .. } | Request::BqRun { .. } => return,
        };
        respond(connection, id, answer);
    });
}

fn respond(connection: u32, id: u64, answer: Result<Value, Error>) {
    let mut reply = answer.unwrap_or_else(|error| json!({"ok": false, "error": error}));
    reply["id"] = json!(id);
    if reply.get("ok").is_none() { reply["ok"] = json!(true); }
    send(connection, reply);
}

async fn test(route: &str, model: Option<String>) -> Result<Value, Error> {
    let target = target(Some(route), model).await?;
    let model = target.model.clone();
    let remote = target.remote();
    let started = js_sys::Date::now();
    let ask = [Message {
        pictures: Vec::new(),
        role: Role::User,
        content: "Reply with the single word OK.".into(),
    }];
    let (_, usage) = reply(
        target,
        "You answer in one word.",
        &ask,
        None,
        &StreamCancel::default(),
        &mut |_| {},
    )
    .await?;
    let ms = (js_sys::Date::now() - started).round();
    stats::record_usage(usage, model.clone(), remote);
    Ok(json!({"ms": ms, "model": model}))
}

async fn stream(
    connection: u32,
    id: u64,
    stop: Rc<StreamCancel>,
    route: Option<String>,
    model: Option<String>,
    system: String,
    messages: Vec<Message>,
    chat: Option<String>,
) {
    // Deltas that arrive together (one network read can hold hundreds) leave as one message,
    // flushed in a microtask, so a fast local model does not cost one port message per token.
    let pending = Rc::new(RefCell::new(String::new()));
    let flush = {
        let pending = pending.clone();
        let stop = stop.clone();
        move || {
            let text = std::mem::take(&mut *pending.borrow_mut());
            if !text.is_empty() && !stop.is_stopped() {
                send(connection, json!({"id": id, "type": "delta", "text": text}));
            }
        }
    };
    let started = js_sys::Date::now();
    let mut used = String::new();
    let mut remote = false;
    let result = async {
        stop.check()?;
        let system = crate::page::with_notes(&system, &notes().await?);
        stop.check()?;
        super::check_conversation(&system, &messages).map_err(str::to_owned)?;
        let target = target(route.as_deref(), model).await?;
        used.clone_from(&target.model);
        remote = target.remote();
        reply(target, &system, &messages, None, &stop, &mut |delta| {
            let first = pending.borrow().is_empty();
            pending.borrow_mut().push_str(delta);
            if first {
                let flush = flush.clone();
                spawn_local(async move { flush() });
            }
        })
        .await
    }
    .await;
    flush();
    CONNECTIONS.with_borrow_mut(|all| all.get_mut(&connection).map(|c| c.streams.remove(&id)));
    if stop.is_stopped() {
        return send(connection, json!({"id": id, "type": "error", "message": "stopped"}));
    }
    let end = match result {
        Ok((text, usage)) => {
            // Recording the answer must not delay delivery.
            let ms = js_sys::Date::now() - started;
            let done = json!({"id": id, "type": "done", "text": text, "usage": usage});
            spawn_local(async move { stats::record_chat(usage.unwrap_or_default(), ms, &used, Some(remote), chat.as_deref()).await });
            done
        }
        Err(message) => json!({"id": id, "type": "error", "message": message}),
    };
    send(connection, end);
}

// ---------- calls from the service worker's own page tools ----------

fn js_error(message: impl AsRef<str>) -> JsValue {
    js_sys::Error::new(message.as_ref()).into()
}

/// Longest content Chrome's own Summarizer is given.
const CHROME_SUMMARY_MAX: usize = 12_000;

/// A summary of the page `content` on the preferred route, and the model that wrote it. One
/// request, whatever the page's length: a long page goes as its outline and central sections.
async fn summarized(content: &str, title: &str, url: &str, stop: &StreamCancel) -> Result<(String, String, crate::stats::Meter), Error> {
    let target = target(None, None).await?;
    let notes = notes().await?;
    stop.check()?;
    let model = target.model.clone();
    let remote = target.remote();
    // Chrome's summarizer takes no instructions, so notes need the prompt.
    if target.route.protocol == Protocol::ChromeAi
        && notes.is_empty()
        && content.len() <= CHROME_SUMMARY_MAX
        && let Some(text) = chrome_summary(content, metldr_retrieval::source_label(title, url), stop).await
    {
        let meter = stats::meter(Usage::default(), &model, Some(remote));
        return Ok((text, model, meter));
    }
    let page = crate::page::Sections::new(content.to_owned());
    let system = crate::page::with_notes(crate::page::ANSWER, &notes);
    let (text, usage) = ask(target, &system, page.summary_request(title, url), stop).await?;
    let meter = stats::meter(usage.unwrap_or_default(), &model, Some(remote));
    Ok((text, model, meter))
}

async fn ask(target: Target, system: &str, input: String, stop: &StreamCancel) -> Result<(String, Option<Usage>), Error> {
    let messages = [Message {
        pictures: Vec::new(),
        role: Role::User,
        content: input,
    }];
    super::check_conversation(system, &messages).map_err(str::to_owned)?;
    reply(target, system, &messages, None, stop, &mut |_| {}).await
}

/// Chrome's Summarizer, when this browser offers it; `None` lets the prompt path answer.
async fn chrome_summary(content: &str, title: &str, stop: &StreamCancel) -> Option<String> {
    let summarizer = Some(get(&js_sys::global(), "Summarizer")).filter(JsValue::is_function)?;
    let options = to_js(
        &json!({"type": "key-points", "length": "medium", "format": "markdown", "outputLanguage": "en"}),
    );
    let signal = stop.signal().ok()?;
    js_sys::Reflect::set(&options, &"signal".into(), &signal).ok()?;
    if availability(&summarizer, &options, Some(&signal)).await != "ready" || stop.is_stopped() {
        return None;
    }
    let create: js_sys::Function = get(&summarizer, "create").dyn_into().ok()?;
    let session = JsFuture::from(
        create
            .call1(&summarizer, &options)
            .ok()?
            .dyn_into::<js_sys::Promise>()
            .ok()?,
    )
    .await
    .ok()?;
    let text = async {
        stop.check().ok()?;
        let summarize: js_sys::Function = get(&session, "summarize").dyn_into().ok()?;
        let context = to_js(&json!({"context": format!("This article is titled \"{title}\"")}));
        js_sys::Reflect::set(&context, &"signal".into(), &signal).ok()?;
        let done = summarize
            .call2(&session, &content.into(), &context)
            .ok()?;
        JsFuture::from(done.dyn_into::<js_sys::Promise>().ok()?)
            .await
            .ok()
            .and_then(|v| v.as_string())
    }.await;
    if let Ok(destroy) = get(&session, "destroy").dyn_into::<js_sys::Function>() {
        let _ = destroy.call0(&session);
    }
    text
}

/// The language of `text`: the compact py3langid model when it is loaded, else Chrome's built-in
/// detector. No model call: detection costs no tokens and waits on no network.
async fn detect_language(text: String) -> Result<String, JsValue> {
    if let Some(found) = language::identify(&text) {
        return Ok(found);
    }
    chrome_language(&text).await.ok_or_else(|| js_error("The language could not be told."))
}

/// Chrome's own detector, only when its model is already on the device: creating it while the
/// model downloads waits for the download, which a lookup must not.
async fn chrome_language(text: &str) -> Option<String> {
    let detector = Some(get(&js_sys::global(), "LanguageDetector")).filter(JsValue::is_function)?;
    let availability: js_sys::Function = get(&detector, "availability").dyn_into().ok()?;
    let ready = availability.call0(&detector).ok()?.dyn_into::<js_sys::Promise>().ok()?;
    if JsFuture::from(ready).await.ok()?.as_string().as_deref() != Some("available") {
        return None;
    }
    let create: js_sys::Function = get(&detector, "create").dyn_into().ok()?;
    let session = JsFuture::from(
        create
            .call0(&detector)
            .ok()?
            .dyn_into::<js_sys::Promise>()
            .ok()?,
    )
    .await
    .ok()?;
    let detect: js_sys::Function = get(&session, "detect").dyn_into().ok()?;
    let found = detect
        .call1(&session, &text.into())
        .ok()?
        .dyn_into::<js_sys::Promise>()
        .ok()?;
    let found = JsFuture::from(found).await.ok();
    if let Ok(destroy) = get(&session, "destroy").dyn_into::<js_sys::Function>() {
        let _ = destroy.call0(&session);
    }
    let top = js_sys::Reflect::get(&found?, &0.into()).ok()?;
    get(&top, "detectedLanguage").as_string()
}
