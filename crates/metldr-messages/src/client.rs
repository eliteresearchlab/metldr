use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;

use crate::{Prompt, Result, TextEvent, sse, stream};
use metldr_browser_tools::{BROWSER_POLICY, definitions};
use stream::Turn;

pub struct Client {
    http: sse::http::Http,
    model: String,
    bounds: sse::Bounds,
}

impl Client {
    pub fn new(
        endpoint: &str,
        model: &str,
        api_key: &str,
        trust_ca_pem: Option<&[u8]>,
    ) -> Result<Self> {
        let http = sse::http::Http::new(sse::http::Options {
            provider: "Messages",
            endpoint,
            loopback: false,
            timeout_secs: sse::Bounds::STEP.secs,
            trust_ca_pem,
            headers: &[("anthropic-version", "2023-06-01")],
            credential: Some(sse::http::Credential::Header("x-api-key", api_key)),
        })?;
        Ok(Self {
            http,
            model: sse::http::model("Messages", model)?,
            bounds: sse::Bounds::STEP,
        })
    }

    /// Streams one text response without offering tools. Partial text can precede an error.
    pub async fn text(
        self,
        system: &str,
        input: &str,
        stop: &AtomicBool,
        emit: impl FnMut(TextEvent) -> Result<()>,
    ) -> Result<crate::Usage> {
        self.converse(system, &[sse::Turn::user(input)], stop, emit)
            .await
    }

    /// Streams the reply to a conversation that ends with the user's turn, without tools; the
    /// reply may be as long as `Bounds::REPLY` lets it.
    pub async fn turns(
        mut self,
        system: &str,
        turns: &[sse::Turn<'_>],
        stop: &AtomicBool,
        emit: impl FnMut(TextEvent) -> Result<()>,
    ) -> Result<crate::Usage> {
        self.bounds = sse::Bounds::REPLY;
        self.http.set_timeout(self.bounds.secs);
        self.converse(system, turns, stop, emit).await
    }

    async fn converse(
        self,
        system: &str,
        turns: &[sse::Turn<'_>],
        stop: &AtomicBool,
        mut emit: impl FnMut(TextEvent) -> Result<()>,
    ) -> Result<crate::Usage> {
        if turns.is_empty() || turns.len() > metldr_conversation::MAX_MESSAGES {
            return Err("text conversation has no turns or too many".into());
        }
        let turn = self
            .send(&self.text_request(system, turns), stop, &mut emit)
            .await?;
        if turn.call.is_some() {
            return Err("Messages text request returned a tool call".into());
        }
        if turn.cut {
            TextEvent::cut_short().into_iter().try_for_each(emit)?;
        }
        Ok(turn.usage)
    }

    pub(super) fn text_request(&self, system: &str, turns: &[sse::Turn<'_>]) -> Value {
        let mut messages = Vec::with_capacity(turns.len());
        let mut reused = false;
        for turn in turns {
            let role = if turn.assistant { "assistant" } else { "user" };
            let (shared, rest) = turn.parts();
            let mut content = Vec::with_capacity(2);
            if let Some(shared) = shared {
                reused = true;
                content.push(json!({"type":"text","text":shared,"cache_control":saved()}));
            }
            content.push(json!({"type":"text","text":rest}));
            messages.push(json!({"role":role,"content":content}));
        }
        let mut request = json!({"model":self.model,"system":system,
            "max_tokens":self.bounds.tokens,"stream":true,"messages":messages});
        // The next question repeats this whole conversation. A single request saves nothing,
        // since a write costs more than a plain read.
        if reused {
            request["cache_control"] = saved();
        }
        request
    }

    pub(super) fn request(&self, prompt: Prompt<'_>) -> Value {
        let context = json!({"instruction":prompt.instruction,"source":{
            "title":prompt.title,"url":prompt.url,"text":prompt.text}});
        let tools: Vec<_> = definitions()
            .into_iter()
            .map(|definition| {
                json!({"name":definition.name,"description":definition.description,
                "input_schema":definition.input_schema})
            })
            .collect();
        json!({"model":self.model,"system":BROWSER_POLICY,"max_tokens":2048,
            "stream":true,"tools":tools,"cache_control":saved(),
            "tool_choice":{"type":"auto","disable_parallel_tool_use":true},
            "messages":[{"role":"user","content":[{"type":"text","text":context.to_string()}]}]})
    }

    pub(super) async fn send(
        &self,
        request: &Value,
        stop: &AtomicBool,
        mut emit: impl FnMut(TextEvent) -> Result<()>,
    ) -> Result<Turn> {
        let events = self
            .http
            .events(serde_json::to_vec(request)?, 131_072, stop)
            .await?;
        let sse = sse::Sse::new("Messages");
        let mut state = stream::State::new(&self.model);
        state.bounds = self.bounds;
        let mut rendered = String::new();
        events
            .frames(stop, sse, self.bounds.stream, |event, data| -> Result<()> {
                if let Some(event) = state.frame(event, data)? {
                    if let TextEvent::Delta(text) = &event {
                        rendered.push_str(text);
                    }
                    emit(event)?;
                }
                Ok(())
            })
            .await?;
        let turn = state.finish()?;
        if rendered != turn.text {
            return Err("Messages streamed text differs from completed output".into());
        }
        if !turn.text.is_empty() {
            emit(TextEvent::Final(turn.text.clone()))?;
        }
        Ok(turn)
    }
}

/// Marks where the service saves the prompt so far; it stays for five minutes after each use.
fn saved() -> Value {
    json!({"type":"ephemeral"})
}
