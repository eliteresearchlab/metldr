//! The extension's model gateway: every route that needs no companion. Chrome built-in AI,
//! the OpenAI compatible servers people run on this machine, and the user's own key on the four
//! provider protocols. This module holds the route table and the port messages; `gateway/web.rs`
//! does the browser work.

use serde::{Deserialize, Serialize};

/// Version of the data notice accepted in this browser profile.
pub const DATA_USE: (&str, f64) = ("dataUse", 1.0);

pub mod bigquery;

#[cfg(all(target_arch = "wasm32", feature = "web"))]
pub mod web;
#[cfg(feature = "idb")]
pub mod idb;

/// Text chat and setup must ask Chrome for the same capabilities.
#[cfg(all(target_arch = "wasm32", any(feature = "web", feature = "sign-in")))]
pub mod chrome {
    use wasm_bindgen::JsValue;

    pub const WAIT_MS: i32 = 3_000;

    pub fn language_model() -> Option<JsValue> {
        js_sys::Reflect::get(&js_sys::global(), &"LanguageModel".into()).ok().filter(JsValue::is_function)
    }

    // Each session adds its own signal and prompts. Never reuse a mutated options object.
    pub fn options(pictures: bool) -> JsValue {
        let fields = if pictures {
            r#"{"expectedInputs":[{"type":"text"},{"type":"image"}],"expectedOutputs":[{"type":"text"}]}"#
        } else {
            r#"{"expectedInputs":[{"type":"text"}],"expectedOutputs":[{"type":"text"}]}"#
        };
        js_sys::JSON::parse(fields).expect("static chat options")
    }
}

#[cfg(any(test, feature = "sign-in", all(target_arch = "wasm32", feature = "web")))]
mod sign_in;
#[cfg(feature = "sign-in")]
mod approval;
#[cfg(feature = "sign-in")]
pub use approval::connect_openrouter;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Builtin,
    Local,
    Key,
}

/// The wire protocol a route speaks. The one list for the gateway, the panel's settings and the
/// companion's saved provider slots, whose names are stored, so they never change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Messages,
    ChatCompletions,
    Responses,
    GoogleInteractions,
    ChromeAi,
    /// Typed decisions with calibrated probabilities (TypeSafe's Jev); it never writes text.
    SystemOne,
}

impl Protocol {
    /// The protocols a user's own endpoint and key can use.
    pub const KEYED: [Self; 5] = [
        Self::Messages,
        Self::ChatCompletions,
        Self::Responses,
        Self::GoogleInteractions,
        Self::SystemOne,
    ];

