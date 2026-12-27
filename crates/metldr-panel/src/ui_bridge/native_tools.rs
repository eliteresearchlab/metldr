use super::*;
use crate::ag_ui::{
    RunOrigin,
    tools::{self, ToolGroupReference, ToolRow},
};

mod display;
pub use display::UiNativeToolPage;

pub struct UiNativeTools {
    core: Rc<Core>,
    reference: ToolGroupReference,
    rows: Vec<ToolRow>,
}

/// Opens a reference the panel already holds, without a JSON round trip.
pub(super) async fn open_reference(
    core: Rc<Core>,
    reference: ToolGroupReference,
) -> Result<UiNativeTools, FlowError> {
    core.ensure_current()?;
    reference.validate().map_err(FlowError::InvalidInput)?;
    let run = core
        .referenced_run(&reference.run_id, &reference.origin)
        .await?;
    let rows = tools::resolve(&run, &reference).map_err(|_| FlowError::HistoryStale)?;
    Ok(UiNativeTools {
        core,
        reference,
        rows,
    })
}

impl UiNativeTools {

    pub fn tool_count(&self) -> u32 {
        self.rows.len() as u32
    }

    pub fn report_count(&self) -> u32 {
        self.reference.report_count
    }

    pub fn page(&self, offset: u32) -> Result<UiNativeToolPage, JsValue> {
        self.core.ensure_current().map_err(js_error)?;
        if matches!(self.reference.origin, RunOrigin::Live) {
            let view = self.core.page.view.borrow();
            let run = view
                .runs
                .iter()
                .find(|run| run.id == self.reference.run_id)
                .ok_or_else(|| js_error(FlowError::HistoryStale))?;
            tools::resolve(run, &self.reference).map_err(|_| js_error(FlowError::HistoryStale))?;
        }
        self.last_page(offset)
    }
}

impl UiNativeTools {
    /// The page as last read, while the activity's update loads.
    pub(super) fn last_page(&self, offset: u32) -> Result<UiNativeToolPage, JsValue> {
        self.core.ensure_current().map_err(js_error)?;
        display::page(&self.rows, offset).map_err(|message| crate::err(&message))
    }
}
