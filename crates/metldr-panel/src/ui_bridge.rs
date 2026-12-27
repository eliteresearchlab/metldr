use std::{
    cell::{Cell, RefCell},
    future::Future,
    rc::Rc,
    task::{Poll, Waker},
};

use js_sys::Function;
use metldr_history_pages::Scope;
use serde::Serialize;
use wasm_bindgen::prelude::*;

use crate::{
    ag_ui::{AgUiMessage, Event, RunStream},
    composer,
    execution_preference::ExecutionPreference,
    flow::{FlowClient, StopReceipt},
    history::Change,
    model::{FlowError, PageView, RunId, UserText},
};

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod activation;
mod active;
mod agents;
mod answer_frame;
mod browser_actions;
mod capture;
mod codex_input;
mod connection;
mod conversations;
mod corrections;
mod history;
mod native_permissions;
mod native_tools;
mod owner;
mod pi_ui;
mod providers;
mod reply;
mod run;
mod run_details;
mod run_reference;
mod rune;
mod saved_source;
mod settings;
mod source_updates;
mod stop;
pub use agents::{UiAgentConfiguration, UiAgentSettings};
pub use answer_frame::UiAnswerFrame;
pub use native_tools::UiNativeTools;
use owner::{NavigationWork, Owner, Stop};
pub use providers::{UiProviderConnection, UiProviderSettings};
pub use run_details::UiRunDetails;

pub struct UiRunRequest {
    thread: String,
    id: String,
    message: String,
    destination: String,
    text: UserText,
    mode: String,
    /// A summary of the saved page: a page text route gets its summary prompt, every other
    /// route the request text.
    summary: bool,
}

pub struct UiBridge {
    core: Rc<Core>,
}

struct Core {
    page: Rc<PageSession>,
    scope: Scope,
    owner: RefCell<Owner>,
    history_loading: Cell<bool>,
    preparing: RefCell<Option<Waker>>,
    stream_waiter: RefCell<Option<Waker>>,
    native_operation: RefCell<native_permissions::Operation>,
    browser_operation: RefCell<browser_actions::Operation>,
    plan_operation: RefCell<Option<(RunId, u32)>>,
    pi_operation: RefCell<pi_ui::Operation>,
    codex_operation: RefCell<codex_input::Operation>,
    correction_operation: RefCell<corrections::Operation>,
}

struct PageSession {
    flow: RefCell<FlowClient>,
    view: RefCell<PageView>,
    execution_preference: RefCell<ExecutionPreference>,
    navigating: Cell<bool>,
    settings: RefCell<settings::Operation>,
    current: RefCell<std::rc::Weak<Core>>,
    invalidated: Cell<bool>,
    source_refreshing: Cell<bool>,
    recovery: RefCell<connection::Slot>,
    source_subscriptions: RefCell<Vec<std::rc::Weak<saved_source::Observer>>>,
    connection_waiter: RefCell<Option<Waker>>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
}

impl PageSession {
    /// Brings everything kept beside the page view up to date with it, then redraws the chat.
    fn notify(&self) {
        let current = self.current.borrow().upgrade();
        if let Some(core) = current {
            let view = self.view.borrow();
            core.correction_operation
                .borrow_mut()
                .observe(&view, &core.scope);
            if view.selection == core.scope {
                core.native_operation
                    .borrow_mut()
                    .observe(|key| view.native_permissions.iter().any(|row| key.offered(row)));
                core.browser_operation
                    .borrow_mut()
                    .observe(|key| view.browser_actions.iter().any(|row| key.offered(row)));
                core.pi_operation
                    .borrow_mut()
                    .observe(|key| key.offered(view.pi_ui.as_ref()));
                core.codex_operation
                    .borrow_mut()
                    .observe(|key| key.offered(view.codex_input.as_ref()));
            }
            drop(view);
            let wake = core.stream_waiter.borrow_mut().take();
            if let Some(wake) = wake {
                wake.wake();
            }
        }
        self.notify_source();
        let changed = self.changed.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    fn accept(&self, view: PageView) -> Result<PageView, FlowError> {
        let mut current = self.view.borrow_mut();
        if self.invalidated.get() || view.store != current.store {
            self.invalidated.set(true);
            drop(current);
            self.notify();
            return Err(FlowError::HistoryStale);
        }
        if !view.is_older_than(&current) {
            *current = view;
        }
        let accepted = current.clone();
        drop(current);
        self.notify();
        Ok(accepted)
    }

    fn settings_blocked(&self) -> bool {
        let view = self.view.borrow();
        self.invalidated.get()
            || self.recovery.borrow().active()
            || self.settings.borrow().blocked()
            || view.provider_settings.busy
            || view.provider_settings.pending.is_some()
            || view.agent_settings.busy
            || self
                .current
                .borrow()
                .upgrade()
                .is_some_and(|core| core.correction_operation.borrow().blocked())
    }

    fn controls_ready(&self) -> bool {
        !self.invalidated.get()
            && !self.recovery.borrow().active()
            && !self.navigating.get()
            && self.current.borrow().upgrade().is_none_or(|core| {
                core.owner.borrow().settings_ready()
                    && !core.correction_operation.borrow().blocked()
            })
    }
}

struct HistoryRead<'a>(&'a Cell<bool>);

