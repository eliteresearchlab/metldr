//! An Anthropic Messages API client with metldr's browser tools.

use metldr_browser_tools::{BROWSER_POLICY, Invocation, decode_call, definitions};
use metldr_conversation::{ALL_REASONING, DECLINED, STEP_TOO_LONG, TextEvent, Usage};
use metldr_sse::{Bounds, Reply, Result, Turn, Wire, http::Credential};
use serde_json::{Value, json};

#[cfg(test)]
mod checks;

pub type Client = metldr_sse::Client<Messages>;

struct Block {
    value: Value,
    arguments: Option<String>,
    emitted: usize,
    closed: bool,
}

/// One streamed message.
#[derive(Default)]
pub struct Messages {
    bounds: Bounds,
    started: bool,
    blocks: Vec<Block>,
    reason: Option<String>,
    stopped: bool,
    usage_seen: bool,
    output_tokens: u64,
    prompt: [Option<u64>; 3],
    events: usize,
    text_bytes: usize,
    cursor: usize,
}

fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .ok_or_else(|| "invalid Messages string".into())
}

fn identity(v: &Value, key: &str) -> Result<String> {
    let s = string(v, key)?;
    if s.is_empty() || s.len() > 128 || s.chars().any(char::is_control) {
        return Err("invalid Messages identity".into());
    }
    Ok(s.into())
}

/// Adds `extra` to the string at `key`, in place.
fn append(v: &mut Value, key: &str, extra: &str, bound: usize) -> Result<()> {
    if v.get(key).is_none() {
        v[key] = json!("");
    }
    let Value::String(text) = &mut v[key] else {
        return Err("invalid Messages string".into());
    };
    if text.len().saturating_add(extra.len()) > bound {
        return Err("Messages block exceeds bound".into());
    }
    text.push_str(extra);
    Ok(())
}

/// Marks where the service saves the prompt so far; it stays for five minutes after each use.
fn saved() -> Value {
    json!({"type":"ephemeral"})
}

impl Wire for Messages {
    const NAME: &'static str = "Messages";
    const HISTORY: &'static str = "messages";
    const HEADERS: &'static [(&'static str, &'static str)] = &[("anthropic-version", "2023-06-01")];

    type Events = Option<TextEvent>;

