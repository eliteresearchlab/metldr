use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::Phase;
use crate::{Prompt, Result, TextEvent, sse, stream};
use metldr_browser_tools::{BROWSER_POLICY, definitions};
use stream::Turn;

pub struct PresentationConversation {
    pub(super) client: Client,
    pub(super) request: Value,
    pub(super) phase: Phase,
    pub(super) usage: Option<crate::Usage>,
}

pub struct PresentationInvocation {
    pub id: String,
    pub presentation: Presentation,
}

pub struct Presentation {
    pub surface_id: String,
    pub content: PresentationContent,
}

pub enum PresentationContent {
    Table(metldr_conversation::Table),
    Chart(metldr_conversation::Chart),
    Generated(metldr_conversation::CompleteSource),
}

pub struct PresentationProgress {
    pub call_id: String,
    pub surface_id: String,
    pub content: metldr_conversation::GeneratedAnswer,
}

#[derive(Clone, Copy)]
pub(super) struct Bounds {
    request: usize,
    sse: usize,
    pause_at_call: bool,
    response: sse::Bounds,
}

pub(super) const BROWSER_BOUNDS: Bounds = Bounds {
    request: 131_072,
    sse: 131_072,
    pause_at_call: false,
    response: sse::Bounds::STEP,
};
const PRESENTATION_BOUNDS: Bounds = Bounds {
    request: 2_097_152,
    sse: 1_048_576,
    pause_at_call: true,
    response: sse::Bounds {
        block: 393_216,
        events: 65_536,
        stream: 8_388_608,
        ..sse::Bounds::STEP
    },
};

pub struct Client {
    http: sse::http::Http,
    model: String,
    bounds: sse::Bounds,
}

