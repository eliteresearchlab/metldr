//! Direct read-only BigQuery transport for the extension worker.
//! Consumes a validated `Plan` and a caller-held bearer token with no storage, retries, or logs.
use super::*;
use super::super::bigquery::{MAX_RESPONSE_BYTES, Plan};
use web_sys::{AbortSignal, Headers, RequestCache, RequestCredentials, RequestInit, RequestRedirect, Response};

const TIMEOUT_MS: u32 = 20_000;
const MAX_TOKEN_BYTES: usize = 8_192;
const TTL_MS: i32 = 300_000;

fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= MAX_TOKEN_BYTES && token.bytes().all(|b| b.is_ascii_graphic())
}

fn status_error(status: u16) -> &'static str {
    match status {
        401 => "BigQuery access was denied. Check your token.",
        403 => "BigQuery refused the request. Check permissions and quota.",
        404 => "BigQuery project, dataset, or table was not found.",
        429 => "BigQuery quota or rate limit was reached.",
        _ => "BigQuery returned an error.",
    }
}

async fn post(plan: &Plan, token: &str, preview: bool, signal: &AbortSignal) -> Result<Vec<u8>, &'static str> {
    if signal.aborted() { return Err("BigQuery request was cancelled."); }
    let payload = if preview { plan.dry_run() } else { plan.request() };
    let body = serde_json::to_string(&payload).map_err(|_| "BigQuery request could not be built.")?;
    let headers = Headers::new().map_err(|_| "BigQuery request could not be built.")?;
    headers.set("Content-Type", "application/json").map_err(|_| "BigQuery request could not be built.")?;
    headers.set("Authorization", &format!("Bearer {token}")).map_err(|_| "BigQuery request could not be built.")?;
    let init = RequestInit::new();
    init.set_method("POST");
    init.set_headers(&headers);
    init.set_body(&JsValue::from_str(&body));
    init.set_redirect(RequestRedirect::Error);
    init.set_credentials(RequestCredentials::Omit);
    init.set_cache(RequestCache::NoStore);
    init.set_referrer("");
    let signals = js_sys::Array::of2(signal, &AbortSignal::timeout_with_u32(TIMEOUT_MS));
    init.set_signal(Some(&AbortSignal::any(&signals)));
    let response: Response = JsFuture::from(fetch(plan.url(), &init))
        .await
        .map_err(|_| if signal.aborted() { "BigQuery request was cancelled." } else { "BigQuery request failed." })?
        .dyn_into()
        .map_err(|_| "BigQuery request failed.")?;
    if signal.aborted() { return Err("BigQuery request was cancelled."); }
    if response.status() != 200 { return Err(status_error(response.status())); }
    let bytes = read_bounded(&response, MAX_RESPONSE_BYTES)
        .await
        .map_err(|_| if signal.aborted() { "BigQuery request was cancelled." } else { "BigQuery response could not be read." })?;
    if signal.aborted() { return Err("BigQuery request was cancelled."); }
    Ok(bytes)
}

// A ready estimate belongs to one panel and one unconsumed request.
// The timer retains only a weak handle. Disconnect drops the token immediately.
pub(super) struct Pending {
    id: u64,
    stop: Rc<StreamCancel>,
    ready: Option<(Plan, String, f64)>,
}

pub(super) fn discard(connection: u32, id: Option<u64>) {
    let pending = CONNECTIONS.with_borrow_mut(|all| {
        let slot = &mut all.get_mut(&connection)?.query;
        slot.take_if(|q| id.is_none_or(|id| q.id == id))
    });
    if let Some(query) = pending { query.stop.stop(); }
}

fn take_preview(connection: u32, preview: u64) -> Result<(Plan, String, f64), Error> {
    CONNECTIONS.with_borrow_mut(|all| {
        let slot = &mut all.get_mut(&connection)?.query;
        slot.take_if(|q| q.id == preview && q.ready.is_some())?.ready
    }).ok_or_else(|| "Estimate this query again before running it.".into())
}

