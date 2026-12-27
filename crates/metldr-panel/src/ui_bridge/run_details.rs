use super::*;
use crate::{
    ag_ui::{
        RunOrigin,
        run_details::{self, RunDetailsReference, RunReport},
    },
    model::RunStatus,
    run_display,
};

mod display;
pub use display::UiRunReportPage;

pub struct UiRunDetails {
    core: Rc<Core>,
    reference: RunDetailsReference,
    reports: Vec<RunReport>,
    route: String,
    status: RunStatus,
    ledger: Option<String>,
    corrections: Vec<corrections::UiCorrectionReceipt>,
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
    let reports = run_details::resolve(&run, &reference).map_err(|_| FlowError::HistoryStale)?;
    Ok(UiRunDetails {
        core,
        reference,
        reports,
        route: run_display::route(&run.route),
        status: run.status,
        ledger: run
            .ledger
            .as_ref()
            .map(|ledger| run_display::ledger(ledger, &run.route)),
        corrections: corrections::receipts(&run.id, &run.corrections),
    })
}

impl UiRunDetails {
    pub fn corrections(&self) -> Result<Vec<corrections::UiCorrectionReceipt>, JsValue> {
        self.core.ensure_current().map_err(js_error)?;
        Ok(self.corrections.clone())
    }

    /// Tokens and timings of the run, when it recorded them.
    pub fn ledger(&self) -> Option<String> {
        self.ledger.clone()
    }

    pub fn route(&self) -> String {
        self.route.clone()
    }

    pub fn status(&self) -> String {
        self.status.to_string()
    }

    pub fn report_count(&self) -> u32 {
        self.reports.len() as u32
    }

    pub fn page(&self, offset: u32) -> Result<UiRunReportPage, JsValue> {
        self.core.ensure_current().map_err(js_error)?;
        if matches!(self.reference.origin, RunOrigin::Live) {
            let view = self.core.page.view.borrow();
            let run = view
                .runs
                .iter()
                .find(|run| run.id == self.reference.run_id)
                .ok_or_else(|| js_error(FlowError::HistoryStale))?;
            run_details::resolve(run, &self.reference)
                .map_err(|_| js_error(FlowError::HistoryStale))?;
        }
        self.last_page(offset)
    }
}

impl UiRunDetails {
    /// The page as last read, while the activity's update loads.
    pub(super) fn last_page(&self, offset: u32) -> Result<UiRunReportPage, JsValue> {
        self.core.ensure_current().map_err(js_error)?;
        display::page(&self.reports, offset).map_err(|message| crate::err(&message))
    }
}