    /// Whether the protocol writes answers; a decision protocol only picks among options.
    pub fn answers(self) -> bool {
        self != Self::SystemOne
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Messages => "messages",
            Self::ChatCompletions => "chat_completions",
            Self::Responses => "responses",
            Self::GoogleInteractions => "google_interactions",
            Self::ChromeAi => "chrome_ai",
            Self::SystemOne => "system_one",
        }
    }

    /// How the protocol is shown.
    pub fn label(self) -> &'static str {
        match self {
            Self::Messages => "Messages",
            Self::ChatCompletions => "Chat Completions",
            Self::Responses => "OpenAI Responses",
            Self::GoogleInteractions => "Google Interactions",
            Self::ChromeAi => "Chrome built-in AI",
            Self::SystemOne => "TypeSafe decisions",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Route {
    pub id: &'static str,
    /// How the route is shown.
    pub name: &'static str,
    pub kind: Kind,
    pub protocol: Protocol,
    /// The fixed base address; the custom Chat route takes the user's.
    pub base: &'static str,
    /// Where model names are listed, relative to `base`.
    pub models: &'static str,
    /// Where replies stream from, relative to `base`.
    pub stream: &'static str,
}

pub const ROUTES: &[Route] = &[
    Route {
        id: "chrome-ai",
        name: "Chrome built-in AI",
        kind: Kind::Builtin,
        protocol: Protocol::ChromeAi,
        base: "",
        models: "",
        stream: "",
    },
    Route {
        id: "ollama",
        name: "Ollama",
        kind: Kind::Local,
        protocol: Protocol::ChatCompletions,
        base: "http://127.0.0.1:11434/v1",
        models: "/models",
        stream: "/chat/completions",
    },
    Route {
        id: "lmstudio",
        name: "LM Studio",
        kind: Kind::Local,
        protocol: Protocol::ChatCompletions,
        base: "http://127.0.0.1:1234/v1",
        models: "/models",
        stream: "/chat/completions",
    },
    Route {
        id: "llamacpp",
        name: "llama.cpp",
        kind: Kind::Local,
        protocol: Protocol::ChatCompletions,
        base: "http://127.0.0.1:8080/v1",
        models: "/models",
        stream: "/chat/completions",
    },
    Route {
        id: "openai",
        name: "OpenAI",
        kind: Kind::Key,
        protocol: Protocol::Responses,
        base: "https://api.openai.com/v1",
        models: "/models",
        stream: "/responses",
    },
    Route {
        id: "anthropic",
        name: "Anthropic",
        kind: Kind::Key,
        protocol: Protocol::Messages,
        base: "https://api.anthropic.com/v1",
        models: "/models",
        stream: "/messages",
    },
    Route {
        id: "google",
        name: "Google",
        kind: Kind::Key,
        protocol: Protocol::GoogleInteractions,
        base: "https://generativelanguage.googleapis.com",
        models: "/v1beta/models",
        stream: "/v1/interactions",
    },
    Route {
        id: "openrouter",
        name: "OpenRouter",
        kind: Kind::Key,
        protocol: Protocol::ChatCompletions,
        base: "https://openrouter.ai/api/v1",
        models: "/models",
        stream: "/chat/completions",
    },
    Route {
        id: "groq",
        name: "Groq",
        kind: Kind::Key,
        protocol: Protocol::ChatCompletions,
        base: "https://api.groq.com/openai/v1",
        models: "/models",
        stream: "/chat/completions",
    },
    Route {
        id: "deepseek",
        name: "DeepSeek",
        kind: Kind::Key,
        protocol: Protocol::ChatCompletions,
        base: "https://api.deepseek.com",
        models: "/models",
        stream: "/chat/completions",
    },
    Route {
        id: "mistral",
        name: "Mistral",
        kind: Kind::Key,
        protocol: Protocol::ChatCompletions,
        base: "https://api.mistral.ai/v1",
        models: "/models",
        stream: "/chat/completions",
    },
    Route {
        id: "together",
        name: "Together",
        kind: Kind::Key,
        protocol: Protocol::ChatCompletions,
        base: "https://api.together.ai/v1",
        models: "/models",
        stream: "/chat/completions",
    },
    Route {
        id: "xai",
        name: "xAI",
        kind: Kind::Key,
        protocol: Protocol::ChatCompletions,
        base: "https://api.x.ai/v1",
        models: "/models",
        stream: "/chat/completions",
    },
    Route {
        id: "typesafe",
        name: "TypeSafe",
        kind: Kind::Key,
        protocol: Protocol::SystemOne,
        base: "https://api.typesafe.ai",
        models: "/v1/models",
        stream: "/v1/systemone",
    },
    Route {
        id: "chat",
        name: "Custom endpoint",
        kind: Kind::Key,
        protocol: Protocol::ChatCompletions,
        base: "",
        models: "/models",
        stream: "/chat/completions",
    },
];

pub fn route(id: &str) -> Option<&'static Route> {
    ROUTES.iter().find(|route| route.id == id)
}

/// The model servers on this computer.
pub fn local_routes() -> impl Iterator<Item = &'static Route> {
    ROUTES.iter().filter(|route| route.kind == Kind::Local)
}

/// The services that answer with a key the user brings, each at a fixed address.
pub fn key_routes() -> impl Iterator<Item = &'static Route> {
    let keyed = |route: &&Route| route.kind == Kind::Key && !route.base.is_empty();
    ROUTES.iter().filter(keyed).filter(|route| route.protocol.answers())
}

/// The decision model a new System One connection starts with.
pub const DECISION_MODEL: &str = "jev-latest";

