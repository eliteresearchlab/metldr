use std::{
    cell::{Cell, RefCell},
    future::{Future, poll_fn},
    pin::Pin,
    rc::{Rc, Weak},
    task::{Context, Poll},
};

use js_sys::{Array, Function, Object, Reflect};
use serde_json::{Value, json};
use wasm_bindgen::{JsValue, closure::Closure};

use crate::model::{
    AgentKind, AgentProfile, BrowserActionId, FlowError, PageView, RunId,
    SourceId, SourceStatus, SourceView, UserText,
};
use crate::{
    MAX_FRAME, MAX_PAGE, PANEL_PORT, await_call, call, chrome_api, get, js_message, promise,
    string_property,
};

mod capture;
#[cfg(feature = "rune-ui")]
pub(crate) use capture::access;
#[cfg(any(feature = "rune-ui", feature = "worker", test))]
pub(crate) use capture::check_access;
mod history;
mod protocol;
#[cfg(feature = "rune-ui")]
pub(crate) mod task_tab;
#[cfg(feature = "rune-ui")]
pub(crate) use history::{ArtifactContent, ConversationRequest};
pub(crate) use protocol::StopReceipt;
use protocol::{Protocol, Reply, ReplyCell, ReplyKind, WatchCell};
type Result<T> = std::result::Result<T, FlowError>;

#[cfg(feature = "rune-ui")]
pub(crate) fn plan_reply(run: &RunId, revision: u32, approve: bool) -> Value {
    json!({"op":"plan_reply", "run":run, "revision":revision, "approve":approve})
}

/// Sets what the chat's browser runs may do without asking.
#[cfg(feature = "rune-ui")]
pub(crate) fn approval_mode(mode: crate::model::ApprovalMode) -> Value {
    json!({"op":"set_approval_mode", "mode":mode})
}

#[derive(Clone, Copy)]
pub(crate) enum AppChange {
    Connect,
    Disconnect,
    Allow,
    /// Not now.
    Dismiss,
}

pub(crate) enum PageTextPrompt {
    Summary,
    Answer(UserText),
}

#[cfg(any(feature = "worker", test))]
pub(crate) fn is_snapshot_frame(value: JsValue, kind: &str) -> bool {
    decode_frame(value).is_ok_and(|value| protocol::validate_snapshot_frame(&value, kind).is_ok())
}

thread_local! { static CAPTURE: RefCell<Option<Function>> = const { RefCell::new(None) }; }
pub(super) fn install_capture(capture: Function) {
    CAPTURE.with(|slot| *slot.borrow_mut() = Some(capture));
}

thread_local! { static PICK: RefCell<Option<Function>> = const { RefCell::new(None) }; }
pub(super) fn install_pick(pick: Function) {
    PICK.with(|slot| *slot.borrow_mut() = Some(pick));
}

thread_local! { static READ_PDF: RefCell<Option<Function>> = const { RefCell::new(None) }; }
pub(super) fn install_read_pdf(read: Function) {
    READ_PDF.with(|slot| *slot.borrow_mut() = Some(read));
}

#[cfg(feature = "rune-ui")]
/// What a PDF without a text layer says.
pub(crate) const SCANNED: &str =
    "This PDF has no text to read. Scanned pages need text recognition, which is not available yet.";

#[cfg(feature = "rune-ui")]
#[derive(Default)]
pub(crate) struct PdfRead(RefCell<Option<web_sys::AbortController>>);

#[cfg(feature = "rune-ui")]
impl PdfRead {
    pub(crate) fn cancel(&self) {
        if let Some(controller) = self.0.take() { controller.abort(); }
    }

    fn signal(&self) -> Result<web_sys::AbortSignal> {
        let mut active = self.0.borrow_mut();
        if let Some(controller) = active.as_ref() { return Ok(controller.signal()); }
        Ok(active.insert(web_sys::AbortController::new().map_err(js_error)?).signal())
    }
}

#[cfg(feature = "rune-ui")]
impl Drop for PdfRead {
    fn drop(&mut self) { self.cancel(); }
}

/// Only the panel or chat keeps its cancellation handle alive.
#[cfg(feature = "rune-ui")]
pub(crate) async fn read_pdf(source: &JsValue, owner: Option<Weak<PdfRead>>) -> Result<String> {
    let signal = match owner {
        Some(owner) => owner.upgrade().ok_or_else(|| FlowError::Host("Closed.".into()))?.signal()?.into(),
        None => JsValue::UNDEFINED,
    };
    let read = READ_PDF.with(|slot| slot.borrow().clone());
    let read = read.ok_or_else(|| FlowError::Host("PDF reading is unavailable.".into()))?;
    let pending = read.call2(&JsValue::NULL, source, &signal).map_err(js_error)?;
    let text = crate::promise(pending).map_err(js_error)?.await.map_err(js_error)?;
    Ok(text.as_string().unwrap_or_default())
}

/// Opens the page's file picker for a document to attach.
#[cfg(feature = "rune-ui")]
pub(crate) fn pick_document() -> bool {
    PICK.with(|slot| slot.borrow().as_ref().is_some_and(|pick| pick.call0(&JsValue::NULL).is_ok()))
}

/// Converts a project picture through the existing pick callback: a 160 square RGBA preview,
/// or the ordinary chat `{data, preview}` JPEG pair when `attach` is true.
#[cfg(feature = "rune-ui")]
pub(crate) async fn project_picture(
    blob: &web_sys::Blob,
    kind: &str,
    attach: bool,
) -> std::result::Result<JsValue, JsValue> {
    if !matches!(kind, "image/png" | "image/jpeg" | "image/webp" | "image/gif") {
        return Err(JsValue::from_str("Choose a PNG, JPEG, WebP or GIF picture."));
    }
    let pick = PICK
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| JsValue::from_str("The chat bridge is unavailable."))?;
    let pending = pick.call3(
        &JsValue::NULL,
        blob.as_ref(),
        &JsValue::from_str(kind),
        &JsValue::from_bool(attach),
    )?;
    crate::promise(pending)?.await
}

/// The page capture script, for capturing without the companion.
#[cfg(feature = "rune-ui")]
pub(crate) fn capture_function() -> Option<Function> {
    CAPTURE.with(|slot| slot.borrow().clone())
}

/// `value` as a JavaScript value within the frame limit.
#[cfg(feature = "rune-ui")]
pub(crate) fn json_value(value: &Value) -> Result<JsValue> {
    json_js(value)
}