impl Drop for HistoryRead<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

impl UiBridge {
    fn from_view(flow: FlowClient, view: PageView) -> Result<Self, FlowError> {
        let views = flow.observe()?;
        let page = Rc::new(PageSession {
            flow: RefCell::new(flow.clone()),
            view: RefCell::new(view.clone()),
            execution_preference: RefCell::new(ExecutionPreference::load()),
            navigating: Cell::new(false),
            settings: RefCell::new(settings::Operation::default()),
            current: RefCell::new(std::rc::Weak::new()),
            invalidated: Cell::new(false),
            source_refreshing: Cell::new(false),
            recovery: RefCell::new(connection::Slot::default()),
            source_subscriptions: RefCell::new(Vec::new()),
            connection_waiter: RefCell::new(None),
            changed: RefCell::new(None),
        });
        page.install_source_updates();
        page.install_connection_updates(flow, views);
        Ok(Self::from_session(page, &view))
    }

    fn from_session(page: Rc<PageSession>, view: &PageView) -> Self {
        let bridge = Self {
            core: Rc::new(Core {
                scope: view.selection.clone(),
                page: Rc::clone(&page),
                owner: RefCell::new(Owner::Idle),
                history_loading: Cell::new(false),
                preparing: RefCell::new(None),
                stream_waiter: RefCell::new(None),
                native_operation: RefCell::new(native_permissions::Operation::default()),
                browser_operation: RefCell::new(browser_actions::Operation::default()),
                plan_operation: RefCell::new(None),
                pi_operation: RefCell::new(pi_ui::Operation::default()),
                codex_operation: RefCell::new(codex_input::Operation::default()),
                correction_operation: RefCell::new(corrections::Operation::default()),
            }),
        };
        page.current.replace(Rc::downgrade(&bridge.core));
        bridge
    }
}

impl UiBridge {
    pub fn thread_id(&self) -> String {
        self.core.scope.conversation.clone()
    }

    pub fn answer_frame(&self, run: String, answer: String) -> Result<UiAnswerFrame, JsValue> {
        self.core.ensure_current().map_err(js_error)?;
        UiAnswerFrame::new(Rc::clone(&self.core), self.thread_id(), run, answer)
    }

    pub async fn table(&self, run: String, artifact: String) -> Result<String, JsValue> {
        let _read = self.core.begin_read().map_err(js_error)?;
        let run: RunId = serde_json::from_value(serde_json::Value::String(run))
            .map_err(|_| crate::err("Invalid table run."))?;
        let artifact = metldr_conversation::ArtifactId::new(artifact)
            .map_err(|_| crate::err("Invalid table identity."))?;
        let flow = self.core.flow();
        let context = flow.history_current().await.map_err(js_error)?;
        if context.scope != self.core.scope {
            return Err(js_error(FlowError::HistoryStale));
        }
        let table = flow
            .history_artifact(&context, &run, &artifact)
            .await
            .map_err(js_error)?;
        self.core.owner.borrow().readable().map_err(js_error)?;
        serde_json::to_string(&table).map_err(|error| crate::err(&error.to_string()))
    }

    pub async fn chart(&self, run: String, artifact: String) -> Result<String, JsValue> {
        let _read = self.core.begin_read().map_err(js_error)?;
        let run: RunId = serde_json::from_value(serde_json::Value::String(run))
            .map_err(|_| crate::err("Invalid chart run."))?;
        let artifact = metldr_conversation::ArtifactId::new(artifact)
            .map_err(|_| crate::err("Invalid chart identity."))?;
        let flow = self.core.flow();
        let context = flow.history_current().await.map_err(js_error)?;
        if context.scope != self.core.scope {
            return Err(js_error(FlowError::HistoryStale));
        }
        let chart = flow
            .history_chart(&context, &run, &artifact)
            .await
            .map_err(js_error)?;
        self.core.owner.borrow().readable().map_err(js_error)?;
        let source = chart.source();
        serde_json::to_string(&ChartResponse { chart, source })
            .map_err(|error| crate::err(&error.to_string()))
    }

