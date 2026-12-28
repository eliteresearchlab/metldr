//! An OpenAI Responses client: streams text, browser tool calls, tables and generated answer
//! source, and keeps finalized reasoning.

use metldr_browser_tools::{BROWSER_POLICY, Invocation, decode_call, definitions};
use metldr_conversation::{ALL_REASONING, DECLINED, STEP_TOO_LONG, TextEvent, Usage};
use metldr_sse::{Bounds, Reply, Result, Turn, Wire};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[cfg(test)]
mod checks;
mod generated;
mod presentation;

pub use presentation::{
    Presentation, PresentationContent, PresentationConversation, PresentationInvocation,
    PresentationProgress,
};

pub type Client = metldr_sse::Client<Responses>;

struct Completed {
    output: Vec<Value>,
    calls: Vec<FunctionCall>,
    /// Text that waited behind a call.
    deferred: Vec<TextEvent>,
    usage: Usage,
    cut: bool,
}

struct FunctionCall {
    id: String,
    name: String,
    arguments: Value,
    generated: Option<metldr_conversation::CompleteSource>,
}

#[derive(Default)]
struct Text {
    value: String,
    done: bool,
    emitted: usize,
}

struct Item {
    initial: Value,
    done: Option<Value>,
    arguments: String,
    arguments_done: bool,
    text: BTreeMap<u64, Text>,
    generated: Option<generated::GeneratedArguments>,
}

/// One streamed response.
#[derive(Default)]
pub struct Responses {
    identity: Option<(String, String)>,
    sequence: Option<u64>,
    items: BTreeMap<u64, Item>,
    terminal: Option<Vec<Value>>,
    events: usize,
    text_bytes: usize,
    emit_item: u64,
    emit_part: u64,
    bounds: Bounds,
    pause_at_call: bool,
    cut: bool,
    usage: Usage,
}

fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| "invalid Responses string field".into())
}

fn identity(value: &Value, key: &str) -> Result<String> {
    let text = string(value, key)?;
    if text.is_empty() || text.len() > 256 || text.chars().any(char::is_control) {
        return Err("invalid Responses identity".into());
    }
    Ok(text.into())
}

fn index(value: &Value, key: &str, bound: u64) -> Result<u64> {
    value[key]
        .as_u64()
        .filter(|v| *v < bound)
        .ok_or_else(|| "invalid Responses output index".into())
}

/// Whether `model` saves a prompt only at message ends and marked places: GPT-5.6 and later.
/// Older models save every long prompt by its start and take no marks.
fn saves_on_request(model: &str) -> bool {
    let Some(version) = model.strip_prefix("gpt-") else { return false };
    let version = version.split('-').next().unwrap_or_default();
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    let number = |text: &str| text.parse::<u32>().ok();
    number(major).zip(number(minor)).is_some_and(|version| version >= (5, 6))
}

impl Wire for Responses {
    const NAME: &'static str = "Responses";
    const HISTORY: &'static str = "input";
    /// The last event repeats the whole reply.
    const EVENT: usize = 1_048_576;

    type Events = Vec<TextEvent>;

    fn browse(model: &str, context: String) -> Value {
        let tools: Vec<_> = definitions()
            .into_iter()
            .map(|definition| {
                // Strict mode refuses a schema with optional properties; `decode_call` checks
                // every argument instead.
                json!({"type":"function","name":definition.name,"strict":false,
                    "description":definition.description,"parameters":definition.input_schema})
            })
            .collect();
        json!({"model":model,"instructions":BROWSER_POLICY,
            "input":[{"role":"user","content":[{"type":"input_text","text":context}]}],
            "stream":true,"store":false,"include":["reasoning.encrypted_content"],
            "parallel_tool_calls":false,"truncation":"disabled",
            "max_output_tokens":Self::STEP.tokens,"tools":tools})
    }

