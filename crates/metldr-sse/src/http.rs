//! The HTTP requests the provider clients make: a bounded JSON POST that answers with an event
//! stream, or with one bounded JSON body; both end at the caller's stop flag or when the endpoint
//! sends nothing for too long. Native builds use reqwest with rustls and no proxy or redirects;
//! the extension's wasm uses `fetch` with an AbortController.

use std::{
    future::Future,
    pin::pin,
    sync::atomic::{AtomicBool, Ordering},
    task::Poll,
};

pub type Result<T> = std::result::Result<T, String>;

const TRUST_BOUND: usize = 16_384;

/// One provider endpoint with its fixed headers; cheap to clone on native builds.
#[derive(Clone)]
pub struct Http {
    provider: &'static str,
    url: String,
    quiet_ms: u32,
    inner: platform::Client,
}

pub struct Options<'a> {
    /// Names the provider in every error, as in "Chat transport failed".
    pub provider: &'static str,
    pub endpoint: &'a str,
    /// Whether plain HTTP may reach a server on this machine.
    pub loopback: bool,
    /// The longest silence before the endpoint counts as gone; a reply that keeps arriving has
    /// no time limit.
    pub timeout_secs: u16,
    pub trust_ca_pem: Option<&'a [u8]>,
    /// Sent with every request, besides content type and accept.
    pub headers: &'a [(&'static str, &'a str)],
    /// The credential, never shown in debug output.
    pub credential: Option<Credential<'a>>,
}

/// How a service takes its key.
pub enum Credential<'a> {
    /// `authorization: Bearer <key>`
    Bearer(&'a str),
    /// The bare key in a header of this name.
    Header(&'static str, &'a str),
}

/// The parts of an address that decide whether a key may be sent there.
struct Address {
    /// The address as the platform's own parser writes it.
    href: String,
    scheme: String,
    host: String,
    port: Option<u16>,
    account: bool,
}

impl Address {
    /// An endpoint is HTTPS, or HTTP to this machine when `loopback`, without an account, query
    /// or fragment.
    fn endpoint(endpoint: &str, loopback: bool) -> Option<Self> {
        let address = platform::address(endpoint).filter(|_| endpoint.len() <= 1024)?;
        let scheme = match address.scheme.as_str() {
            "https" => true,
            "http" => loopback && loopback_host(&address.host),
            _ => false,
        };
        (scheme
            && !address.host.is_empty()
            && !address.account
            && !address.href.contains(['?', '#'])
            && address.port != Some(0))
        .then_some(address)
    }
}

/// True for `localhost` and loopback IP literals: the only hosts plain HTTP may reach.
pub fn loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// The name of a model, which goes into every request of `provider`.
pub fn model(provider: &str, model: &str) -> Result<String> {
    if model.is_empty() || model.len() > 128 || !model.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!("invalid {provider} model"));
    }
    Ok(model.into())
}

impl Http {
    pub fn new(options: Options<'_>) -> Result<Self> {
        let provider = options.provider;
        let address = Address::endpoint(options.endpoint, options.loopback)
            .ok_or_else(|| format!("invalid {provider} endpoint"))?;
        let secret = match options.credential {
            Some(Credential::Bearer(key)) => Some(("authorization", key, format!("Bearer {key}"))),
            Some(Credential::Header(name, key)) => Some((name, key, key.to_owned())),
            None => None,
        };
        if secret.as_ref().is_some_and(|(_, key, _)| {
            key.is_empty() || key.len() > 4096 || !key.bytes().all(|b| b.is_ascii_graphic())
        }) {
            return Err(format!("invalid {provider} credential"));
        }
        let secret = secret.as_ref().map(|(name, _, value)| (*name, value.as_str()));
        if options
            .trust_ca_pem
            .is_some_and(|pem| pem.len() > TRUST_BOUND)
        {
            return Err(format!("{provider} trust certificate exceeds bound"));
        }
        Ok(Self {
            provider,
            quiet_ms: u32::from(options.timeout_secs) * 1000,
            inner: platform::Client::new(&options, &address, secret)?,
            url: address.href,
        })
    }

    /// Changes `Options::timeout_secs`.
    pub fn set_timeout(&mut self, secs: u16) {
        self.quiet_ms = u32::from(secs) * 1000;
    }

    /// Posts `body`, at most `bound` bytes, and returns the response stream once the endpoint
    /// answered 200 with `text/event-stream`.
    pub async fn events(&self, body: Vec<u8>, bound: usize, stop: &AtomicBool) -> Result<Events> {
        self.open_events(body, bound, stop, false).await
    }