#[derive(Clone)]
pub(crate) struct FlowClient {
    inner: Rc<Connection>,
}

struct Connection {
    port: JsValue,
    capture: Function,
    protocol: Rc<RefCell<Protocol>>,
    nonce: String,
    next: Cell<u64>,
    epoch: Cell<u64>,
    selection_epoch: Cell<u64>,
    selected: RefCell<Option<capture::Selected>>,
    source_changed: RefCell<Option<Box<dyn Fn()>>>,
    checked: RefCell<Option<Checked>>,
    listeners: RefCell<Vec<Listener>>,
}

/// The last check of a saved page against its tab.
struct Checked {
    epoch: u64,
    at: f64,
    source: Option<SourceView>,
    status: SourceStatus,
}

/// How long an answer being written goes by the last check of its page.
const CHECK_MS: f64 = 1_000.0;

struct Listener {
    event: JsValue,
    callback: Closure<dyn FnMut(JsValue)>,
}
impl Listener {
    fn new(target: &JsValue, event: &str, callback: impl FnMut(JsValue) + 'static) -> Result<Self> {
        let event = get(target, event).map_err(js_error)?;
        let callback = Closure::<dyn FnMut(JsValue)>::new(callback);
        call(&event, "addListener", &[callback.as_ref().clone()]).map_err(js_error)?;
        Ok(Self { event, callback })
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = call(
            &self.event,
            "removeListener",
            &[self.callback.as_ref().clone()],
        );
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        self.listeners.get_mut().clear();
        let wakes = self
            .protocol
            .borrow_mut()
            .disconnect(FlowError::Disconnected, true);
        wake(wakes);
        let _ = call(&self.port, "disconnect", &[]);
    }
}

impl FlowClient {
    pub(crate) async fn connect() -> Result<Self> {
        let capture = CAPTURE
            .with(|slot| slot.borrow().clone())
            .ok_or_else(|| FlowError::Protocol("Page capture bridge is unavailable.".into()))?;
        Self::connect_with(capture).await
    }

    pub(crate) async fn reconnect(&self) -> Result<Self> {
        let flow = Self::connect_with(self.inner.capture.clone()).await?;
        flow.current_page().await?;
        Ok(flow)
    }

    async fn connect_with(capture: Function) -> Result<Self> {
        let crypto = get(&js_sys::global(), "crypto").map_err(js_error)?;
        let nonce = call(&crypto, "randomUUID", &[])
            .map_err(js_error)?
            .as_string()
            .ok_or_else(|| FlowError::Protocol("Request identity is unavailable.".into()))?;
        let options = Object::new();
        Reflect::set(&options, &"name".into(), &PANEL_PORT.into()).map_err(js_error)?;
        let port = call(
            &chrome_api("runtime").map_err(js_error)?,
            "connect",
            &[options.into()],
        )
        .map_err(js_error)?;
        let inner = Rc::new(Connection {
            port,
            capture,
            protocol: Rc::new(RefCell::new(Protocol::new())),
            nonce,
            next: Cell::new(0),
            epoch: Cell::new(0),
            selection_epoch: Cell::new(0),
            selected: RefCell::new(None),
            source_changed: RefCell::new(None),
            checked: RefCell::new(None),
            listeners: RefCell::new(vec![]),
        });
        let weak = Rc::downgrade(&inner);
        let listener = Listener::new(&inner.port, "onMessage", move |message| {
            if let Some(inner) = weak.upgrade() {
                if get(&message, "kind")
                    .ok()
                    .and_then(|value| value.as_string())
                    .as_deref()
                    == Some("stop_notice")
                {
                    if let Some(text) = get(&message, "message")
                        .ok()
                        .and_then(|value| value.as_string())
                        && let Some(document) =
                            web_sys::window().and_then(|window| window.document())
                            && let Some(body) = document.body() {
                                let notice = document.get_element_by_id("metldr-stop-notice").or_else(|| {
                                    let element = document.create_element("div").ok()?;
                                    element.set_id("metldr-stop-notice");
                                    element.set_attribute("role", "status").ok()?;
                                    element.set_attribute("style", "position:fixed;inset-block-start:12px;inset-inline:12px;z-index:2147483647;padding:12px;border-radius:8px;background:oklch(0.2 0.02 260);color:oklch(1 0 none);font:14px system-ui,sans-serif").ok()?;
                                    body.append_child(&element).ok()?;
                                    Some(element)
                                });
                                if let Some(notice) = notice {
                                    notice.set_text_content(Some(&text));
                                    let timeout = Closure::once_into_js(move || {
                                        if notice.text_content().as_deref() == Some(&text) {
                                            notice.remove();
                                        }
                                    });
                                    let _ = call(
                                        &js_sys::global(),
                                        "setTimeout",
                                        &[timeout, 5000.into()],
                                    );
                                }
                            }
                    return;
                }
                let result = decode_frame(message)
                    .and_then(|frame| inner.protocol.borrow_mut().receive(frame));
                let wakes = match result {
                    Ok(wakes) => wakes,
                    Err(error) => inner.protocol.borrow_mut().disconnect(error, false),
                };
                wake(wakes);
            }
        })?;
        inner.listeners.borrow_mut().push(listener);
        let weak = Rc::downgrade(&inner);
        let listener = Listener::new(&inner.port, "onDisconnect", move |_| {
            if let Some(inner) = weak.upgrade() {
                let wakes = inner
                    .protocol
                    .borrow_mut()
                    .disconnect(FlowError::Disconnected, true);
                wake(wakes);
            }
        })?;
        inner.listeners.borrow_mut().push(listener);
        for (namespace, event) in [
            ("tabs", "onActivated"),
            ("tabs", "onUpdated"),
            ("windows", "onFocusChanged"),
            ("permissions", "onAdded"),
            ("permissions", "onRemoved"),
        ] {
            let weak = Rc::downgrade(&inner);
            let listener = Listener::new(
                &chrome_api(namespace).map_err(js_error)?,
                event,
                move |details| {
                    if let Some(inner) = weak.upgrade() {
                        if capture::affects_selected(&inner, namespace, event, &details) {
                            capture::refresh(&inner);
                        }
                        inner.epoch.set(inner.epoch.get().wrapping_add(1));
                        if let Some(callback) = inner.source_changed.borrow().as_ref() {
                            callback();
                        }
                    }
                },
            )?;
            inner.listeners.borrow_mut().push(listener);
        }
        capture::refresh(&inner);
        Ok(Self { inner })
    }