/// The route for `protocol`'s decisions, when it is a decision protocol with a fixed address.
pub fn decision_route(protocol: Protocol) -> Option<&'static Route> {
    let decides = |route: &&Route| route.protocol == protocol && !protocol.answers();
    ROUTES.iter().find(decides)
}

/// The routes with a fixed address that a Chat Completions setting can point at.
pub fn chat_routes() -> impl Iterator<Item = &'static Route> {
    ROUTES.iter().filter(|route| route.protocol == Protocol::ChatCompletions && !route.base.is_empty())
}

/// Browser locale names that differ from the transcription language codes.
#[cfg(any(test, all(target_arch = "wasm32", feature = "web")))]
fn transcription_language(language: &str) -> &str {
    match language {
        "nb" => "no",
        "fil" => "tl",
        other => other,
    }
}

impl Route {
    #[cfg(any(test, all(target_arch = "wasm32", feature = "web")))]
    fn transcription_priority(&self, preferred: Option<&str>) -> (bool, bool) {
        (Some(self.id) != preferred, self.kind != Kind::Local)
    }

    /// Reuse the route's own base for audio. A custom address is eligible only on loopback
    /// and only when its model list advertises speech recognition.
    #[cfg(any(test, all(target_arch = "wasm32", feature = "web")))]
    fn transcription_model<'a>(
        &self,
        base: &str,
        models: impl IntoIterator<Item = &'a str>,
    ) -> Option<&'a str> {
        match self.id {
            "openai" if base == self.base => Some("gpt-transcribe"),
            "groq" if base == self.base => Some("whisper-large-v3-turbo"),
            _ if self.kind == Kind::Local => {
                if route_base(self, Some(base)).ok()? != base {
                    return None;
                }
                models.into_iter().find(|m| m.len() <= 128 && m.bytes().all(|b| b.is_ascii_graphic())
                    && m.to_ascii_lowercase().contains("whisper"))
            }
            _ => None,
        }
    }

    /// Where replies stream from.
    pub fn endpoint(&self) -> String {
        format!("{}{}", self.base, self.stream)
    }

    /// The host and port the route reaches, such as `127.0.0.1:11434`.
    pub fn address(&self) -> &'static str {
        let rest = self.base.split_once("://").map_or(self.base, |(_, rest)| rest);
        rest.split('/').next().unwrap_or(rest)
    }

    /// Whether the route runs without a key.
    pub fn keyless(&self) -> bool {
        self.kind != Kind::Key
    }
}