    fn text(model: &str, tokens: u32, system: &str, turns: &[Turn<'_>]) -> Value {
        let mut input = Vec::with_capacity(turns.len());
        for turn in turns {
            let (role, kind) = match turn.assistant {
                true => ("assistant", "output_text"),
                false => ("user", "input_text"),
            };
            let (shared, rest) = turn.parts();
            let mut content = match shared.filter(|_| saves_on_request(model)) {
                Some(shared) => json!([
                    {"type":kind,"text":shared,"prompt_cache_breakpoint":{"mode":"explicit"}},
                    {"type":kind,"text":rest}]),
                None => json!([{"type":kind,"text":turn.text}]),
            };
            for data in turn.pictures {
                content.as_array_mut().unwrap().push(json!({
                    "type":"input_image","image_url":format!("data:image/jpeg;base64,{data}")
                }));
            }
            let mut message = json!({"role":role});
            message["content"] = content;
            input.push(message);
        }
        let mut request = json!({"model":model,"instructions":system,
            "stream":true,"store":false,"truncation":"disabled","max_output_tokens":tokens});
        request["input"] = Value::Array(input);
        request
    }

    fn answer(history: &mut Vec<Value>, id: &str, output: String) {
        history.push(json!({"type":"function_call_output","call_id":id,"output":output}));
    }

    fn new(bounds: Bounds) -> Self {
        Self { bounds, ..Self::default() }
    }

    fn frame(&mut self, event: &str, data: &str) -> Result<Vec<TextEvent>> {
        if self.terminal.is_some() {
            return Err("Responses event after completion".into());
        }
        self.events += 1;
        if self.events > self.bounds.events {
            return Err("Responses event count exceeds bound".into());
        }
        let value: Value =
            serde_json::from_str(data).map_err(|_| "invalid Responses event JSON")?;
        let kind = string(&value, "type")?;
        if !event.is_empty() && event != kind {
            return Err("Responses event envelope mismatch".into());
        }
        let sequence = value["sequence_number"]
            .as_u64()
            .ok_or("missing Responses sequence")?;
        if self.sequence.is_some_and(|previous| sequence <= previous) {
            return Err("Responses event sequence repeated or reversed".into());
        }
        self.sequence = Some(sequence);
        if kind == "response.created" {
            if self.identity.is_some() {
                return Err("duplicate Responses creation".into());
            }
            let response = &value["response"];
            if response["object"] != "response" || response["store"] != false {
                return Err("invalid Responses creation envelope".into());
            }
            self.identity = Some((identity(response, "id")?, identity(response, "model")?));
            return Ok(Vec::new());
        }
        if self.identity.is_none() {
            return Err("Responses event before creation".into());
        }
        match kind {
            "response.output_item.added" => {
                let at = index(&value, "output_index", 64)?;
                let initial = value["item"].clone();
                let id = identity(&initial, "id")?;
                if self.items.contains_key(&at)
                    || self.items.values().any(|i| i.initial["id"] == id)
                    || !matches!(
                        initial["type"].as_str(),
                        Some("message" | "reasoning" | "function_call")
                    )
                {
                    return Err("duplicate or unsupported Responses output item".into());
                }
                let arguments = if initial["type"] == "function_call" {
                    identity(&initial, "call_id")?;
                    identity(&initial, "name")?;
                    string(&initial, "arguments")?.to_owned()
                } else {
                    String::new()
                };
                if arguments.len() > self.bounds.block {
                    return Err("Responses arguments exceed bound".into());
                }
                let generated = (self.pause_at_call
                    && initial["type"] == "function_call"
                    && initial["name"] == "generateSandboxedUi")
                    .then(|| generated::GeneratedArguments::new(self.bounds.block));
                self.items.insert(
                    at,
                    Item {
                        initial,
                        done: None,
                        arguments,
                        arguments_done: false,
                        text: BTreeMap::new(),
                        generated,
                    },
                );
            }
            "response.function_call_arguments.delta" => {
                let argument_limit = self.bounds.block;
                let item = self.item(&value, "function_call")?;
                let delta = string(&value, "delta")?;
                if item.arguments_done
                    || item.arguments.len().saturating_add(delta.len()) > argument_limit
                {
                    return Err("invalid Responses argument delta".into());
                }
                item.arguments.push_str(delta);
            }
            "response.function_call_arguments.done" => {
                let item = self.item(&value, "function_call")?;
                if item.arguments_done || item.arguments != string(&value, "arguments")? {
                    return Err("Responses completed arguments differ".into());
                }
                item.arguments_done = true;
            }
            "response.output_text.delta" | "response.output_text.done" => {
                let at = index(&value, "content_index", 16)?;
                if kind.ends_with(".delta") {
                    let delta = string(&value, "delta")?;
                    self.text_bytes = self.text_bytes.saturating_add(delta.len());
                    if self.text_bytes > self.bounds.text {
                        return Err("Responses text exceeds bound".into());
                    }
                    let text = self.item(&value, "message")?.text.entry(at).or_default();
                    if text.done {
                        return Err("Responses text after completion".into());
                    }
                    text.value.push_str(delta);
                } else {
                    let text = self.item(&value, "message")?.text.entry(at).or_default();
                    if text.done || text.value != string(&value, "text")? {
                        return Err("Responses completed text differs".into());
                    }
                    text.done = true;
                }
            }
            "response.output_item.done" => {
                let at = index(&value, "output_index", 64)?;
                let item = self
                    .items
                    .get_mut(&at)
                    .ok_or("unknown completed Responses item")?;
                let done = &value["item"];
                if item.done.is_some()
                    || done["id"] != item.initial["id"]
                    || done["type"] != item.initial["type"]
                {
                    return Err("Responses completed item identity differs".into());
                }
                match done["type"].as_str() {
                    Some("function_call") => {
                        if !item.arguments_done
                            || done
                                .get("status")
                                .is_some_and(|status| status != "completed")
                            || done["call_id"] != item.initial["call_id"]
                            || done["name"] != item.initial["name"]
                            || string(done, "arguments")? != item.arguments
                        {
                            return Err("Responses completed call differs".into());
                        }
                    }
                    Some("message") => {
                        let cut = self.bounds.cut && done["status"] == "incomplete";
                        if !(cut || done["status"] == "completed") || done["role"] != "assistant" {
                            return Err("invalid Responses assistant message".into());
                        }
                        let content = done["content"]
                            .as_array()
                            .ok_or("invalid Responses message content")?;
                        if content.iter().any(|part| part["type"] == "refusal") {
                            return Err(DECLINED.into());
                        }
                        if content.len() != item.text.len() {
                            return Err("Responses text content mismatch".into());
                        }
                        for (at, part) in content.iter().enumerate() {
                            let text = item
                                .text
                                .get(&(at as u64))
                                .ok_or("missing Responses text")?;
                            if part["type"] != "output_text"
                                || !text.done
                                || part["text"] != text.value
                            {
                                return Err("Responses text content mismatch".into());
                            }
                        }
                    }
                    Some("reasoning") => {}
                    _ => return Err("unsupported Responses completed item".into()),
                }
                item.done = Some(done.clone());
            }
            "response.completed" => {
                let response = &value["response"];
                let (id, model) = self.identity.as_ref().ok_or("missing Responses identity")?;
                if response["id"] != *id
                    || response["model"] != *model
                    || response["object"] != "response"
                    || response["store"] != false
                    || response["status"] != "completed"
                    || !response["error"].is_null()
                    || !response["incomplete_details"].is_null()
                {
                    return Err("invalid Responses terminal envelope".into());
                }
                let output = response["output"]
                    .as_array()
                    .ok_or("missing Responses terminal output")?;
                if output.len() != self.items.len() {
                    return Err("Responses terminal output count differs".into());
                }
                for (at, done) in output.iter().enumerate() {
                    if self.items.get(&(at as u64)).and_then(|i| i.done.as_ref()) != Some(done) {
                        return Err("Responses terminal output differs".into());
                    }
                }
                self.usage = usage(&response["usage"])?;
                self.terminal = Some(output.clone());
            }
            "response.incomplete" => {
                match value["response"]["incomplete_details"]["reason"].as_str() {
                    Some("max_output_tokens") if self.bounds.cut => {}
                    Some("max_output_tokens") => return Err(STEP_TOO_LONG.into()),
                    Some("content_filter") => return Err(DECLINED.into()),
                    _ => return Err("Responses did not complete successfully".into()),
                }
                self.cut_short();
                self.usage = usage(&value["response"]["usage"])?;
            }
            "response.failed" | "error" => {
                return Err("Responses did not complete successfully".into());
            }
            // The service adds events; the completed items are checked either way.
            _ => {}
        }
        Ok(self.emit_ready())
    }

    fn finish(self) -> Result<Reply> {
        let done = self.complete()?;
        let decode = |call: FunctionCall| -> Result<_> {
            Ok(Invocation { id: call.id, call: decode_call(&call.name, call.arguments)? })
        };
        Ok(Reply {
            history: done.output,
            calls: done.calls.into_iter().map(decode).collect::<Result<_>>()?,
            usage: Some(done.usage),
            cut: done.cut,
        })
    }
}

impl Responses {
    /// Reads a response that may hold a presentation; text behind one waits until it is saved.
    fn presentation(bounds: Bounds) -> Self {
        Self { bounds, pause_at_call: true, ..Self::default() }
    }

