use super::{Call, engine::Engine};
use crate::{
    Result,
    browser_action::Target,
    browser_action::{Action, Intent, Outcome, Phase, Proposal},
    browser_io::{Client, Notice},
    browser_owner,
    flow::Event,
};
use metldr_browser_tools::{MAX_STEPS, MIN_STEPS, valid_ref};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::oneshot;

/// A tool call refused before it had any effect: the model gets the reason as the call's result
/// and can correct the call. Every other tool error ends the run.
#[derive(Debug)]
pub(crate) struct Refusal(pub(crate) String);
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Refusal {}

fn owner_error(error: String) -> Box<dyn std::error::Error + Send + Sync> {
    match error.as_str() {
        "task plan declined" | "call propose_task_plan first" | browser_owner::WITHDRAWN => Box::new(Refusal(error)),
        _ => error.into(),
    }
}

mod navigation;
pub(crate) struct Tools {
    engine: Option<Engine>,
    events: Option<tokio::sync::mpsc::Receiver<Notice>>,
    client: Client,
    current: Target,
    stop: Arc<AtomicBool>,
    completed: BTreeMap<String, (Call, Arc<Value>)>,
    release_unknown: bool,
    used: usize,
}

impl Tools {
    fn attached(&self) -> Result<&Engine> {
        Ok(self.engine.as_ref().ok_or("browser is not attached")?)
    }
    pub(crate) fn client(&self) -> &Client {
        &self.client
    }
    pub(crate) fn new(
        client: Client,
        source: Target,
        events: tokio::sync::mpsc::Receiver<Notice>,
        stop: Arc<AtomicBool>,
    ) -> Self {
        Self {
            engine: None,
            events: Some(events),
            client,
            current: source,
            stop,
            completed: BTreeMap::new(),
            release_unknown: false,
            used: 0,
        }
    }

    pub(crate) async fn dispatch(
        &mut self,
        call_id: &str,
        call: Call,
        stop: &AtomicBool,
        budget: Option<&browser_owner::Budget>,
    ) -> Result<Arc<Value>> {
        if stop.load(Ordering::Acquire) || self.stop.load(Ordering::Acquire) {
            return Err("browser task stopped".into());
        }
        validate_call(call_id, &call)?;
        if let Some((previous, result)) = self.completed.get(call_id) {
            if previous == &call {
                if matches!(call, Call::Status) {
                    return Ok(Arc::new(self.status()));
                }
                return Ok(Arc::clone(result));
            }
            return Err("model reused a tool identity with changed arguments".into());
        }
        if call.step_count() > super::MAX_TOOL_CALLS - self.used {
            return Err("browser task step limit reached".into());
        }
        let result = match &call {
            Call::Steps(steps) => self.steps(call_id, steps, stop, budget).await?,
            _ => self.single(call_id, &call, stop, budget).await?,
        };
        let result = Arc::new(result);
        self.completed.insert(call_id.to_owned(), (call, Arc::clone(&result)));
        Ok(result)
    }

    async fn steps(
        &mut self,
        call_id: &str,
        steps: &[Call],
        stop: &AtomicBool,
        budget: Option<&browser_owner::Budget>,
    ) -> Result<Value> {
        let prefix = step_prefix(call_id);
        let mut results = Vec::with_capacity(steps.len());
        let mut bytes = 2; // Array brackets.
        for (index, step) in steps.iter().enumerate() {
            if stop.load(Ordering::Acquire) || self.stop.load(Ordering::Acquire)
                || budget.is_some_and(browser_owner::Budget::expired)
            {
                return Err("browser task stopped".into());
            }
            let id = format!("{prefix}{index}");
            let result = match self.single(&id, step, stop, budget).await {
                Ok(result) => result,
                // Keep the completed prefix on a retry, even when the next ref is stale.
                Err(error) if index > 0 && error.is::<Refusal>() => {
                    serde_json::to_value(Outcome::Prevented { reason: error.to_string() })?
                }
                Err(error) => return Err(error),
            };
            bytes += crate::wire::json_len(&result)? + usize::from(index > 0);
            if bytes > metldr_sse::RESULT_MAX {
                return Err("browser step results exceed the reply limit".into());
            }
            let prevented = result["kind"] == "prevented";
            results.push(result);
            if prevented {
                break;
            }
        }
        Ok(Value::Array(results))
    }