    pub(crate) async fn open_events(
        &self, body: Vec<u8>, bound: usize, stop: &AtomicBool, pictures: bool,
    ) -> Result<Events> {
        let provider = self.provider;
        stopped(provider, stop)?;
        if body.len() > bound {
            return Err(format!("{provider} request exceeds bound"));
        }
        let sending = self.inner.post(&self.url, body, "text/event-stream");
        let response = race(stop, self.quiet_ms, sending)
            .await
            .map_err(|why| format!("{provider} {why}"))?
            .map_err(|_| format!("{provider} transport failed"))?;
        let status = response.status();
        if pictures && matches!(status, 400 | 415 | 422) {
            let mut events = Events { provider, quiet_ms: self.quiet_ms.min(3000), response };
            let body = events.read(stop, 8192).await.unwrap_or_default();
            let detail = picture_error(&body).unwrap_or_else(|| refusal(provider, status));
            return Err(format!("{detail}. The picture may be the cause."));
        }
        if status != 200 {
            return Err(refusal(provider, status));
        }
        if response
            .content_type()
            .as_deref()
            .and_then(|v| v.split(';').next())
            .is_none_or(|v| !v.trim().eq_ignore_ascii_case("text/event-stream"))
        {
            return Err(format!(
                "{provider} endpoint did not return an event stream"
            ));
        }
        let quiet_ms = self.quiet_ms;
        Ok(Events { provider, quiet_ms, response })
    }

    /// Posts `body` and returns the JSON body of a 200 answer, at most `bound` bytes.
    pub async fn json(&self, body: Vec<u8>, stop: &AtomicBool, bound: usize) -> Result<Vec<u8>> {
        let provider = self.provider;
        let sending = self.inner.post(&self.url, body, "application/json");
        let response = race(stop, self.quiet_ms, sending)
            .await
            .map_err(|why| format!("{provider} {why}"))?
            .map_err(|_| format!("{provider} transport failed"))?;
        if response.status() != 200 {
            return Err(refusal(provider, response.status()));
        }
        let quiet_ms = self.quiet_ms;
        Events { provider, quiet_ms, response }.read(stop, bound).await
    }
}

/// Only a short service message can accompany an input refusal. Never show the raw body.
fn picture_error(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let text = value["error"]["message"].as_str()
        .or_else(|| value["error"].as_str())
        .or_else(|| value["message"].as_str())?.trim().trim_end_matches('.');
    if text.is_empty() || text.len() > 240 || text.contains("data:") || text.contains("/9j/")
        || text.chars().any(char::is_control) || text.split_whitespace().any(|word| word.len() > 64)
    {
        return None;
    }
    Some(text.to_owned())
}

impl Events {
    async fn read(&mut self, stop: &AtomicBool, bound: usize) -> Result<Vec<u8>> {
        let provider = self.provider;
        let mut out = Vec::new();
        while let Some(chunk) = self.chunk(stop).await? {
            let chunk = chunk.as_ref();
            if out.len() + chunk.len() > bound {
                return Err(format!("{provider} answer exceeds bound"));
            }
            out.extend_from_slice(chunk);
        }
        Ok(out)
    }
}

pub struct Events {
    provider: &'static str,
    quiet_ms: u32,
    response: platform::Response,
}

impl Events {
    /// The next body bytes, or `None` at the end of the stream.
    pub async fn chunk(&mut self, stop: &AtomicBool) -> Result<Option<impl AsRef<[u8]> + use<>>> {
        let provider = self.provider;
        race(stop, self.quiet_ms, self.response.chunk())
            .await
            .map_err(|why| format!("{provider} {why}"))?
            .map_err(|_| format!("{provider} stream transport failed"))
    }
}

impl Events {
    /// Feeds each event of the stream to `each` until the stream ends, holding the body to
    /// `bound` bytes and checking `stop` between events.
    pub async fn frames<E: From<String>>(
        mut self,
        stop: &AtomicBool,
        mut sse: crate::Sse,
        bound: usize,
        mut each: impl FnMut(&str, &str) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let provider = self.provider;
        let mut bytes = 0usize;
        while let Some(chunk) = self.chunk(stop).await? {
            let mut rest = chunk.as_ref();
            bytes = bytes.saturating_add(rest.len());
            if bytes > bound {
                return Err(format!("{provider} stream exceeds bound").into());
            }
            while let Some((event, data)) = sse.next(&mut rest)? {
                stopped(provider, stop)?;
                each(&event, &data)?;
            }
        }
        stopped(provider, stop)?;
        Ok(sse.finish()?)
    }
}