    pub(crate) async fn current_page(&self) -> Result<PageView> {
        match self.request(json!({"op":"view"}), ReplyKind::Page).await? {
            Reply::Page(view) => Ok(self.check_source(view).await),
            _ => Err(FlowError::Protocol("Expected a saved view.".into())),
        }
    }

    pub(crate) async fn provider_save(
        &self,
        protocol: crate::model::Protocol,
        expected_revision: u64,
        endpoint: String,
        model: String,
        key: crate::model::ProviderKey,
        timeout_secs: Option<u16>,
    ) -> Result<PageView> {
        use crate::model::ProviderKey;
        let chat = protocol == crate::model::Protocol::ChatCompletions;
        let endpoint_valid = if chat {
            crate::model::valid_chat_endpoint(&endpoint)
        } else {
            crate::model::valid_https_endpoint(&endpoint)
        };
        if !endpoint_valid
            || !crate::model::valid_ascii_label(&model, 128)
            || matches!(&key, ProviderKey::Replace(value) if value.is_empty()
                || value.len() > 4_096
                || !value.bytes().all(|byte| byte.is_ascii_graphic()))
            || (!chat && (matches!(key, ProviderKey::None) || timeout_secs.is_some()))
            // 0 clears a saved timeout; any other value must be in range.
            || timeout_secs.is_some_and(|secs| secs != 0 && !crate::model::PROVIDER_TIMEOUT_SECS.contains(&secs))
        {
            return Err(FlowError::InvalidInput(
                "Provider settings are invalid or exceed their limits.".into(),
            ));
        }
        let key = match key {
            ProviderKey::Keep => json!({"kind":"keep"}),
            ProviderKey::Replace(value) => json!({"kind":"replace","value":value}),
            ProviderKey::None => json!({"kind":"none"}),
        };
        let mut request = json!({"op":"provider_save","protocol":protocol.name(),"expected_revision":expected_revision,"endpoint":endpoint,"model":model,"key":key});
        // Sent only when set, so a save without a timeout still works with an older companion.
        if let Some(secs) = timeout_secs {
            request["timeout_secs"] = json!(secs);
        }
        match self.request(request, ReplyKind::Page).await? {
            Reply::Page(view) => Ok(view),
            _ => Err(FlowError::Protocol(
                "Expected the updated provider settings view.".into(),
            )),
        }
    }

    pub(crate) async fn provider_remove(
        &self,
        protocol: crate::model::Protocol,
        expected_revision: u64,
    ) -> Result<PageView> {
        match self.request(json!({"op":"provider_remove","protocol":protocol.name(),"expected_revision":expected_revision}), ReplyKind::Page).await? {
            Reply::Page(view) => Ok(view),
            _ => Err(FlowError::Protocol("Expected the updated provider settings view.".into())),
        }
    }

    pub(crate) async fn provider_refresh(&self) -> Result<PageView> {
        match self
            .request(json!({"op":"provider_refresh"}), ReplyKind::Page)
            .await?
        {
            Reply::Page(view) => Ok(view),
            _ => Err(FlowError::Protocol(
                "Expected the refreshed provider settings view.".into(),
            )),
        }
    }

    pub(crate) async fn agent_save(
        &self,
        expected_revision: u64,
        profile: AgentProfile,
    ) -> Result<PageView> {
        match self
            .request(
                json!({"op":"agent_save","expected_revision":expected_revision,"profile":profile}),
                ReplyKind::Page,
            )
            .await?
        {
            Reply::Page(view) => Ok(view),
            _ => Err(FlowError::Protocol(
                "Expected the updated agent settings view.".into(),
            )),
        }
    }

    pub(crate) async fn agent_remove(
        &self,
        agent: AgentKind,
        expected_revision: u64,
    ) -> Result<PageView> {
        match self.request(json!({"op":"agent_remove","agent":agent.name(),"expected_revision":expected_revision}), ReplyKind::Page).await? {
            Reply::Page(view) => Ok(view),
            _ => Err(FlowError::Protocol("Expected the updated agent settings view.".into())),
        }
    }

    pub(crate) async fn agent_refresh(&self) -> Result<PageView> {
        match self
            .request(json!({"op":"agent_refresh"}), ReplyKind::Page)
            .await?
        {
            Reply::Page(view) => Ok(view),
            _ => Err(FlowError::Protocol(
                "Expected the refreshed agent settings view.".into(),
            )),
        }
    }

    /// Connects or disconnects a desktop app, or answers its request.
    pub(crate) async fn app_change(&self, change: AppChange, app: &str) -> Result<PageView> {
        let op = match change {
            AppChange::Connect => "app_connect",
            AppChange::Disconnect => "app_disconnect",
            AppChange::Allow => "app_allow",
            AppChange::Dismiss => "app_dismiss",
        };
        match self.request(json!({"op":op,"app":app}), ReplyKind::Page).await? {
            Reply::Page(view) => Ok(view),
            _ => Err(FlowError::Protocol("Expected the updated agent settings view.".into())),
        }
    }

    pub(crate) async fn app_lend(
        &self,
        scope: metldr_history_pages::Scope,
        source: SourceId,
        app: &str,
    ) -> Result<RunId> {
        self.start(scope, json!({"op":"app_lend","app":app,"source":source})).await
    }

    // Start the permission request synchronously while the button still has user activation.
    pub(crate) fn capture_selected(
        &self,
        view: &PageView,
    ) -> impl Future<Output = Result<PageView>> + use<> {
        let scope = view.selection.clone();
        let source = view.source().cloned();
        let page = capture::selected(self);
        let flow = self.clone();
        async move { flow.save_capture(scope, source, page.await?).await }
    }

    async fn save_capture(
        &self,
        scope: metldr_history_pages::Scope,
        source: Option<SourceId>,
        page: Value,
    ) -> Result<PageView> {
        let action = json!({"op":"capture","expected_source":source,"page":page});
        match self.request(conversation(&scope, action), ReplyKind::SelectedPage(scope)).await? {
            Reply::Page(view) => Ok(self.check_source(view).await),
            _ => Err(FlowError::Protocol("Expected the saved page receipt.".into())),
        }
    }

    pub(crate) async fn browser_task(
        &self,
        scope: metldr_history_pages::Scope,
        source: SourceId,
        text: UserText,
        fingerprint: Option<String>,
    ) -> Result<RunId> {
        self.start(scope, json!({"op":"browser_task","source":source,"text":text.as_str(),"fingerprint":fingerprint}))
            .await
    }