/// What `detect` and `connect` report for one route.
#[derive(Debug, Serialize)]
pub struct RouteState {
    pub route: &'static str,
    pub kind: Kind,
    /// ready, downloadable, downloading, absent, needs-key or error.
    pub state: &'static str,
    /// Where text sent on this route goes: "on this device" or the service's host name.
    pub destination: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// One message on the `metldr-gateway` port.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Request {
    Detect {
        id: u64,
        /// Also say whether Chrome's built-in AI is there, which can take seconds.
        #[serde(default)]
        chrome: bool,
        /// Leave out a local server that is slow to answer while the preferred route is ready.
        #[serde(default)]
        quick: bool,
    },
    Pictures { id: u64, route: String, model: Option<String> },
    BqPreview {
        id: u64,
        source: String,
        select: bigquery::Selection,
        #[serde(rename = "maximumBytesBilled")]
        maximum_bytes_billed: String,
        token: String,
    },
    BqRun { id: u64, preview: u64 },
    Dictation { id: u64 },
    Transcribe {
        id: u64,
        route: String,
        endpoint: String,
        model: String,
        language: String,
        audio: String,
    },
    Connect {
        id: u64,
        route: String,
        key: Option<String>,
        endpoint: Option<String>,
        model: Option<String>,
    },
    Forget {
        id: u64,
        route: String,
    },
    Test {
        id: u64,
        route: String,
        model: Option<String>,
    },
    Prefer {
        id: u64,
        route: String,
        model: String,
    },
    Stream {
        id: u64,
        chat: Option<String>,
        route: Option<String>,
        model: Option<String>,
        system: String,
        messages: Vec<Message>,
    },
    Stop {
        id: u64,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub role: Role,
    pub content: String,
    #[serde(default)]
    pub pictures: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

/// Longest system text plus conversation the gateway sends on.
pub const MAX_INPUT: usize = 120_000;
/// A separate budget for base64 JPEGs across the whole request, newest question first.
pub const PICTURE_BYTES: usize = 2 << 20;
pub const PICTURES: usize = 4;
pub const PICTURE_LIMIT: &str = "Use up to four pictures totaling 2 MiB after resizing.";
pub const MAX_MODELS: usize = 200;

impl Request {
    pub fn id(&self) -> u64 {
        match self {
            Self::Detect { id, .. }
            | Self::Pictures { id, .. }
            | Self::BqPreview { id, .. }
            | Self::BqRun { id, .. }
            | Self::Dictation { id }
            | Self::Transcribe { id, .. }
            | Self::Connect { id, .. }
            | Self::Forget { id, .. }
            | Self::Test { id, .. }
            | Self::Prefer { id, .. }
            | Self::Stream { id, .. }
            | Self::Stop { id } => *id,
        }
    }
}

/// A text-only route can continue a conversation that used pictures on another route.
pub fn send_pictures(messages: &[Message], supported: Option<bool>, model: &str) -> Result<bool, String> {
    if supported == Some(false) {
        if messages.last().is_some_and(|m| !m.pictures.is_empty()) {
            return Err(format!("{model} cannot read pictures, so choose another model."));
        }
        return Ok(false);
    }
    Ok(messages.iter().any(|m| !m.pictures.is_empty()))
}

#[test]
fn a_text_only_model_can_answer_after_a_picture() {
    let mut messages = vec![Message { role: Role::User, content: "What?".into(), pictures: vec!["/9j/".into()] }];
    assert!(send_pictures(&messages, Some(false), "test").unwrap_err().contains("test"));
    messages.push(Message { role: Role::User, content: "And the page?".into(), pictures: vec![] });
    assert_eq!(send_pictures(&messages, Some(false), "test"), Ok(false));
    assert_eq!(send_pictures(&messages, None, "test"), Ok(true));
}

/// Up to 64 turns ending with the reader's, within the text and picture budgets.
pub fn check_conversation(system: &str, messages: &[Message]) -> Result<(), &'static str> {
    let size = messages
        .iter()
        .fold(system.len(), |sum, m| sum.saturating_add(m.content.len()));
    if messages.is_empty()
        || messages.len() > 64
        || messages.last().is_some_and(|m| m.role != Role::User)
    {
        return Err("A conversation needs one to 64 turns and must end with yours.");
    }
    let mut remaining = (PICTURES, PICTURE_BYTES);
    for message in messages {
        for data in &message.pictures {
            if message.role != Role::User || remaining.0 == 0 || data.len() > remaining.1 {
                return Err(PICTURE_LIMIT);
            }
            if !data.starts_with("/9j/") || !data.len().is_multiple_of(4)
                || !data.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
            {
                return Err("The picture could not be read.");
            }
            remaining.0 -= 1;
            remaining.1 -= data.len();
        }
    }
    if size > MAX_INPUT {
        return Err("This conversation is too long to send.");
    }
    Ok(())
}

/// The model names in a provider's model list: `data[].id` (OpenAI compatible and Anthropic)
/// or `models[].name` without its `models/` prefix (Google). Bounded and sorted.
pub fn model_names(body: &[u8]) -> Vec<String> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    listed_names(&value)
}

fn listed_names(value: &serde_json::Value) -> Vec<String> {
    let listed = value["data"]
        .as_array()
        .map(|items| (items, "id"))
        .or_else(|| value["models"].as_array().map(|items| (items, "name")));
    let Some((items, field)) = listed else {
        return Vec::new();
    };
    let mut names: Vec<String> = items
        .iter()
        .filter_map(|item| item[field].as_str())
        .map(|name| name.strip_prefix("models/").unwrap_or(name))
        .filter(|name| {
            !name.is_empty() && name.len() <= 128 && name.bytes().all(|b| b.is_ascii_graphic())
        })
        .map(str::to_owned)
        .collect();
    names.sort_unstable();
    names.dedup();
    names.truncate(MAX_MODELS);
    names
}