/// Why the endpoint answered with `status` instead of a reply.
fn refusal(provider: &str, status: u16) -> String {
    let why = match status {
        401 | 403 => "The service refused the API key. Check it in settings.",
        402 => "The account at the service has no credit left.",
        404 => "The service does not have this model or address.",
        413 => "The service says this request is too long.",
        429 => "The service's limit is reached. Wait a moment, or check the account's plan.",
        500..=599 => "The service is busy or down. Try again in a moment.",
        _ => return format!("{provider} endpoint returned an error ({status})"),
    };
    why.into()
}

/// An error once `stop` is set.
pub fn stopped(provider: &str, stop: &AtomicBool) -> Result<()> {
    match stop.load(Ordering::Acquire) {
        true => Err(format!("{provider} request cancelled")),
        false => Ok(()),
    }
}

/// Runs `work` until it finishes, `stop` is set or `quiet_ms` have passed, checking the last two
/// first and then every 20 ms. The error says which of them ended it.
async fn race<T>(
    stop: &AtomicBool,
    quiet_ms: u32,
    work: impl Future<Output = T>,
) -> std::result::Result<T, &'static str> {
    let mut work = pin!(work);
    let mut ended = pin!(async {
        let started = platform::now_ms();
        loop {
            if stop.load(Ordering::Acquire) {
                return "request cancelled";
            }
            if platform::now_ms() - started >= f64::from(quiet_ms) {
                return "endpoint stopped answering";
            }
            platform::sleep_ms(20).await;
        }
    });
    std::future::poll_fn(|cx| {
        if let Poll::Ready(why) = ended.as_mut().poll(cx) {
            return Poll::Ready(Err(why));
        }
        work.as_mut().poll(cx).map(Ok)
    })
    .await
}

#[cfg(not(target_arch = "wasm32"))]
mod platform {
    use super::{Address, Options, Result};

    pub fn address(text: &str) -> Option<Address> {
        let url = reqwest::Url::parse(text).ok()?;
        Some(Address {
            scheme: url.scheme().into(),
            host: url.host_str()?.into(),
            port: url.port(),
            account: !url.username().is_empty() || url.password().is_some(),
            href: url.into(),
        })
    }

    #[derive(Clone)]
    pub struct Client {
        client: reqwest::Client,
        headers: reqwest::header::HeaderMap,
    }

    pub struct Response(reqwest::Response);

    impl Client {
        pub fn new(
            options: &Options<'_>,
            address: &Address,
            secret: Option<(&'static str, &str)>,
        ) -> Result<Self> {
            let provider = options.provider;
            let mut headers = reqwest::header::HeaderMap::new();
            let fixed = options
                .headers
                .iter()
                .copied()
                .chain([("content-type", "application/json")]);
            for (name, value) in fixed {
                let value = reqwest::header::HeaderValue::from_str(value)
                    .map_err(|_| format!("invalid {provider} header"))?;
                headers.insert(name, value);
            }
            if let Some((name, value)) = secret {
                let mut value = reqwest::header::HeaderValue::from_str(value)
                    .map_err(|_| format!("invalid {provider} credential"))?;
                value.set_sensitive(true);
                headers.insert(name, value);
            }
            let mut client = reqwest::Client::builder()
                .tls_backend_rustls()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never());
            // Plain `http://localhost` is pinned to 127.0.0.1, so the name cannot resolve off the
            // machine.
            if address.scheme == "http" && address.host == "localhost" {
                let port = address.port.unwrap_or(80);
                client = client.resolve(
                    "localhost",
                    std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                );
            }
            if let Some(pem) = options.trust_ca_pem {
                let certificates = reqwest::Certificate::from_pem_bundle(pem)
                    .map_err(|_| format!("invalid {provider} trust certificate"))?;
                if certificates.is_empty() {
                    return Err(format!("empty {provider} trust certificate"));
                }
                client = client.tls_certs_only(certificates);
            }
            let client = client
                .build()
                .map_err(|_| format!("{provider} client unavailable"))?;
            Ok(Self { client, headers })
        }

        pub async fn post(
            &self,
            url: &str,
            body: Vec<u8>,
            accept: &'static str,
        ) -> reqwest::Result<Response> {
            let mut headers = self.headers.clone();
            headers.insert("accept", reqwest::header::HeaderValue::from_static(accept));
            let request = self.client.post(url).headers(headers).body(body);
            request.send().await.map(Response)
        }
    }

    impl Response {
        pub fn status(&self) -> u16 {
            self.0.status().as_u16()
        }

