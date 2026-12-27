use super::*;
use crate::{
    ag_ui::{
        RunOrigin,
        run_details::{self, RunDetailsReference, RunReport},
    },
    model::{CorrectionReceipt, RunStatus},
    run_display,
};

fn page(rows: &[RunReport], offset: u32) -> Result<run_reference::Page<'_, RunReport>, &'static str> {
    run_reference::page(rows, offset, 16).ok_or("Invalid run report page offset.")
}

pub struct UiRunDetails {
    core: Rc<Core>,
    reference: RunDetailsReference,
    reports: Vec<RunReport>,
    route: String,
    status: RunStatus,
    ledger: Option<String>,
    corrections: Vec<CorrectionReceipt>,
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
    Ok(UiRunDetails {
        core,
        reference,
        reports: run_details::reports(&run.activity),
        route: run_display::route(&run.route),
        status: run.status,
        ledger: run
            .ledger
            .as_ref()
            .map(|ledger| run_display::ledger(ledger, &run.route)),
        corrections: run.corrections.entries,
    })
}

impl UiRunDetails {
    pub(super) fn corrections(&self) -> Result<&[CorrectionReceipt], JsValue> {
        self.core.ensure_current().map_err(js_error)?;
        Ok(&self.corrections)
    }

    /// Tokens and timings of the run, when it recorded them.
    pub fn ledger(&self) -> Option<&str> {
        self.ledger.as_deref()
    }

    pub fn route(&self) -> &str {
        &self.route
    }

    pub fn status(&self) -> String {
        self.status.to_string()
    }

    pub fn report_count(&self) -> u32 {
        self.reports.len() as u32
    }

    pub(super) fn page(&self, offset: u32) -> Result<run_reference::Page<'_, RunReport>, JsValue> {
        self.core.ensure_current().map_err(js_error)?;
        if matches!(self.reference.origin, RunOrigin::Live) {
            let view = self.core.page.view.borrow();
            let run = view
                .runs
                .iter()
                .find(|run| run.id == self.reference.run_id)
                .ok_or_else(|| js_error(FlowError::HistoryStale))?;
            run_details::check(run, &self.reference)
                .map_err(|_| js_error(FlowError::HistoryStale))?;
        }
        self.last_page(offset)
    }

    /// The page as last read, while the activity's update loads.
    pub(super) fn last_page(&self, offset: u32) -> Result<run_reference::Page<'_, RunReport>, JsValue> {
        self.core.ensure_current().map_err(js_error)?;
        page(&self.reports, offset).map_err(crate::err)
    }
}

#[cfg(test)]
mod checks {
    use super::*;
    use crate::model::{ActivityOutcome, ActivityPhase};

    #[test]
    fn pages_reports_in_order() {
        let reports = (0..17)
            .map(|index| RunReport {
                tool: format!("tool-{index}"),
                phase: ActivityPhase::Completed,
                outcome: Some(ActivityOutcome::Succeeded),
                call_id: None,
            })
            .collect::<Vec<_>>();
        let first = page(&reports, 0).unwrap();
        assert_eq!(first.rows.len(), 16);
        assert_eq!(first.next_offset, Some(16));
        let last = page(&reports, 16).unwrap();
        assert_eq!(last.rows.len(), 1);
        assert_eq!(last.rows[0].tool, "tool-16");
        assert_eq!(last.next_offset, None);
        assert!(page(&reports, 18).is_err());
    }
}
