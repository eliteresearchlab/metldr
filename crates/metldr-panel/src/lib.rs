use js_sys::{Array, Function, Promise, Reflect};
use metldr_history_pages::WIRE_VERSION;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

// The service worker build (no `rune-ui`) validates native frames with the protocol decoder in
// `flow`, `history` and `model`; the rest of those modules is the chat client, built with Rune.
#[cfg(feature = "rune-ui")]
mod ag_ui;
#[cfg(feature = "rune-ui")]
mod browser_action_display;
#[cfg(any(feature = "worker", test))]
mod browser_background;
#[cfg(feature = "rune-ui")]
mod composer;
#[cfg(feature = "rune-ui")]
mod execution_preference;
#[cfg_attr(not(feature = "rune-ui"), allow(dead_code))]
mod flow;
#[cfg_attr(not(feature = "rune-ui"), allow(dead_code))]
mod history;
#[cfg(feature = "rune-ui")]
use metldr_sound as interaction_audio;
#[cfg_attr(not(feature = "rune-ui"), allow(dead_code))]
mod model;
#[cfg(any(feature = "worker", feature = "rune-ui"))]
mod omnibox;
#[cfg(feature = "rune-ui")]
mod display;
#[cfg(feature = "rune-ui")]
mod preferences;
#[cfg(feature = "rune-ui")]
mod pins;
#[cfg(feature = "rune-ui")]
mod projects;
mod reading;
#[cfg(feature = "rune-ui")]
mod run_display;
#[cfg(any(feature = "rune-ui", feature = "worker", test))]
#[allow(dead_code)] // The panel plans and shows; the worker claims and finishes.
mod schedule;
mod site;
#[cfg(any(feature = "rune-ui", feature = "worker", test))]
mod store;
#[cfg(any(feature = "rune-ui", feature = "worker", test))]
#[cfg_attr(not(feature = "rune-ui"), allow(dead_code))]
mod taught;
#[cfg(feature = "rune-ui")]
mod ui_bridge;
#[cfg(any(feature = "worker", test))]
mod worker;

const PANEL_PORT: &str = "metldr-first-flow";
use metldr_history_pages::MAX_FRAME;
const MAX_PAGE: usize = 8_192;

#[cfg(any(feature = "rune-ui", feature = "worker", test))]
fn prompt_room(draft: &str) -> usize {
    let separator = if draft.is_empty() { 0 } else { 2 };
    metldr_conversation::MAX_QUESTION_BYTES.saturating_sub(draft.len() + separator)
}

/// Fit only the incoming question to the space left in the prompt, including the paragraph break.
#[cfg(any(feature = "rune-ui", feature = "worker", test))]
fn prompt_suffix(draft: &str, mut question: String) -> (String, bool) {
    let separator = if draft.is_empty() { "" } else { "\n\n" };
    let room = prompt_room(draft);
    let clipped = question.len() > room;
    question.truncate(question.floor_char_boundary(room));
    if question.trim().is_empty() {
        question.clear();
    } else if !separator.is_empty() {
        question.insert_str(0, separator);
    }
    (question, clipped)
}

#[cfg(any(feature = "rune-ui", feature = "worker"))]
fn append_suffix(mut draft: String, suffix: String) -> String {
    if draft.is_empty() {
        return suffix;
    }
    draft.push_str(&suffix);
    draft
}

#[cfg(any(feature = "rune-ui", feature = "worker", test))]
fn localized(key: &str, substitution: &str) -> Option<String> {
    locale_message(key, substitution)?.as_string()
}

#[cfg(any(feature = "rune-ui", feature = "worker", test))]
fn locale_message(key: &str, substitution: &str) -> Option<js_sys::JsString> {
    let api = chrome_api("i18n").ok()?;
    let message = get(&api, "getMessage").ok()?.dyn_into::<Function>().ok()?;
    let result = if substitution.is_empty() {
        message.call1(&api, &key.into())
    } else {
        message.call2(&api, &key.into(), &substitution.into())
    };
    let text = result.ok()?.dyn_into::<js_sys::JsString>().ok()?;
    (text.trim().length() != 0).then_some(text)
}

fn chrome_api(name: &str) -> Result<JsValue, JsValue> {
    let chrome = Reflect::get(&js_sys::global(), &JsValue::from_str("chrome"))?;
    Reflect::get(&chrome, &JsValue::from_str(name))
}

