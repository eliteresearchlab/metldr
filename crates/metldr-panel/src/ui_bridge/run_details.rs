use super::*;
use crate::{
    ag_ui::{
        RunOrigin,
        run_details::{self, RunDetailsReference},
    },
    model::{ActivityView, CorrectionReceipt, RunStatus},
    run_display,
};

pub struct UiRunDetails {
    core: Rc<Core>,
    reference: RunDetailsReference,
    pub(super) status: RunStatus,
    /// What a closed row says: how long the run took and what it cost.
    pub(super) summary: String,
    /// Model, tokens, steps and timings, each under its name.
    pub(super) facts: Vec<(&'static str, String)>,
    /// Steps an older run saved without a call to list them under.
    pub(super) loose: Vec<ActivityView>,
    pub(super) corrections: Vec<CorrectionReceipt>,
}

/// Opens a reference the panel already holds, without a JSON round trip.
pub(super) async fn open_reference(
    core: Rc<Core>,
    reference: RunDetailsReference,
) -> Result<UiRunDetails, FlowError> {
    core.ensure_current()?;
    reference.validate().map_err(FlowError::InvalidInput)?;
    let run = core
        .referenced_run(&reference.run_id, &reference.origin)
        .await?;
    core.ensure_current()?;
    run_details::check(&run, &reference).map_err(|_| FlowError::HistoryStale)?;
    let mut facts = vec![("Model", run_display::route(&run.route))];
    let mut summary = String::new();
    if let Some(ledger) = &run.ledger {
        summary = run_display::summary(ledger, &run.route);
        facts.extend(run_display::ledger(ledger, &run.route));
    }
    Ok(UiRunDetails {
        core,
        reference,
        status: run.status,
        summary,
        facts,
        loose: run.activity.into_iter().filter(|report| report.call.is_none()).collect(),
        corrections: run.corrections.entries,
    })
}

impl UiRunDetails {
    /// What saving a finished run as a file starts from.
    pub(super) fn finished(&self) -> Option<(Rc<Core>, RunDetailsReference)> {
        self.status.is_terminal().then(|| (Rc::clone(&self.core), self.reference.clone()))
    }

    /// Whether these details still describe the run; while an update loads the last ones stand.
    pub(super) fn current(&self, updating: bool) -> bool {
        self.core.ensure_current().is_ok()
            && (updating
                || !matches!(self.reference.origin, RunOrigin::Live)
                || self
                    .core
                    .page
                    .view
                    .borrow()
                    .runs
                    .iter()
                    .find(|run| run.id == self.reference.run_id)
                    .is_some_and(|run| run_details::check(run, &self.reference).is_ok()))
    }
}