    async fn single(
        &mut self,
        call_id: &str,
        call: &Call,
        stop: &AtomicBool,
        budget: Option<&browser_owner::Budget>,
    ) -> Result<Value> {
        if matches!(call, Call::Navigate { destination } if crate::model::protected_page(destination)) {
            self.used += 1;
            return Ok(serde_json::to_value(Outcome::Prevented {
                reason: "protected browser page is not accessible".into(),
            })?);
        }
        if let Call::ProposeTaskPlan {
            goal,
            intended_effects,
            scope,
        } = call
        {
            self.used += 1;
            let (ack, rx) = oneshot::channel();
            self.client
                .tx
                .try_send(Event::Browser(browser_owner::Event::Plan {
                    run: self.client.run.clone(),
                    goal: goal.clone(),
                    intended_effects: intended_effects.clone(),
                    scope: scope.clone(),
                    ack,
                }))
                .map_err(|_| "browser owner channel unavailable")?;
            let revision =
                owner_reply(rx, Some(stop), "browser task stopped", "plan owner ended").await?;
            if stop.load(Ordering::Acquire) {
                return Err("browser task stopped".into());
            }
            return Ok(json!({
                "revision": revision?,
                "status": "proposed",
                "next": "call the first step now; it waits for the user's approval",
            }));
        }
        // Reads run before attachment, so reporting state never attaches the browser.
        if matches!(call, Call::Status | Call::Settings) {
            self.used += 1;
            return self.read(call, stop).await;
        }
        self.attach().await?;
        if stop.load(Ordering::Acquire) {
            return Err("browser task stopped".into());
        }
        match call {
            Call::Navigate { destination } => {
                self.navigate(call_id, destination, stop, budget).await
            }
            Call::Act { tool, args } => {
                let proposal = self
                    .attached()?
                    .prepare_act(call_id, tool.as_str(), args)
                    .await?;
                self.perform(proposal, stop, budget).await
            }
            Call::EnterSecret { reference, kind } => {
                let proposal = self
                    .attached()?
                    .prepare_secret(call_id, reference, (*kind).into())
                    .await?;
                self.perform(proposal, stop, budget).await
            }
            // Read-only: the captured output is returned as data and triggers no effect.
            Call::Snapshot { args } => {
                self.used += 1;
                self.attached()?.snapshot(args.clone()).await
            }
            Call::PageLogs => {
                self.used += 1;
                self.attached()?.page_logs().await
            }
            Call::NetworkRequests => {
                self.used += 1;
                self.attached()?.network_requests().await
            }
            _ => Err("invalid attached browser call".into()),
        }
    }

    async fn read(&self, call: &Call, stop: &AtomicBool) -> Result<Value> {
        match call {
            Call::Status => Ok(self.status()),
            Call::Settings => self.settings(stop).await,
            _ => Err("browser call is not a read".into()),
        }
    }

    // The actor remains live while transport cleanup runs after a detach notice.
    fn status(&self) -> Value {
        json!({"attached": self.engine.as_ref().is_some_and(Engine::is_live), "release_confirmed": !self.release_unknown})
    }

    // The owner holds the saved settings, so the read waits for its answer.
    async fn settings(&self, stop: &AtomicBool) -> Result<Value> {
        let (ack, rx) = oneshot::channel();
        self.client
            .tx
            .try_send(Event::BrowserSettings {
                run: self.client.run.clone(),
                ack,
            })
            .map_err(|_| "settings owner channel unavailable")?;
        let value = owner_reply(
            rx,
            Some(stop),
            "browser task stopped",
            "settings owner ended",
        )
        .await?;
        if stop.load(Ordering::Acquire) {
            return Err("browser task stopped".into());
        }
        value.map_err(Into::into)
    }