    pub(crate) async fn responses_task(
        &self,
        scope: metldr_history_pages::Scope,
        source: SourceId,
        text: UserText,
        fingerprint: String,
    ) -> Result<RunId> {
        self.start(scope, json!({"op":"responses_task","source":source,"text":text.as_str(),"fingerprint":fingerprint}))
            .await
    }

    pub(crate) async fn chat_task(
        &self,
        scope: metldr_history_pages::Scope,
        source: SourceId,
        text: UserText,
        fingerprint: String,
    ) -> Result<RunId> {
        self.start(scope, json!({"op":"chat_task","source":source,"text":text.as_str(),"fingerprint":fingerprint}))
            .await
    }

    pub(crate) async fn google_task(
        &self,
        scope: metldr_history_pages::Scope,
        source: SourceId,
        text: UserText,
        fingerprint: String,
    ) -> Result<RunId> {
        self.start(scope, json!({"op":"google_task","source":source,"text":text.as_str(),"fingerprint":fingerprint}))
            .await
    }

    pub(crate) async fn page_text(
        &self,
        scope: metldr_history_pages::Scope,
        source: SourceId,
        protocol: crate::model::Protocol,
        fingerprint: String,
        prompt: PageTextPrompt,
    ) -> Result<RunId> {
        if self
            .inner
            .protocol
            .borrow()
            .latest
            .as_ref()
            .and_then(PageView::source)
            != Some(&source)
        {
            return Err(FlowError::NoSource);
        }
        let prompt = match prompt {
            PageTextPrompt::Summary => json!({"kind":"summary"}),
            PageTextPrompt::Answer(text) => json!({"kind":"answer","text":text.as_str()}),
        };
        self.start(scope, json!({"op":"page_text","source":source,"protocol":protocol.name(),"fingerprint":fingerprint,"prompt":prompt}))
            .await
    }

    pub(crate) async fn harness_turn(
        &self,
        scope: metldr_history_pages::Scope,
        harness: AgentKind,
        session: Option<(RunId, u64)>,
        source: SourceId,
        text: UserText,
        codex_mode: &str,
    ) -> Result<RunId> {
        // The view may have changed since the composer selected this destination.
        let protocol = self.inner.protocol.borrow();
        let view = protocol.latest.as_ref().filter(|view| view.source() == Some(&source));
        let mut request = if let Some((workflow, revision)) = session {
            let selected = view.and_then(|view| Some(match harness {
                AgentKind::Pi => (&view.pi_sessions, Some(&view.pi_profile.as_ref()?.fingerprint)),
                AgentKind::Codex => (&view.codex_sessions, Some(&view.codex_profile.as_ref()?.fingerprint)),
                AgentKind::Opencode => (&view.opencode_sessions, None),
                AgentKind::Claude => (&view.claude_sessions, None),
            }));
            let available = selected.is_some_and(|(sessions, profile)| {
                sessions.iter().any(|session| {
                    session.workflow == workflow
                        && session.revision == revision
                        && session.ready
                        && profile.is_none_or(|fingerprint| fingerprint == &session.profile)
                })
            });
            if !available {
                let reason = match harness {
                    AgentKind::Pi => "The selected Pi session is unavailable.",
                    AgentKind::Codex => "The selected Codex session is unavailable.",
                    _ => "The selected session is unavailable.",
                };
                return Err(FlowError::InvalidInput(reason.into()));
            }
            json!({"op":"harness_follow_up","workflow":workflow,"revision":revision})
        } else {
            let view = view.ok_or(FlowError::NoSource)?;
            let missing = match harness {
                AgentKind::Pi if view.pi_profile.is_none() => Some("Pi profile is unavailable."),
                AgentKind::Codex if view.codex_profile.is_none() => Some("Codex configuration is unavailable."),
                AgentKind::Opencode if view.opencode_profile.is_none() => Some("OpenCode configuration is unavailable."),
                _ => None,
            };
            if let Some(reason) = missing {
                return Err(FlowError::InvalidInput(reason.into()));
            }
            json!({"op":"harness_prompt"})
        };
        drop(protocol);
        request["harness"] = json!(harness.name());
        request["source"] = json!(source);
        request["text"] = json!(text.as_str());
        if harness == AgentKind::Codex {
            request["mode"] = json!(codex_mode);
        }
        self.start(scope, request).await
    }

    pub(crate) async fn native_permission(
        &self,
        scope: metldr_history_pages::Scope,
        run: RunId,
        request: RunId,
        option: Option<String>,
    ) -> Result<PageView> {
        let offered = self
            .inner
            .protocol
            .borrow()
            .latest
            .as_ref()
            .is_some_and(|view| {
                view.native_permissions.iter().any(|permission| {
                    permission.run == run
                        && permission.request == request
                        && option.as_ref().is_none_or(|selected| {
                            permission.options.iter().any(|item| &item.id == selected)
                        })
                })
            });
        if !self.is_connected() || !offered {
            return Err(FlowError::InvalidInput(
                "This native permission is no longer pending.".into(),
            ));
        }
        match self
            .request(
                conversation(
                    &scope,
                    json!({"op":"native_permission","run":run,"request":request,"option":option}),
                ),
                ReplyKind::SelectedPage(scope),
            )
            .await?
        {
            Reply::Page(view) => Ok(self.check_source(view).await),
            _ => Err(FlowError::Protocol(
                "Expected the updated native permission view.".into(),
            )),
        }
    }

    pub(crate) async fn pi_ui_reply(
        &self,
        scope: metldr_history_pages::Scope,
        run: RunId,
        request: RunId,
        kind: &str,
        text: Option<String>,
        confirm: Option<bool>,
    ) -> Result<PageView> {
        let answer = match kind {
            "select" | "text" => {
                json!({"kind":kind,"value":text.ok_or_else(|| FlowError::InvalidInput("Pi UI answer is missing.".into()))?})
            }
            "confirm" => {
                json!({"kind":kind,"value":confirm.ok_or_else(|| FlowError::InvalidInput("Pi UI answer is missing.".into()))?})
            }
            "cancel" => json!({"kind":"cancel"}),
            _ => {
                return Err(FlowError::InvalidInput(
                    "Pi UI answer kind is invalid.".into(),
                ));
            }
        };
        match self
            .request(
                conversation(
                    &scope,
                    json!({"op":"pi_ui_reply","run":run,"request":request,"answer":answer}),
                ),
                ReplyKind::SelectedPage(scope),
            )
            .await?
        {
            Reply::Page(view) => Ok(self.check_source(view).await),
            _ => Err(FlowError::Protocol("Expected a Pi UI reply view.".into())),
        }
    }