    fn credential(key: &str) -> Credential<'_> {
        Credential::Header("x-api-key", key)
    }

    fn browse(model: &str, context: String) -> Value {
        let tools: Vec<_> = definitions()
            .into_iter()
            .map(|definition| {
                json!({"name":definition.name,"description":definition.description,
                "input_schema":definition.input_schema})
            })
            .collect();
        json!({"model":model,"system":BROWSER_POLICY,"max_tokens":Self::STEP.tokens,
            "stream":true,"tools":tools,"cache_control":saved(),
            "tool_choice":{"type":"auto","disable_parallel_tool_use":true},
            "messages":[{"role":"user","content":[{"type":"text","text":context}]}]})
    }

    fn text(model: &str, tokens: u32, system: &str, turns: &[Turn<'_>]) -> Value {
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
            for data in turn.pictures {
                content.push(json!({"type":"image","source":{
                    "type":"base64","media_type":"image/jpeg","data":data
                }}));
            }
            content.push(json!({"type":"text","text":rest}));
            let mut message = json!({"role":role});
            message["content"] = Value::Array(content);
            messages.push(message);
        }
        let mut request = json!({"model":model,"system":system,
            "max_tokens":tokens,"stream":true});
        request["messages"] = Value::Array(messages);
        // The next question repeats this whole conversation. A single request saves nothing,
        // since a write costs more than a plain read.
        if reused {
            request["cache_control"] = saved();
        }
        request
    }

    fn answer(history: &mut Vec<Value>, id: &str, output: String) {
        let result = json!({"type":"tool_result","tool_use_id":id,"content":output});
        // Every result of one reply belongs to the message after it.
        match history.last_mut() {
            Some(last) if last["role"] == "user" => {
                last["content"].as_array_mut().expect("results are a list").push(result);
            }
            _ => history.push(json!({"role":"user","content":[result]})),
        }
    }

    fn new(bounds: Bounds) -> Self {
        Self { bounds, ..Self::default() }
    }

    fn frame(&mut self, event: &str, data: &str) -> Result<Option<TextEvent>> {
        self.events += 1;
        if self.events > self.bounds.events {
            return Err("Messages event count exceeds bound".into());
        }
        let value: Value = serde_json::from_str(data).map_err(|_| "invalid Messages event JSON")?;
        let kind = identity(&value, "type")?;
        if !event.is_empty() && event != kind {
            return Err("Messages event envelope mismatch".into());
        }
        if kind == "error" {
            return Err("Messages endpoint reported an error".into());
        }
        if !matches!(
            kind.as_str(),
            "message_start"
                | "content_block_start"
                | "content_block_delta"
                | "content_block_stop"
                | "message_delta"
                | "message_stop"
        ) {
            return Ok(None);
        }
        if self.stopped {
            return Err("Messages event after completion".into());
        }
        if kind == "message_start" {
            let message = &value["message"];
            if self.started
                || message["type"] != "message"
                || message["role"] != "assistant"
                || message["content"] != json!([])
                || !message["stop_reason"].is_null()
                || !message["stop_sequence"].is_null()
            {
                return Err("invalid Messages start".into());
            }
            identity(message, "id")?;
            message["usage"]["input_tokens"]
                .as_u64()
                .ok_or("invalid Messages input usage")?;
            self.usage(&message["usage"])?;
            self.started = true;
            return Ok(None);
        }
        if !self.started {
            return Err("Messages event before start".into());
        }
        match kind.as_str() {
            "content_block_start" => {
                if self.reason.is_some() {
                    return Err("Messages block after stop reason".into());
                }
                let at = value["index"]
                    .as_u64()
                    .ok_or("invalid Messages block index")?;
                if at != self.blocks.len() as u64 || at >= 64 {
                    return Err("duplicate or unordered Messages block".into());
                }
                let block = value["content_block"].clone();
                match string(&block, "type")? {
                    "text" => {
                        let text = string(&block, "text")?;
                        self.text_bytes = self.text_bytes.saturating_add(text.len());
                        if self.text_bytes > self.bounds.text {
                            return Err("Messages text exceeds bound".into());
                        }
                    }
                    "thinking" => {
                        if string(&block, "thinking")?.len() > self.bounds.block
                            || block
                                .get("signature")
                                .is_some_and(|v| v.as_str().is_none_or(|s| s.len() > self.bounds.block))
                        {
                            return Err("invalid Messages thinking block".into());
                        }
                    }
                    "redacted_thinking" => {
                        if string(&block, "data")?.len() > self.bounds.block {
                            return Err("Messages redacted data exceeds bound".into());
                        }
                    }
                    "tool_use" => {
                        let id = identity(&block, "id")?;
                        identity(&block, "name")?;
                        if !block["input"].is_object()
                            || block["input"].to_string().len() > 16_384
                            || self
                                .blocks
                                .iter()
                                .any(|b| b.value["type"] == "tool_use" && b.value["id"] == id)
                        {
                            return Err("invalid Messages tool block".into());
                        }
                    }
                    _ => return Err("unsupported Messages content block".into()),
                }
                self.blocks.push(Block {
                    value: block,
                    arguments: None,
                    emitted: 0,
                    closed: false,
                });
            }
            "content_block_delta" => {
                if self.reason.is_some() {
                    return Err("Messages delta after stop reason".into());
                }
                let at = value["index"]
                    .as_u64()
                    .ok_or("invalid Messages delta index")?;
                let block = usize::try_from(at)
                    .ok()
                    .and_then(|at| self.blocks.get_mut(at))
                    .ok_or("unknown Messages block")?;
                if block.closed {
                    return Err("Messages delta after block stop".into());
                }
                let delta = &value["delta"];
                match (string(&block.value, "type")?, string(delta, "type")?) {
                    ("text", "text_delta") => {
                        let text = string(delta, "text")?;
                        self.text_bytes = self.text_bytes.saturating_add(text.len());
                        if self.text_bytes > self.bounds.text {
                            return Err("Messages text exceeds bound".into());
                        }
                        append(&mut block.value, "text", text, self.bounds.text)?;
                    }
                    ("thinking", "thinking_delta") => {
                        append(&mut block.value, "thinking", string(delta, "thinking")?, self.bounds.block)?
                    }
                    ("thinking", "signature_delta") => {
                        append(&mut block.value, "signature", string(delta, "signature")?, self.bounds.block)?
                    }
                    ("tool_use", "input_json_delta") => {
                        if !block.value["input"]
                            .as_object()
                            .is_some_and(|o| o.is_empty())
                        {
                            return Err("Messages tool input mixed with fragments".into());
                        }
                        let text = string(delta, "partial_json")?;
                        let arguments = block.arguments.get_or_insert_with(String::new);
                        if arguments.len().saturating_add(text.len()) > 16_384 {
                            return Err("Messages arguments exceed bound".into());
                        }
                        arguments.push_str(text);
                    }
                    _ => return Err("unsupported or mismatched Messages delta".into()),
                }
            }
            "content_block_stop" => {
                if self.reason.is_some() {
                    return Err("Messages block stop after reason".into());
                }
                let at = value["index"]
                    .as_u64()
                    .ok_or("invalid Messages stop index")?;
                let block = usize::try_from(at)
                    .ok()
                    .and_then(|at| self.blocks.get_mut(at))
                    .ok_or("unknown stopped Messages block")?;
                if block.closed {
                    return Err("duplicate Messages block stop".into());
                }
                if let Some(arguments) = block.arguments.take() {
                    let input: Value = serde_json::from_str(&arguments)
                        .map_err(|_| "invalid Messages tool JSON")?;
                    if !input.is_object() {
                        return Err("Messages tool input is not an object".into());
                    }
                    block.value["input"] = input;
                }
                if block.value["type"] == "thinking"
                    && string(&block.value, "signature")?.is_empty()
                {
                    return Err("Messages thinking signature missing".into());
                }
                block.closed = true;
            }
            "message_delta" => {
                if self.blocks.iter().any(|b| !b.closed) {
                    return Err("Messages delta before block completion".into());
                }
                if let Some(reason) = value["delta"].get("stop_reason").filter(|v| !v.is_null()) {
                    let reason = reason.as_str().ok_or("invalid Messages stop reason")?;
                    match reason {
                        "end_turn" | "stop_sequence" | "tool_use" => {}
                        "max_tokens" | "model_context_window_exceeded" if self.bounds.cut => {}
                        "max_tokens" | "model_context_window_exceeded" => {
                            return Err(STEP_TOO_LONG.into());
                        }
                        "refusal" => return Err(DECLINED.into()),
                        _ => return Err("Messages did not complete successfully".into()),
                    }
                    if self.reason.as_ref().is_some_and(|old| old != reason) {
                        return Err("Messages stop reason changed".into());
                    }
                    self.reason = Some(reason.into());
                }
                if value["delta"]
                    .get("stop_sequence")
                    .is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| s.len() > 16_384))
                {
                    return Err("invalid Messages stop sequence".into());
                }
                self.usage(&value["usage"])?;
                self.usage_seen = true;
            }
            "message_stop" => {
                if self.reason.is_none()
                    || !self.usage_seen
                    || self.blocks.iter().any(|b| !b.closed)
                {
                    return Err("Messages stopped before completion".into());
                }
                self.stopped = true;
                let blocks = self.blocks.iter();
                let text: String = blocks.filter_map(|b| b.value["text"].as_str()).collect();
                return Ok((!text.is_empty()).then_some(TextEvent::Final(text)));
            }
            _ => unreachable!(),
        }
        Ok(self.emit_ready())
    }

    fn finish(self) -> Result<Reply> {
        if !self.stopped {
            return Err("Messages stream ended without completion".into());
        }
        let mut content = Vec::new();
        let mut calls = Vec::new();
        let mut text = false;
        for block in self.blocks {
            match block.value["type"].as_str() {
                Some("text") => text |= !string(&block.value, "text")?.is_empty(),
                Some("tool_use") => {
                    calls.push(Invocation {
                        id: identity(&block.value, "id")?,
                        call: decode_call(
                            string(&block.value, "name")?,
                            block.value["input"].clone(),
                        )?,
                    });
                }
                _ => {}
            }
            content.push(block.value);
        }
        let reason = self.reason.as_deref();
        let cut = matches!(reason, Some("max_tokens" | "model_context_window_exceeded"));
        if cut && !text {
            return Err(ALL_REASONING.into());
        }
        if (reason == Some("tool_use")) == calls.is_empty() || (calls.is_empty() && !text)
        {
            return Err("Messages stop reason and output disagree".into());
        }
        let [fresh, written, read] = self.prompt;
        let input = (fresh.is_some() || written.is_some() || read.is_some()).then(|| {
            [fresh, written, read]
                .into_iter()
                .flatten()
                .fold(0u64, u64::saturating_add)
        });
        Ok(Reply {
            history: vec![json!({"role":"assistant","content":content})],
            calls,
            cut,
            usage: Some(Usage {
                input,
                cached: read,
                written,
                output: Some(self.output_tokens),
                reasoning: None,
            }),
        })
    }
}

impl Messages {
    fn usage(&mut self, value: &Value) -> Result<()> {
        let output = value["output_tokens"]
            .as_u64()
            .ok_or("invalid Messages output usage")?;
        if output < self.output_tokens {
            return Err("Messages output usage decreased".into());
        }
        for (slot, key) in self.prompt.iter_mut().zip([
            "input_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ]) {
            if let Some(v) = value.get(key) {
                *slot = Some(v.as_u64().ok_or("invalid Messages usage count")?);
            }
        }
        self.output_tokens = output;
        Ok(())
    }

    fn emit_ready(&mut self) -> Option<TextEvent> {
        let mut text = String::new();
        while let Some(block) = self.blocks.get_mut(self.cursor) {
            if block.value["type"] == "text" {
                let current = block.value["text"].as_str().expect("validated text block");
                text.push_str(&current[block.emitted..]);
                block.emitted = current.len();
                if !block.closed {
                    break;
                }
            } else if !block.closed {
                break;
            }
            self.cursor += 1;
        }
        (!text.is_empty()).then_some(TextEvent::Delta(text))
    }
}