impl Client {
    pub fn new(
        endpoint: &str,
        model: &str,
        bearer_token: &str,
        trust_ca_pem: Option<&[u8]>,
    ) -> Result<Self> {
        let url = reqwest::Url::parse(endpoint).map_err(|_| "invalid Responses endpoint")?;
        if endpoint.len() > 1024
            || url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.port() == Some(0)
        {
            return Err("invalid Responses endpoint".into());
        }
        if model.is_empty() || model.len() > 128 || !model.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("invalid Responses model".into());
        }
        if bearer_token.is_empty()
            || bearer_token.len() > 4096
            || !bearer_token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err("invalid Responses credential".into());
        }
        let authorization = format!("Bearer {bearer_token}");
        let http = sse::http::Http::new(sse::http::Options {
            provider: "Responses",
            url: url.as_str(),
            timeout_secs: sse::Bounds::STEP.secs,
            localhost_port: None,
            trust_ca_pem,
            headers: &[],
            secret: Some(("authorization", &authorization)),
        })?;
        Ok(Self {
            http,
            model: model.into(),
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
        // The last event repeats the whole reply.
        let bounds = Bounds {
            sse: 1_048_576,
            response: self.bounds,
            ..BROWSER_BOUNDS
        };
        let turn = self
            .send(
                &self.text_request(system, turns),
                stop,
                &mut emit,
                bounds,
                |_| Err("unexpected Responses presentation progress".into()),
            )
            .await?;
        if turn.call.is_some() {
            return Err("Responses text request returned a tool call".into());
        }
        if turn.cut {
            TextEvent::cut_short().into_iter().try_for_each(emit)?;
        }
        Ok(turn.usage)
    }

    pub(super) fn text_request(&self, system: &str, turns: &[sse::Turn<'_>]) -> Value {
        let mut input = Vec::with_capacity(turns.len());
        for turn in turns {
            let (role, kind) = match turn.assistant {
                true => ("assistant", "output_text"),
                false => ("user", "input_text"),
            };
            let (shared, rest) = turn.parts();
            let content = match shared.filter(|_| saves_on_request(&self.model)) {
                Some(shared) => json!([
                    {"type":kind,"text":shared,"prompt_cache_breakpoint":{"mode":"explicit"}},
                    {"type":kind,"text":rest}]),
                None => json!([{"type":kind,"text":turn.text}]),
            };
            input.push(json!({"role":role,"content":content}));
        }
        json!({"model":self.model,"instructions":system,"input":input,
            "stream":true,"store":false,"truncation":"disabled","max_output_tokens":self.bounds.tokens})
    }

    pub fn start_presentation(self, system: &str, input: &str) -> Result<PresentationConversation> {
        let row = json!({"type":"array","maxItems":12,"items":{"type":"string","maxLength":2000}});
        let component = json!({"type":"object","properties":{
            "id":{"type":"string","enum":["root"]},"component":{"type":"string","enum":["Table"]},
            "title":{"type":"string","maxLength":300},
            "columns":{"type":"array","minItems":1,"maxItems":12,"items":{"type":"string","maxLength":200}},
            "rows":{"type":"array","maxItems":200,"items":row},
            "source":{"type":"string","maxLength":1000}},
            "required":["id","component","title","columns","rows","source"],"additionalProperties":false});
        let parameters = json!({"type":"object","properties":{
            "catalogId":{"type":"string","enum":["copilotkit://open-generative-ui-tables"]},
            "surfaceId":{"type":"string","minLength":1,"maxLength":256},
            "components":{"type":"array","minItems":1,"maxItems":1,"items":component}},
            "required":["catalogId","surfaceId","components"],"additionalProperties":false});
        let request = json!({"model":self.model,"instructions":system,
            "input":[{"role":"user","content":[{"type":"input_text","text":input}]}],
            "stream":true,"store":false,"include":["reasoning.encrypted_content"],
            "parallel_tool_calls":false,"truncation":"disabled","max_output_tokens":8192,
            "tools":[{"type":"function","name":"render_a2ui","description":"Render one validated table.","strict":true,
                "parameters":parameters}, chart_tool("barChart"), chart_tool("pieChart"), generated_tool()]});
        if serde_json::to_vec(&request)?.len() > PRESENTATION_BOUNDS.request {
            return Err("Responses request exceeds bound".into());
        }
        Ok(PresentationConversation {
            client: self,
            request,
            phase: Phase::Ready,
            usage: None,
        })
    }

    pub(super) fn request(&self, prompt: Prompt<'_>) -> Value {
        let context = json!({"instruction":prompt.instruction,"source":{
            "title":prompt.title,"url":prompt.url,"text":prompt.text}});
        let tools: Vec<_> = definitions().into_iter().map(|definition| {
            let mut parameters = definition.input_schema;
            if parameters.get("required").is_none() { parameters["required"] = json!([]); }
            json!({"type":"function","name":definition.name,"description":definition.description,
                "parameters":parameters,"strict":true})
        }).collect();
        json!({"model":self.model,"instructions":BROWSER_POLICY,
            "input":[{"role":"user","content":[{"type":"input_text","text":context.to_string()}]}],
            "stream":true,"store":false,"include":["reasoning.encrypted_content"],
            "parallel_tool_calls":false,"truncation":"disabled","max_output_tokens":2048,
            "tools":tools})
    }

    pub(super) async fn send(
        &self,
        request: &Value,
        stop: &AtomicBool,
        mut emit: impl FnMut(TextEvent) -> Result<()>,
        bounds: Bounds,
        mut progress: impl FnMut(PresentationProgress) -> Result<()>,
    ) -> Result<Turn> {
        cancelled(stop)?;
        let body = serde_json::to_vec(request)?;
        if body.len() > bounds.request {
            return Err("Responses request exceeds bound".into());
        }
        let events = self.http.events(body, stop).await?;
        let sse = sse::Sse::with_bound("Responses", bounds.sse);
        let mut state = stream::State::new(bounds.response, bounds.pause_at_call);
        let mut rendered = String::new();
        events
            .frames(stop, sse, bounds.response.stream, |event, data| -> Result<()> {
                for text_event in state.frame(event, data)? {
                    if let TextEvent::Delta(text) = &text_event {
                        rendered.push_str(text);
                    }
                    emit(text_event)?;
                }
                if let Some(update) = state.presentation_progress()? {
                    cancelled(stop)?;
                    progress(update)?;
                }
                Ok(())
            })
            .await?;
        let turn = state.finish()?;
        for event in &turn.deferred {
            if let TextEvent::Delta(text) = event {
                rendered.push_str(text);
            }
        }
        if rendered != turn.text {
            return Err("Responses streamed text differs from completed output".into());
        }
        Ok(turn)
    }
}

impl PresentationConversation {
    /// Usage from the most recent completed response.
    pub fn usage(&self) -> Option<crate::Usage> {
        self.usage
    }

    pub async fn next(
        &mut self,
        stop: &AtomicBool,
        emit: impl FnMut(TextEvent) -> Result<()>,
        progress: impl FnMut(PresentationProgress) -> Result<()>,
    ) -> Result<Option<PresentationInvocation>> {
        match self.phase {
            Phase::Ready => {}
            Phase::Pending(_) => return Err("Responses tool result missing".into()),
            Phase::Closed => return Err("Responses conversation is closed".into()),
        }
        self.phase = Phase::Closed;
        let turn = self
            .client
            .send(&self.request, stop, emit, PRESENTATION_BOUNDS, progress)
            .await?;
        self.usage = Some(turn.usage);
        let Some(call) = turn.call.as_ref() else {
            return Ok(None);
        };
        let presentation = match (&call.name[..], &call.generated) {
            ("generateSandboxedUi", Some(source)) => Presentation {
                surface_id: call.arguments["surfaceId"]
                    .as_str()
                    .ok_or("missing generated surface identity")?
                    .into(),
                content: PresentationContent::Generated(source.clone()),
            },
            (_, None) => decode_presentation(&call.name, &call.arguments)?,
            _ => return Err("Responses presentation kind differs".into()),
        };
        let invocation = PresentationInvocation {
            id: call.id.clone(),
            presentation,
        };
        self.phase = Phase::Pending(turn);
        Ok(Some(invocation))
    }

    pub fn submit_tool_result(
        &mut self,
        result: &Value,
        mut emit: impl FnMut(TextEvent) -> Result<()>,
    ) -> Result<()> {
        if !matches!(self.phase, Phase::Pending(_)) {
            return Err("Responses conversation has no pending tool call".into());
        }
        let output = serde_json::to_string(result)?;
        if output.len() > 393_216 {
            return Err("Responses tool result exceeds bound".into());
        }
        let Phase::Pending(turn) = std::mem::replace(&mut self.phase, Phase::Closed) else {
            unreachable!()
        };
        let call = turn
            .call
            .as_ref()
            .ok_or("Responses turn has no tool call")?;
        let call_id = call.id.clone();
        self.request["input"]
            .as_array_mut()
            .ok_or("invalid Responses request history")?
            .extend(turn.output);
        self.request["input"]
            .as_array_mut()
            .ok_or("invalid Responses request history")?
            .push(json!({"type":"function_call_output","call_id":call_id,"output":output}));
        for event in turn.deferred {
            emit(event)?;
        }
        self.phase = Phase::Ready;
        Ok(())
    }
}

pub(super) fn decode_presentation(name: &str, args: &Value) -> Result<Presentation> {
    if matches!(name, "barChart" | "pieChart") {
        return decode_chart(name, args);
    }
    if name != "render_a2ui"
        || args.as_object().is_none_or(|v| v.len() != 3)
        || args["catalogId"] != "copilotkit://open-generative-ui-tables"
        || args["components"].as_array().is_none_or(|v| v.len() != 1)
    {
        return Err("invalid render_a2ui arguments".into());
    }
    let surface_id = args["surfaceId"]
        .as_str()
        .ok_or("invalid presentation surface id")?;
    if surface_id.is_empty()
        || surface_id.encode_utf16().count() > 256
        || surface_id.chars().any(char::is_control)
    {
        return Err("invalid presentation surface id".into());
    }
    let component = &args["components"][0];
    if component.as_object().is_none_or(|v| v.len() != 6)
        || component["id"] != "root"
        || component["component"] != "Table"
    {
        return Err("invalid presentation Table component".into());
    }
    let strings = |key: &str| -> Result<Vec<String>> {
        Ok(component[key]
            .as_array()
            .ok_or("invalid table array")?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "invalid table string".into())
            })
            .collect::<Result<Vec<_>>>()?)
    };
    let rows = component["rows"]
        .as_array()
        .ok_or("invalid table rows")?
        .iter()
        .map(|row| {
            row.as_array()
                .ok_or("invalid table row")?
                .iter()
                .map(|cell| {
                    cell.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "invalid table cell".into())
                })
                .collect::<Result<Vec<_>>>()
        })
        .collect::<Result<Vec<_>>>()?;
    let table = metldr_conversation::Table::new(
        component["title"]
            .as_str()
            .ok_or("invalid table title")?
            .into(),
        strings("columns")?,
        rows,
        component["source"]
            .as_str()
            .ok_or("invalid table source")?
            .into(),
    )
    .map_err(|_| "invalid presentation table")?;
    Ok(Presentation {
        surface_id: surface_id.into(),
        content: PresentationContent::Table(table),
    })
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawChartProps {
    title: String,
    description: String,
    data: Vec<metldr_conversation::ChartDatum>,
}