    pub async fn chart_export(&self, run: String, artifact: String) -> Result<String, JsValue> {
        let _read = self.core.begin_read().map_err(js_error)?;
        let run: RunId = serde_json::from_value(serde_json::Value::String(run))
            .map_err(|_| crate::err("Invalid chart run."))?;
        let artifact = metldr_conversation::ArtifactId::new(artifact)
            .map_err(|_| crate::err("Invalid chart identity."))?;
        let flow = self.core.flow();
        let context = flow.history_current().await.map_err(js_error)?;
        if context.scope != self.core.scope {
            return Err(js_error(FlowError::HistoryStale));
        }
        let chart = flow
            .history_chart(&context, &run, &artifact)
            .await
            .map_err(js_error)?;
        self.core.owner.borrow().readable().map_err(js_error)?;
        let html = chart.html().map_err(|error| crate::err(&error))?;
        serde_json::to_string(&ChartExport {
            filename: chart.filename(),
            html,
        })
        .map_err(|error| crate::err(&error.to_string()))
    }
}

#[derive(Serialize)]
struct ChartResponse {
    chart: metldr_conversation::Chart,
    source: &'static str,
}

#[derive(Serialize)]
struct ChartExport {
    filename: String,
    html: String,
}

impl Core {
    fn ensure_current(&self) -> Result<(), FlowError> {
        self.owner.borrow().readable()?;
        if self.page.invalidated.get()
            || self.page.view.borrow().selection != self.scope
            || !self
                .page
                .current
                .borrow()
                .upgrade()
                .is_some_and(|owner| std::ptr::eq(owner.as_ref(), self))
        {
            return Err(FlowError::HistoryStale);
        }
        Ok(())
    }

    fn flow(&self) -> FlowClient {
        self.page.flow.borrow().clone()
    }

