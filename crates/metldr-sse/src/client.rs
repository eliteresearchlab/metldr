//! One client and one conversation for every provider. A provider says only what its protocol
//! does differently: how a request looks and how a response stream reads.

use crate::{
    Bounds, Sse, Turn,
    http::{Credential, Http, Options},
};
use metldr_browser_tools::{Call, Invocation, Prompt};
use metldr_conversation::{TextEvent, Usage};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    marker::PhantomData,
    ops::RangeInclusive,
    sync::atomic::AtomicBool,
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Shortest and longest silence, in seconds, that a connection may allow.
pub const TIMEOUT_SECS: RangeInclusive<u16> = 5..=600;
/// Bytes of one request: a page, the steps so far and the model's saved reasoning.
const REQUEST_MAX: usize = 524_288;
pub const RESULT_MAX: usize = 131_072;

/// A completed response.
pub struct Reply {
    /// What the next request repeats of it.
    pub history: Vec<Value>,
    pub calls: Vec<Invocation>,
    pub usage: Option<Usage>,
    /// Whether the text stopped at its token limit.
    pub cut: bool,
}

/// What one protocol does differently. A value reads one response.
pub trait Wire: Sized {
    /// Names the provider in every error, as in "Chat transport failed".
    const NAME: &'static str;
    /// The request field that holds the conversation.
    const HISTORY: &'static str;
    const HEADERS: &'static [(&'static str, &'static str)] = &[];
    /// Whether the endpoint may be a server on this machine, over plain HTTP and without a key.
    const LOCAL: bool = false;
    /// Bytes of one stream event.
    const EVENT: usize = 131_072;
    const STEP: Bounds = Bounds::STEP;
    const REPLY: Bounds = Bounds::REPLY;

    type Events: IntoIterator<Item = TextEvent>;

