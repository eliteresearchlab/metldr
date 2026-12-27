//! Answers shown as a table, a chart or a small page of their own instead of text.

use crate::{Client, Responses, Result, TextEvent, Usage};
use metldr_sse::{Bounds, Sse, Wire, http::stopped};
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;

const REQUEST_MAX: usize = 2_097_152;
const RESULT_MAX: usize = 393_216;
pub(super) const BOUNDS: Bounds = Bounds {
    block: 393_216,
    events: 65_536,
    stream: 8_388_608,
    ..Bounds::STEP
};

pub struct PresentationConversation {
    client: Client,
    pub(super) request: Value,
    phase: Phase,
    usage: Option<Usage>,
}

enum Phase {
    Ready,
    /// The call that waits for its result, and the text that waited behind it.
    Awaiting(String, Vec<TextEvent>),
    Closed,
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

impl PresentationConversation {
    pub fn start(client: Client, system: &str, input: &str) -> Self {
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
        let request = json!({"model":client.model,"instructions":system,
            "input":[{"role":"user","content":[{"type":"input_text","text":input}]}],
            "stream":true,"store":false,"include":["reasoning.encrypted_content"],
            "parallel_tool_calls":false,"truncation":"disabled","max_output_tokens":BOUNDS.tokens,
            "tools":[{"type":"function","name":"render_a2ui","description":"Render one validated table.","strict":true,
                "parameters":parameters}, chart_tool("barChart"), chart_tool("pieChart"), generated_tool()]});
        Self {
            client,
            request,
            phase: Phase::Ready,
            usage: None,
        }
    }

    /// Usage from the most recent completed response.
    pub fn usage(&self) -> Option<Usage> {
        self.usage
    }

    pub async fn next(
        &mut self,
        stop: &AtomicBool,
        mut emit: impl FnMut(TextEvent) -> Result<()>,
        mut progress: impl FnMut(PresentationProgress) -> Result<()>,
    ) -> Result<Option<PresentationInvocation>> {
        match std::mem::replace(&mut self.phase, Phase::Closed) {
            Phase::Ready => {}
            Phase::Awaiting(..) => return Err("Responses tool result missing".into()),
            Phase::Closed => return Err("Responses conversation is closed".into()),
        }
        let body = serde_json::to_vec(&self.request)?;
        let events = self.client.http.events(body, REQUEST_MAX, stop).await?;
        let mut response = Responses::presentation(BOUNDS);
        let sse = Sse::with_bound(Responses::NAME, Responses::EVENT);
        events
            .frames(stop, sse, BOUNDS.stream, |event, data| -> Result<()> {
                response.frame(event, data)?.into_iter().try_for_each(&mut emit)?;
                if let Some(update) = response.presentation_progress()? {
                    stopped(Responses::NAME, stop)?;
                    progress(update)?;
                }
                Ok(())
            })
            .await?;
        let mut done = response.complete()?;
        self.usage = Some(done.usage);
        let Some(call) = done.calls.pop() else {
            return Ok(None);
        };
        if !done.calls.is_empty() {
            return Err("multiple Responses tool calls".into());
        }
        let presentation = match (&call.name[..], call.generated) {
            ("generateSandboxedUi", Some(source)) => Presentation {
                surface_id: call.arguments["surfaceId"]
                    .as_str()
                    .ok_or("missing generated surface identity")?
                    .into(),
                content: PresentationContent::Generated(source),
            },
            (_, None) => decode(&call.name, &call.arguments)?,
            _ => return Err("Responses presentation kind differs".into()),
        };
        self.history().extend(done.output);
        self.phase = Phase::Awaiting(call.id.clone(), done.deferred);
        Ok(Some(PresentationInvocation {
            id: call.id,
            presentation,
        }))
    }

    pub fn submit_tool_result(
        &mut self,
        result: &Value,
        emit: impl FnMut(TextEvent) -> Result<()>,
    ) -> Result<()> {
        let Phase::Awaiting(id, deferred) = std::mem::replace(&mut self.phase, Phase::Closed)
        else {
            return Err("Responses conversation has no pending tool call".into());
        };
        let output = serde_json::to_string(result)?;
        if output.len() > RESULT_MAX {
            return Err("Responses tool result exceeds bound".into());
        }
        Responses::answer(self.history(), &id, output);
        deferred.into_iter().try_for_each(emit)?;
        self.phase = Phase::Ready;
        Ok(())
    }

    fn history(&mut self) -> &mut Vec<Value> {
        self.request[Responses::HISTORY]
            .as_array_mut()
            .expect("a request holds its conversation")
    }
}

pub(super) fn decode(name: &str, args: &Value) -> Result<Presentation> {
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