    async fn attach(&mut self) -> Result<()> {
        if self.engine.is_some() {
            return Ok(());
        }
        match Engine::attach(
            self.client.clone(),
            &self.current,
            self.events.take().ok_or("browser events unavailable")?,
            self.stop.clone(),
        )
        .await
        {
            Ok(engine) => {
                self.engine = Some(engine);
                Ok(())
            }
            Err(failure) => {
                self.release_unknown = !failure.released;
                Err(failure.message.into())
            }
        }
    }

    async fn perform(
        &mut self,
        proposal: Proposal,
        stop: &AtomicBool,
        budget: Option<&browser_owner::Budget>,
    ) -> Result<Value> {
        let outcome = self.settle(proposal, stop, budget).await?;
        if matches!(outcome, Outcome::Uncertain { .. }) {
            return Err("browser effect is uncertain; automatic continuation stopped".into());
        }
        Ok(serde_json::to_value(outcome)?)
    }

    /// Carries out one step. One taken back counts too, or an app could show cards without end.
    async fn settle(
        &mut self,
        proposal: Proposal,
        stop: &AtomicBool,
        budget: Option<&browser_owner::Budget>,
    ) -> Result<Outcome> {
        self.used += 1;
        self.carry_out(proposal, stop, budget).await
    }

    /// Asks for approval, then carries out exactly what was approved, once.
    async fn carry_out(
        &self,
        proposal: Proposal,
        stop: &AtomicBool,
        budget: Option<&browser_owner::Budget>,
    ) -> Result<Outcome> {
        let approved = action(&self.client, Some(stop), |ack| {
            browser_owner::Event::Proposed {
                proposal,
                ack,
                budget: budget.cloned(),
            }
        })
        .await?;
        let settled = match &approved.state {
            Phase::Approved => {
                let dispatched = action(&self.client, Some(stop), |ack| {
                    browser_owner::Event::Dispatch {
                        action: approved.id.clone(),
                        revision: approved.revision,
                        ack,
                    }
                })
                .await?;
                let engine = self.attached()?;
                let outcome = match &dispatched.proposal.intent {
                    Intent::Act { .. } => engine.act(&dispatched).await,
                    Intent::Secret { .. } => engine.enter_secret(&dispatched).await,
                    Intent::Navigate { .. } => engine.navigate(&dispatched).await,
                };
                action_observed(&self.client, &dispatched, outcome).await?
            }
            Phase::Settled { .. } => approved,
            _ => return Err("cached browser action is not settled or approved".into()),
        };
        match settled.state {
            Phase::Settled { outcome } => Ok(outcome),
            _ => Err("browser result not settled".into()),
        }
    }

    pub(crate) async fn close(mut self) -> Result<()> {
        let engine_result = match self.engine.take() {
            Some(engine) => engine.detach().await,
            None => Ok(()),
        };
        engine_result?;
        if self.release_unknown {
            return Err("browser release was not confirmed after failed attachment".into());
        }
        Ok(())
    }
}

// Keep child identities distinct from caller IDs, including a 128 byte parent.
const CHILD: &str = "metldr:steps:";

fn step_prefix(parent: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{CHILD}{:x}:", Sha256::digest(parent))
}

pub(crate) fn belongs_to(id: &str, parent: &str) -> bool {
    id == parent || (id.starts_with(CHILD) && id.starts_with(&step_prefix(parent)))
}