#[cfg(any(feature = "rune-ui", feature = "worker", test))]
async fn notification_permission(method: &str) -> Result<bool, JsValue> {
    let permissions = chrome_api("permissions")?;
    let query = object(&[("permissions", Array::of1(&"notifications".into()).into())])?;
    Ok(await_call(&permissions, method, &[query]).await? == true)
}

#[cfg(any(feature = "rune-ui", feature = "worker", test))]
async fn notifications_allowed() -> bool {
    notification_permission("contains").await.unwrap_or(false)
}

fn object(fields: &[(&str, JsValue)]) -> Result<JsValue, JsValue> {
    let options = js_sys::Object::new();
    for (name, value) in fields {
        js_sys::Reflect::set(&options, &(*name).into(), value)?;
    }
    Ok(options.into())
}
fn get(object: &JsValue, key: &str) -> Result<JsValue, JsValue> {
    Reflect::get(object, &JsValue::from_str(key))
}
fn string_property(object: &JsValue, key: &str) -> Result<String, JsValue> {
    get(object, key)?
        .as_string()
        .ok_or_else(|| err(&format!("Missing string field {key}.")))
}
fn call(object: &JsValue, method: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let function = get(object, method)?.dyn_into::<Function>()?;
    let js_args = Array::new();
    for value in args {
        js_args.push(value);
    }
    function.apply(object, &js_args)
}
fn promise(value: JsValue) -> Result<JsFuture, JsValue> {
    Ok(JsFuture::from(value.dyn_into::<Promise>()?))
}
async fn await_call(object: &JsValue, method: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    promise(call(object, method, args)?)?.await
}
#[cfg(feature = "rune-ui")]
async fn pause(ms: i32) {
    let timer = Promise::new(&mut |done, _| {
        let _ = call(&js_sys::global(), "setTimeout", &[done.into(), ms.into()]);
    });
    let _ = JsFuture::from(timer).await;
}
#[cfg(any(feature = "worker", test))]
fn listen(
    target: &JsValue,
    event: &str,
    callback: impl FnMut(JsValue) + 'static,
) -> Result<(), JsValue> {
    let event = get(target, event)?;
    let add = get(&event, "addListener")?.dyn_into::<Function>()?;
    let listener = wasm_bindgen::closure::Closure::<dyn FnMut(JsValue)>::new(callback);
    add.call1(&event, listener.as_ref())?;
    listener.forget();
    Ok(())
}
/// Opens `url` in a new tab.
#[cfg(feature = "rune-ui")]
fn open_tab(url: &str, active: bool) -> Result<JsValue, JsValue> {
    let details = js_sys::Object::new();
    Reflect::set(&details, &"url".into(), &url.into())?;
    Reflect::set(&details, &"active".into(), &active.into())?;
    call(&chrome_api("tabs")?, "create", &[details.into()])
}
fn err(message: &str) -> JsValue {
    JsValue::from_str(message)
}
fn js_message(error: &JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}

#[cfg(test)]
mod leftovers {
    //! Measurement markers and debug prints stay out of the sources: a `buildperf` marker once
    //! reached a commit in theme.rs, and a `DBG` print nearly did in the Rune pointer code.
    const MARKERS: [&str; 4] = ["buildperf ", "eprintln!(\"DBG", "dbg!(", "console.log('DBG"];
    const ROOTS: [&str; 4] = ["crates", "vendor/rune/crates/rune/src", "scripts", "extension"];
    const SKIP: [&str; 4] = ["target", "node_modules", "pkg", "dist"];

    fn walk(dir: &std::path::Path, found: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for path in entries.flatten().map(|e| e.path()) {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if path.is_dir() {
                if !SKIP.contains(&name) {
                    walk(&path, found);
                }
            } else if matches!(path.extension().and_then(|e| e.to_str()), Some("rs" | "js" | "mjs" | "ts")) {
                let Ok(text) = std::fs::read_to_string(&path) else { continue };
                for (n, line) in text.lines().enumerate() {
                    // This check names the markers; it is the one place they may appear.
                    if MARKERS.iter().any(|m| line.contains(m)) && !line.contains("MARKERS") && !path.ends_with("src/lib.rs") {
                        found.push(format!("{}:{}: {}", path.display(), n + 1, line.trim()));
                    }
                }
            }
        }
    }

    #[test]
    fn no_measurement_markers_or_debug_prints_in_the_sources() {
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut found = Vec::new();
        for root in ROOTS {
            walk(&repo.join(root), &mut found);
        }
        assert!(found.is_empty(), "remove these measurement markers or debug prints before committing (measure in an ignored test instead):\n{}", found.join("\n"));
    }
}