    fn item(&mut self, value: &Value, kind: &str) -> Result<&mut Item> {
        let index = index(value, "output_index", 64)?;
        let item = self
            .items
            .get_mut(&index)
            .ok_or("unknown Responses output item")?;
        if item.done.is_some()
            || item.initial["type"] != kind
            || item.initial["id"].as_str() != Some(string(value, "item_id")?)
        {
            return Err("Responses output item identity changed".into());
        }
        Ok(item)
    }

    /// Closes a reply that stopped at its token limit; the text that arrived is the reply.
    fn cut_short(&mut self) {
        self.cut = true;
        let mut output = Vec::new();
        for item in self.items.values_mut() {
            item.text.values_mut().for_each(|text| text.done = true);
            if item.initial["type"] == "message" {
                let part = |text: &Text| json!({"type":"output_text","text":text.value});
                let content: Vec<_> = item.text.values().map(part).collect();
                output.push(json!({"type":"message","content":content}));
            }
            item.done.get_or_insert(Value::Null);
        }
        self.terminal = Some(output);
    }

    fn emit_ready(&mut self) -> Vec<TextEvent> {
        let mut output = Vec::new();
        while let Some(item) = self.items.get_mut(&self.emit_item) {
            if self.pause_at_call && item.initial["type"] == "function_call" {
                break;
            }
            if item.initial["type"] != "message" {
                if item.done.is_none() {
                    break;
                }
                self.emit_item += 1;
                self.emit_part = 0;
                continue;
            }
            if let Some(text) = item.text.get_mut(&self.emit_part) {
                if text.emitted < text.value.len() {
                    output.push(TextEvent::Delta(text.value[text.emitted..].to_owned()));
                }
                text.emitted = text.value.len();
                if !text.done {
                    break;
                }
                self.emit_part += 1;
            } else if item.done.is_some() && self.emit_part >= item.text.len() as u64 {
                let snapshot = item.text.values().fold(String::new(), |mut output, part| {
                    output.push_str(&part.value);
                    output
                });
                if !snapshot.is_empty() {
                    output.push(TextEvent::Final(snapshot));
                }
                self.emit_item += 1;
                self.emit_part = 0;
            } else {
                break;
            }
        }
        output
    }