fn decode_chart(name: &str, args: &Value) -> Result<Presentation> {
    let props: RawChartProps =
        serde_json::from_value(args.clone()).map_err(|_| "invalid chart arguments")?;
    let kind = match name {
        "barChart" => metldr_conversation::ChartKind::Bar,
        "pieChart" => metldr_conversation::ChartKind::Pie,
        _ => return Err("unknown chart tool".into()),
    };
    let chart = metldr_conversation::Chart::new(kind, props.title, props.description, props.data)
        .map_err(|_| "invalid chart")?;
    Ok(Presentation {
        surface_id: "root".into(),
        content: PresentationContent::Chart(chart),
    })
}

fn chart_tool(name: &str) -> Value {
    json!({"type":"function","name":name,"description":"Render a chart from labeled numeric data.","strict":true,
        "parameters":{"type":"object","properties":{
            "title":{"type":"string","maxLength":300},
            "description":{"type":"string","maxLength":1000},
            "data":{"type":"array","maxItems":200,"items":{"type":"object","properties":{
                "label":{"type":"string","maxLength":200},"value":{"type":"number"}},
                "required":["label","value"],"additionalProperties":false}}},
            "required":["title","description","data"],"additionalProperties":false}})
}

fn generated_tool() -> Value {
    json!({"type":"function","name":"generateSandboxedUi","strict":true,
        "description":"Present an interactive answer in an isolated frame. Use self contained HTML, CSS and JavaScript. No network, credentials, extension APIs or browser controls are available. Put complete HTML fragments in order, reusable functions in jsFunctions and complete initialization expressions in jsExpressions. Controls operate locally; followup requests require a separate user action.",
        "parameters":{"type":"object","properties":{
            "surfaceId":{"type":"string","minLength":1,"maxLength":256},
            "initialHeight":{"type":["number","null"]},
            "css":{"type":"string","maxLength":262144},
            "html":{"type":"array","minItems":1,"maxItems":1024,"items":{"type":"string","maxLength":262144}},
            "jsFunctions":{"type":"string","maxLength":262144},
            "jsExpressions":{"type":"array","maxItems":1024,"items":{"type":"string","maxLength":262144}}},
            "required":["surfaceId","initialHeight","css","html","jsFunctions","jsExpressions"],
            "additionalProperties":false}})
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

fn cancelled(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        Err("Responses request cancelled".into())
    } else {
        Ok(())
    }
}
