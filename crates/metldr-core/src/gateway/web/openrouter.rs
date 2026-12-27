//! OpenRouter PKCE. Serialize tab creation, callback and close so only one event can take a code.

use super::super::sign_in::*;
use super::*;

const PENDING: &str = "metldr.openrouter.attempt";

thread_local! {
    static TAIL: RefCell<Option<js_sys::Promise>> = const { RefCell::new(None) };
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_namespace = ["chrome", "tabs"], js_name = create)]
    fn create(options: &JsValue) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(catch, js_namespace = ["chrome", "tabs"], js_name = remove)]
    fn close(tab: i32) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(catch, js_namespace = ["chrome", "storage", "session"], js_name = get)]
    fn session_get(key: &str) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(catch, js_namespace = ["chrome", "storage", "session"], js_name = set)]
    fn session_set(items: &JsValue) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(catch, js_namespace = ["chrome", "storage", "session"], js_name = remove)]
    fn remove(key: &str) -> Result<js_sys::Promise, JsValue>;
}

fn extension_id() -> String {
    let chrome = get(&js_sys::global(), "chrome");
    get(&get(&chrome, "runtime"), "id")
        .as_string()
        .unwrap_or_default()
}

fn callback() -> String {
    format!("https://{}.chromiumapp.org/openrouter", extension_id())
}

pub(super) async fn request(msg: &Value, sender: &Value) -> Value {
    let prefix = format!("chrome-extension://{}/", extension_id());
    let page = sender["url"]
        .as_str()
        .and_then(|url| url.strip_prefix(&prefix))
        .and_then(|path| path.split(['?', '#']).next());
    if !matches!(page, Some("chat.html" | "welcome.html"))
        || sender["frameId"].as_i64().is_some_and(|id| id != 0)
    {
        return Value::Null;
    }
    if msg["type"] == "OPENROUTER_SIGN_IN" {
        return background::in_line(&TAIL, begin()).await.unwrap_or(Value::Null);
    }
    let Some(tab) = msg["tab"].as_i64() else {
        return Value::Null;
    };
    background::in_line(&TAIL, async {
        let _ = finish(tab as i32, None, true).await;
        let Ok(result) = session_get(STATUS) else {
            return Value::Null;
        };
        from_js(&JsFuture::from(result).await.unwrap_or_default())[STATUS].take()
    })
    .await
}

