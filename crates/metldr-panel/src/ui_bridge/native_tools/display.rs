use super::*;
use crate::{ag_ui::tools::ToolReport, model::ToolPreviewView};

struct Page {
    tools: Vec<ToolRow>,
    next_offset: Option<u32>,
}

pub struct UiNativeToolPage {
    data: Page,
}

pub(super) fn page(rows: &[ToolRow], offset: u32) -> Result<UiNativeToolPage, String> {
    let offset = offset as usize;
    if offset > rows.len() {
        return Err("Invalid native tool page offset.".into());
    }
    let end = rows.len().min(offset + 8);
    Ok(UiNativeToolPage {
        data: Page {
            tools: rows[offset..end].to_vec(),
            next_offset: (end < rows.len()).then_some(end as u32),
        },
    })
}

impl UiNativeToolPage {
    pub fn next_offset(&self) -> Option<u32> {
        self.data.next_offset
    }

    pub fn tools(&self) -> Vec<UiNativeTool> {
        self.data
            .tools
            .iter()
            .cloned()
            .map(|row| UiNativeTool { row })
            .collect()
    }
}

pub struct UiNativeTool {
    row: ToolRow,
}

impl UiNativeTool {
    pub fn id(&self) -> String {
        self.row.id.as_str().into()
    }

    pub fn name(&self) -> Option<String> {
        self.row
            .details
            .as_ref()
            .map(|details| crate::display::plain(&details.name))
    }

    pub fn phase(&self) -> Option<String> {
        self.row
            .details
            .as_ref()
            .map(|details| details.phase.to_string())
    }

    pub fn outcome(&self) -> Option<String> {
        self.row
            .details
            .as_ref()
            .and_then(|details| details.outcome.map(|outcome| outcome.to_string()))
    }

    pub fn reports(&self) -> u32 {
        self.row
            .details
            .as_ref()
            .map_or(0, |details| details.history.len() as u32)
    }

    pub fn history(&self) -> Vec<UiToolReport> {
        self.row
            .details
            .as_ref()
            .map(|details| {
                details
                    .history
                    .iter()
                    .copied()
                    .map(UiToolReport::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn title(&self) -> Option<UiToolPreview> {
        self.row
            .details
            .as_ref()
            .and_then(|details| details.title.clone())
            .map(UiToolPreview::from)
    }

    pub fn input(&self) -> Option<UiToolPreview> {
        self.row
            .details
            .as_ref()
            .and_then(|details| details.input.clone())
            .map(UiToolPreview::from)
    }

    pub fn output(&self) -> Option<UiToolPreview> {
        self.row
            .details
            .as_ref()
            .and_then(|details| details.output.clone())
            .map(UiToolPreview::from)
    }
}

pub struct UiToolReport {
    report: ToolReport,
}

impl From<ToolReport> for UiToolReport {
    fn from(report: ToolReport) -> Self {
        Self { report }
    }
}

impl UiToolReport {
    pub fn phase(&self) -> String {
        self.report.phase.to_string()
    }

    pub fn outcome(&self) -> Option<String> {
        self.report.outcome.map(|outcome| outcome.to_string())
    }
}

pub struct UiToolPreview {
    preview: ToolPreviewView,
}

impl From<ToolPreviewView> for UiToolPreview {
    fn from(preview: ToolPreviewView) -> Self {
        Self { preview }
    }
}

impl UiToolPreview {
    pub fn text(&self) -> String {
        crate::display::plain(&self.preview.text)
    }

    pub fn truncated(&self) -> bool {
        self.preview.truncated
    }
}

#[cfg(test)]
mod checks {
    use super::*;
    use crate::{
        ag_ui::tools::RetainedTool,
        model::{ActivityOutcome, ActivityPhase},
    };
    use metldr_conversation::ToolId;

    #[test]
    fn pages_every_tool_in_order() {
        let rows = (0..17)
            .map(|index| ToolRow {
                id: ToolId::new(format!("call-{index}")).unwrap(),
                details: None,
            })
            .collect::<Vec<_>>();
        let pages = [0, 8, 16].map(|offset| page(&rows, offset).unwrap().data);
        assert_eq!(pages.each_ref().map(|page| page.next_offset), [Some(8), Some(16), None]);
        let ids = pages.iter().flat_map(|page| &page.tools).map(|row| row.id.as_str());
        assert!(ids.eq(rows.iter().map(|row| row.id.as_str())));
        assert!(page(&rows, 18).is_err());
    }
}