    fn presentation_progress(&mut self) -> Result<Option<PresentationProgress>> {
        let Some(item) = self.items.get_mut(&self.emit_item) else {
            return Ok(None);
        };
        let Some(decoder) = &mut item.generated else {
            return Ok(None);
        };
        let Some(progress) = decoder.push(&item.arguments)? else {
            return Ok(None);
        };
        Ok(Some(PresentationProgress {
            call_id: identity(&item.initial, "call_id")?,
            surface_id: progress.surface_id,
            content: progress.content,
        }))
    }

    fn complete(mut self) -> Result<Completed> {
        let output = self
            .terminal
            .take()
            .ok_or("Responses stream ended without completion")?;
        let mut text = false;
        let mut calls = Vec::new();
        for item in &output {
            if item["type"] == "message" {
                for part in item["content"]
                    .as_array()
                    .ok_or("invalid Responses message")?
                {
                    text |= !string(part, "text")?.is_empty();
                }
            } else if item["type"] == "function_call" {
                let id = identity(item, "call_id")?;
                let raw_arguments = string(item, "arguments")?;
                let arguments = serde_json::from_str(raw_arguments)
                    .map_err(|_| "invalid Responses function arguments JSON")?;
                let generated = self
                    .items
                    .values_mut()
                    .find(|source| source.initial["call_id"] == id)
                    .and_then(|source| source.generated.take())
                    .map(|decoder| decoder.finish(raw_arguments))
                    .transpose()
                    .map_err(|error| -> Box<dyn std::error::Error + Send + Sync> { error.into() })?
                    .map(|(_, content)| content);
                calls.push(FunctionCall {
                    id,
                    name: string(item, "name")?.into(),
                    arguments,
                    generated,
                });
            }
        }
        if self.cut && !text {
            return Err(ALL_REASONING.into());
        }
        if calls.is_empty() && !text {
            return Err("Responses completed without a result".into());
        }
        self.pause_at_call = false;
        let deferred = self.emit_ready();
        Ok(Completed {
            output,
            calls,
            deferred,
            usage: self.usage,
            cut: self.cut,
        })
    }
}

fn usage(value: &Value) -> Result<Usage> {
    let count = |value: &Value| match value {
        Value::Null => Ok::<_, Box<dyn std::error::Error + Send + Sync>>(None),
        value => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| "invalid Responses usage count".into()),
    };
    Ok(Usage {
        input: count(&value["input_tokens"])?,
        cached: count(&value["input_tokens_details"]["cached_tokens"])?,
        written: count(&value["input_tokens_details"]["cache_write_tokens"])?,
        output: count(&value["output_tokens"])?,
        reasoning: count(&value["output_tokens_details"]["reasoning_tokens"])?,
    })
}