const INVALID_ADDRESS: &str = "Use an https address, or http://localhost or http://127.0.0.1.";
const LOCAL_ADDRESS: &str = "Local model servers must use http://localhost, http://127.0.0.1 or an https loopback address.";

/// Borrow both parts, keeping the trailing dot for the HTTP policy.
fn host_of(base: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = base.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    // Browsers read a backslash as a slash, so the host would end earlier than it looks.
    if rest.contains('\\') || authority.contains('@') {
        return None;
    }
    let host = host_name(authority);
    if let Some(port) = authority[host.len()..].strip_prefix(':') {
        if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().ok()? == 0 {
            return None;
        }
    } else if host.len() != authority.len() {
        return None;
    }
    if let Some(literal) = host.strip_prefix('[') {
        literal.strip_suffix(']')?.parse::<std::net::Ipv6Addr>().ok()?;
    } else if host.contains(['[', ']']) {
        return None;
    }
    let bare = host.strip_suffix('.').unwrap_or(host);
    if bare.is_empty() || bare.starts_with('.') || bare.ends_with('.') || bare.contains("..") {
        return None;
    }
    Some((scheme, host))
}

fn is_loopback(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let last = host.rsplit('.').next().unwrap_or(host);
    last.eq_ignore_ascii_case("localhost")
        || host == "[::1]"
        || host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

// Match the extension's connect-src policy for network requests.
fn can_connect(scheme: &str, host: &str) -> bool {
    scheme.eq_ignore_ascii_case("https")
        || scheme.eq_ignore_ascii_case("http") && (host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1")
}

/// A PDF that the extension can fetch directly from its tab.
#[cfg(feature = "idb")]
pub fn can_fetch_pdf(url: &str) -> bool {
    let address = url.split(['?', '#']).next().unwrap_or_default();
    let Some((scheme, host)) = host_of(address) else { return false };
    can_connect(scheme, host)
        && !host.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        && web_sys::Url::new(url).is_ok()
}

/// Normalise and check the address before allocating the saved base.
fn checked_base(endpoint: &str, local: bool) -> Option<&str> {
    let base = endpoint.trim().trim_end_matches('/');
    let base = base.strip_suffix("/chat/completions").unwrap_or(base).trim_end_matches('/');
    if base.len() > 1000 || base.contains(['?', '#']) || base.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (scheme, host) = host_of(base)?;
    (can_connect(scheme, host) && (!local || is_loopback(host))).then_some(base)
}

pub fn custom_base(endpoint: &str) -> Result<String, &'static str> {
    checked_base(endpoint, false).map(str::to_owned).ok_or(INVALID_ADDRESS)
}

/// A saved address is checked on every read.
pub fn route_base(route: &Route, saved: Option<&str>) -> Result<String, &'static str> {
    if route.kind == Kind::Builtin {
        return Ok(String::new());
    }
    let endpoint = saved.unwrap_or(route.base);
    if endpoint.is_empty() {
        return Err("Add the address of your endpoint.");
    }
    if route.kind == Kind::Local {
        checked_base(endpoint, true).map(str::to_owned).ok_or(LOCAL_ADDRESS)
    } else if route.id == "chat" {
        custom_base(endpoint)
    } else {
        Ok(route.base.to_owned())
    }
}

pub fn loopback_base(base: &str) -> bool {
    host_of(base).is_some_and(|(_, host)| is_loopback(host))
}

/// The host at the start of an address without its scheme; an IPv6 one keeps its brackets.
fn host_name(rest: &str) -> &str {
    let end = match rest.starts_with('[') {
        true => rest.find(']').map(|at| at + 1),
        false => rest.find([':', '/', '?', '#']),
    };
    &rest[..end.unwrap_or(rest.len())]
}

