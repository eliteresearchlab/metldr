use super::*;
use crate::model::NativePermissionView;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Key {
    run: RunId,
    request: RunId,
}

impl Key {
    pub(super) fn offered(&self, permission: &NativePermissionView) -> bool {
        permission.run == self.run && permission.request == self.request
    }
}

pub(super) type Operation = reply::Operation<Key>;

#[derive(Clone, PartialEq, Eq)]
struct State {
    connected: bool,
    stale: bool,
    ready: bool,
    recovery_required: bool,
    active: Option<RunId>,
    requests: Vec<NativePermissionView>,
    operation: Operation,
}

impl State {
    fn read(core: &Core) -> Self {
        let view = core.page.view.borrow();
        let stale = core.page.invalidated.get()
            || view.selection != core.scope
            || !core
                .page
                .current
                .borrow()
                .upgrade()
                .is_some_and(|item| std::ptr::eq(item.as_ref(), core));
        let connected = core.flow().is_connected();
        let ready = core.owner.borrow().readable().is_ok()
            && !core.page.recovery.borrow().active()
            && !matches!(*core.owner.borrow(), Owner::Uncertain);
        let recovery_required = matches!(*core.owner.borrow(), Owner::Uncertain);
        let active = view
            .runs
            .iter()
            .find(|run| !run.status.is_terminal())
            .map(|run| run.id.clone());
        Self {
            connected,
            stale,
            ready,
            recovery_required,
            active,
            requests: view.native_permissions.clone(),
            operation: core.native_operation.borrow().clone(),
        }
    }

    fn enabled(&self, permission: &NativePermissionView) -> bool {
        self.connected
            && !self.stale
            && self.ready
            && matches!(self.operation, Operation::Idle)
            && self.active.as_ref() == Some(&permission.run)
    }
}

pub struct UiNativePermissionSnapshot {
    state: State,
}

impl UiNativePermissionSnapshot {
    pub fn notice(&self) -> Option<String> {
        if self.state.stale {
            return Some("The conversation changed. Reload to check its requests.".into());
        }
        if !self.state.connected {
            return Some("Connection lost. Reload to check the pending request.".into());
        }
        if self.state.recovery_required {
            return Some("Reload to check saved work before replying.".into());
        }
        if !self.state.ready {
            return Some("Opening conversation.".into());
        }
        match self.state.operation {
            Operation::Idle => None,
            Operation::Sending(_) => Some("Sending your decision.".into()),
            Operation::Waiting(_) => {
                Some("Decision received. Waiting for the request to close.".into())
            }
            Operation::Uncertain(_) => Some(
                "No decision receipt arrived. Reload to check the request before replying again."
                    .into(),
            ),
        }
    }
}

impl Core {
    pub(super) fn rune_native_requests(
        &self,
    ) -> (Vec<(NativePermissionView, bool)>, Option<String>) {
        let state = State::read(self);
        let notice = UiNativePermissionSnapshot {
            state: state.clone(),
        }
        .notice();
        let rows = state
            .requests
            .iter()
            .map(|row| (row.clone(), state.enabled(row)))
            .collect();
        (rows, notice)
    }

    /// Whether a native permission request waits, without building its rows: the status line
    /// asks every frame.
    pub(super) fn rune_has_native_requests(&self) -> bool {
        !self.page.view.borrow().native_permissions.is_empty()
    }

    pub(super) fn rune_native_reply(
        self: &Rc<Self>,
        run: RunId,
        request: RunId,
        option: Option<String>,
        tx: &mut ::rune::Tx,
    ) -> Result<impl Future<Output = Result<(), FlowError>> + 'static, FlowError> {
        let action = native_action(option.as_deref());
        if !tx.consume_activation(&super::codex_input::rune_reply_key(
            "native", &run, &request, &action,
        )) {
            return Err(FlowError::InvalidInput(
                "Use a current action to answer the request.".into(),
            ));
        }
        self.reserve_native_reply(Key { run, request }, option)
    }

    fn reserve_native_reply(
        self: &Rc<Self>,
        key: Key,
        option: Option<String>,
    ) -> Result<impl Future<Output = Result<(), FlowError>> + 'static, FlowError> {
        let state = State::read(self);
        let offered = state.requests.iter().find(|row| key.offered(row));
        if !offered.is_some_and(|row| {
            state.enabled(row)
                && option
                    .as_ref()
                    .is_none_or(|selected| row.options.iter().any(|item| &item.id == selected))
        }) {
            return Err(FlowError::InvalidInput(
                "This native permission is no longer available.".into(),
            ));
        }
        *self.native_operation.borrow_mut() = Operation::Sending(key.clone());
        self.page.notify();
        let core = Rc::clone(self);
        Ok(async move {
            let result = core
                .flow()
                .native_permission(
                    core.scope.clone(),
                    key.run.clone(),
                    key.request.clone(),
                    option,
                )
                .await;
            core.settle(&core.native_operation, key, result)
        })
    }
}

/// The action part of a native reply key: one string per option, and a distinct one for Cancel.
pub(super) fn native_action(option: Option<&str>) -> String {
    option.map_or_else(String::new, |id| format!("+{id}"))
}
