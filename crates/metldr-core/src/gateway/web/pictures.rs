//! Check only the selected model and never include the question in the check.
use super::*;

thread_local! {
    // The worker can restart between connection and chat. Keep only the declared input types.
    static OPENROUTER: RefCell<Option<HashMap<String, bool>>> = const { RefCell::new(None) };
}

pub(super) fn remember(list: &Value) {
    let Some(models) = list["data"].as_array() else { return };
    let supported = models
        .iter()
        .filter_map(|m| {
            let inputs = m["architecture"]["input_modalities"].as_array()?;
            Some((m["id"].as_str()?.to_owned(), inputs.iter().any(|v| v == "image")))
        })
        .collect();
    OPENROUTER.with_borrow_mut(|cache| *cache = Some(supported));
}

pub(super) async fn supported(target: &Target, stop: &AtomicBool) -> Option<bool> {
    match target.route.id {
        "chrome-ai" => Some(chrome_ai_state(&chrome_options(true)).await == "ready"),
        "openrouter" => {
            if OPENROUTER.with_borrow(Option::is_none) {
                models(target.route, &target.base, target.key.as_deref(), 3_000).await.ok()?;
            }
            OPENROUTER.with_borrow(|cache| cache.as_ref()?.get(&target.model).copied())
        }
        "ollama" => {
            use metldr_sse::http::{Http, Options};
            let base = target.base.strip_suffix("/v1").unwrap_or(&target.base);
            let http = Http::new(Options {
                provider: "Ollama",
                endpoint: &format!("{base}/api/show"),
                loopback: true,
                timeout_secs: 3,
                trust_ca_pem: None,
                headers: &[],
                credential: None,
            })
            .ok()?;
            let body = json!({"model":target.model}).to_string().into_bytes();
            let body = http.json(body, stop, MODELS_BOUND).await.ok()?;
            let info: Value = serde_json::from_slice(&body).ok()?;
            Some(info["capabilities"].as_array()?.iter().any(|v| v == "vision"))
        }
        _ => None,
    }
}

pub(super) fn chrome_options(pictures: bool) -> JsValue {
    let inputs = if pictures { json!([{"type":"text"},{"type":"image"}]) } else { json!([{"type":"text"}]) };
    to_js(&json!({"expectedInputs":inputs,"expectedOutputs":[{"type":"text"}]}))
}

/// Chrome takes actual image objects in a message, including in the initial conversation.
pub(super) fn prompt(message: &Message, pictures: bool) -> Result<JsValue, Error> {
    let role = if message.role == Role::User { "user" } else { "assistant" };
    if !pictures || message.pictures.is_empty() {
        return Ok(to_js(&json!({"role":role, "content":message.content})));
    }
    let prompt = to_js(&json!({"role":role, "content":[{"type":"text","value":message.content}]}));
    let content: js_sys::Array = get(&prompt, "content").unchecked_into();
    let options = web_sys::BlobPropertyBag::new();
    options.set_type("image/jpeg");
    for data in &message.pictures {
        let bytes = from_base64(data).map_err(|_| "The picture could not be read.")?;
        let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&js_sys::Array::of1(&bytes), &options)
            .map_err(err)?;
        let part = to_js(&json!({"type":"image"}));
        js_sys::Reflect::set(&part, &"value".into(), &blob).map_err(err)?;
        content.push(&part);
    }
    Ok(prompt)
}