fn encode(bytes: &js_sys::Uint8Array) -> String {
    bytes
        .unchecked_ref::<Bytes>()
        .to_base64()
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

async fn begin() -> Result<Value, JsValue> {
    let crypto = get(&js_sys::global(), "crypto").dyn_into::<web_sys::Crypto>()?;
    let random = || -> Result<String, JsValue> {
        let mut bytes = [0; 32];
        crypto.get_random_values_with_u8_array(&mut bytes)?;
        Ok(encode(&js_sys::Uint8Array::from(&bytes[..])))
    };
    let verifier = random()?;
    let state = random()?;
    let digest = crypto
        .subtle()
        .digest_with_str_and_u8_array("SHA-256", verifier.as_bytes())?;
    let digest = JsFuture::from(digest).await?;
    let challenge = encode(&js_sys::Uint8Array::new(&digest));

    let url = web_sys::Url::new("https://openrouter.ai/auth")?;
    let params = url.search_params();
    params.set("callback_url", &callback());
    params.set("code_challenge", &challenge);
    params.set("code_challenge_method", "S256");
    params.set("key_label", "metldr");
    params.set("state", &state);
    let created = JsFuture::from(create(&to_js(&json!({"url": url.href()})))?).await?;
    let tab = get(&created, "id").as_f64().ok_or(JsValue::NULL)? as i32;
    let attempt = Attempt {
        tab,
        state,
        verifier,
        expires: js_sys::Date::now() as u64 + TTL_MS,
    };
    let status = json!({"tab": tab, "pending": true});
    let items = to_js(&json!({ PENDING: attempt, STATUS: status }));
    if JsFuture::from(session_set(&items)?).await.is_err() {
        let _ = JsFuture::from(close(tab)?).await;
        return Err(JsValue::NULL);
    }
    Ok(status)
}

#[wasm_bindgen]
pub async fn openrouter_return(tab: i32, url: Option<String>) {
    let _ = background::in_line(&TAIL, finish(tab, url, false)).await;
}

async fn finish(tab: i32, url: Option<String>, timeout: bool) -> Result<(), JsValue> {
    let stored = JsFuture::from(session_get(PENDING)?).await?;
    let Ok(attempt) = serde_json::from_value::<Attempt>(from_js(&get(&stored, PENDING))) else {
        return Ok(());
    };
    let now = js_sys::Date::now() as u64;
    if attempt.tab != tab
        || (timeout && now < attempt.expires)
        || url
            .as_deref()
            .is_some_and(|url| url.split('?').next() != Some(callback().as_str()))
    {
        return Ok(());
    }
    JsFuture::from(remove(PENDING)?).await?;
    let result = if let Some(url) = url {
        if let Ok(closed) = close(tab) {
            let _ = JsFuture::from(closed).await;
        }
        exchange(attempt, &url, now).await
    } else if now >= attempt.expires {
        Err(EXPIRED)
    } else {
        Err("The OpenRouter tab closed.")
    };
    let status = match result {
        Ok(route) => json!({"tab":tab, "model":route.model, "models":route.models}),
        Err(error) => json!({"tab":tab, "error":error}),
    };
    JsFuture::from(session_set(&to_js(&json!({STATUS: status})))?).await?;
    Ok(())
}

async fn exchange(attempt: Attempt, url: &str, now: u64) -> Result<RouteState, &'static str> {
    if now >= attempt.expires {
        return Err(EXPIRED);
    }
    if url.len() > 8192 {
        return Err(FAILED);
    }
    let params = web_sys::Url::new(url).map_err(|_| FAILED)?.search_params();
    if params.has("error") || !params.has("code") {
        return Err("OpenRouter sign-in was declined.");
    }
    if params.get_all("code").length() != 1 || params.get_all("state").length() != 1 {
        return Err(FAILED);
    }
    let verifier = attempt.approve(&params.get("state").ok_or(FAILED)?, now)?;
    let code = params.get("code").filter(|s| !s.is_empty()).ok_or(FAILED)?;
    let key = redeem(&code, &verifier).await.map_err(|_| FAILED)?;
    connect("openrouter", Some(key), None, None, true)
        .await
        .map_err(|_| FAILED)
}

async fn redeem(code: &str, verifier: &str) -> Result<String, JsValue> {
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    let headers = web_sys::Headers::new()?;
    headers.set("Content-Type", "application/json")?;
    init.set_headers(&headers);
    init.set_body_opt_str(Some(
        &json!({
            "code": code, "code_verifier": verifier, "code_challenge_method": "S256",
        })
        .to_string(),
    ));
    init.set_signal(Some(&web_sys::AbortSignal::timeout_with_u32(CONNECT_MS)));
    init.set_redirect(web_sys::RequestRedirect::Error);
    init.set_credentials(web_sys::RequestCredentials::Omit);
    init.set_cache(web_sys::RequestCache::NoStore);
    let url = format!(
        "{}/auth/keys",
        super::super::route("openrouter").ok_or(JsValue::NULL)?.base
    );
    let response: web_sys::Response = JsFuture::from(fetch(&url, &init)).await?.unchecked_into();
    if !response.ok() {
        return Err(JsValue::NULL);
    }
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
        if len > 16 * 1024 - start {
            let _ = JsFuture::from(reader.cancel()).await;
            return Err(JsValue::NULL);
        }
        body.resize(start + len, 0);
        chunk.copy_to(&mut body[start..]);
    }
    #[derive(serde::Deserialize)]
    struct Key {
        key: String,
    }
    serde_json::from_slice::<Key>(&body)
        .map(|reply| reply.key)
        .map_err(|_| JsValue::NULL)
}
