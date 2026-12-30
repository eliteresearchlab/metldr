//! Browse's page layer on the attached tab. Its commands reach Chrome only through the actor,
//! which sends the reads below for the sessions it owns, and the input set only while an approved
//! step's act window is open.

use super::{Job, Kind, Request, TIMEOUT};
use async_trait::async_trait;
use browse_core::{
    Browser, Cdp, CdpError, CdpEvent, HandoffResult, TabId, TabInfo, TabOptions, TabState,
    ToolContext,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, OnceLock};
use tokio::{
    sync::{broadcast, mpsc, oneshot},
    time::Instant,
};

/// Browse's page scripts, which the extension ships as browse/<name>.js: the InjectedScript
/// (326 KB) and the filled helpers object (90 KB), each over the 64 KB message limit.
const BUNDLED: [(&str, fn() -> &'static str); 2] = [
    ("injected-script", browse_page::injected_source),
    ("helpers", browse_page::helpers),
];

/// For each bundled script, the marker sent in its place: its name and SHA-256. The extension
/// puts its own copy back after checking the hash, so both sides always run the same script.
fn markers() -> &'static [String; 2] {
    static MARKERS: OnceLock<[String; 2]> = OnceLock::new();
    MARKERS.get_or_init(|| {
        BUNDLED.map(|(name, script)| {
            let digest = Sha256::digest(script().as_bytes());
            let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
            format!("/*metldr-bundled-script:{name}:{hex}*/")
        })
    })
}

/// `params` with any bundled script in the evaluated source replaced by its marker.
fn bundled(method: &str, mut params: Value) -> Value {
    let field = match method {
        "Runtime.callFunctionOn" => "functionDeclaration",
        "Runtime.evaluate" => "expression",
        _ => return params,
    };
    if let Some(Value::String(source)) = params.get_mut(field) {
        for ((_, script), marker) in BUNDLED.iter().zip(markers()) {
            let script = script();
            if source.len() >= script.len() && source.contains(script) {
                *source = source.replacen(script, marker, 1);
            }
        }
    }
    params
}

/// Setup the actor already did for the tab; Browse's own request for it is answered here.
const DONE: [&str; 5] = [
    "Page.enable",
    "Page.setLifecycleEventsEnabled",
    "Runtime.enable",
    "Target.setAutoAttach",
    "Emulation.setFocusEmulationEnabled",
];

/// What Browse's page layer may always send: frame, node and layout reads, and calls in its own
/// isolated world.
const READ: [&str; 10] = [
    "Page.getLayoutMetrics",
    "Page.getFrameTree",
    "Page.createIsolatedWorld",
    "Runtime.evaluate",
    "Runtime.callFunctionOn",
    "Runtime.releaseObject",
    "Runtime.releaseObjectGroup",
    "DOM.describeNode",
    "DOM.resolveNode",
    "DOM.getFrameOwner",
];

/// Trusted input and the scroll that brings a target into view: sent only inside an act window.
pub(crate) const INPUT: [&str; 6] = [
    "Input.dispatchMouseEvent",
    "Input.dispatchKeyEvent",
    "Input.insertText",
    "Input.dispatchDragEvent",
    "Input.setInterceptDrags",
    "DOM.scrollIntoViewIfNeeded",
];

pub(super) enum Route {
    Done,
    Send,
    Input,
    Refused,
}

/// These helpers can change the page without an Input command.
pub(super) fn script_input(method: &str, params: &Value) -> bool {
    static WRITES: OnceLock<[String; 3]> = OnceLock::new();
    method == "Runtime.callFunctionOn"
        && (params["functionDeclaration"] == super::website::CALL
            || WRITES.get_or_init(|| ["pasteText", "selectOptions", "fill"].map(|name| {
                browse_page::page::encode_call(name, &[]).1
            })).iter().any(|declaration| params["functionDeclaration"] == *declaration))
}

pub(super) fn route(method: &str, params: &Value) -> Route {
    if DONE.contains(&method) {
        Route::Done
    } else if INPUT.contains(&method) || script_input(method, params) {
        Route::Input
    } else if READ.contains(&method) {
        Route::Send
    } else {
        Route::Refused
    }
}

struct ActorCdp {
    requests: mpsc::Sender<Request>,
    events: broadcast::Sender<CdpEvent>,
}