        pub fn content_type(&self) -> Option<String> {
            let value = self.0.headers().get("content-type")?;
            value.to_str().ok().map(str::to_owned)
        }

        pub async fn chunk(&mut self) -> reqwest::Result<Option<impl AsRef<[u8]> + use<>>> {
            self.0.chunk().await
        }
    }

    pub fn now_ms() -> f64 {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        now.unwrap_or_default().as_secs_f64() * 1000.0
    }

    pub async fn sleep_ms(ms: u64) {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

#[cfg(target_arch = "wasm32")]
mod platform {
    use super::{Address, Options, Result};
    use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
    use wasm_bindgen_futures::JsFuture;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name = fetch)]
        fn fetch(input: &str, init: &web_sys::RequestInit) -> js_sys::Promise;
        #[wasm_bindgen(js_name = setTimeout)]
        fn set_timeout(handler: &js_sys::Function, ms: i32) -> JsValue;
    }

    /// Read by the browser's own parser, so the module carries no second one.
    pub fn address(text: &str) -> Option<Address> {
        let url = web_sys::Url::new(text).ok()?;
        Some(Address {
            href: url.href(),
            scheme: url.protocol().trim_end_matches(':').into(),
            host: url.hostname(),
            port: url.port().parse().ok(),
            account: !url.username().is_empty() || !url.password().is_empty(),
        })
    }

    #[derive(Clone)]
    pub struct Client {
        headers: Vec<(&'static str, String)>,
    }

    pub struct Response {
        response: web_sys::Response,
        reader: Option<web_sys::ReadableStreamDefaultReader>,
        _abort: Abort,
    }

    /// Aborts its request when dropped, so a request that ends early frees the connection.
    struct Abort(web_sys::AbortController);

    impl Drop for Abort {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    impl Client {
        pub fn new(
            options: &Options<'_>,
            _: &Address,
            secret: Option<(&'static str, &str)>,
        ) -> Result<Self> {
            if options.trust_ca_pem.is_some() {
                return Err(format!(
                    "{} trust certificates need the companion",
                    options.provider
                ));
            }
            let headers = options.headers.iter().chain(secret.iter());
            let mut headers: Vec<_> = headers
                .map(|&(name, value)| (name, value.to_owned()))
                .collect();
            headers.push(("content-type", "application/json".into()));
            Ok(Self { headers })
        }

        pub async fn post(
            &self,
            url: &str,
            body: Vec<u8>,
            accept: &'static str,
        ) -> std::result::Result<Response, JsValue> {
            let abort = Abort(web_sys::AbortController::new()?);
            let headers = web_sys::Headers::new()?;
            for (name, value) in &self.headers {
                headers.set(name, value)?;
            }
            headers.set("accept", accept)?;
            let init = web_sys::RequestInit::new();
            init.set_method("POST");
            init.set_headers(&headers);
            init.set_body(&js_sys::Uint8Array::from(body.as_slice()));
            init.set_signal(Some(&abort.0.signal()));
            init.set_redirect(web_sys::RequestRedirect::Manual);
            init.set_credentials(web_sys::RequestCredentials::Omit);
            init.set_cache(web_sys::RequestCache::NoStore);
            init.set_referrer_policy(web_sys::ReferrerPolicy::NoReferrer);
            let response = JsFuture::from(fetch(url, &init)).await?.dyn_into()?;
            Ok(Response {
                response,
                reader: None,
                _abort: abort,
            })
        }
    }

    impl Response {
        pub fn status(&self) -> u16 {
            self.response.status()
        }

        pub fn content_type(&self) -> Option<String> {
            self.response.headers().get("content-type").ok().flatten()
        }

        pub async fn chunk(&mut self) -> std::result::Result<Option<Vec<u8>>, JsValue> {
            if self.reader.is_none() {
                let Some(body) = self.response.body() else {
                    return Ok(None);
                };
                self.reader = Some(body.get_reader().dyn_into()?);
            }
            let reader = self.reader.as_ref().expect("the reader was just set");
            let read = JsFuture::from(reader.read()).await?;
            if js_sys::Reflect::get(&read, &"done".into())?.is_truthy() {
                return Ok(None);
            }
            let value: js_sys::Uint8Array =
                js_sys::Reflect::get(&read, &"value".into())?.dyn_into()?;
            Ok(Some(value.to_vec()))
        }
    }

    pub fn now_ms() -> f64 {
        js_sys::Date::now()
    }

    pub async fn sleep_ms(ms: i32) {
        let wait = js_sys::Promise::new(&mut |resolve, _| {
            set_timeout(&resolve, ms);
        });
        let _ = JsFuture::from(wait).await;
    }
}
