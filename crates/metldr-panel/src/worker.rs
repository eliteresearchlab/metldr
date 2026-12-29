//! The service worker's relay between the chat page and the companion.
use std::{cell::{Cell, RefCell}, collections::BTreeSet, rc::Rc};

use js_sys::Object;
use serde_json::{Value, json};
use wasm_bindgen::{closure::Closure, prelude::*};

use crate::{
    MAX_FRAME, PANEL_PORT, WIRE_VERSION, browser_background, call, chrome_api, err, get,
    js_message, listen, model::RunId, object, string_property,
};

mod profile;
mod readiness;
mod schedules;

async fn normal_windows() -> Result<js_sys::Array, JsValue> {
    let normal = js_sys::JSON::parse(r#"{"windowTypes":["normal"]}"#)?;
    let windows = crate::await_call(&chrome_api("windows")?, "getAll", &[normal]).await?;
    windows.dyn_into()
}

#[wasm_bindgen]
pub async fn ensure_welcome_tab() -> Result<bool, JsValue> {
    let mut target = None;
    for window in normal_windows().await?.iter() {
        if get(&window, "incognito")?.as_bool() != Some(false) { continue; }
        let focused = get(&window, "focused")?.is_truthy();
        if focused || target.is_none() { target = Some(window); }
        if focused { break; }
    }
    let Some(target) = target else { return Ok(false) };
    let id = get(&target, "id")?;
    if id.as_f64().is_none() { return Ok(false); }

    let tabs = chrome_api("tabs")?;
    let url = call(&chrome_api("runtime")?, "getURL", &["welcome.html".into()])?;
    let options: JsValue = Object::new().into();
    js_sys::Reflect::set(&options, &"url".into(), &url)?;
    let matches = crate::await_call(&tabs, "query", std::slice::from_ref(&options)).await?;
    if matches.dyn_into::<js_sys::Array>()?.length() == 0 {
        js_sys::Reflect::set(&options, &"windowId".into(), &id)?;
        crate::await_call(&tabs, "create", &[options]).await?;
    }
    Ok(true)
}

// Pages open before installation need the same isolated script as a new page.
// Keep the complete URLs in the browser, including file paths and query strings.
#[wasm_bindgen]
pub async fn inject_open_tabs(tabs: js_sys::Array) -> Result<(), JsValue> {
    let url = get(&js_sys::global(), "URL")?.dyn_into::<js_sys::Function>()?;
    let mut files = None;
    for tab in tabs.iter() {
        let Some(id) = get(&tab, "id")?.as_f64() else { continue };
        if !(0.0..=i32::MAX as f64).contains(&id) || id.fract() != 0.0 { continue; }
        let address = get(&tab, "url")?;
        let Ok(parsed) = js_sys::Reflect::construct(&url, &js_sys::Array::of1(&address)) else { continue };
        let parsed = parsed.unchecked_into::<web_sys::Url>();
        if crate::site::protected(&parsed) { continue; }
        let script = match parsed.protocol().as_str() {
            "https:" if parsed.hostname() == "mail.google.com" => "gmail.js",
            "https:" | "http:" => "content.js",
            "file:" => {
                if files.is_none() {
                    files = Some(crate::await_call(&chrome_api("extension")?, "isAllowedFileSchemeAccess", &[])
                        .await.is_ok_and(|v| v == true));
                }
                if files != Some(true) { continue; }
                "content.js"
            }
            _ => continue,
        };
        // A tab can close, navigate or deny injection independently of the others.
        wasm_bindgen_futures::spawn_local(async move {
            let _ = inject_document(id as i32, address, script).await;
        });
    }
    Ok(())
}

async fn inject_document(tab: i32, address: JsValue, script: &str) -> Result<(), JsValue> {
    let target = object(&[("tabId", tab.into()), ("frameId", 0.into())])?;
    let frame = crate::await_call(&chrome_api("webNavigation")?, "getFrame", &[target]).await?;
    if get(&frame, "url")? != address || get(&frame, "errorOccurred")? != false
        || get(&frame, "documentLifecycle")? != "active" {
        return Ok(());
    }
    // Pin the document. A navigation after getFrame must never put Gmail's script on a different site.
    let document = get(&frame, "documentId")?;
    if !document.is_string() || !document.is_truthy() { return Ok(()); }
    let documents = js_sys::Array::of1(&document);
    let target = object(&[("tabId", tab.into()), ("documentIds", documents.into())])?;
    let files = js_sys::Array::of1(&script.into());
    let request = object(&[("target", target), ("files", files.into())])?;
    crate::await_call(&chrome_api("scripting")?, "executeScript", &[request]).await?;
    Ok(())
}

const HOST: &str = "io.metldr.first_flow";

thread_local! {
    static BACKGROUND: RefCell<Background> = RefCell::new(Background::default());
}

struct Panel {
    port: JsValue,
    disconnected: Cell<Option<u8>>,
}

impl Panel {
    fn disconnect(&self, version: u8) {
        self.disconnected.set(Some(version));
        let frame = json!({"v":version,"request":null,"kind":"disconnected"});
        if let Ok(value) = js_sys::JSON::parse(&frame.to_string()) {
            let _ = call(&self.port, "postMessage", &[value]);
        }
    }
}

#[derive(Default)]
struct Background {
    native: Option<JsValue>,
    readiness: readiness::Gate,
    panels: Vec<Rc<Panel>>,
    watches: Vec<PanelWatch>,
    next_cleanup: u64,
    stop_requests: BTreeSet<String>,
    stop_badge_epoch: u64,
    loan: Loan,
}

/// How long a loan of a tab outlives the last side panel, so a reload or a reconnect keeps it.
const LOAN_GRACE_MS: i32 = 5_000;

/// Whether a tab may be lent to a desktop app. A lent tab needs a side panel that shows it.
#[derive(Default)]
struct Loan {
    lent: bool,
    /// Counts the panels that closed, so only the wait of the last one ends the loan.
    closed: u64,
}

impl Loan {
    /// A panel closed: the wait to begin when it was the last one.
    fn close(&mut self, panels: usize) -> Option<u64> {
        self.closed += 1;
        (self.lent && panels == 0).then_some(self.closed)
    }

    /// Whether the loan ends now that the wait `since` is over.
    fn end(&mut self, since: u64, panels: usize) -> bool {
        let over = self.lent && panels == 0 && self.closed == since;
        self.lent &= !over;
        over
    }
}

#[wasm_bindgen]
pub fn stop_all_runs() {
    schedules::stop(None);
    if let Err(error) = request_stop_all() {
        stop_report(
            &format!("Stop could not reach the companion: {}", js_message(&error)),
            "ERR",
        );
    }
}

fn request_stop_all() -> Result<(), JsValue> {
    if BACKGROUND.with(|state| state.borrow().native.is_none()) {
        connect_native()?;
    }
    let request = next_cleanup_request().ok_or_else(|| err("Stop request identity exhausted."))?;
    let frame = js_sys::JSON::parse(
        &json!({"v":WIRE_VERSION,"request":request,"command":{"op":"stop_all"}}).to_string(),
    )?;
    let (native, ready) = BACKGROUND
        .with(|state| {
            let mut state = state.borrow_mut();
            let native = state.native.clone().ok_or(())?;
            let ready = state.readiness.queue(frame.clone())?;
            state.stop_requests.insert(request.clone());
            Ok::<_, ()>((native, ready))
        })
        .map_err(|_| err("Companion request queue is unavailable."))?;
    if ready && let Err(error) = call(&native, "postMessage", &[frame]) {
        BACKGROUND.with(|state| {
            state.borrow_mut().stop_requests.remove(&request);
        });
        return Err(error);
    }
    stop_report("Sending stop request.", "...");
    let timeout = Closure::once_into_js(move || {
        if BACKGROUND.with(|state| state.borrow_mut().stop_requests.remove(&request)) {
            stop_report("Stop delivery was not confirmed.", "ERR");
        }
    });
    call(&js_sys::global(), "setTimeout", &[timeout, 6000.into()])?;
    Ok(())
}

fn stop_report(message: &str, badge: &str) {
    let epoch = BACKGROUND.with(|state| {
        let mut state = state.borrow_mut();
        state.stop_badge_epoch = state.stop_badge_epoch.wrapping_add(1);
        state.stop_badge_epoch
    });
    if let Ok(action) = chrome_api("action") {
        let _ = call(
            &action,
            "setBadgeText",
            &[js_sys::JSON::parse(&json!({"text":badge}).to_string()).unwrap_or(JsValue::NULL)],
        );
        let _ = call(
            &action,
            "setTitle",
            &[js_sys::JSON::parse(&json!({"title":message}).to_string()).unwrap_or(JsValue::NULL)],
        );
    }
    forward_panel(
        &json!({"v":WIRE_VERSION,"request":"stop-notice","kind":"stop_notice","message":message}),
    );
    if badge != "..." {
        let timeout = Closure::once_into_js(move || {
            if BACKGROUND.with(|state| state.borrow().stop_badge_epoch == epoch)
                && let Ok(action) = chrome_api("action")
            {
                let _ = call(
                    &action,
                    "setBadgeText",
                    &[js_sys::JSON::parse(r#"{"text":""}"#).unwrap()],
                );
                let _ = call(
                    &action,
                    "setTitle",
                    &[js_sys::JSON::parse(r#"{"title":"Open metldr"}"#).unwrap()],
                );
            }
        });
        let _ = call(&js_sys::global(), "setTimeout", &[timeout, 5000.into()]);
    }
}

struct PanelWatch {
    panel: JsValue,
    request: String,
    scope: metldr_history_pages::Scope,
    run: RunId,
    queued: bool,
}

#[wasm_bindgen]
pub fn accept_panel(port: JsValue) {
    let result = (|| -> Result<(), JsValue> {
        if string_property(&port, "name")? != PANEL_PORT {
            return Ok(());
        }
        let runtime = chrome_api("runtime")?;
        let extension_id = string_property(&runtime, "id")?;
        let origin = format!("chrome-extension://{extension_id}");
        let sender = get(&port, "sender")?;
        if string_property(&sender, "id")? != extension_id
            || string_property(&sender, "origin")? != origin
            || !panel_url_allowed(&origin, &string_property(&sender, "url")?)
        {
            let _ = call(&port, "disconnect", &[]);
            return Ok(());
        }
        if BACKGROUND.with(|state| state.borrow().panels.len() >= 16) {
            let _ = call(&port, "disconnect", &[]);
            return Ok(());
        }
        if BACKGROUND.with(|state| state.borrow().native.is_none()) {
            connect_native()?;
        }
        let panel = Rc::new(Panel { port: port.clone(), disconnected: Cell::new(None) });
        BACKGROUND.with(|state| state.borrow_mut().panels.push(panel.clone()));
        listen(&port, "onMessage", move |message| {
            // A fast rejection can beat this panel's first view. Reconnecting opens a new port.
            if let Some(version) = panel.disconnected.get() {
                return panel.disconnect(version);
            }
            let reply_port = &panel.port;
            let request = get(&message, "request").ok().and_then(|v| v.as_string());
            if let Err(error) = forward_request(reply_port, message)
                && let Some(request) = request {
                    let message: String = js_message(&error).chars().take(64).collect();
                    if let Ok(raw) = serde_json::to_string(
                        &json!({"v":WIRE_VERSION,"request":request,"kind":"error","message":message}),
                    )
                        && let Ok(value) = js_sys::JSON::parse(&raw) {
                            let _ = call(reply_port, "postMessage", &[value]);
                        }
                }
        })?;
        let disconnected_port = port.clone();
        listen(&port, "onDisconnect", move |_| {
            remove_panel(&disconnected_port)
        })?;
        Ok(())
    })();
    if let Err(error) = result {
        web_sys::console::error_1(&error);
    }
}

fn forward_request(panel: &JsValue, message: JsValue) -> Result<(), JsValue> {
    let raw = js_sys::JSON::stringify(&message)?
        .as_string()
        .ok_or_else(|| err("Panel sent a non JSON message."))?;
    if raw.len() > MAX_FRAME {
        return Err(err("Panel request exceeds the 65536 byte frame limit."));
    }
    let parsed = js_sys::JSON::parse(&raw)?;
    let command: Value = serde_json::from_str(&raw).map_err(|_| err("Invalid panel request."))?;
    let watch =
        panel_subscription(&command, "watch").map_err(|_| err("Invalid panel watch request."))?;
    let unwatch = panel_subscription(&command, "unwatch")
        .map_err(|_| err("Invalid panel unwatch request."))?;
    let op = get(&get(&parsed, "command")?, "op")?.as_string();
    if matches!(op.as_deref(), Some("browser_reply" | "browser_event")) {
        return Err(err(
            "Browser transport messages cannot originate in the panel.",
        ));
    }
    if watch.as_ref().is_some_and(|(request, _, _)| {
        BACKGROUND.with(|b| {
            let watches = &b.borrow().watches;
            watches.len() >= 16
                || watch_id_in_use(watches.iter().map(|watch| watch.request.as_str()), request)
        })
    }) {
        return Err(err(
            "Native watch capacity reached or watch ID is already active.",
        ));
    }
    let native = BACKGROUND.with(|b| b.borrow().native.clone())
        .ok_or_else(|| err("Native host is disconnected. Reconnect before starting work."))?;
    let queued = BACKGROUND.with(|b| {
        let mut background = b.borrow_mut();
        if background
            .native
            .as_ref()
            .is_none_or(|current| !Object::is(current, &native))
        {
            return Err(());
        }
        background.readiness.queue(parsed.clone())
    });
    let ready = match queued {
        Ok(ready) => ready,
        Err(()) => {
            return Err(err(
                "Native host is not ready or its request queue is full.",
            ));
        }
    };
    if command["command"]["action"]["op"] == "app_lend" {
        BACKGROUND.with(|b| b.borrow_mut().loan.lent = true);
    }
    if ready {
        call(&native, "postMessage", &[parsed])?;
    }
    if let Some((request, scope, run)) = watch {
        BACKGROUND.with(|b| {
            let mut background = b.borrow_mut();
            background.watches.push(PanelWatch {
                panel: panel.clone(),
                request,
                scope,
                run,
                queued: !ready,
            });
        });
    }
    if let Some((request, scope, run)) = unwatch {
        BACKGROUND.with(|b| {
            b.borrow_mut().watches.retain(|entry| {
                !(Object::is(&entry.panel, panel)
                    && entry.request == request
                    && entry.scope == scope
                    && entry.run == run)
            })
        });
    }
    Ok(())
}
fn forward_native(message: JsValue) {
    readiness::native_message(message);
}
fn forward_panel(message: &Value) {
    let Ok(raw) = serde_json::to_string(message) else {
        return;
    };
    let Ok(value) = js_sys::JSON::parse(&raw) else {
        return;
    };
    for panel in BACKGROUND.with(|b| b.borrow().panels.clone()) {
        let _ = call(&panel.port, "postMessage", std::slice::from_ref(&value));
    }
}
fn connect_native() -> Result<(), JsValue> {
    let runtime = chrome_api("runtime")?;
    let native = call(&runtime, "connectNative", &[JsValue::from_str(HOST)])?;
    browser_background::connect(native.clone())?;
    set_background_native(native.clone());
    let sending = native.clone();
    listen(&native, "onMessage", move |message| {
        if BACKGROUND.with(|b| {
            b.borrow()
                .native
                .as_ref()
                .is_some_and(|current| Object::is(current, &sending))
        }) {
            forward_native(message);
        }
    })?;
    let port = native.clone();
    listen(&native, "onDisconnect", move |_| {
        if !BACKGROUND.with(|b| {
            b.borrow()
                .native
                .as_ref()
                .is_some_and(|current| Object::is(current, &port))
        }) {
            return;
        }
        disconnected(WIRE_VERSION);
    })?;
    Ok(())
}

fn disconnected(version: u8) {
    set_background_native(JsValue::NULL);
    browser_background::disconnect();
    for panel in BACKGROUND.with(|b| b.borrow().panels.clone()) {
        if panel.disconnected.get().is_none() {
            panel.disconnect(version);
        }
    }
}

fn set_background_native(native: JsValue) {
    BACKGROUND.with(|b| {
        let mut background = b.borrow_mut();
        background.native = (!native.is_null()).then_some(native);
        if background.native.is_some() {
            background.readiness.connect();
        } else {
            background.readiness.disconnect();
            background.watches.clear();
            background.loan.lent = false;
        }
    });
}
/// Ends the loan of a tab a while after the last side panel closed.
fn watch_loan(since: u64) {
    let over = Closure::once_into_js(move || {
        let native = BACKGROUND.with(|b| {
            let mut background = b.borrow_mut();
            let panels = background.panels.len();
            background.loan.end(since, panels).then(|| background.native.clone()).flatten()
        });
        if let (Some(native), Some(id)) = (native, next_cleanup_request())
            && let Ok(frame) = js_sys::JSON::parse(&json!({"v":WIRE_VERSION,"request":id,"command":{"op":"app_return"}}).to_string())
        {
            let _ = call(&native, "postMessage", &[frame]);
        }
    });
    let _ = call(&js_sys::global(), "setTimeout", &[over, LOAN_GRACE_MS.into()]);
}

fn remove_panel(port: &JsValue) {
    let (watches, native, ready, loan) = BACKGROUND.with(|b| {
        let mut background = b.borrow_mut();
        background.panels.retain(|p| !Object::is(&p.port, port));
        let panels = background.panels.len();
        let loan = background.loan.close(panels);
        let watches: Vec<_> = background
            .watches
            .iter()
            .filter(|watch| Object::is(&watch.panel, port))
            .map(|watch| PanelWatch {
                panel: watch.panel.clone(),
                request: watch.request.clone(),
                scope: watch.scope.clone(),
                run: watch.run.clone(),
                queued: watch.queued,
            })
            .collect();
        background
            .watches
            .retain(|watch| !Object::is(&watch.panel, port));
        (
            watches,
            background.native.clone(),
            background.readiness.is_ready(),
            loan,
        )
    });
    if let Some(since) = loan {
        watch_loan(since);
    }
    for watch in watches {
        if watch.queued {
            BACKGROUND.with(|b| b.borrow_mut().readiness.discard_request(&watch.request));
        } else if ready
            && let Some(native) = native.as_ref() {
                let Some(id) = next_cleanup_request() else {
                    continue;
                };
                let scope = serde_json::to_value(watch.scope).unwrap_or(Value::Null);
                let frame = json!({"v":WIRE_VERSION,"request":id,"command":{"op":"conversation","scope":scope,"action":{"op":"unwatch","run":watch.run,"watch":watch.request}}});
                if let Ok(value) = js_sys::JSON::parse(&frame.to_string()) {
                    let _ = call(native, "postMessage", &[value]);
                }
            }
    }
}

fn panel_subscription(
    command: &Value,
    operation: &str,
) -> Result<Option<(String, metldr_history_pages::Scope, RunId)>, ()> {
    let Some(conversation) = command.get("command") else {
        return Ok(None);
    };
    let Some(action) = conversation.get("action") else {
        return Ok(None);
    };
    if action.get("op").and_then(Value::as_str) != Some(operation) {
        return Ok(None);
    }
    let identity = if operation == "watch" {
        command.get("request")
    } else {
        action.get("watch")
    };
    let request = identity
        .and_then(Value::as_str)
        .filter(|id| valid_panel_request_id(id))
        .ok_or(())?;
    if conversation.get("op").and_then(Value::as_str) != Some("conversation") {
        return Err(());
    }
    let scope: metldr_history_pages::Scope =
        serde_json::from_value(conversation.get("scope").ok_or(())?.clone()).map_err(|_| ())?;
    scope.validate().map_err(|_| ())?;
    let run = serde_json::from_value(action.get("run").ok_or(())?.clone()).map_err(|_| ())?;
    Ok(Some((request.to_owned(), scope, run)))
}

fn next_cleanup_request() -> Option<String> {
    BACKGROUND.with(|b| {
        let mut background = b.borrow_mut();
        background.next_cleanup = background.next_cleanup.checked_add(1)?;
        Some(format!("cleanup-{}", background.next_cleanup))
    })
}

fn watch_id_in_use<'a>(requests: impl IntoIterator<Item = &'a str>, request: &str) -> bool {
    requests.into_iter().any(|active| active == request)
}

fn valid_panel_request_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'_' | b'-'))
}

#[cfg(test)]
mod panel_watch_tests {
    use super::{panel_subscription, valid_panel_request_id, watch_id_in_use};
    use serde_json::json;

    #[test]
    fn panel_subscription_validates_identity_and_rejects_duplicate_watch_ids() {
        let store = "0123456789abcdef0123456789abcdef";
        let scope = json!({"store":store,"conversation":format!("{store}:1"),"epoch":"1"});
        let request = json!({"request":"panel-abc-1","command":{"op":"conversation","scope":scope,"action":{"op":"watch","run":format!("{store}:2")}}});
        let watch = panel_subscription(&request, "watch").unwrap().unwrap();
        assert_eq!(watch.0, "panel-abc-1");
        assert_eq!(watch.1.store, store);
        assert_eq!(watch.2.to_string(), format!("{store}:2"));
        assert!(watch_id_in_use([watch.0.as_str()], "panel-abc-1"));

        // A loan ends once the last panel stays away, not when one of two closes or it reloads.
        let mut loan = super::Loan::default();
        assert_eq!(loan.close(0), None, "nothing is lent");
        loan.lent = true;
        assert_eq!(loan.close(1), None);
        let reload = loan.close(0).unwrap();
        assert!(!loan.end(reload, 1), "the panel is back");
        let last = loan.close(0).unwrap();
        assert!(!loan.end(reload, 0), "an earlier wait does not cut this one short");
        assert!(loan.end(last, 0) && !loan.end(last, 0));

        let malformed = json!({"request":"bad id","command":{"op":"conversation","scope":{"store":"bad"},"action":{"op":"watch","run":"bad"}}});
        assert!(panel_subscription(&malformed, "watch").is_err());
        assert!(!valid_panel_request_id("bad id"));

        let malformed_run = json!({"request":"panel-abc-2","command":{"op":"conversation","scope":scope,"action":{"op":"watch","run":"bad"}}});
        assert!(panel_subscription(&malformed_run, "watch").is_err());
    }
}
fn panel_url_allowed(origin: &str, url: &str) -> bool {
    url.strip_prefix(origin) == Some("/chat.html")
}

#[cfg(test)]
mod panel_url_checks {
    #[test]
    fn only_exact_owned_application_pages_are_allowed() {
        let origin = "chrome-extension://owned";
        assert!(super::panel_url_allowed(origin, "chrome-extension://owned/chat.html"));
        for url in [
            "chrome-extension://owned/panel.html",
            "chrome-extension://owned/rune-chat.html",
            "chrome-extension://other/chat.html",
            "chrome-extension://owned/sandbox.html",
            "chrome-extension://owned/chat.html?route=panel",
            "chrome-extension://owned/chat.html#answer",
            "https://owned/chat.html",
        ] {
            assert!(!super::panel_url_allowed(origin, url));
        }
    }
}
