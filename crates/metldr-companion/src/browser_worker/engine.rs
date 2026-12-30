use crate::{
    Result,
    browser_action::{Action, Element, Intent, Outcome, Proposal, SecretKind, Target, named_refs},
    browser_io::{Client, Notice, Operation},
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::Instant,
};

mod actor;
mod admission;
mod events;
mod network;
mod page;
mod runtime;
mod website;

const TIMEOUT: Duration = Duration::from_secs(8);
type Reply = oneshot::Sender<runtime::Result<Value>>;
/// The snapshot's element and its child frame id, if any. Frame ids stay in the worker.
type TargetElement = (Element, Option<String>);
struct Job {
    reply: Reply,
    deadline: Instant,
    admission: Option<Arc<admission::Admission>>,
}
struct Request {
    kind: Kind,
    job: Job,
}
#[derive(Default)]
struct ActProgress {
    sent: AtomicBool,
    navigated: AtomicBool,
}
enum Kind {
    /// A command from Browse's page layer; see `page::route`.
    Page {
        method: String,
        session: Option<String>,
        params: Value,
    },
    PrepareAct {
        tool: String,
        act: String,
        args: Value,
        elements: Vec<TargetElement>,
    },
    /// Opens the act window of an approved step, so the extension passes its trusted input.
    ActBegin(Action, Arc<ActProgress>),
    /// Closes the act window of the action with this id.
    ActEnd(String),
    PrepareSecret {
        tool: String,
        element: TargetElement,
        kind: SecretKind,
    },
    /// Types the consented secret into the focused field; the owner adds the secret.
    EnterSecret(Action),
    PrepareNavigation {
        tool: String,
        destination: String,
    },
    Navigate(Action),
    PageLogs,
    WebsiteContext,
    NetworkRequests,
}

pub(super) struct AttachFailure {
    pub(super) message: String,
    pub(super) released: bool,
}
pub(super) struct Engine {
    requests: mpsc::Sender<Request>,
    stop: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    task: JoinHandle<()>,
    client: Client,
    tab: i32,
    page: page::Page,
    website: website::Catalog,
    /// The controls the agent named in its latest actions, newest last, for the element scout.
    acted: std::sync::Mutex<Vec<String>>,
}

impl Engine {
    pub(super) fn is_live(&self) -> bool {
        !self.task.is_finished() && !self.requests.is_closed()
    }

    pub(super) async fn attach(
        client: Client,
        source: &Target,
        events: mpsc::Receiver<Notice>,
        stop: Arc<AtomicBool>,
    ) -> std::result::Result<Self, AttachFailure> {
        if crate::model::protected_page(&source.url) {
            return Err(AttachFailure {
                message: "protected browser page is not accessible".into(),
                released: true,
            });
        }
        let deadline = Instant::now() + TIMEOUT;
        let setup = async {
            if stop.load(Ordering::Acquire) {
                return Err("browser task stopped".into());
            }
            let attached = client
                .call(Operation::Attach {
                    tab: source.tab,
                    document: source.document.clone(),
                    url: source.url.clone(),
                })
                .await?;
            if attached["grant_revision"] != 1 {
                return Err("invalid browser grant revision".into());
            }
            let target = &attached["targetInfo"];
            let target_id = target["targetId"]
                .as_str()
                .ok_or("invalid browser target")?;
            if target["url"].as_str() != Some(source.url.as_str()) || target["type"] != "page" {
                return Err("browser target changed during attachment".into());
            }
            let transport = runtime::Transport::new();
            let contexts = runtime::ContextMap::new(target_id)?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((transport, contexts))
        };
        let (transport, contexts) = match tokio::time::timeout_at(deadline, setup).await {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => {
                return Err(release_error(
                    &client,
                    source.tab,
                    format!("browser initialization failed: {error}"),
                )
                .await);
            }
            Err(_) => {
                return Err(release_error(
                    &client,
                    source.tab,
                    "browser initialization deadline expired".into(),
                )
                .await);
            }
        };
        let (requests, rx) = mpsc::channel(64);
        let (page_events, _) = tokio::sync::broadcast::channel(256);
        let page = page::Page::new(source.tab, requests.clone(), page_events.clone());
        let (ready, readiness) = oneshot::channel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let mut task = tokio::spawn(
            actor::Actor::new(
                client.clone(),
                source.clone(),
                transport,
                contexts,
                events,
                rx,
                stop.clone(),
                shutdown.clone(),
                ready,
                deadline,
                page_events,
            )
            .run(),
        );
        match tokio::time::timeout_at(deadline, readiness).await {
            Ok(Ok(Ok(()))) => Ok(Self {
                requests,
                stop,
                shutdown,
                task,
                client,
                tab: source.tab,
                page,
                website: Default::default(),
                acted: Default::default(),
            }),
            _ => {
                shutdown.store(true, Ordering::Release);
                task.abort();
                let _ = (&mut task).await;
                Err(release_error(&client, source.tab, "browser readiness failed".into()).await)
            }
        }
    }