#[async_trait]
impl Cdp for ActorCdp {
    async fn send(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, CdpError> {
        let deadline = Instant::now() + TIMEOUT;
        let (reply, rx) = oneshot::channel();
        let kind = Kind::Page {
            method: method.into(),
            session: session_id.map(Into::into),
            params: bundled(method, params),
        };
        self.requests
            .try_send(Request {
                kind,
                job: Job {
                    reply,
                    deadline,
                    admission: None,
                },
            })
            .map_err(|_| CdpError::Disconnected)?;
        match tokio::time::timeout_at(deadline, rx).await {
            Err(_) => Err(CdpError::Timeout(TIMEOUT.as_millis() as u64)),
            Ok(Err(_)) => Err(CdpError::TargetClosed),
            Ok(Ok(result)) => result.map_err(CdpError::Protocol),
        }
    }

    fn events(&self) -> broadcast::Receiver<CdpEvent> {
        self.events.subscribe()
    }
}

/// The one tab metldr attached, offered to Browse's tools; opening, closing and handing off tabs stay with metldr.
struct AttachedTab {
    tab: TabId,
    cdp: Arc<ActorCdp>,
    state: Arc<TabState>,
}

#[async_trait]
impl Browser for AttachedTab {
    async fn open_tab(&self, _url: Option<&str>, _options: &TabOptions) -> anyhow::Result<TabInfo> {
        anyhow::bail!("metldr works only in the attached tab")
    }
    async fn tabs(&self) -> anyhow::Result<Vec<TabInfo>> {
        // Use the page's windowOpen events. We have no grant to enumerate the reader's tabs.
        anyhow::bail!("only the attached tab is available")
    }
    async fn close_tab(&self, _tab: TabId) -> anyhow::Result<()> {
        anyhow::bail!("metldr works only in the attached tab")
    }
    async fn cdp(&self, tab: TabId) -> anyhow::Result<Arc<dyn Cdp>> {
        anyhow::ensure!(tab == self.tab, "metldr works only in the attached tab");
        Ok(self.cdp.clone())
    }
    async fn state(&self, tab: TabId) -> anyhow::Result<Arc<TabState>> {
        anyhow::ensure!(tab == self.tab, "metldr works only in the attached tab");
        Ok(self.state.clone())
    }
    async fn handoff(&self, _tab: TabId, _message: &str) -> anyhow::Result<HandoffResult> {
        anyhow::bail!("metldr works only in the attached tab")
    }
    async fn human_input(&self, _tab: TabId) -> bool {
        false
    }
}

pub(super) struct Page {
    tab: TabId,
    context: ToolContext,
}

/// The controls a ranked snapshot shows.
const SHORTLIST: usize = 40;

impl Page {
    pub(super) fn new(
        tab: i32,
        requests: mpsc::Sender<Request>,
        events: broadcast::Sender<CdpEvent>,
    ) -> Self {
        let tab = TabId::from(tab);
        let browser = AttachedTab {
            tab,
            cdp: Arc::new(ActorCdp {
                requests,
                events,
            }),
            state: Arc::default(),
        };
        Self {
            tab,
            context: ToolContext {
                browser: Arc::new(browser),
                file_roots: Vec::new(),
            },
        }
    }

    /// Runs Browse's tool `name` on the attached tab and returns its text.
    pub(super) async fn tool(&self, name: &str, mut args: Value) -> crate::Result<String> {
        let tool = browse_page::tool(name).ok_or("the browser tool is missing")?;
        args["tab"] = json!(self.tab);
        let output = tool
            .call(self.context.clone(), args)
            .await
            .map_err(|error| error.to_string())?;
        let text: Vec<&str> = output
            .content
            .iter()
            .filter_map(|content| match content {
                browse_core::Content::Text { text } => Some(text.as_str()),
                browse_core::Content::Image { .. } => None,
            })
            .collect();
        if output.is_error {
            return Err(text.join("\n").into());
        }
        Ok(text.join("\n"))
    }

    /// The page outline from Browse's snapshot tool; `args` are the snapshot tool's options. With
    /// a `goal`, the controls only, ranked for it by the element scout; `previous` names the
    /// controls acted on most recently, newest first.
    pub(super) async fn snapshot(&self, mut args: Value, previous: &[String]) -> crate::Result<Value> {
        let goal = args.as_object_mut().and_then(|args| args.remove("goal"));
        let Some(goal) = goal.as_ref().and_then(Value::as_str) else {
            return Ok(json!({ "kind": "page_snapshot", "text": self.tool("snapshot", args).await? }));
        };
        args["interactive"] = json!(true);
        args["maxItems"] = json!(200);
        let outline = self.tool("snapshot", args).await?;
        let previous: Vec<&str> = previous.iter().map(String::as_str).collect();
        let mut shortlist = metldr_core::decide::elements::ranked(&outline, goal, &previous);
        let total = shortlist.len();
        shortlist.truncate(SHORTLIST);
        let mut by = String::new();
        if let Some((order, confidence)) = crate::decisions::rerank(goal, &previous, &shortlist).await {
            shortlist = order;
            by = match confidence {
                Some(confidence) => format!(" by the decision model, confidence {confidence:.2}"),
                None => " by the decision model".into(),
            };
        }
        let mut text = String::new();
        metldr_core::decide::elements::write_shortlist(&shortlist, total, &by, &mut text);
        text.extend(browse_page::missing_frames(outline.lines()));
        Ok(json!({ "kind": "page_snapshot", "text": text }))
    }

