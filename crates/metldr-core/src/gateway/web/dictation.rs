//! The panel asks where a recording would go before it opens the microphone. Only the
//! gateway reads a key. A change of endpoint between those two presses cancels the upload.
use super::*;
use web_sys::{AbortController, AbortSignal, Blob, BlobPropertyBag, FormData};

const FAILED: &str = "Transcription failed. Check your connection and try again.";

pub(super) async fn offer() -> Value {
    let found = detect(false, None).await;
    let Some(routes) = found["routes"].as_array() else {
        return json!({});
    };
    let ready = routes.iter().filter(|r| r["state"] == "ready");
    let preferred = found["preferred"]["route"].as_str();
    let offers = ready.filter_map(|r| {
        let route = super::super::route(r["route"].as_str()?)?;
        let endpoint = r["endpoint"].as_str()?;
        let model = route.transcription_model(
            endpoint,
            r["models"].as_array().into_iter().flatten().filter_map(Value::as_str),
        )?;
        Some((
            route.transcription_priority(preferred),
            json!({
                "name":route.name, "route":route.id, "endpoint":endpoint, "model":model
            }),
        ))
    });
    offers
        .min_by_key(|(order, _)| *order)
        .map_or(json!({}), |(_, offer)| offer)
}

pub(super) async fn transcribe(
    connection: u32,
    route: String,
    endpoint: String,
    model: String,
    language: String,
    audio: String,
    consent: &StreamCancel,
) -> Result<Value, Error> {
    let upload = CONNECTIONS
        .with_borrow_mut(|all| {
            let c = all.get_mut(&connection)?;
            let sender = get(&c.port, "sender");
            let origin = get(&js_sys::global(), "location");
            let origin = get(&origin, "origin").as_string()?;
            if get(&sender, "url").as_string()? != format!("{origin}/chat.html") || c.transcription.is_some() {
                return None;
            }
            let upload = AbortController::new().ok()?;
            c.transcription = Some(upload.clone());
            Some(upload)
        })
        .ok_or(FAILED)?;
    if !(2..=3).contains(&language.len())
        || !language.bytes().all(|b| b.is_ascii_alphabetic())
        || audio.is_empty()
        || audio.len() > 2_000_000
    {
        return Err(FAILED.into());
    }
    let route = super::super::route(&route).ok_or(FAILED)?;
    if route.transcription_model(&endpoint, [model.as_str()]) != Some(model.as_str()) {
        return Err(FAILED.into());
    }
    let target = target(Some(route.id.into()), Some(model)).await?;
    if target.base != endpoint || !consent.consented().await || upload.signal().aborted() {
        return Err(FAILED.into());
    }
    let bytes = from_base64(&audio).map_err(|_| FAILED)?;
    drop(audio);
    let options = BlobPropertyBag::new();
    options.set_type("audio/webm");
    let blob =
        Blob::new_with_u8_array_sequence_and_options(&js_sys::Array::of1(&bytes), &options).map_err(|_| FAILED)?;
    let body = FormData::new().map_err(|_| FAILED)?;
    body.append_with_blob_and_filename("file", &blob, "speech.webm")
        .map_err(|_| FAILED)?;
    body.append_with_str("model", &target.model).map_err(|_| FAILED)?;
    // OpenAI's current model takes a list of languages and refuses the older single field.
    let field = if route.id == "openai" { "languages[]" } else { "language" };
    body.append_with_str(field, super::super::transcription_language(&language)).map_err(|_| FAILED)?;

    let init = web_sys::RequestInit::new();
    let headers = web_sys::Headers::new().map_err(|_| FAILED)?;
    for (name, value) in auth_headers(route, target.key.as_deref()) {
        headers.set(name, &value).map_err(|_| FAILED)?;
    }
    init.set_method("POST");
    init.set_headers(&headers);
    init.set_body_opt_form_data(Some(&body));
    init.set_redirect(web_sys::RequestRedirect::Error);
    init.set_credentials(web_sys::RequestCredentials::Omit);
    init.set_cache(web_sys::RequestCache::NoStore);
    let signal = consent.signal()?;
    let signals = js_sys::Array::of3(&upload.signal(), &signal, &AbortSignal::timeout_with_u32(20_000));
    init.set_signal(Some(&AbortSignal::any(&signals)));
    let url = format!("{}/audio/transcriptions", target.base);
    let response: web_sys::Response = JsFuture::from(fetch(&url, &init))
        .await
        .map_err(|_| FAILED)?
        .unchecked_into();
    match response.status() {
        200 => {}
        401 | 403 => return Err("Check your transcription key in Settings.".into()),
        404 => return Err("This server does not offer transcription. Check its settings.".into()),
        _ => return Err(FAILED.into()),
    }
    #[derive(serde::Deserialize)]
    struct Transcript {
        text: String,
        #[serde(default)]
        usage: Value,
    }
    let body = read_bounded(&response, 128 * 1024).await.map_err(|_| FAILED)?;
    consent.check()?;
    let Transcript { text, usage } = serde_json::from_slice(&body).map_err(|_| FAILED)?;
    // Audio duration is not a token count. Text prices do not apply to audio.
    let mut meter = crate::stats::Meter::default();
    if usage.get("type").is_none() || usage["type"] == "tokens" {
        meter.input = usage["input_tokens"].as_u64();
        meter.output = usage["output_tokens"].as_u64();
    }
    if !target.remote() {
        meter.cost = Some(0.0);
    }
    stats::record_meter(meter, target.model, 0);
    if text.len() > metldr_conversation::MAX_QUESTION_BYTES {
        return Err("The transcript is too long. Dictate a shorter message.".into());
    }
    Ok(json!({"text":text}))
}
