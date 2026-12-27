use super::*;
use crate::model::{CorrectionHistory, CorrectionReceipt, CorrectionState, RunStatus};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Pending {
    run: RunId,
    request: String,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) enum Operation {
    #[default]
    Idle,
    Sending(Pending),
    Waiting(Pending),
    Uncertain(Pending),
    Recorded(Pending),
}
impl Operation {
    pub(super) fn blocked(&self) -> bool {
        !matches!(self, Self::Idle | Self::Recorded(_))
    }
    pub(super) fn sending(&self) -> bool {
        matches!(self, Self::Sending(_))
    }
    pub(super) fn uncertain(&self) -> bool {
        matches!(self, Self::Uncertain(_))
    }
    fn pending(&self) -> Option<&Pending> {
        match self {
            Self::Idle | Self::Recorded(_) => None,
            Self::Sending(p) | Self::Waiting(p) | Self::Uncertain(p) => Some(p),
        }
    }
    fn owns(&self, pending: &Pending) -> bool {
        self.pending() == Some(pending)
    }
    fn recorded(&self, pending: &Pending) -> bool {
        matches!(self, Self::Recorded(saved) if saved == pending)
    }
    pub(super) fn observe(&mut self, view: &PageView, scope: &Scope) {
        if &view.selection == scope
            && self.pending().is_some_and(|p| {
                view.runs.iter().any(|run| {
                    run.id == p.run
                        && run
                            .corrections
                            .entries
                            .iter()
                            .any(|r| r.request == p.request)
                })
            })
            && let Some(pending) = self.pending().cloned() {
                *self = Self::Recorded(pending);
            }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct State {
    connected: bool,
    stale: bool,
    available: bool,
    operation: Operation,
    run: Option<RunId>,
    receipts: Vec<UiCorrectionReceipt>,
}
impl State {
    fn candidate(&self, expected: Option<&RunId>) -> Option<RunId> {
        self.run.clone().filter(|run| {
            self.available
                && !self.operation.blocked()
                && expected.is_none_or(|expected| expected == run)
        })
    }
    fn read(core: &Core) -> Self {
        let view = core.page.view.borrow();
        let operation = core.correction_operation.borrow().clone();
        let stale = core.ensure_current().is_err();
        let connected = core.flow().is_connected();
        let target = view.native_correction.as_ref().filter(|target| {
            view.runs.iter().any(|run| {
                run.id == target.run
                    && run.status == RunStatus::Running
                    && (run.route.is_harness("codex") || run.route.is_harness("pi"))
            })
        });
        let available = connected
            && !stale
            && target.is_some_and(|target| target.available)
            && !operation.blocked()
            && core.owner.borrow().readable().is_ok()
            && !core.page.recovery.borrow().active()
            && !core.page.settings.borrow().blocked()
            && !core.page.navigating.get()
            && !matches!(*core.owner.borrow(), Owner::Uncertain);
        Self {
            connected,
            stale,
            available,
            operation,
            run: target.map(|target| target.run.clone()),
            receipts: view
                .runs
                .iter()
                .flat_map(|run| receipts(&run.id, &run.corrections))
                .collect(),
        }
    }
}

pub struct UiNativeCorrectionSnapshot {
    state: State,
}
impl UiNativeCorrectionSnapshot {
    pub fn pending(&self) -> bool {
        matches!(
            self.state.operation,
            Operation::Sending(_) | Operation::Waiting(_)
        )
    }
    pub fn uncertain(&self) -> bool {
        self.state.operation.uncertain()
    }
    pub fn run_id(&self) -> Option<String> {
        self.state.run.as_ref().map(|run| run.as_str().to_owned())
    }
    pub fn receipts(&self) -> Vec<UiCorrectionReceipt> {
        self.state.receipts.clone()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct UiCorrectionReceipt {
    run: RunId,
    receipt: CorrectionReceipt,
}
pub(super) fn receipts(run: &RunId, history: &CorrectionHistory) -> Vec<UiCorrectionReceipt> {
    history
        .entries
        .iter()
        .map(|receipt| UiCorrectionReceipt {
            run: run.clone(),
            receipt: receipt.clone(),
        })
        .collect()
}
impl UiCorrectionReceipt {
    pub fn run_id(&self) -> String {
        self.run.as_str().into()
    }
    pub fn text(&self) -> String {
        self.receipt.text.text.clone()
    }
    pub fn truncated(&self) -> bool {
        self.receipt.text.truncated
    }
    pub fn label(&self) -> String {
        self.receipt.state.label()
    }
    pub fn detail(&self) -> Option<String> {
        match &self.receipt.state {
            CorrectionState::Rejected { message }
            | CorrectionState::NotSent { message }
            | CorrectionState::Uncertain { message } => Some(message.clone()),
            _ => None,
        }
    }
}

impl Core {
    fn reserve_correction(
        self: &Rc<Self>,
        expected_run: Option<&RunId>,
        text: String,
    ) -> Result<
        (
            Pending,
            impl Future<Output = Result<(), FlowError>> + 'static,
        ),
        FlowError,
    > {
        let state = State::read(self);
        let run = state.candidate(expected_run).ok_or_else(|| {
            FlowError::InvalidInput("A correction is not available for this active run.".into())
        })?;
        let text = UserText::try_from(text.as_str())?;
        let flow = self.flow();
        let pending = Pending {
            run: run.clone(),
            request: flow.correction_request_id()?,
        };
        *self.correction_operation.borrow_mut() = Operation::Sending(pending.clone());
        let core = Rc::clone(self);
        let receipt = pending.clone();
        Ok((receipt, async move {
            let result = flow
                .correct(pending.request.clone(), core.scope.clone(), run, text)
                .await;
            match result {
                Ok(()) => {
                    if core.correction_operation.borrow().owns(&pending) {
                        *core.correction_operation.borrow_mut() = Operation::Waiting(pending);
                    }
                    core.page.notify();
                    let _ = core.current(|_| ()).await;
                    Ok(())
                }
                Err(error) => {
                    let reconciled = reconcile(&core, &flow, &pending).await;
                    if reconciled == Reconciled::Admitted {
                        Ok(())
                    } else {
                        if core.correction_operation.borrow().owns(&pending) {
                            *core.correction_operation.borrow_mut() =
                                if matches!(error, FlowError::Remote(_))
                                    && reconciled == Reconciled::Absent
                                {
                                    Operation::Idle
                                } else {
                                    Operation::Uncertain(pending)
                                };
                        }
                        core.page.notify();
                        Err(error)
                    }
                }
            }
        }))
    }

    pub(super) async fn refresh_correction(&self) -> Result<(), FlowError> {
        self.ensure_current()?;
        if self.correction_operation.borrow().sending() {
            return Err(FlowError::HistoryBusy);
        }
        let pending = self.correction_operation.borrow().pending().cloned();
        if let Some(pending) = pending {
            let flow = self.flow();
            if reconcile(self, &flow, &pending).await != Reconciled::Admitted {
                return Err(FlowError::InvalidInput(
                    "Correction status is unresolved. Check saved work before sending again."
                        .into(),
                ));
            }
        } else {
            self.current(|_| ()).await?;
        }
        Ok(())
    }

    pub(super) fn rune_correction_snapshot(&self) -> UiNativeCorrectionSnapshot {
        UiNativeCorrectionSnapshot {
            state: State::read(self),
        }
    }

    pub(super) fn rune_correction_progress(&self) -> Option<(String, bool, bool)> {
        match &*self.correction_operation.borrow() {
            Operation::Sending(p) => Some((p.request.clone(), false, false)),
            Operation::Waiting(p) | Operation::Recorded(p) => {
                Some((p.request.clone(), true, false))
            }
            Operation::Uncertain(p) => Some((p.request.clone(), false, true)),
            Operation::Idle => None,
        }
    }

    pub(super) fn rune_correction_offer(&self) -> (Option<RunId>, bool) {
        let state = State::read(self);
        (state.run.clone(), state.candidate(None).is_some())
    }

    pub(super) fn rune_correction(
        self: &Rc<Self>,
        run: &RunId,
        draft_version: u64,
        text: String,
        tx: &mut ::rune::Tx,
    ) -> Result<
        (
            String,
            impl Future<Output = Result<(), FlowError>> + 'static,
        ),
        FlowError,
    > {
        if !tx.consume_activation(&correction_key(run, draft_version)) {
            return Err(FlowError::InvalidInput(
                "Use the current correction button.".into(),
            ));
        }
        let (pending, work) = self.reserve_correction(Some(run), text)?;
        self.page.notify();
        Ok((pending.request, work))
    }
}

pub(super) fn correction_key(run: &RunId, draft_version: u64) -> String {
    serde_json::to_string(&("correction", run.as_str(), draft_version)).expect("string key")
}

#[derive(Debug, PartialEq, Eq)]
enum Reconciled {
    Admitted,
    Absent,
    Unknown,
}
fn receipt_proof(history: &CorrectionHistory, request: &str) -> Reconciled {
    if history
        .entries
        .iter()
        .any(|receipt| receipt.request == request)
    {
        Reconciled::Admitted
    } else if history.entries.len() == usize::from(history.total) {
        Reconciled::Absent
    } else {
        Reconciled::Unknown
    }
}
async fn reconcile(core: &Core, flow: &FlowClient, pending: &Pending) -> Reconciled {
    if core.correction_operation.borrow().recorded(pending) {
        return Reconciled::Admitted;
    }
    let Some((view, run)) = flow
        .correction_history(&core.scope, &pending.run, &pending.request)
        .await
    else {
        return Reconciled::Unknown;
    };
    if !flow.same_connection(&core.flow()) {
        return Reconciled::Unknown;
    }
    let observed_sequence = view.sequence;
    let Ok(sequence) = core.accept(view, |view| view.sequence) else {
        return Reconciled::Unknown;
    };
    if core.correction_operation.borrow().recorded(pending) {
        return Reconciled::Admitted;
    }
    let proof = receipt_proof(&run.corrections, &pending.request);
    if proof == Reconciled::Admitted {
        if core.correction_operation.borrow().owns(pending) {
            *core.correction_operation.borrow_mut() = Operation::Recorded(pending.clone());
        }
        core.page.notify();
        Reconciled::Admitted
    } else if sequence != observed_sequence {
        Reconciled::Unknown
    } else {
        proof
    }
}

#[cfg(test)]
mod checks {
    use super::*;

    #[test]
    fn correction_activation_binds_the_run_and_draft_version() {
        let run: RunId =
            serde_json::from_value(serde_json::json!("0123456789abcdef0123456789abcdef:1"))
                .unwrap();
        let other_run: RunId =
            serde_json::from_value(serde_json::json!("0123456789abcdef0123456789abcdef:2"))
                .unwrap();
        assert_ne!(correction_key(&run, 1), correction_key(&run, 2));
        assert_ne!(correction_key(&run, 1), correction_key(&other_run, 1));
    }

    #[test]
    fn reservation_rejects_pending_and_uncertain() {
        let id: RunId =
            serde_json::from_value(serde_json::json!("0123456789abcdef0123456789abcdef:1"))
                .unwrap();
        let pending = Pending {
            run: id.clone(),
            request: "request".into(),
        };
        let mut state = State {
            connected: true,
            stale: false,
            available: true,
            operation: Operation::Idle,
            run: Some(id.clone()),
            receipts: vec![],
        };
        assert_eq!(state.candidate(Some(&id)), Some(id.clone()));
        for operation in [
            Operation::Sending(pending.clone()),
            Operation::Waiting(pending.clone()),
            Operation::Uncertain(pending),
        ] {
            state.operation = operation;
            assert!(state.candidate(Some(&id)).is_none());
        }
    }

    #[test]
    fn partial_history_cannot_prove_a_correction_was_absent() {
        let mut history = CorrectionHistory {
            total: 2,
            entries: vec![CorrectionReceipt {
                ordinal: 1,
                request: "owned-request".into(),
                text: crate::history::Preview {
                    text: "Keep the source".into(),
                    truncated: false,
                },
                state: CorrectionState::Pending,
            }],
        };
        assert_eq!(
            receipt_proof(&history, "owned-request"),
            Reconciled::Admitted
        );
        assert_eq!(
            receipt_proof(&history, "other-request"),
            Reconciled::Unknown
        );
        history.total = 1;
        assert_eq!(receipt_proof(&history, "other-request"), Reconciled::Absent);
        assert_eq!(
            history.entries[0].state.label(),
            "Saved and waiting to send"
        );
    }
}