fn validate_call(call_id: &str, call: &Call) -> Result<()> {
    if call_id.is_empty() || call_id.len() > 128 || call_id.chars().any(char::is_control)
        || call_id.starts_with(CHILD)
    {
        return Err("invalid browser tool id".into());
    }
    match call {
        Call::Steps(steps) => {
            if !(MIN_STEPS..=MAX_STEPS).contains(&steps.len()) {
                return Err("invalid browser step count".into());
            }
            for step in steps {
                if matches!(step, Call::Steps(_) | Call::ProposeTaskPlan { .. }) {
                    return Err("invalid browser step".into());
                }
                if let Call::Navigate { destination } = step
                    && !crate::model::protected_page(destination)
                {
                    crate::model::validate_page_url(destination)?;
                }
                validate_call(call_id, step)?;
            }
            Ok(())
        }
        Call::Navigate { destination }
            if !destination.is_empty()
                && destination.len() <= 2048
                && !destination.chars().any(char::is_control) =>
        {
            Ok(())
        }
        Call::Navigate { .. } => Err("invalid browser navigation URL".into()),
        Call::EnterSecret { reference, .. } if valid_ref(reference) => Ok(()),
        Call::EnterSecret { .. } => Err("invalid secret field ref".into()),
        Call::Act { .. } | Call::Snapshot { .. } | Call::PageLogs | Call::NetworkRequests => Ok(()),
        Call::Status | Call::Settings | Call::ProposeTaskPlan { .. } => Ok(()),
    }
}

async fn action(
    client: &Client,
    stop: Option<&AtomicBool>,
    event: impl FnOnce(crate::flow::OwnerReply<Action>) -> browser_owner::Event,
) -> Result<Action> {
    let (ack, rx) = oneshot::channel();
    client
        .tx
        .try_send(Event::Browser(event(ack)))
        .map_err(|_| "browser owner channel unavailable")?;
    owner_reply(
        rx,
        stop,
        "browser action cancelled",
        "browser approval owner ended",
    )
    .await?
    .map_err(owner_error)
}

/// Awaits the owner's answer, which wakes the worker as soon as it is sent. An answer that has
/// arrived wins over Stop; Stop is a flag with no wakeup of its own, so it is read every 20 ms.
async fn owner_reply<T>(
    mut rx: oneshot::Receiver<T>,
    stop: Option<&AtomicBool>,
    stopped: &'static str,
    ended: &'static str,
) -> Result<T> {
    loop {
        match rx.try_recv() {
            Ok(value) => return Ok(value),
            Err(oneshot::error::TryRecvError::Closed) => return Err(ended.into()),
            Err(oneshot::error::TryRecvError::Empty) => {}
        }
        if stop.is_some_and(|stop| stop.load(Ordering::Acquire)) {
            return Err(stopped.into());
        }
        if let Ok(answer) = tokio::time::timeout(Duration::from_millis(20), &mut rx).await {
            return answer.map_err(|_| ended.into());
        }
    }
}

async fn action_observed(client: &Client, action: &Action, outcome: Outcome) -> Result<Action> {
    // Stop must not abandon an effect outcome that still needs durable settlement.
    self::action(client, None, |ack| browser_owner::Event::Observed {
        action: action.id.clone(),
        revision: action.revision,
        outcome,
        ack,
    })
    .await
}

#[cfg(test)]
mod failed_attach_check {
    use super::*;
    use crate::{browser_io::Operation, flow::Event as FlowEvent, model::Page};
    use std::sync::mpsc;

    #[test]
    fn only_refusals_allow_the_run_to_continue() {
        for message in ["task plan declined", "call propose_task_plan first"] {
            let error = owner_error(message.into());
            assert!(error.is::<Refusal>());
            assert_eq!(error.to_string(), message);
        }
        assert!(!owner_error("browser dispatch failed".into()).is::<Refusal>());
    }

    fn source() -> Page {
        Page {
            tab: 7,
            url: "https://example.test/".into(),
            title: "Example".into(),
            document: "document".into(),
            text: "page text".into(),
        }
    }