    pub(crate) async fn codex_input_reply(
        &self,
        scope: metldr_history_pages::Scope,
        run: RunId,
        request: RunId,
        answer: Value,
    ) -> Result<PageView> {
        match self
            .request(
                conversation(
                    &scope,
                    json!({"op":"codex_input_reply","run":run,"request":request,"answer":answer}),
                ),
                ReplyKind::SelectedPage(scope),
            )
            .await?
        {
            Reply::Page(view) => Ok(self.check_source(view).await),
            _ => Err(FlowError::Protocol(
                "Expected a Codex input reply view.".into(),
            )),
        }
    }

    async fn start(&self, scope: metldr_history_pages::Scope, command: Value) -> Result<RunId> {
        match self
            .request(conversation(&scope, command), ReplyKind::Start(scope))
            .await?
        {
            Reply::Started(run) => Ok(run),
            _ => Err(FlowError::Protocol("Expected a run receipt.".into())),
        }
    }

    pub(crate) async fn watch(
        &self,
        scope: metldr_history_pages::Scope,
        run: RunId,
    ) -> Result<Views> {
        let id = self.inner.request_id()?;
        let cell = self.inner.protocol.borrow_mut().register_watch(
            id.clone(),
            scope.clone(),
            run.clone(),
        )?;
        let views = Views {
            connection: Rc::downgrade(&self.inner),
            protocol: Rc::downgrade(&self.inner.protocol),
            cell,
            request: Some(WatchRequest {
                id: id.clone(),
                scope: scope.clone(),
                run: run.clone(),
            }),
        };
        self.inner
            .post(&id, conversation(&scope, json!({"op":"watch","run":run})))?;
        Ok(views)
    }

    pub(crate) async fn request_stop(
        &self,
        scope: metldr_history_pages::Scope,
        run: RunId,
    ) -> Result<StopReceipt> {
        match self
            .request(
                conversation(&scope, json!({"op":"stop","run":run})),
                ReplyKind::Stop(scope, run.clone()),
            )
            .await?
        {
            Reply::Stop(receipt) => Ok(receipt),
            _ => Err(FlowError::Protocol("Expected a Stop receipt.".into())),
        }
    }

    pub(crate) fn correction_request_id(&self) -> Result<String> {
        self.inner.request_id()
    }

    pub(crate) async fn correction_history(
        &self,
        scope: &metldr_history_pages::Scope,
        run: &RunId,
        request: &str,
    ) -> Option<(PageView, crate::model::RunView)> {
        let view = self.current_page().await.ok()?;
        if &view.selection != scope {
            return None;
        }
        let current = view.runs.iter().find(|entry| &entry.id == run)?;
        if current
            .corrections
            .entries
            .iter()
            .any(|receipt| receipt.request == request)
            || current.corrections.entries.len() == usize::from(current.corrections.total)
        {
            let saved = current.clone();
            return Some((view, saved));
        }
        let context = self.history_current().await.ok()?;
        if &context.scope != scope {
            return None;
        }
        let page = self.history_runs(&context, None).await.ok()?;
        let summary = page.runs.iter().find(|summary| &summary.id == run)?;
        let saved = self
            .history_run(&context, &summary.reference())
            .await
            .ok()?;
        (saved.corrections.entries.len() == usize::from(saved.corrections.total))
            .then_some((view, saved))
    }

    pub(crate) async fn correct(
        &self,
        request: String,
        scope: metldr_history_pages::Scope,
        run: RunId,
        text: UserText,
    ) -> Result<()> {
        let command = conversation(
            &scope,
            json!({"op":"native_correction","run":run,"text":text.as_str()}),
        );
        match self
            .request_with_id(
                request,
                command,
                ReplyKind::Correction(scope, run, text.as_str().to_owned()),
            )
            .await?
        {
            Reply::Correction(_) => Ok(()),
            _ => Err(FlowError::Protocol("Expected a correction receipt.".into())),
        }
    }

    #[cfg(feature = "rune-ui")]
    pub(crate) async fn decide_plan(
        &self,
        scope: metldr_history_pages::Scope,
        run: RunId,
        revision: u32,
        approve: bool,
    ) -> Result<PageView> {
        let available = self.latest_is(|view| {
            view.selection == scope
                && view.active_run() == Some(&run)
                && view.task_plan.as_ref().is_some_and(|plan| {
                    plan.run == run
                        && plan.revision == revision
                        && plan.state == crate::model::PlanState::Proposed
                })
        });
        if !available {
            return Err(FlowError::InvalidInput(
                "This task plan is no longer pending.".into(),
            ));
        }
        match self
            .request(
                conversation(&scope, plan_reply(&run, revision, approve)),
                ReplyKind::SelectedPage(scope),
            )
            .await?
        {
            Reply::Page(view) => Ok(self.check_source(view).await),
            _ => Err(FlowError::Protocol(
                "Expected the updated task plan view.".into(),
            )),
        }
    }

    /// Saves the chat's approval mode; it applies to the next plan or step, also mid-run.
    #[cfg(feature = "rune-ui")]
    pub(crate) async fn set_approval_mode(
        &self,
        scope: metldr_history_pages::Scope,
        mode: crate::model::ApprovalMode,
    ) -> Result<PageView> {
        if !self.latest_is(|view| view.selection == scope) {
            return Err(FlowError::HistoryStale);
        }
        match self
            .request(
                conversation(&scope, approval_mode(mode)),
                ReplyKind::SelectedPage(scope),
            )
            .await?
        {
            Reply::Page(view) => Ok(self.check_source(view).await),
            _ => Err(FlowError::Protocol("Expected the updated chat view.".into())),
        }
    }

    pub(crate) async fn decide_browser_action(
        &self,
        scope: metldr_history_pages::Scope,
        action: BrowserActionId,
        revision: u64,
        approve: bool,
    ) -> Result<PageView> {
        let available = self.latest_is(|view| {
            view.browser_actions.iter().any(|item| {
                item.id == action
                    && item.revision == revision
                    && matches!(item.phase, crate::model::BrowserActionPhase::Pending)
            })
        });
        if !available {
            return Err(FlowError::InvalidInput(
                "This browser action is no longer pending.".into(),
            ));
        }
        if approve {
            let latest = self
                .inner
                .protocol
                .borrow()
                .latest
                .clone()
                .ok_or(FlowError::NoSource)?;
            let checked = self.check_source(latest).await;
            if !checked.browser_actions.iter().any(|item| {
                item.id == action
                    && item.revision == revision
                    && checked.can_approve(item, self.source_epoch())
            }) {
                return Err(FlowError::InvalidInput(
                    "The browser action document is no longer current.".into(),
                ));
            }
        }
        match self.request(
            conversation(&scope, json!({"op":"browser_decision","action":action,"revision":revision,"approve":approve})),
            ReplyKind::SelectedPage(scope),
        ).await? {
            Reply::Page(view) => Ok(self.check_source(view).await),
            _ => Err(FlowError::Protocol("Expected the updated browser action view.".into())),
        }
    }

