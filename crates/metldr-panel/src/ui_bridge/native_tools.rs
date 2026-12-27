use super::*;
use crate::ag_ui::{
    RunOrigin,
    tools::{self, ToolGroupReference, ToolRow},
};

fn page(rows: &[ToolRow], offset: u32) -> Result<run_reference::Page<'_, ToolRow>, &'static str> {
    run_reference::page(rows, offset, 8).ok_or("Invalid native tool page offset.")
}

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

    pub(super) fn page(&self, offset: u32) -> Result<run_reference::Page<'_, ToolRow>, JsValue> {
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

    /// The page as last read, while the activity's update loads.
    pub(super) fn last_page(&self, offset: u32) -> Result<run_reference::Page<'_, ToolRow>, JsValue> {
        self.core.ensure_current().map_err(js_error)?;
        page(&self.rows, offset).map_err(crate::err)
    }
}

#[cfg(test)]
mod checks {
    use super::*;
    use metldr_conversation::ToolId;

    #[test]
    fn pages_every_tool_in_order() {
        let rows = (0..17)
            .map(|index| ToolRow {
                id: ToolId::new(format!("call-{index}")).unwrap(),
                details: None,
            })
            .collect::<Vec<_>>();
        let pages = [0, 8, 16].map(|offset| page(&rows, offset).unwrap());
        assert_eq!(pages.each_ref().map(|page| page.next_offset), [Some(8), Some(16), None]);
        let ids = pages.iter().flat_map(|page| page.rows).map(|row| row.id.as_str());
        assert!(ids.eq(rows.iter().map(|row| row.id.as_str())));
        assert!(page(&rows, 18).is_err());
    }
}