    async fn request<T: DeserializeOwned>(&self, kind: Kind) -> Result<T> {
        self.request_with(kind, None).await
    }
    async fn request_with<T: DeserializeOwned>(
        &self,
        kind: Kind,
        admission: Option<Arc<admission::Admission>>,
    ) -> Result<T> {
        if self.stop.load(Ordering::Acquire) || self.shutdown.load(Ordering::Acquire) {
            return Err("browser task stopped".into());
        }
        let deadline = Instant::now() + TIMEOUT;
        let (reply, rx) = oneshot::channel();
        self.requests
            .try_send(Request {
                kind,
                job: Job {
                    reply,
                    deadline,
                    admission,
                },
            })
            .map_err(|_| "browser actor is unavailable or full")?;
        let value = tokio::time::timeout_at(deadline, rx)
            .await
            .map_err(|_| "browser operation deadline expired")?
            .map_err(|_| "browser actor ended")?
            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
        Ok(serde_json::from_value(value)?)
    }
    pub(super) async fn snapshot(&mut self, args: Value) -> Result<Value> {
        self.website = Default::default();
        if args["websiteTools"] == true {
            return self.website_tools().await;
        }
        let previous: Vec<String> = match self.acted.lock() {
            Ok(acted) => acted.iter().rev().cloned().collect(),
            Err(_) => Vec::new(),
        };
        self.page.snapshot(args, &previous).await
    }
    pub(super) async fn page_logs(&self) -> Result<Value> {
        self.request(Kind::PageLogs).await
    }
    pub(super) async fn network_requests(&self) -> Result<Value> {
        self.request(Kind::NetworkRequests).await
    }
    /// The elements `args` names, as the latest snapshot showed them.
    async fn elements(&self, refs: &[&str]) -> Result<Vec<TargetElement>> {
        let known = self.page.refs(refs).await?;
        let elements: Vec<TargetElement> = refs
            .iter()
            .zip(known)
            .map(|(reference, found)| {
                let (role, name, frame) = found.ok_or_else(|| {
                    super::Refusal(format!(
                        "ref {reference} is not in the latest snapshot; take a new snapshot"
                    ))
                })?;
                Ok((Element {
                    reference: (*reference).into(),
                    role: bound(&role, 64),
                    name: bound(name.as_deref().unwrap_or_default(), 256),
                    frame_origin: None,
                    option_labels: vec![],
                }, frame))
            })
            .collect::<Result<_>>()?;
        if let Ok(mut acted) = self.acted.lock() {
            acted.extend(elements.iter().map(|(e, _)| e.name.clone()).filter(|n| !n.is_empty()));
            let drop = acted.len().saturating_sub(3);
            acted.drain(..drop);
        }
        Ok(elements)
    }
    pub(super) async fn prepare_act(
        &mut self,
        tool: &str,
        act: &str,
        args: &Value,
    ) -> Result<Proposal> {
        let mut elements = if act == "call_page_tool" {
            vec![(self.website.take_target(args)?, None)]
        } else {
            self.elements(&named_refs(args)).await?
        };
        let mut selects = std::collections::HashSet::new();
        for (i, (element, _)) in elements.iter_mut().enumerate() {
            let values = match act {
                "select" => &args["values"],
                "fill" if args["fields"].is_array() => &args["fields"][i]["value"],
                "fill" if matches!(element.role.as_str(), "combobox" | "listbox") => &args["value"],
                _ => continue,
            };
            if !values.is_null() {
                element.option_labels = self.page.option_labels(&element.reference, values).await?;
                if !element.option_labels.is_empty() && !selects.insert(element.reference.as_str()) {
                    return Err(super::Refusal("Choose from each list only once per step.".into()).into());
                }
            }
        }
        let proposal: Proposal = self.request(Kind::PrepareAct {
            tool: tool.into(),
            act: act.into(),
            args: args.clone(),
            elements,
        })
        .await?;
        if act == "call_page_tool" && self.website.context != proposal.binding.unique_context {
            return Err(super::Refusal("The website tool's document changed.".into()).into());
        }
        Ok(proposal)
    }
    async fn effect(&self, kind: Kind, lost_reason: &str) -> Outcome {
        let guard = admission::CancelOnDrop::default();
        match self.request_with(kind, Some(guard.0.clone())).await {
            Ok(outcome) => outcome,
            Err(error) if guard.0.cancel() => Outcome::Prevented {
                reason: bound(&format!("browser action was not dispatched: {error}"), 200),
            },
            Err(_) => Outcome::Uncertain {
                reason: lost_reason.into(),
            },
        }
    }
    /// Opens the step's act window, or the outcome that ends the step before any input.
    async fn open_window(&self, action: &Action) -> std::result::Result<Arc<ActProgress>, Outcome> {
        let progress = Arc::new(ActProgress::default());
        match self
            .effect(
                Kind::ActBegin(action.clone(), progress.clone()),
                "the act window was not confirmed",
            )
            .await
        {
            Outcome::Acted { .. } => Ok(progress),
            outcome => Err(outcome),
        }
    }
    async fn close_window(&self, action: &Action) {
        let _ = self.request::<Value>(Kind::ActEnd(action.id.clone())).await;
    }
    /// Runs an approved page action with the browser's trusted input.
    pub(super) async fn act(&self, action: &Action) -> Outcome {
        let Intent::Act { tool, args, elements } = &action.proposal.intent else {
            return Outcome::Prevented {
                reason: "not a page action".into(),
            };
        };
        let progress = match self.open_window(action).await {
            Ok(progress) => progress,
            Err(outcome) => return outcome,
        };
        let mut args = args.clone();
        if matches!(tool.as_str(), "select" | "fill") {
            for (i, element) in elements.iter().enumerate() {
                let field = if args["fields"].is_array() { &mut args["fields"][i] } else { &mut args };
                field["approvedLabels"] = serde_json::json!(element.option_labels);
            }
        }
        let result = if tool == "call_page_tool" {
            self.call_website_tool(&action.proposal.binding.unique_context, &args).await
        } else {
            self.page.tool(tool, args).await.map(Some)
        };
        self.close_window(action).await;
        let sent = progress.sent.load(Ordering::Acquire);
        let navigated = progress.navigated.load(Ordering::Acquire);
        if sent && tool == "call_page_tool" && (navigated || result.is_err()) {
            return Outcome::Uncertain {
                reason: "Website tool result unconfirmed. Do not retry automatically.".into(),
            };
        }
        if sent && navigated {
            return Outcome::Uncertain {
                reason: "The page navigated. Inspecting the result needs a fresh browser grant.".into(),
            };
        }
        match result {
            Ok(None) => Outcome::Prevented {
                reason: "The website tool changed or was withdrawn. Take a new snapshot.".into(),
            },
            Ok(Some(result)) => {
                // Partial input must stop the task even when the page reported why it stopped.
                if let Ok(report) = serde_json::from_str::<Value>(&result)
                    && let Some(reason) = report["interrupted"].as_str()
                {
                    let reason = bound(reason, 200);
                    return if sent { Outcome::Uncertain { reason } } else { Outcome::Prevented { reason } };
                }
                Outcome::Acted { result: bound_lines(&result, 4096) }
            }
            // Even a later read can fail after the page has already handled the input.
            Err(_) if sent => Outcome::Uncertain {
                reason: "the result of the dispatched page input could not be verified".into(),
            },
            Err(error) => Outcome::Prevented {
                reason: bound(&error.to_string(), 200),
            },
        }
    }
    pub(super) async fn prepare_secret(
        &self,
        tool: &str,
        reference: &str,
        kind: SecretKind,
    ) -> Result<Proposal> {
        let element = self
            .elements(&[reference])
            .await?
            .pop()
            .ok_or("secret field ref is missing")?;
        self.request(Kind::PrepareSecret {
            tool: tool.into(),
            element,
            kind,
        })
        .await
    }
    pub(super) async fn enter_secret(&self, action: &Action) -> Outcome {
        let Intent::Secret { element, .. } = &action.proposal.intent else {
            return Outcome::Prevented {
                reason: "not a secret entry".into(),
            };
        };
        if let Err(outcome) = self.open_window(action).await {
            return outcome;
        }
        let outcome = match self.page.focus_secret_field(&element.reference).await {
            Ok(()) => {
                self.effect(
                    Kind::EnterSecret(action.clone()),
                    "secret entry result was lost",
                )
                .await
            }
            Err(error) => Outcome::Prevented {
                reason: bound(&error.to_string(), 200),
            },
        };
        self.close_window(action).await;
        outcome
    }
    pub(super) async fn prepare_navigation(
        &self,
        tool: &str,
        destination: &str,
    ) -> Result<Proposal> {
        self.request(Kind::PrepareNavigation {
            tool: tool.into(),
            destination: destination.into(),
        })
        .await
    }
    pub(super) async fn navigate(&self, action: &Action) -> Outcome {
        self.effect(
            Kind::Navigate(action.clone()),
            "navigation destination or effect could not be verified",
        )
        .await
    }
    pub(super) async fn detach(mut self) -> Result<()> {
        self.shutdown.store(true, Ordering::Release);
        let task: Result<()> = match tokio::time::timeout(TIMEOUT, &mut self.task).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) if e.is_cancelled() => Ok(()),
            Ok(Err(e)) => Err(e.into()),
            Err(_) => {
                self.task.abort();
                let _ = (&mut self.task).await;
                Err("browser actor cleanup deadline expired".into())
            }
        };
        let task = task.map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
            format!("browser actor cleanup failed: {e}").into()
        });
        let detached = self
            .client
            .call(Operation::Detach { tab: self.tab })
            .await
            .map(|_| ())
            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
                format!("browser detach was not confirmed: {e}").into()
            });
        match (task, detached) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(e), Ok(())) | (Ok(()), Err(e)) => Err(e),
            (Err(a), Err(b)) => Err(format!("{a}; browser detach failed: {b}").into()),
        }
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.task.abort();
    }
}
async fn release_error(client: &Client, tab: i32, message: String) -> AttachFailure {
    match client.call(Operation::Detach { tab }).await {
        Ok(_) => AttachFailure {
            message,
            released: true,
        },
        Err(e) => AttachFailure {
            message: format!("{message}; browser detach failed: {e}"),
            released: false,
        },
    }
}

/// `text` cut to at most `max` bytes at a character boundary, one line, for a reason.
fn bound(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    bound_lines(&flat, max)
}

/// `text` cut to at most `max` bytes at a character boundary; newlines stay.
fn bound_lines(text: &str, max: usize) -> String {
    let clean: String = text
        .chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect();
    let mut end = clean.len().min(max);
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    clean[..end].to_owned()
}