    /// Approves one pending secret entry with the secret the user typed. The secret goes only
    /// into this request and is not kept.
    pub(crate) async fn enter_secret(
        &self,
        scope: metldr_history_pages::Scope,
        action: BrowserActionId,
        revision: u64,
        secret: String,
    ) -> Result<PageView> {
        if secret.is_empty() || secret.len() > 1024 || secret.chars().any(char::is_control) {
            return Err(FlowError::InvalidInput(
                "Enter a secret of at most 1024 bytes on one line.".into(),
            ));
        }
        let latest = self
            .inner
            .protocol
            .borrow()
            .latest
            .clone()
            .ok_or(FlowError::NoSource)?;
        if !self.is_connected() {
            return Err(FlowError::Disconnected);
        }
        let checked = self.check_source(latest).await;
        if !checked.browser_actions.iter().any(|item| {
            item.id == action
                && item.revision == revision
                && matches!(
                    item.intent,
                    crate::model::BrowserActionIntent::EnterSecret { .. }
                )
                && checked.can_approve(item, self.source_epoch())
        }) {
            return Err(FlowError::InvalidInput(
                "The secret entry is no longer current.".into(),
            ));
        }
        match self
            .request(
                conversation(
                    &scope,
                    json!({"op":"secret_entry","action":action,"revision":revision,"secret":secret}),
                ),
                ReplyKind::SelectedPage(scope),
            )
            .await?
        {
            Reply::Page(view) => Ok(self.check_source(view).await),
            _ => Err(FlowError::Protocol(
                "Expected the updated browser action view.".into(),
            )),
        }
    }

    async fn request(&self, command: Value, kind: ReplyKind) -> Result<Reply> {
        self.request_with_id(self.inner.request_id()?, command, kind)
            .await
    }

    async fn request_with_id(&self, id: String, command: Value, kind: ReplyKind) -> Result<Reply> {
        if self.is_closed() || (command["op"] != "view" && !self.inner.protocol.borrow().connected)
        {
            return Err(FlowError::Disconnected);
        }
        let cell = self
            .inner
            .protocol
            .borrow_mut()
            .register_request(id.clone(), kind)?;
        let mut wait = RequestWait {
            protocol: Rc::downgrade(&self.inner.protocol),
            id: id.clone(),
            cell,
            timer: None,
        };
        wait.timer = Some(Timer::new(&wait.cell)?);
        self.inner.post(&id, command)?;
        wait.await
    }

    pub(super) fn observe(&self) -> Result<Views> {
        let cell = self.inner.protocol.borrow_mut().observe()?;
        Ok(Views {
            connection: Rc::downgrade(&self.inner),
            protocol: Rc::downgrade(&self.inner.protocol),
            cell,
            request: None,
        })
    }
    pub(super) fn is_closed(&self) -> bool {
        self.inner.protocol.borrow().closed
    }
    /// Whether the client is connected and its latest view satisfies `check`.
    fn latest_is(&self, check: impl FnOnce(&PageView) -> bool) -> bool {
        self.is_connected() && self.inner.protocol.borrow().latest.as_ref().is_some_and(check)
    }

    pub(super) fn is_connected(&self) -> bool {
        self.inner.protocol.borrow().connected
    }
    pub(super) fn same_connection(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
    pub(super) fn source_epoch(&self) -> u64 {
        self.inner.epoch.get()
    }
    pub(super) fn on_source_change(&self, callback: impl Fn() + 'static) {
        *self.inner.source_changed.borrow_mut() = Some(Box::new(callback));
    }
    pub(super) async fn check_source(&self, mut view: PageView) -> PageView {
        let epoch = self.inner.epoch.get();
        let status = self
            .inner
            .source_status(&view)
            .await
            .unwrap_or(SourceStatus::Saved);
        let checked_source = view
            .source
            .as_ref()
            .filter(|_| matches!(status, SourceStatus::Current | SourceStatus::Changed));
        for action in &mut view.browser_actions {
            action.target_current = action.phase == crate::model::BrowserActionPhase::Pending
                && (checked_source.is_some_and(|source| {
                    source.tab == action.tab
                        && source.document == action.document
                        && source.url == action.url
                }) || self.inner.action_is_current(action).await.unwrap_or(false));
        }
        view.source_epoch = epoch;
        let stable = epoch == self.inner.epoch.get();
        if stable {
            let (at, source) = (js_sys::Date::now(), view.source.clone());
            self.inner.checked.replace(Some(Checked { epoch, at, source, status }));
        } else {
            for action in &mut view.browser_actions {
                action.target_current = false;
            }
        }
        view.source_status = if !stable {
            SourceStatus::Checking
        } else {
            status
        };
        view
    }

    /// `check_source` for one of the many views of an answer being written. Each check reads the
    /// whole page on the page's own thread, so these views share one a second. The finished answer,
    /// a page action waiting for approval and a changed tab always get their own.
    async fn follow_source(&self, mut view: PageView) -> PageView {
        let epoch = self.inner.epoch.get();
        let writing = view.runs.iter().any(|run| !run.status.is_terminal())
            && view.browser_actions.iter().all(|action| action.phase != crate::model::BrowserActionPhase::Pending);
        let recent = self.inner.checked.borrow().as_ref().and_then(|last| {
            let age = js_sys::Date::now() - last.at;
            (writing && last.epoch == epoch && (0.0..CHECK_MS).contains(&age) && last.source == view.source)
                .then_some(last.status)
        });
        let Some(status) = recent else {
            return self.check_source(view).await;
        };
        view.source_epoch = epoch;
        view.source_status = status;
        view
    }
}

fn conversation(scope: &metldr_history_pages::Scope, action: Value) -> Value {
    json!({"op":"conversation","scope":scope,"action":action})
}

pub(crate) struct Views {
    connection: Weak<Connection>,
    protocol: Weak<RefCell<Protocol>>,
    cell: Rc<RefCell<WatchCell>>,
    request: Option<WatchRequest>,
}

struct WatchRequest {
    id: String,
    scope: metldr_history_pages::Scope,
    run: RunId,
}
impl Views {
    pub(crate) async fn changed(&mut self) -> Result<Option<PageView>> {
        self.changed_when(|_| true).await
    }