    #[tokio::test]
    async fn protected_navigation_is_refused_before_attachment() {
        let call = Call::Navigate {
            destination: "chrome://settings/".into(),
        };
        let (tx, rx) = mpsc::sync_channel::<FlowEvent>(8);
        let (_notices, events) = tokio::sync::mpsc::channel(1);
        let mut tools = Tools::new(
            Client {
                run: "run".into(),
                tx,
            },
            Target::from(&source()),
            events,
            Arc::new(AtomicBool::new(false)),
        );
        let result = tools
            .dispatch("tool", call, &AtomicBool::new(false), None)
            .await
            .unwrap();
        assert_eq!(
            *result,
            serde_json::json!({"kind":"prevented","reason":"protected browser page is not accessible"})
        );
        let go = AtomicBool::new(false);
        let group = Call::Steps(vec![
            Call::Status,
            Call::Navigate { destination: "chrome://settings/".into() },
            Call::PageLogs,
        ]);
        let first = tools.dispatch("batch", group.clone(), &go, None).await.unwrap();
        assert_eq!(*first, json!([tools.status(), *result]));
        let retry = tools.dispatch("batch", group.clone(), &go, None).await.unwrap();
        assert!(Arc::ptr_eq(&first, &retry));
        assert!(tools.dispatch("batch", Call::Status, &go, None).await.is_err());
        assert_eq!(tools.used, 3);
        tools.used = super::super::MAX_TOOL_CALLS - 2;
        assert!(tools.dispatch("late", group, &go, None).await.is_err());
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn stopped_calls_never_attach_or_return_cached_results() {
        let (tx, rx) = mpsc::sync_channel::<FlowEvent>(8);
        let client = Client {
            run: "stopped".into(),
            tx,
        };
        let (_notices, events) = tokio::sync::mpsc::channel(1);
        let mut tools = Tools::new(
            client,
            Target::from(&source()),
            events,
            Arc::new(AtomicBool::new(false)),
        );
        tools.completed.insert(
            "cached".into(),
            (
                Call::Snapshot {
                    args: serde_json::json!({}),
                },
                Arc::new(serde_json::json!({"cached":true})),
            ),
        );
        let stop = AtomicBool::new(true);
        assert!(
            tools
                .dispatch(
                    "cached",
                    Call::Snapshot {
                        args: serde_json::json!({})
                    },
                    &stop,
                    None
                )
                .await
                .is_err()
        );
        assert!(
            tools
                .dispatch(
                    "fresh",
                    Call::Snapshot {
                        args: serde_json::json!({})
                    },
                    &stop,
                    None
                )
                .await
                .is_err()
        );
        assert!(rx.try_recv().is_err(), "Stop allowed browser I/O");
    }

    #[tokio::test]
    async fn steps_an_app_takes_back_use_up_the_task() {
        let (tx, rx) = mpsc::sync_channel::<FlowEvent>(8);
        let client = Client { run: "run".into(), tx };
        let (_notices, events) = tokio::sync::mpsc::channel(1);
        let go = AtomicBool::new(false);
        let mut tools = Tools::new(client, Target::from(&source()), events, Arc::default());
        let owner = std::thread::spawn(move || {
            while let Ok(FlowEvent::Browser(browser_owner::Event::Proposed { ack, .. })) = rx.recv() {
                let _ = ack.send(Err(browser_owner::WITHDRAWN.into()));
            }
        });
        for step in 0..super::super::MAX_TOOL_CALLS {
            let proposal = Proposal {
                run: "run".into(),
                tool_use_id: format!("step-{step}"),
                binding: crate::browser_action::Binding {
                    tab: 7,
                    document: "document".into(),
                    target: "target".into(),
                    frame: "root".into(),
                    session: "session".into(),
                    unique_context: "world".into(),
                    grant_revision: 1,
                },
                url: source().url,
                intent: Intent::Navigate { destination: source().url },
            };
            assert!(tools.settle(proposal, &go, None).await.unwrap_err().is::<Refusal>());
        }
        let error = tools.dispatch("next", Call::Status, &go, None).await.unwrap_err();
        assert!(!error.is::<Refusal>() && error.to_string().contains("step limit"), "{error}");
        drop(tools);
        owner.join().unwrap();
    }

    #[tokio::test]
    async fn status_reports_the_detached_state_without_attaching() {
        for release_succeeds in [true, false] {
            let run = format!("status-{release_succeeds}");
            let (tx, rx) = mpsc::sync_channel::<FlowEvent>(8);
            let client = Client { run, tx };
            // After the one release, the owner exits; a status that attached would find no owner.
            let owner = std::thread::spawn(move || {
                while let Ok(event) = rx.recv() {
                    let FlowEvent::BrowserIo(call) = event else {
                        panic!("unexpected event")
                    };
                    match call.operation {
                        Operation::Attach { .. } => {
                            let _ = call.ack.send(Err("attach failure".into()));
                        }
                        Operation::Detach { .. } => {
                            let result = if release_succeeds {
                                Ok(serde_json::json!({"released":true}))
                            } else {
                                Err("release failure".into())
                            };
                            let _ = call.ack.send(result);
                            break;
                        }
                        _ => panic!("unexpected command"),
                    }
                }
            });
            let (_notice_tx, notice_rx) = tokio::sync::mpsc::channel(1);
            let mut tools = Tools::new(
                client,
                Target::from(&source()),
                notice_rx,
                Arc::new(AtomicBool::new(false)),
            );
            assert!(
                tools
                    .dispatch(
                        "call-1",
                        Call::Snapshot {
                            args: serde_json::json!({})
                        },
                        &AtomicBool::new(false),
                        None
                    )
                    .await
                    .is_err()
            );
            tools.completed.insert(
                "status-1".into(),
                (
                    Call::Status,
                    Arc::new(serde_json::json!({"attached": true, "release_confirmed": !release_succeeds})),
                ),
            );
            let status = tools
                .dispatch("status-1", Call::Status, &AtomicBool::new(false), None)
                .await
                .expect("status is a local read");
            assert_eq!(
                *status,
                serde_json::json!({"attached": false, "release_confirmed": release_succeeds}),
                "status must report the detached state after a failed attach"
            );
            assert_eq!(
                tools
                    .dispatch(
                        "status-1",
                        Call::Snapshot {
                            args: serde_json::json!({})
                        },
                        &AtomicBool::new(false),
                        None
                    )
                    .await
                    .unwrap_err()
                    .to_string(),
                "model reused a tool identity with changed arguments"
            );
            assert_eq!(
                tools.close().await.is_ok(),
                release_succeeds,
                "failed attachment cleanup result"
            );
            owner.join().unwrap();
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn observed_wait_does_not_starve_its_runtime() {
        let (tx, rx) = mpsc::sync_channel::<FlowEvent>(1);
        let client = Client {
            run: "settle".into(),
            tx,
        };
        let (progress, progressed) = mpsc::channel();
        let owner = std::thread::spawn(move || {
            let Ok(FlowEvent::Browser(browser_owner::Event::Observed { ack, .. })) = rx.recv()
            else {
                panic!("expected an observed event");
            };
            // The fallback lets the blocking baseline fail instead of hanging the check.
            let result = if progressed.recv_timeout(Duration::from_secs(1)).is_ok() {
                "owner saw runtime progress"
            } else {
                "runtime stalled"
            };
            let _ = ack.send(Err(result.into()));
        });
        tokio::spawn(async move {
            let _ = progress.send(());
        });
        let action = Action {
            id: "action-1".into(),
            revision: 3,
            proposal: Proposal {
                run: "settle".into(),
                tool_use_id: "tool-1".into(),
                url: "https://example.test/article".into(),
                binding: crate::browser_action::Binding {
                    tab: 7,
                    document: "document-1".into(),
                    target: "target-1".into(),
                    frame: "frame-1".into(),
                    session: "session-1".into(),
                    unique_context: "unique-1".into(),
                    grant_revision: 1,
                },
                intent: Intent::act(
                    "click",
                    serde_json::json!({"ref":"e1"}),
                    &[("e1", "button", "Submit")],
                ),
            },
            state: Phase::Dispatching,
        };
        let result = action_observed(
            &client,
            &action,
            Outcome::Acted {
                result: String::new(),
            },
        )
        .await;
        owner.join().unwrap();
        assert_eq!(
            result.unwrap_err().to_string(),
            "owner saw runtime progress"
        );
    }
}