    fn cached(&self) -> Result<std::cell::Ref<'_, PageView>, FlowError> {
        let view = self.page.view.borrow();
        if view.selection != self.scope {
            return Err(FlowError::HistoryStale);
        }
        Ok(view)
    }

    fn begin_navigation(&self, change: Change) -> Result<(), FlowError> {
        self.ensure_current()?;
        if self.history_loading.get() || self.page.settings_blocked() {
            return Err(FlowError::HistoryBusy);
        }
        let request = self
            .flow()
            .conversation_request(self.scope.clone(), change)?;
        self.owner.borrow_mut().navigate(request)?;
        self.page.navigating.set(true);
        self.page.notify();
        Ok(())
    }

    async fn navigate(&self) -> Result<UiBridge, FlowError> {
        let work = self.owner.borrow_mut().navigation_step()?;
        let flow = self.flow();
        let mut recovery = None;
        let flow = if matches!(&work, NavigationWork::Retry(_) | NavigationWork::Refresh(_)) {
            let reconnect = async {
                let guard = connection::Recovery::begin(Rc::clone(&self.page))?;
                let flow = guard.connect().await?;
                let view = flow.current_page().await?;
                if view.selection.store != self.scope.store
                    || (view.selection != self.scope
                        && view.selection.epoch.0 <= self.scope.epoch.0)
                {
                    return Err(FlowError::HistoryStale);
                }
                recovery = Some(guard);
                Ok::<_, FlowError>(flow)
            }
            .await;
            match reconnect {
                Ok(flow) => flow,
                Err(error) => {
                    self.owner.borrow_mut().navigation_interrupted();
                    return Err(error);
                }
            }
        } else {
            flow
        };
        let expected = match work {
            NavigationWork::Send(request) | NavigationWork::Retry(request) => {
                match flow.change_conversation(&request).await {
                    Ok(receipt) => {
                        self.owner
                            .borrow_mut()
                            .navigation_confirmed(receipt.current.clone());
                        receipt.current
                    }
                    Err(error) => {
                        self.navigation_failed(&error);
                        return Err(error);
                    }
                }
            }
            NavigationWork::Refresh(expected) => expected,
        };
        let result = flow.current_page().await.and_then(|view| {
            if view.selection != expected.scope {
                return Err(FlowError::HistoryStale);
            }
            let view = match &recovery {
                Some(recovery) => recovery.navigation(flow.clone(), view, &expected)?,
                None => self.page.accept(view)?,
            };
            Ok(UiBridge::from_session(Rc::clone(&self.page), &view))
        });
        match &result {
            Ok(_) => {
                *self.owner.borrow_mut() = Owner::Retired;
                self.page.navigating.set(false);
                self.page.notify();
            }
            Err(error) => self.navigation_failed(error),
        }
        drop(recovery);
        result
    }

    fn navigation_failed(&self, error: &FlowError) {
        let mut owner = self.owner.borrow_mut();
        owner.navigation_failed(error);
        self.page
            .navigating
            .set(matches!(*owner, Owner::Navigating(_)));
        drop(owner);
        self.page.notify();
    }

    async fn prepare_current(&self) -> Result<Option<PageView>, FlowError> {
        let mut current = std::pin::pin!(self.current());
        let result = std::future::poll_fn(|context| {
            if self.owner.borrow().stop_pending() {
                return Poll::Ready(Ok(None));
            }
            self.preparing.replace(Some(context.waker().clone()));
            current
                .as_mut()
                .poll(context)
                .map(|result| result.map(Some))
        })
        .await;
        self.preparing.borrow_mut().take();
        result
    }

    async fn history(&self, cursor: Option<&str>) -> Result<history::Page, FlowError> {
        let _read = self.begin_read()?;
        history::page(&self.flow(), &self.scope, cursor).await
    }

    fn begin_read(&self) -> Result<HistoryRead<'_>, FlowError> {
        self.ensure_current()?;
        if self.history_loading.replace(true) {
            return Err(FlowError::HistoryBusy);
        }
        Ok(HistoryRead(&self.history_loading))
    }

    fn accept(&self, view: PageView) -> Result<PageView, FlowError> {
        self.ensure_current()?;
        if view.selection != self.scope {
            return Err(FlowError::HistoryStale);
        }
        let view = self.page.accept(view)?;
        if view.selection != self.scope {
            return Err(FlowError::HistoryStale);
        }
        Ok(view)
    }

    async fn current(&self) -> Result<PageView, FlowError> {
        self.ensure_current()?;
        let flow = self.flow();
        let view = flow.current_page().await?;
        if !flow.same_connection(&self.flow()) {
            return Err(FlowError::HistoryStale);
        }
        self.accept(view)
    }

    async fn stream(
        &self,
        native: &RunId,
        stream: &mut RunStream,
        emit: &mut impl FnMut(Event) -> Result<(), FlowError>,
    ) -> Result<(), FlowError> {
        loop {
            self.ensure_current()?;
            let flow = self.flow();
            let result = async {
                let mut views = flow.watch(self.scope.clone(), native.clone()).await?;
                while let Some(view) = views.changed().await? {
                    self.ensure_current()?;
                    if !flow.same_connection(&self.flow()) {
                        return Err(FlowError::Disconnected);
                    }
                    if self.emit_view(view, native, stream, emit)? {
                        return Ok(());
                    }
                }
                Err(FlowError::Disconnected)
            }
            .await;
            if !matches!(result, Err(FlowError::Disconnected)) {
                return result;
            }
            self.page.notify();
            self.wait_for_connection(&flow).await?;
        }
    }

    async fn wait_for_connection(&self, flow: &FlowClient) -> Result<(), FlowError> {
        struct Waiting<'a>(&'a RefCell<Option<Waker>>);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.borrow_mut().take();
            }
        }
        let _waiting = Waiting(&self.stream_waiter);
        std::future::poll_fn(|context| {
            if let Err(error) = self.ensure_current() {
                return Poll::Ready(Err(error));
            }
            if !self.page.recovery.borrow().active()
                && (flow.is_connected() || !flow.same_connection(&self.flow()))
            {
                return Poll::Ready(Ok(()));
            }
            self.stream_waiter.replace(Some(context.waker().clone()));
            Poll::Pending
        })
        .await
    }

    fn emit_view(
        &self,
        view: PageView,
        native: &RunId,
        stream: &mut RunStream,
        emit: &mut impl FnMut(Event) -> Result<(), FlowError>,
    ) -> Result<bool, FlowError> {
        let view = self.accept(view)?;
        let run = view
            .runs
            .iter()
            .find(|run| run.id == *native)
            .ok_or_else(|| FlowError::Protocol("The watched UI run is missing.".into()))?;
        for event in stream.push(run).map_err(FlowError::Protocol)? {
            emit(event)?;
        }
        let finished = run.status.is_terminal();
        if let Some(ledger) = run.ledger.as_ref().filter(|_| finished) {
            record_run(ledger, run.route.model());
        }
        Ok(finished)
    }
}

/// Counts a finished companion run in the extension's Stats, as the gateway counts its chats.
fn record_run(ledger: &metldr_conversation::Ledger, model: &str) {
    let total = ledger.total();
    let (input, output, ms) = (total.input, total.output, ledger.ms);
    let event = serde_json::json!({"kind":"run","input":input,"output":output,"ms":ms,"model":model});
    let message = serde_json::json!({"type":"STATS_RECORD","event":event});
    let sent = crate::chrome_api("runtime").and_then(|runtime| {
        let message = js_sys::JSON::parse(&message.to_string())?;
        crate::call(&runtime, "sendMessage", &[message])
    });
    // A lost count only leaves Stats short; the run itself is unaffected.
    drop(sent);
}

fn js_error(error: FlowError) -> JsValue {
    crate::err(&error.to_string())
}