    fn credential(key: &str) -> Credential<'_> {
        Credential::Bearer(key)
    }
    /// The first request of a browser conversation, with the tools.
    fn browse(model: &str, context: String) -> Value;
    /// A request for an answer without tools.
    fn text(model: &str, tokens: u32, system: &str, turns: &[Turn<'_>]) -> Value;
    /// Adds the answer to call `id`.
    fn answer(history: &mut Vec<Value>, id: &str, output: String);

    fn new(bounds: Bounds) -> Self;
    fn frame(&mut self, event: &str, data: &str) -> Result<Self::Events>;
    fn finish(self) -> Result<Reply>;
}

pub struct Client<W> {
    pub http: Http,
    pub model: String,
    /// The silence this connection allows; without one, a step and a reply have their own.
    timeout_secs: Option<u16>,
    wire: PhantomData<fn() -> W>,
}

impl<W: Wire> Client<W> {
    pub fn new(
        endpoint: &str,
        model: &str,
        key: Option<&str>,
        trust_ca_pem: Option<&[u8]>,
        timeout_secs: Option<u16>,
    ) -> Result<Self> {
        if timeout_secs.is_some_and(|secs| !TIMEOUT_SECS.contains(&secs)) {
            return Err(format!("invalid {} response timeout", W::NAME).into());
        }
        if key.is_none() && !W::LOCAL {
            return Err(format!("{} needs a key", W::NAME).into());
        }
        let http = Http::new(Options {
            provider: W::NAME,
            endpoint,
            loopback: W::LOCAL,
            timeout_secs: timeout_secs.unwrap_or(W::STEP.secs),
            trust_ca_pem,
            headers: W::HEADERS,
            credential: key.map(W::credential),
        })?;
        Self::over(http, model, timeout_secs)
    }

    /// A client on the connection of an earlier one.
    pub fn over(http: Http, model: &str, timeout_secs: Option<u16>) -> Result<Self> {
        Ok(Self {
            http,
            model: crate::http::model(W::NAME, model)?,
            timeout_secs,
            wire: PhantomData,
        })
    }

    /// Opens a conversation that may use the browser tools.
    pub fn start(self, prompt: Prompt<'_>) -> Conversation<W> {
        let context = json!({"instruction":prompt.instruction,"source":{
            "title":prompt.title,"url":prompt.url,"text":prompt.text}});
        Conversation {
            request: W::browse(&self.model, context.to_string()),
            client: self,
            phase: Phase::Ready,
            seen: BTreeMap::new(),
            usage: None,
        }
    }

    /// Streams one text response without offering tools. Partial text can precede an error.
    pub async fn text(
        self,
        system: &str,
        input: &str,
        stop: &AtomicBool,
        emit: impl FnMut(TextEvent) -> Result<()>,
    ) -> Result<Usage> {
        self.converse(W::STEP, system, &[Turn::user(input)], stop, emit)
            .await
    }

    /// Streams the reply to a conversation that ends with the user's turn, without tools; the
    /// reply may be as long as `Wire::REPLY` lets it.
    pub async fn turns(
        self,
        system: &str,
        turns: &[Turn<'_>],
        stop: &AtomicBool,
        emit: impl FnMut(TextEvent) -> Result<()>,
    ) -> Result<Usage> {
        self.converse(W::REPLY, system, turns, stop, emit).await
    }

    async fn converse(
        mut self,
        bounds: Bounds,
        system: &str,
        turns: &[Turn<'_>],
        stop: &AtomicBool,
        mut emit: impl FnMut(TextEvent) -> Result<()>,
    ) -> Result<Usage> {
        if turns.is_empty() || turns.len() > metldr_conversation::MAX_MESSAGES {
            return Err("text conversation has no turns or too many".into());
        }
        self.http.set_timeout(self.timeout_secs.unwrap_or(bounds.secs));
        let pictures = turns.iter().flat_map(|t| t.pictures).map(String::len).sum::<usize>();
        let request = W::text(&self.model, bounds.tokens, system, turns);
        let reply = self.send(&request, pictures, bounds, stop, &mut emit).await?;
        if !reply.calls.is_empty() {
            return Err(format!("{} text request returned a tool call", W::NAME).into());
        }
        if reply.cut {
            TextEvent::cut_short().into_iter().try_for_each(emit)?;
        }
        Ok(reply.usage.unwrap_or_default())
    }

    async fn send(
        &self,
        request: &Value,
        pictures: usize,
        bounds: Bounds,
        stop: &AtomicBool,
        mut emit: impl FnMut(TextEvent) -> Result<()>,
    ) -> Result<Reply> {
        let body = serde_json::to_vec(request)?;
        let events = self.http.open_events(body, REQUEST_MAX + pictures, stop, pictures > 0).await?;
        let mut wire = W::new(bounds);
        events
            .frames(
                stop,
                Sse::with_bound(W::NAME, W::EVENT),
                bounds.stream,
                |event, data| -> Result<()> {
                    wire.frame(event, data)?.into_iter().try_for_each(&mut emit)
                },
            )
            .await?;
        wire.finish()
    }
}

/// A browser conversation: it owns the request history and the calls that wait for a result.
pub struct Conversation<W> {
    client: Client<W>,
    request: Value,
    phase: Phase,
    seen: BTreeMap<String, Call>,
    usage: Option<Usage>,
}

enum Phase {
    Ready,
    Queued(VecDeque<Invocation>),
    /// The first call runs; the rest follow it.
    Awaiting {
        id: String,
        calls: VecDeque<Invocation>,
    },
    /// After a failure or an interruption, so no request is ever sent twice.
    Closed,
}

impl<W: Wire> Conversation<W> {
    /// Queued tool calls share the response that supplied them.
    pub fn needs_request(&self) -> bool {
        matches!(self.phase, Phase::Ready)
    }

    /// The next call to run, or `None` after the final answer, whose text has reached `emit`.
    /// Calls that arrive together are handed out one by one, once the whole response is valid.
    pub async fn next(
        &mut self,
        stop: &AtomicBool,
        remaining_calls: usize,
        emit: impl FnMut(TextEvent) -> Result<()>,
    ) -> Result<Option<Invocation>> {
        let mut calls = match std::mem::replace(&mut self.phase, Phase::Closed) {
            Phase::Ready => {
                let reply = self.client.send(&self.request, 0, W::STEP, stop, emit).await?;
                self.usage = reply.usage;
                if reply.calls.is_empty() {
                    return Ok(None);
                }
                for Invocation { id, call } in &reply.calls {
                    let earlier = self.seen.insert(id.clone(), call.clone());
                    if earlier.is_some_and(|earlier| earlier != *call) {
                        let changed = "reused a tool identity with changed arguments";
                        return Err(format!("{} {changed}", W::NAME).into());
                    }
                }
                self.history().extend(reply.history);
                reply.calls.into()
            }
            Phase::Queued(calls) => calls,
            Phase::Awaiting { .. } => return Err(format!("{} tool result missing", W::NAME).into()),
            Phase::Closed => return Err(format!("{} conversation is closed", W::NAME).into()),
        };
        crate::http::stopped(W::NAME, stop)?;
        if calls.iter().map(|item| item.call.step_count()).sum::<usize>() > remaining_calls {
            return Err("browser task step limit reached".into());
        }
        let Some(next) = calls.pop_front() else {
            return Ok(None);
        };
        self.phase = Phase::Awaiting { id: next.id.clone(), calls };
        Ok(Some(next))
    }

    pub fn submit_tool_result(&mut self, result: &Value) -> Result<()> {
        let Phase::Awaiting { id, calls } = std::mem::replace(&mut self.phase, Phase::Closed) else {
            return Err(format!("{} conversation has no pending tool call", W::NAME).into());
        };
        let output = serde_json::to_string(result)?;
        if output.len() > RESULT_MAX {
            return Err(format!("{} tool result exceeds bound", W::NAME).into());
        }
        W::answer(self.history(), &id, output);
        self.phase = if calls.is_empty() {
            Phase::Ready
        } else {
            Phase::Queued(calls)
        };
        Ok(())
    }

    /// Usage from the most recent completed response.
    pub fn usage(&self) -> Option<Usage> {
        self.usage
    }

    fn history(&mut self) -> &mut Vec<Value> {
        self.request[W::HISTORY]
            .as_array_mut()
            .expect("a request holds its conversation")
    }

    #[cfg(test)]
    pub(crate) fn queue(&mut self, calls: impl Into<VecDeque<Invocation>>) {
        self.phase = Phase::Queued(calls.into());
    }

    #[cfg(test)]
    pub(crate) fn request(&self) -> &Value {
        &self.request
    }
}
