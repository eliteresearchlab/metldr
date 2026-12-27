use super::*;
use crate::browser_action_display::{self, Display};
use crate::model::{BrowserActionId, BrowserActionIntent, BrowserActionPhase, BrowserActionView};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Key {
    id: BrowserActionId,
    revision: u64,
}

impl Key {
    pub(super) fn offered(&self, action: &BrowserActionView) -> bool {
        action.id == self.id
            && action.revision == self.revision
            && action.phase == BrowserActionPhase::Pending
    }
}

#[derive(Clone)]
pub(super) struct DecisionKey {
    pub(super) id: BrowserActionId,
    pub(super) revision: u64,
    pub(super) approve: bool,
}

impl DecisionKey {
    pub(super) fn element_key(&self) -> String {
        let id = self.id.as_str();
        format!(
            "browser:{}:{}:{}:{}",
            id.len(),
            id,
            self.revision,
            u8::from(self.approve)
        )
    }
}

/// An answer to a pending browser action. A secret entry is approved only with its secret.
pub(super) enum Answer {
    Decide(bool),
    Secret(String),
}

pub(super) type Operation = reply::Operation<Key>;

#[derive(Clone, PartialEq, Eq)]
struct State {
    connected: bool,
    stale: bool,
    ready: bool,
    recovery_required: bool,
    active: Option<RunId>,
    actions: Vec<BrowserActionView>,
    approvable: Vec<BrowserActionId>,
    epoch: u64,
    operation: Operation,
}

impl State {
    fn read(core: &Core) -> Self {
        let view = core.page.view.borrow();
        let flow = core.flow();
        let epoch = flow.source_epoch();
        Self {
            connected: flow.is_connected(),
            stale: core.page.invalidated.get()
                || view.selection != core.scope
                || !core
                    .page
                    .current
                    .borrow()
                    .upgrade()
                    .is_some_and(|current| std::ptr::eq(current.as_ref(), core)),
            ready: core.owner.borrow().readable().is_ok()
                && !core.page.recovery.borrow().active()
                && !matches!(*core.owner.borrow(), Owner::Uncertain),
            recovery_required: matches!(*core.owner.borrow(), Owner::Uncertain),
            active: view.active_run().cloned(),
            actions: view.browser_actions.clone(),
            approvable: view
                .browser_actions
                .iter()
                .filter(|action| view.can_approve(action, epoch))
                .map(|action| action.id.clone())
                .collect(),
            epoch,
            operation: core.browser_operation.borrow().clone(),
        }
    }

    fn enabled(&self, action: &BrowserActionView, approve: bool) -> bool {
        self.connected
            && !self.stale
            && self.ready
            && matches!(self.operation, Operation::Idle)
            && self.active.as_ref() == Some(&action.run)
            && action.phase == BrowserActionPhase::Pending
            && (!approve || self.approvable.contains(&action.id))
    }
}

pub struct UiBrowserActionSnapshot {
    state: State,
}

impl UiBrowserActionSnapshot {
    pub fn connected(&self) -> bool {
        self.state.connected
    }
    pub fn stale(&self) -> bool {
        self.state.stale
    }
    pub fn uncertain(&self) -> bool {
        self.state.recovery_required || matches!(self.state.operation, Operation::Uncertain(_))
    }
    pub fn notice(&self) -> Option<String> {
        if self.state.stale {
            return Some("The conversation changed. Reload to check its actions.".into());
        }
        if !self.state.connected {
            return Some("Connection lost. Reload to check the browser action.".into());
        }
        if self.state.recovery_required {
            return Some("Reload to check saved work before choosing again.".into());
        }
        if !self.state.ready {
            return Some("Opening conversation.".into());
        }
        match self.state.operation {
            Operation::Idle => None,
            Operation::Sending(_) => Some("Sending your decision.".into()),
            Operation::Waiting(_) => {
                Some("Decision received. Waiting for the action to update.".into())
            }
            Operation::Uncertain(_) => {
                Some("The action may have finished. Reload to check before choosing again.".into())
            }
        }
    }
    pub fn actions(&self) -> Vec<UiBrowserAction> {
        self.state
            .actions
            .iter()
            .map(|action| UiBrowserAction {
                action: action.clone(),
                display: browser_action_display::display(action),
                approve: self.state.enabled(action, true),
                decline: self.state.enabled(action, false),
            })
            .collect()
    }
}

