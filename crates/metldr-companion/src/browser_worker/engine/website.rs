//! WebMCP on the main document. Only the isolated world holds the original tool objects.
use super::{Element, Engine, Kind, Result};
use crate::browser_worker::Refusal;
use serde_json::{Value, json};
use std::collections::BTreeMap;

// Keep one bounded set per document. A registration change invalidates even a replacement
// with an identical name and schema. Neither code nor authority comes from the website.
const LIST: &str = r#"async function listPageTools() {
    const m = document.modelContext ?? navigator.modelContext;
    if (!m?.getTools || !m.executeTool) return null;
    globalThis.metldrOffers?.controller.abort();
    const controller = new AbortController();
    const offers = new Map();
    globalThis.metldrOffers = {controller, offers, url: location.href};
    m.addEventListener("toolchange", () => offers.clear(), {signal:controller.signal});
    const list = [];
    for (const t of (await m.getTools()).slice(0, 64)) {
        if (t.window !== window || !/^[A-Za-z0-9_.-]{1,128}$/.test(t.name)) continue;
        if (typeof t.inputSchema !== "string" || t.inputSchema.length > 4096 || t.description.length > 4096) continue;
        const {window: source, ...definition} = t;
        const text = JSON.stringify(definition);
        if (text.length > 4096 || new TextEncoder().encode(text).length > 4096) continue;
        const ref = "w" + crypto.randomUUID().replaceAll("-", "").slice(0, 15);
        offers.set(ref, {tool:t, text});
        list.push({ref, definition});
        if (list.length === 8) break;
    }
    return list;
}"#;

// Only a literal false from this bridge means execution never started. A thrown exception,
// missing reply or non-string result after dispatch cannot prove that the site did nothing.
pub(super) const CALL: &str = r#"async function callPageTool(ref, input) {
    const m = document.modelContext ?? navigator.modelContext;
    const offers = globalThis.metldrOffers?.offers;
    const offer = offers?.get(ref);
    if (!offer || !m?.getTools || !m.executeTool) return false;
    const tools = await m.getTools();
    if (!offers.delete(ref) || globalThis.metldrOffers.url !== location.href) return false;
    const current = tools.slice(0, 64).filter(t => t.window === window && t.name === offer.tool.name);
    if (current.length !== 1) return false;
    const {window: source, ...definition} = current[0];
    if (JSON.stringify(definition) !== offer.text) return false;
    const result = await m.executeTool(offer.tool, input);
    if (typeof result !== "string") throw Error("Unconfirmed result");
    return result.slice(0, 4096).toWellFormed();
}"#;

#[derive(Default)]
pub(super) struct Catalog {
    pub(super) context: String,
    names: BTreeMap<String, String>,
}

impl Catalog {
    pub(super) fn take_target(&mut self, args: &Value) -> Result<Element> {
        let id = args["ref"].as_str().ok_or("Missing website tool ref.")?;
        let Some((reference, name)) = self.names.remove_entry(id) else {
            return Err(Refusal("Use a website tool ref from the latest snapshot.".into()).into());
        };
        Ok(Element {
            reference,
            role: "website tool".into(),
            name,
            frame_origin: None,
            option_labels: vec![],
        })
    }
}

impl Engine {
    async fn website_script(&self, context: &str, script: &str, arguments: Value) -> Result<Value> {
        let mut reply: Value = self
            .request(Kind::Page {
                method: "Runtime.callFunctionOn".into(),
                session: None,
                params: json!({
                    "uniqueContextId":context, "functionDeclaration":script, "arguments":arguments,
                    "returnByValue":true, "awaitPromise":true
                }),
            })
            .await?;
        if !reply["exceptionDetails"].is_null() {
            return Err("Website tool request failed.".into());
        }
        reply["result"]
            .get_mut("value")
            .map(Value::take)
            .ok_or_else(|| "Missing website tool response.".into())
    }

    pub(super) async fn website_tools(&mut self) -> Result<Value> {
        let context: String = self.request(Kind::WebsiteContext).await?;
        let list = self.website_script(&context, LIST, json!([])).await?;
        if list.is_null() {
            return Ok(json!({"kind":"website_tools","available":false}));
        }
        let tools = list
            .as_array()
            .filter(|v| v.len() <= 8)
            .ok_or("Invalid website tool list.")?;
        let names = tools
            .iter()
            .filter_map(|tool| {
                Some((
                    tool["ref"].as_str()?.into(),
                    tool["definition"]["name"].as_str()?.into(),
                ))
            })
            .collect();
        self.website = Catalog { context, names };
        Ok(json!({"kind":"website_tools","available":true,"untrusted":list}))
    }

    pub(super) async fn call_website_tool(
        &self,
        context: &str,
        args: &Value,
    ) -> Result<Option<String>> {
        let result = self
            .website_script(
                context,
                CALL,
                json!([
                    {"value":args["ref"]}, {"value":args["input"].to_string()}
                ]),
            )
            .await?;
        if result == false {
            return Ok(None);
        }
        let text = result.as_str().ok_or("Missing website tool result.")?;
        const LABEL: &str = "Untrusted website tool result: ";
        // Even a sliced browser reply fills the receipt once its label is included.
        let label = if LABEL.len() + text.len() > 4096 {
            "Untrusted website tool result (truncated): "
        } else {
            LABEL
        };
        Ok(Some(format!("{label}{text}")))
    }
}