/// The host a route sends text to, as shown beside its key.
pub fn destination(route: &Route, base: &str) -> String {
    if route.kind == Kind::Builtin { return "on this device".into(); }
    match host_of(base) {
        Some((_, host)) if is_loopback(host) => "on this device".into(),
        Some((_, host)) => host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase(),
        None => "the endpoint you set".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcription_stays_on_a_known_service_or_a_local_speech_server() {
        assert_eq!(["nb", "nn", "fil", "en"].map(transcription_language), ["no", "nn", "tl", "en"]);
        let first = |preferred| ["openai", "ollama", "groq"].into_iter()
            .min_by_key(|id| route(id).unwrap().transcription_priority(preferred)).unwrap();
        assert_eq!(first(None), "ollama");
        assert_eq!(first(Some("ollama")), "ollama");
        assert_eq!(first(Some("groq")), "groq");
        let model = |id, base| route(id).unwrap().transcription_model(base, ["chat", "whisper-1"]);
        assert_eq!(model("openai", route("openai").unwrap().base), Some("gpt-transcribe"));
        assert_eq!(model("groq", route("groq").unwrap().base), Some("whisper-large-v3-turbo"));
        assert_eq!(model("ollama", "http://127.0.0.1:11434/v1"), Some("whisper-1"));
        assert_eq!(model("ollama", "https://localhost.example/v1"), None);
        assert_eq!(model("ollama", "https://localhost:80@example.org/v1"), None);
        assert_eq!(model("openrouter", route("openrouter").unwrap().base), None);
        assert_eq!(route("lmstudio").unwrap().transcription_model("http://localhost:1234/v1", ["chat"]), None);
    }

    #[test]
    fn messages_parse_and_unknown_fields_are_refused() {
        let stream = r#"{"op":"stream","id":7,"system":"Be brief.","messages":[{"role":"user","content":"Hi"}]}"#;
        let request: Request = serde_json::from_str(stream).unwrap();
        assert_eq!(request.id(), 7);
        assert!(serde_json::from_str::<Request>(r#"{"op":"detect","id":1,"key":"x"}"#).is_err());
        let Request::Stream {
            messages, system, ..
        } = request
        else {
            panic!("stream")
        };
        assert!(check_conversation(&system, &messages).is_ok());
        let ends_with_reply = [Message {
            pictures: Vec::new(),
            role: Role::Assistant,
            content: "Hi".into(),
        }];
        assert!(check_conversation("", &ends_with_reply).is_err());
    }

    #[test]
    fn picture_budget_counts_the_whole_conversation() {
        let user = |pictures| Message { role: Role::User, content: "what?".into(), pictures };
        let full = "/9j/".repeat(PICTURE_BYTES / 4);
        assert!(check_conversation("", &[user(vec![full.clone()])]).is_ok());
        let one = || user(vec!["/9j/".into()]);
        assert!(check_conversation("", &[one(), user(vec![full])]).is_err());
        assert!(check_conversation("", &[one(), one(), one(), one(), one()]).is_err());
        assert!(check_conversation("", &[user(vec!["<svg".into()])]).is_err());
    }

    #[test]
    fn model_lists_from_every_protocol_shape() {
        let openai =
            br#"{"data":[{"id":"gpt-b"},{"id":"gpt-a"},{"id":"gpt-a"},{"id":"bad name"}]}"#;
        assert_eq!(model_names(openai), ["gpt-a", "gpt-b"]);
        let google = br#"{"models":[{"name":"models/gemini-x"}]}"#;
        assert_eq!(model_names(google), ["gemini-x"]);
        assert!(model_names(b"not json").is_empty());
    }

    #[test]
    fn custom_routes_accept_https_or_loopback_http() {
        let chat = route("chat").unwrap();
        for (endpoint, base) in [
            ("https://example.com/v1/chat/completions/", "https://example.com/v1"),
            ("https://example.com/v1/chat/completions///", "https://example.com/v1"),
            ("https://api.example.com/v1", "https://api.example.com/v1"),
            ("https://[::1]/v1", "https://[::1]/v1"),
            ("https://lab.localhost/v1", "https://lab.localhost/v1"),
            ("https://127.4.5.6/v1", "https://127.4.5.6/v1"),
            ("https://localhost.:9000/v1", "https://localhost.:9000/v1"),
            ("http://localhost:9000/v1/", "http://localhost:9000/v1"),
            ("http://LOCALHOST:9000/v1", "http://LOCALHOST:9000/v1"),
            ("http://127.0.0.1:9000/v1", "http://127.0.0.1:9000/v1"),
        ] {
            assert_eq!(route_base(chat, Some(endpoint)).unwrap(), base, "{endpoint}");
        }
        for (endpoint, http_loopback) in [
            ("http://localhost.evil.com/v1", false),
            ("http://127.0.0.1@evil.com/v1", false),
            ("https://127.0.0.1@evil.com/v1", false),
            ("http://127.0.0.1.evil.com/v1", false),
            ("http://192.168.1.4:8080/v1", false),
            ("http://127.1/v1", false),
            ("http://2130706433/v1", false),
            ("http://localhost:80@example.org/v1", false),
            ("http://evil.com\\.localhost/v1", false),
            ("http://localhost.:9000/v1", false),
            ("http://lab.localhost/v1", false),
            ("http://127.4.5.6/v1", false),
            ("https:///v1", false),
            ("https://:443/v1", false),
            ("https://example.com:bad/v1", false),
            ("https://example.com:0/v1", false),
            ("https://[::1/v1", false),
            ("https://[::1]x/v1", false),
            ("https://.example.com/v1", false),
            ("https://example..com/v1", false),
            ("http://[::1]/v1", true),
        ] {
            let error = route_base(chat, Some(endpoint)).unwrap_err();
            if http_loopback {
                assert!(error.contains("http://localhost") && error.contains("http://127.0.0.1"), "{error}");
            }
        }
    }

    #[test]
    fn local_routes_accept_only_loopback() {
        let ollama = route("ollama").unwrap();
        for (endpoint, base) in [
            ("http://127.0.0.1:11434/v1/", "http://127.0.0.1:11434/v1"),
            ("http://localhost:1234/v1", "http://localhost:1234/v1"),
            ("https://[::1]:9000/v1", "https://[::1]:9000/v1"),
            ("https://lab.localhost/v1", "https://lab.localhost/v1"),
            ("https://127.4.5.6/v1", "https://127.4.5.6/v1"),
            ("https://localhost.:9000/v1", "https://localhost.:9000/v1"),
        ] {
            assert_eq!(route_base(ollama, Some(endpoint)).unwrap(), base, "{endpoint}");
        }
        for (endpoint, http_loopback) in [
            ("https://remote.example/v1", false),
            ("http://remote.example/v1", false),
            ("https://localhost.evil.com/v1", false),
            ("http://127.0.0.1@evil.com/v1", false),
            ("http://127.1/v1", false),
            ("http://2130706433/v1", false),
            ("http://lab.localhost/v1", false),
            ("http://127.4.5.6/v1", false),
            ("http://localhost.:9000/v1", false),
            ("https:///v1", false),
            ("https://:443/v1", false),
            ("https://[::1/v1", false),
            ("https://example.com:bad/v1", false),
            ("http://[::1]:9000/v1", true),
        ] {
            let error = route_base(ollama, Some(endpoint)).unwrap_err();
            if http_loopback {
                assert!(error.contains("http://localhost") && error.contains("http://127.0.0.1"), "{error}");
            }
        }
    }

    #[test]
    fn destinations_name_the_effective_host() {
        for (id, base, want) in [
            ("chrome-ai", "", "on this device"),
            ("ollama", "http://127.0.0.1:11434/v1", "on this device"),
            ("ollama", "https://remote.example/v1", "remote.example"),
            ("chat", "http://localhost:9000/v1", "on this device"),
            ("chat", "http://127.0.0.1:9000/v1", "on this device"),
            ("chat", "https://[::1]:9000/v1", "on this device"),
            ("chat", "http://localhost.evil.com/v1", "localhost.evil.com"),
            ("chat", "https://LOCALHOST./v1", "on this device"),
            ("chat", "https://api.example.com:8443/v1", "api.example.com"),
            ("chat", "https://[2001:db8::1]/v1", "[2001:db8::1]"),
            ("chat", "https://127.1/v1", "127.1"),
            ("chat", "https://2130706433/v1", "2130706433"),
            ("chat", "https://localhost.:9000/v1", "on this device"),
            ("chat", "https:///v1", "the endpoint you set"),
            ("chat", "", "the endpoint you set"),
        ] {
            assert_eq!(destination(route(id).unwrap(), base), want, "{id} {base}");
        }
    }
}
