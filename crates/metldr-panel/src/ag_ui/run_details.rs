use std::hash::{DefaultHasher, Hash, Hasher};

use serde::{Deserialize, Serialize};

use crate::model::{RunId, RunView};

use super::message::RunOrigin;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RunDetailsReference {
    pub(crate) run_id: RunId,
    pub(crate) origin: RunOrigin,
    pub(crate) revision: String,
}

impl RunDetailsReference {
    pub(crate) fn new(run: &RunView, origin: RunOrigin) -> Self {
        let mut hasher = DefaultHasher::new();
        run.id.as_str().hash(&mut hasher);
        run.route.hash(&mut hasher);
        run.status.hash(&mut hasher);
        run.corrections.hash(&mut hasher);
        hasher.write_usize(run.activity.len());
        for report in &run.activity {
            report.tool.hash(&mut hasher);
            report.phase.hash(&mut hasher);
            report.outcome.hash(&mut hasher);
            report.call.as_ref().map(|call| call.id.as_str()).hash(&mut hasher);
        }
        Self {
            run_id: run.id.clone(),
            origin,
            revision: format!("{:016x}", hasher.finish()),
        }
    }

    pub(crate) fn message_id(&self) -> String {
        format!("{}:details", self.run_id)
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.revision.len() != 16
            || !self.revision.bytes().all(|byte| byte.is_ascii_hexdigit())
            || matches!(&self.origin, RunOrigin::Saved { reference } if reference.id != self.run_id)
        {
            return Err("Invalid run details reference.".into());
        }
        Ok(())
    }
}

pub(crate) fn check(
    run: &RunView,
    reference: &RunDetailsReference,
) -> Result<(), String> {
    reference.validate()?;
    if RunDetailsReference::new(run, reference.origin.clone()) != *reference {
        return Err("Run details changed. Refresh the conversation.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ag_ui::tools::checks;

    #[test]
    fn the_revision_follows_what_the_details_show() {
        let mut run = checks::run();
        let first = RunDetailsReference::new(&run, RunOrigin::Live);
        assert_eq!(first.message_id(), format!("{}:details", run.id));
        run.activity[0].tool = "renamed".into();
        let changed = RunDetailsReference::new(&run, RunOrigin::Live);
        assert_eq!(changed.message_id(), first.message_id());
        assert_ne!(changed.revision, first.revision);
        run.corrections
            .entries
            .push(crate::model::CorrectionReceipt {
                ordinal: 1,
                request: "correction-request".into(),
                text: crate::history::Preview {
                    text: "Keep the source".into(),
                    truncated: false,
                },
                state: crate::model::CorrectionState::Pending,
            });
        run.corrections.total = 1;
        let correction = RunDetailsReference::new(&run, RunOrigin::Live);
        assert_ne!(correction.revision, changed.revision);
        run.corrections.entries[0].state = crate::model::CorrectionState::CodexAccepted;
        assert_ne!(
            RunDetailsReference::new(&run, RunOrigin::Live).revision,
            correction.revision
        );
        let value = serde_json::to_value(&changed).unwrap();
        assert_eq!(value["revision"].as_str().unwrap().len(), 16);
    }

}
