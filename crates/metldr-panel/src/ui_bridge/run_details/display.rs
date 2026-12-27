use super::*;

struct Page {
    reports: Vec<RunReport>,
    next_offset: Option<u32>,
}

pub struct UiRunReportPage {
    data: Page,
}

pub(super) fn page(reports: &[RunReport], offset: u32) -> Result<UiRunReportPage, String> {
    let offset = offset as usize;
    if offset > reports.len() {
        return Err("Invalid run report page offset.".into());
    }
    let end = reports.len().min(offset + 16);
    Ok(UiRunReportPage {
        data: Page {
            reports: reports[offset..end].to_vec(),
            next_offset: (end < reports.len()).then_some(end as u32),
        },
    })
}

impl UiRunReportPage {
    pub fn next_offset(&self) -> Option<u32> {
        self.data.next_offset
    }

    pub fn reports(&self) -> Vec<UiRunReport> {
        self.data
            .reports
            .iter()
            .cloned()
            .map(|report| UiRunReport { report })
            .collect()
    }
}

pub struct UiRunReport {
    report: RunReport,
}

impl UiRunReport {
    pub fn tool(&self) -> String {
        self.report.tool.clone()
    }

    pub fn phase(&self) -> String {
        self.report.phase.to_string()
    }

    pub fn outcome(&self) -> Option<String> {
        self.report.outcome.map(|outcome| outcome.to_string())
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
        assert_eq!(first.data.reports.len(), 16);
        assert_eq!(first.data.next_offset, Some(16));
        let last = page(&reports, 16).unwrap();
        assert_eq!(last.data.reports.len(), 1);
        assert_eq!(last.data.reports[0].tool, "tool-16");
        assert_eq!(last.data.next_offset, None);
        assert!(page(&reports, 18).is_err());
    }
}