pub struct UiBrowserAction {
    pub(super) action: BrowserActionView,
    pub(super) display: Display,
    pub(super) approve: bool,
    pub(super) decline: bool,
}

impl Core {
    pub(super) fn rune_browser_actions(&self) -> UiBrowserActionSnapshot {
        UiBrowserActionSnapshot {
            state: State::read(self),
        }
    }

    pub(super) fn rune_browser_action(&self) -> Option<(BrowserActionView, bool, bool)> {
        let state = State::read(self);
        let action = state.actions.iter().find(|action| {
            action.phase == BrowserActionPhase::Pending
                && action.revision > 0
                && state.active.as_ref() == Some(&action.run)
        })?;
        Some((
            action.clone(),
            state.enabled(action, true),
            state.enabled(action, false),
        ))
    }

    pub(super) fn decide_from_rune(
        self: &Rc<Self>,
        decision: DecisionKey,
        tx: &mut ::rune::Tx,
    ) -> Result<impl Future<Output = Result<(), FlowError>> + 'static, FlowError> {
        if decision.revision == 0 || !tx.consume_activation(&decision.element_key()) {
            return Err(FlowError::InvalidInput(
                "Use a current action to answer the request.".into(),
            ));
        }
        self.reserve_browser_decision(
            Key {
                id: decision.id,
                revision: decision.revision,
            },
            Answer::Decide(decision.approve),
        )
    }

    /// Enters the secret typed in the Rune consent card for one pending entry.
    pub(super) fn enter_secret_from_rune(
        self: &Rc<Self>,
        decision: DecisionKey,
        secret: String,
        tx: &mut ::rune::Tx,
    ) -> Result<impl Future<Output = Result<(), FlowError>> + 'static, FlowError> {
        if decision.revision == 0
            || !decision.approve
            || !tx.consume_activation(&decision.element_key())
        {
            return Err(FlowError::InvalidInput(
                "Use a current action to answer the request.".into(),
            ));
        }
        self.reserve_browser_decision(
            Key {
                id: decision.id,
                revision: decision.revision,
            },
            Answer::Secret(secret),
        )
    }

    fn reserve_browser_decision(
        self: &Rc<Self>,
        key: Key,
        answer: Answer,
    ) -> Result<impl Future<Output = Result<(), FlowError>> + 'static, FlowError> {
        let state = State::read(self);
        let approve = !matches!(answer, Answer::Decide(false));
        let Some(row) = state
            .actions
            .iter()
            .find(|row| key.offered(row) && state.enabled(row, approve))
        else {
            return Err(FlowError::InvalidInput(
                "This browser action is no longer available.".into(),
            ));
        };
        let secret = matches!(row.intent, BrowserActionIntent::EnterSecret { .. });
        match &answer {
            Answer::Decide(true) if secret => {
                return Err(FlowError::InvalidInput(
                    "Type the secret to enter it.".into(),
                ));
            }
            Answer::Secret(_) if !secret => {
                return Err(FlowError::InvalidInput(
                    "This browser action does not take a secret.".into(),
                ));
            }
            _ => {}
        }
        *self.browser_operation.borrow_mut() = Operation::Sending(key.clone());
        self.page.notify();
        let core = Rc::clone(self);
        Ok(async move {
            let flow = core.flow();
            let result = match answer {
                Answer::Decide(approve) => {
                    flow.decide_browser_action(
                        core.scope.clone(),
                        key.id.clone(),
                        key.revision,
                        approve,
                    )
                    .await
                }
                Answer::Secret(secret) => {
                    flow.enter_secret(core.scope.clone(), key.id.clone(), key.revision, secret)
                        .await
                }
            };
            core.settle(&core.browser_operation, key, result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_keys_bind_revision_and_choice() {
        let id: BrowserActionId =
            serde_json::from_value(serde_json::json!("0123456789abcdef0123456789abcdef:2"))
                .unwrap();
        let approve = DecisionKey {
            id: id.clone(),
            revision: 1,
            approve: true,
        };
        let decline = DecisionKey {
            id: id.clone(),
            revision: 1,
            approve: false,
        };
        let newer = DecisionKey {
            id,
            revision: 2,
            approve: true,
        };
        assert_ne!(approve.element_key(), decline.element_key());
        assert_ne!(approve.element_key(), newer.element_key());
    }

    #[test]
    fn a_decision_for_a_superseded_revision_is_not_offered() {
        let id: BrowserActionId =
            serde_json::from_value(serde_json::json!("0123456789abcdef0123456789abcdef:2"))
                .unwrap();
        let run = serde_json::from_value(serde_json::json!("0123456789abcdef0123456789abcdef:1"))
            .unwrap();
        let mut action = BrowserActionView {
            id: id.clone(),
            revision: 1,
            run,
            tab: 1,
            document: "document".into(),
            url: "https://example.test/".into(),
            intent: BrowserActionIntent::Act {
                tool: "fill".into(),
                args: serde_json::json!({"ref":"e1","value":"Alex"}),
                elements: vec![crate::model::BrowserElement {
                    reference: "e1".into(),
                    role: "textbox".into(),
                    name: "Name".into(),
                }],
            },
            phase: BrowserActionPhase::Pending,
            outcome: None,
            reason: None,
            result: None,
            target_current: false,
        };
        let shown = Key { id, revision: 1 };
        assert!(shown.offered(&action));
        action.revision = 2;
        assert!(!shown.offered(&action));
    }

    #[test]
    fn stale_document_can_be_declined_and_observation_cannot_clear_unknown_decisions() {
        let id = serde_json::from_value(serde_json::json!("0123456789abcdef0123456789abcdef:2"))
            .unwrap();
        let run = serde_json::from_value(serde_json::json!("0123456789abcdef0123456789abcdef:1"))
            .unwrap();
        let mut action = BrowserActionView {
            id,
            revision: 1,
            run,
            tab: 1,
            document: "document".into(),
            url: "https://example.test/".into(),
            intent: BrowserActionIntent::Act {
                tool: "fill".into(),
                args: serde_json::json!({"ref":"e1","value":"Alex"}),
                elements: vec![crate::model::BrowserElement {
                    reference: "e1".into(),
                    role: "textbox".into(),
                    name: "Name".into(),
                }],
            },
            phase: BrowserActionPhase::Pending,
            outcome: None,
            reason: None,
            result: None,
            target_current: false,
        };
        let key = Key {
            id: action.id.clone(),
            revision: action.revision,
        };
        let mut state = State {
            connected: true,
            stale: false,
            ready: true,
            recovery_required: false,
            active: Some(action.run.clone()),
            actions: vec![action.clone()],
            approvable: vec![],
            epoch: 1,
            operation: Operation::Idle,
        };
        let mut receipt = action.clone();
        receipt.id =
            serde_json::from_value(serde_json::json!("0123456789abcdef0123456789abcdef:3"))
                .unwrap();
        receipt.phase = BrowserActionPhase::Settled;
        receipt.outcome = Some(crate::model::BrowserActionOutcome::Verified);
        state.actions.push(receipt);
        let shown = UiBrowserActionSnapshot {
            state: state.clone(),
        }
        .actions();
        assert_eq!(shown.len(), 2);
        assert!(!shown[0].display.receipt);
        assert!(shown[0].decline);
        assert!(shown[1].display.receipt);
        assert!(!shown[1].decline);
        assert!(state.enabled(&action, false));
        assert!(!state.enabled(&action, true));
        state.approvable.push(action.id.clone());
        assert!(state.enabled(&action, true));
        state.operation = Operation::Uncertain(key.clone());
        assert!(!state.enabled(&action, false));
        assert!(!state.enabled(&action, true));
        action.revision = 2;
        action.phase = BrowserActionPhase::Approved;
        assert!(!key.offered(&action));
    }
}