    pub(super) async fn changed_when(
        &mut self,
        include: impl Fn(&PageView) -> bool,
    ) -> Result<Option<PageView>> {
        let view = loop {
            let view = poll_fn(|cx| self.cell.borrow_mut().poll(cx)).await?;
            if view.as_ref().is_none_or(&include) {
                break view;
            }
        };
        match (view, self.connection.upgrade()) {
            (Some(view), Some(inner)) => Ok(Some(FlowClient { inner }.follow_source(view).await)),
            (view, _) => Ok(view),
        }
    }
}
impl Drop for Views {
    fn drop(&mut self) {
        if let Some(protocol) = self.protocol.upgrade() {
            if let Some(watch) = &self.request {
                protocol.borrow_mut().remove_watch(&watch.id);
                if !self.cell.borrow().terminal_received()
                    && let Some(connection) = self.connection.upgrade()
                    && let Ok(id) = connection.request_id()
                {
                    let _ = connection.post(
                        &id,
                        conversation(
                            &watch.scope,
                            json!({"op":"unwatch","run":watch.run,"watch":watch.id}),
                        ),
                    );
                }
            } else {
                protocol.borrow_mut().remove_observer(&self.cell);
            }
        }
    }
}

struct RequestWait {
    protocol: Weak<RefCell<Protocol>>,
    id: String,
    cell: Rc<RefCell<ReplyCell>>,
    timer: Option<Timer>,
}
impl Future for RequestWait {
    type Output = Result<Reply>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.cell.borrow_mut().poll(cx)
    }
}
impl Drop for RequestWait {
    fn drop(&mut self) {
        if let Some(protocol) = self.protocol.upgrade() {
            protocol.borrow_mut().remove_request(&self.id);
        }
    }
}
struct Timer {
    id: JsValue,
    _callback: Closure<dyn FnMut()>,
}
impl Timer {
    fn new(cell: &Rc<RefCell<ReplyCell>>) -> Result<Self> {
        let weak = Rc::downgrade(cell);
        let callback = Closure::<dyn FnMut()>::new(move || {
            if let Some(cell) = weak.upgrade() {
                let waker = cell.borrow_mut().fail(FlowError::Timeout);
                if let Some(waker) = waker {
                    waker.wake();
                }
            }
        });
        let id = call(
            &js_sys::global(),
            "setTimeout",
            &[callback.as_ref().clone(), 5_000.into()],
        )
        .map_err(js_error)?;
        Ok(Self {
            id,
            _callback: callback,
        })
    }
}
impl Drop for Timer {
    fn drop(&mut self) {
        let _ = call(&js_sys::global(), "clearTimeout", std::slice::from_ref(&self.id));
    }
}

impl Connection {
    fn request_id(&self) -> Result<String> {
        let n = self
            .next
            .get()
            .checked_add(1)
            .ok_or_else(|| FlowError::Protocol("Request identity capacity reached.".into()))?;
        self.next.set(n);
        Ok(format!("panel-{}-{n}", self.nonce))
    }
    fn post(&self, id: &str, command: Value) -> Result<()> {
        if self.protocol.borrow().closed {
            return Err(FlowError::Disconnected);
        }
        let value = json_js(&json!({"v":crate::WIRE_VERSION,"request":id,"command":command}))?;
        call(&self.port, "postMessage", &[value]).map_err(js_error)?;
        Ok(())
    }
    async fn active_tab(&self) -> Result<JsValue> {
        let query = json_js(&json!({"active":true,"lastFocusedWindow":true}))?;
        let tabs = await_call(&chrome_api("tabs").map_err(js_error)?, "query", &[query])
            .await
            .map_err(js_error)?;
        Ok(Array::from(&tabs).get(0))
    }
    async fn inject(&self, tab: i32, document: Option<&str>, url: &str) -> Result<JsValue> {
        capture::check_access(url, false).await?;
        let mut target = json!({"tabId":tab});
        if let Some(document) = document {
            target["documentIds"] = json!([document]);
        }
        let details = json_js(&json!({"target":target}))?;
        Reflect::set(&details, &"func".into(), self.capture.as_ref()).map_err(js_error)?;
        let values = await_call(
            &chrome_api("scripting").map_err(js_error)?,
            "executeScript",
            &[details],
        )
        .await
        .map_err(js_error)?;
        capture::check_access(url, false).await?;
        let item = Array::from(&values).get(0);
        if get(&item, "frameId").map_err(js_error)?.as_f64() != Some(0.0) {
            return Err(FlowError::Host(
                "The selected main frame is unavailable.".into(),
            ));
        }
        Ok(item)
    }
    async fn capture_tab(&self, tab_id: i32, selected_url: &str, pinned: Option<&str>) -> Result<Value> {
        let item = self.inject(tab_id, pinned, selected_url).await?;
        let document = string_property(&item, "documentId").map_err(js_error)?;
        let observed = get(&item, "result").map_err(js_error)?;
        let url = string_property(&observed, "url").map_err(js_error)?;
        if selected_url != url || pinned.is_some_and(|id| id != document) {
            return Err(capture::changed());
        }
        let title = string_property(&observed, "title").map_err(js_error)?;
        let text = page_text(&observed, &url, MAX_PAGE).await?;
        // The markdown is never empty and never over the page budget.
        if document.is_empty()
            || document.len() > 128
            || title.is_empty()
            || title.len() > 256
            || url.len() > 2048
        {
            return Err(FlowError::InvalidInput(
                "The page has empty or oversized content. Nothing was sent.".into(),
            ));
        }
        let confirmed = self.inject(tab_id, Some(&document), &url).await?;
        let result = get(&confirmed, "result").map_err(js_error)?;
        if string_property(&confirmed, "documentId").map_err(js_error)? != document
            || string_property(&result, "url").map_err(js_error)? != url
            || string_property(&result, "title").map_err(js_error)? != title
            || page_text(&result, &url, MAX_PAGE).await? != text
        {
            return Err(FlowError::Host(
                "The selected page changed during capture. Nothing was sent.".into(),
            ));
        }
        Ok(json!({"tab":tab_id,"document":document,"url":url,"title":title,"text":text}))
    }
    async fn source_status(&self, view: &PageView) -> Result<SourceStatus> {
        let Some(source) = &view.source else {
            return Ok(SourceStatus::Saved);
        };
        let tab = self.active_tab().await?;
        if get(&tab, "id").map_err(js_error)?.as_f64() != Some(f64::from(source.tab)) {
            return Ok(SourceStatus::Saved);
        }
        let item = self
            .inject(source.tab, Some(&source.document), &source.url)
            .await?;
        let observed = get(&item, "result").map_err(js_error)?;
        let current = self.active_tab().await?;
        let same_document = get(&current, "id").map_err(js_error)?.as_f64()
            == Some(f64::from(source.tab))
            && string_property(&current, "url").map_err(js_error)? == source.url
            && string_property(&item, "documentId").map_err(js_error)? == source.document
            && string_property(&observed, "url").map_err(js_error)? == source.url;
        Ok(if !same_document {
            SourceStatus::Saved
        } else if string_property(&observed, "title").map_err(js_error)? == source.title
            && page_text(&observed, &source.url, MAX_PAGE).await? == source.text
        {
            SourceStatus::Current
        } else {
            SourceStatus::Changed
        })
    }
    async fn action_is_current(&self, action: &crate::model::BrowserActionView) -> Result<bool> {
        let tabs = chrome_api("tabs").map_err(js_error)?;
        let tab = await_call(&tabs, "get", &[action.tab.into()])
            .await
            .map_err(js_error)?;
        if get(&tab, "id").map_err(js_error)?.as_f64() != Some(f64::from(action.tab))
            || string_property(&tab, "url").map_err(js_error)? != action.url
        {
            return Ok(false);
        }
        capture::check_access(&action.url, false).await?;
        let document = capture::document(action.tab, &action.url).await?;
        capture::check_access(&action.url, false).await?;
        let current = await_call(&tabs, "get", &[action.tab.into()])
            .await
            .map_err(js_error)?;
        Ok(
            get(&current, "id").map_err(js_error)?.as_f64() == Some(f64::from(action.tab))
                && string_property(&current, "url").map_err(js_error)? == action.url
                && document == action.document,
        )
    }
}