fn remember(connection: u32, stop: &Rc<StreamCancel>, plan: Plan, token: String) {
    CONNECTIONS.with_borrow_mut(|all| {
        let Some(current) = all.get_mut(&connection).and_then(|c| c.query.as_mut()) else { return };
        if Rc::ptr_eq(&current.stop, stop) {
            current.ready = Some((plan, token, js_sys::Date::now() + TTL_MS as f64));
        }
    });
    let weak = Rc::downgrade(stop);
    spawn_local(async move {
        let _ = JsFuture::from(timer(TTL_MS)).await;
        if let Some(stop) = weak.upgrade() {
            CONNECTIONS.with_borrow_mut(|all| {
                if let Some(c) = all.get_mut(&connection) {
                    c.query.take_if(|q| Rc::ptr_eq(&q.stop, &stop));
                }
            });
        }
    });
}

type Query = (Plan, String, Option<f64>);

fn prepare(connection: u32, request: Request) -> Result<Query, Error> {
    match request {
        Request::BqPreview { source, select, maximum_bytes_billed, token, .. } => {
            let plan = select.plan(&source, &maximum_bytes_billed).map_err(|e| e.to_string())?;
            if !valid_token(&token) { return Err("Enter a valid BigQuery access token.".into()); }
            Ok((plan, token, None))
        }
        Request::BqRun { preview, .. } => {
            let (plan, token, expires) = take_preview(connection, preview)?;
            Ok((plan, token, Some(expires)))
        }
        _ => unreachable!(),
    }
}

pub(super) fn start(connection: u32, request: Request) {
    let id = request.id();
    let panel = CONNECTIONS.with_borrow(|all| all.get(&connection)
        .is_some_and(|c| background::chat_page(&from_js(&get(&c.port, "sender")))));
    if !panel { return respond(connection, id, Err("Open BigQuery in the chat panel.".into())); }
    let query = match prepare(connection, request) {
        Ok(query) => query,
        Err(error) => return respond(connection, id, Err(error)),
    };
    let Some(stop) = register_stream(connection, id) else {
        return respond(connection, id, Err("Duplicate request.".into()));
    };
    CONNECTIONS.with_borrow_mut(|all| {
        if let Some(c) = all.get_mut(&connection) {
            c.query = Some(Pending { id, stop: stop.clone(), ready: None });
        }
    });
    spawn_local(async move {
        let result = perform(connection, query, &stop).await;
        CONNECTIONS.with_borrow_mut(|all| {
            if let Some(c) = all.get_mut(&connection) {
                c.streams.remove(&id);
                c.query.take_if(|q| q.ready.is_none() && Rc::ptr_eq(&q.stop, &stop));
            }
        });
        respond(connection, id, result);
    });
}

async fn perform(connection: u32, (plan, token, expires): Query, stop: &Rc<StreamCancel>) -> Result<Value, Error> {
    if !stop.consented().await { return Err("Data use was not approved.".into()); }
    if expires.is_some_and(|at| js_sys::Date::now() >= at) {
        return Err("This estimate expired. Estimate the query again.".into());
    }
    let bytes = post(&plan, &token, expires.is_none(), &stop.signal()?).await?;
    if !stop.consented().await { return Err("Data use was withdrawn.".into()); }
    if expires.is_some() {
        let result = plan.results(&bytes).map_err(|e| e.to_string())?;
        return serde_json::to_value(result).map_err(|_| "Could not display the query results.".into());
    }
    let estimate = plan.estimate(&bytes).map_err(|e| e.to_string())?;
    let reply = json!({"source":plan.source(),"sql":plan.sql(),"estimatedBytes":estimate.to_string(),
                       "maximumBytesBilled":plan.maximum_bytes_billed().to_string()});
    remember(connection, stop, plan, token);
    Ok(reply)
}