    /// The role and accessible name of each of `ids` in the latest snapshot, `None` for an id it
    /// does not hold. Looks up only those ids: an action names one or two of a page's refs.
    pub(super) async fn refs(
        &self,
        ids: &[&str],
    ) -> crate::Result<Vec<Option<(String, Option<String>, Option<String>)>>> {
        browse_page::snapshot_ref_names(&self.context, self.tab, ids)
            .await
            .map_err(|error| error.to_string().into())
    }

    /// Resolve native option values before approval. Custom lists choose by visible name only.
    pub(super) async fn option_labels(&self, reference: &str, values: &Value) -> crate::Result<Vec<String>> {
        let (page, element, _) = browse_page::resolve_element(
            &self.context, self.tab, Some(reference), None, std::time::Duration::from_secs(5),
        ).await.map_err(|e| e.to_string())?;
        // Do not send the contents of ordinary text fields to the page during preparation.
        let kind = page.call_element(&element, "kind", vec![], false).await.map_err(|e| e.to_string())?;
        if !matches!(kind.as_str(), Some("select" | "select-multiple")) {
            return Ok(Vec::new());
        }
        let labels = page.call_element(&element, "choiceLabels", vec![browse_page::page::v(values)], true)
            .await.map_err(|e| e.to_string())?;
        if !labels.is_array() {
            return Err(super::super::Refusal(format!(
                "Cannot resolve an enabled, unique choice for {reference}. Fill dependent lists in separate steps."
            )).into());
        }
        Ok(serde_json::from_value(labels)?)
    }

    /// Focuses the password or one-time code field `reference` with its text selected, so the
    /// consented secret replaces whatever it holds.
    pub(super) async fn focus_secret_field(&self, reference: &str) -> crate::Result<()> {
        let (page, element, _) = browse_page::resolve_element(
            &self.context,
            self.tab,
            Some(reference),
            None,
            std::time::Duration::from_secs(5),
        )
        .await
        .map_err(|error| error.to_string())?;
        let call = |method: &'static str| {
            let page = page.clone();
            let element = element.clone();
            async move {
                page.call_element(&element, method, Vec::new(), true)
                    .await
                    .map_err(|error| error.to_string())
            }
        };
        if call("isSecret").await? != json!(true) {
            return Err("that field is not a password or one-time code field".into());
        }
        call("focus").await?;
        call("selectText").await?;
        // A child document can retain its activeElement after focus moves to another frame.
        let mut frame = element.frame.clone();
        while frame != page.main_frame() {
            let owner = page.frame_owner(&frame).await.map_err(|e| e.to_string())?;
            if page.call_element(&owner, "isFocused", vec![], false).await.map_err(|e| e.to_string())? != true {
                return Err("the secret frame lost focus".into());
            }
            frame = owner.frame;
        }
        if call("isFocused").await? != json!(true) {
            return Err("the secret field did not take focus".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_writes_count_as_input_but_reading_choices_does_not() {
        let call = json!({"functionDeclaration":super::super::website::CALL});
        assert!(matches!(route("Runtime.callFunctionOn", &call), Route::Input));
        for name in ["pasteText", "selectOptions", "fill", "choiceLabels", "choicesMatch"] {
            let params = json!({"functionDeclaration":browse_page::page::encode_call(name, &[]).1});
            assert_eq!(matches!(route("Runtime.callFunctionOn", &params), Route::Input), matches!(name, "pasteText" | "selectOptions" | "fill"));
        }
    }

    #[test]
    fn page_scripts_cross_the_native_pipe_as_markers() {
        for (name, script) in BUNDLED {
            let script = script();
            let declaration = format!("function () {{\n{script}\nreturn true;\n}}");
            let params = bundled("Runtime.callFunctionOn", json!({ "functionDeclaration": declaration }));
            let sent = params["functionDeclaration"].as_str().unwrap();
            assert!(sent.len() < 200, "{name} still crosses in full");
            assert!(sent.contains(&format!("/*metldr-bundled-script:{name}:")));
            let evaluated = bundled("Runtime.evaluate", json!({ "expression": script }));
            let marker = evaluated["expression"].as_str().unwrap();
            assert!(marker.starts_with("/*metldr-bundled-script:") && marker.ends_with("*/"));
            assert!(sent.contains(marker));
        }
        let other = json!({ "functionDeclaration": "function () { return 1; }" });
        assert_eq!(bundled("Runtime.callFunctionOn", other.clone()), other);
    }
}