/// The captured page as markdown within `budget` bytes: the site's own markdown when it offers
/// some on the same site, else the main content the capture read.
async fn page_text(observed: &JsValue, page: &str, budget: usize) -> Result<String> {
    Ok(read_page(observed, page, budget).await?.0.combined())
}

pub(crate) async fn read_page(observed: &JsValue, page: &str, budget: usize) -> Result<(crate::reading::PageText, Value)> {
    let raw = js_sys::JSON::stringify(observed)
        .map_err(js_error)?
        .as_string()
        .ok_or_else(|| FlowError::InvalidInput("The page capture is malformed.".into()))?;
    let capture: crate::reading::Capture = serde_json::from_str(&raw)
        .map_err(|_| FlowError::InvalidInput("The page capture is malformed.".into()))?;
    let site = match capture.site_markdown(page) {
        Some(href) => site_text(href).await,
        None => None,
    };
    capture.read(site.as_deref(), budget).ok_or_else(|| {
        let why = || "The page has no readable content. Nothing was sent.".into();
        FlowError::InvalidInput(capture.missing().unwrap_or_else(why))
    })
}

thread_local! {
    /// The last site markdown fetched, by address, so later checks of the page read the same text.
    static SITE_TEXT: RefCell<Option<(String, Option<String>)>> = const { RefCell::new(None) };
}

/// The site's markdown at `href`, within `FULL_PAGE`: text only, at most 2 MB, three
/// seconds, no redirects. None when the site does not answer that way.
async fn site_text(href: &str) -> Option<String> {
    let cached = SITE_TEXT.with(|cache| {
        let cache = cache.borrow();
        cache.as_ref().filter(|(at, _)| at == href).map(|(_, text)| text.clone())
    });
    if let Some(text) = cached {
        return text;
    }
    let text = fetch_text(href).await;
    SITE_TEXT.with(|cache| *cache.borrow_mut() = Some((href.to_owned(), text.clone())));
    text
}

async fn fetch_text(href: &str) -> Option<String> {
    let global = js_sys::global();
    let signal = call(&get(&global, "AbortSignal").ok()?, "timeout", &[3000.into()]).ok()?;
    let accept = json!({"Accept":"text/markdown, text/plain;q=0.9"});
    let init = json_js(&json!({"headers":accept,"redirect":"error","credentials":"omit"})).ok()?;
    Reflect::set(&init, &"signal".into(), &signal).ok()?;
    let response = await_call(&global, "fetch", &[href.into(), init]).await.ok()?;
    let headers = get(&response, "headers").ok()?;
    let kind = call(&headers, "get", &["content-type".into()]).ok()?.as_string().unwrap_or_default();
    let textual = ["text/markdown", "text/x-markdown", "text/plain"].iter().any(|t| kind.starts_with(t));
    if get(&response, "ok").ok()?.as_bool() != Some(true) || !textual {
        return None;
    }
    let text = await_call(&response, "text", &[]).await.ok()?.as_string()?;
    if text.len() > 2 << 20 {
        return None;
    }
    crate::reading::bounded(&text, crate::reading::FULL_PAGE)
}

pub(super) fn validate_url(url: &str) -> Result<()> {
    crate::site::permission(url).map(|_| ())
}
fn json_js(value: &Value) -> Result<JsValue> {
    let raw = serde_json::to_string(value).map_err(|e| FlowError::Protocol(e.to_string()))?;
    if raw.len() > MAX_FRAME {
        return Err(FlowError::Protocol(
            "Request exceeds the 65536 byte frame limit.".into(),
        ));
    }
    js_sys::JSON::parse(&raw).map_err(js_error)
}
fn decode_frame(value: JsValue) -> Result<Value> {
    let raw = js_sys::JSON::stringify(&value)
        .map_err(js_error)?
        .as_string()
        .ok_or_else(|| FlowError::Protocol("Native response was not JSON.".into()))?;
    if raw.len() > MAX_FRAME {
        return Err(FlowError::Protocol(
            "Native response exceeds the 65536 byte frame limit.".into(),
        ));
    }
    serde_json::from_str(&raw).map_err(|e| FlowError::Protocol(e.to_string()))
}
fn js_error(error: JsValue) -> FlowError {
    FlowError::Host(js_message(&error))
}
fn wake(wakers: Vec<std::task::Waker>) {
    for waker in wakers {
        waker.wake();
    }
}
