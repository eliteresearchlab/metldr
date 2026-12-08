use crate::{
    Result,
    agent_model::Launch,
    model::{Source, Store},
};

#[derive(Clone, serde::Serialize)]
pub(crate) enum NativeWorkflow {
    Harness(crate::harness_model::Workflow),
}

impl NativeWorkflow {
    pub(super) fn pending(&self) -> bool {
        matches!(
            self,
            Self::Harness(crate::harness_model::Workflow {
                binding: crate::harness_model::Binding::Pending,
                ..
            })
        )
    }

    pub(super) fn bound(&self) -> bool {
        matches!(
            self,
            Self::Harness(crate::harness_model::Workflow {
                binding: crate::harness_model::Binding::Bound { .. },
                ..
            })
        )
    }

    pub(super) fn validate_continuation(&self, after: &Self, run: &str) -> Result<()> {
        if !self.bound()
            || after.last_run() != run
            || self.revision().checked_add(1) != Some(after.revision())
        {
            return Err("native continuation is not ready or changed revision".into());
        }
        let mut restored = after.clone();
        macro_rules! restore {
            ($value:expr) => {{
                $value.last_run = self.last_run().into();
                $value.revision = self.revision();
                $value.source = self.source().clone();
            }};
        }
        match &mut restored {
            Self::Harness(value) => restore!(value),
        }
        if serde_json::to_vec(self)? != serde_json::to_vec(&restored)? {
            return Err("native continuation changed its profile source or binding".into());
        }
        Ok(())
    }

    /// Moves the workflow to the chat's current page; admission checks that it is selected.
    pub(crate) fn set_source(&mut self, source: Source) {
        match self {
            Self::Harness(workflow) => workflow.source = source,
        }
    }

    pub(crate) fn source(&self) -> &Source {
        match self {
            Self::Harness(workflow) => &workflow.source,
        }
    }

    pub(super) fn revision(&self) -> u64 {
        match self {
            Self::Harness(workflow) => workflow.revision,
        }
    }

    pub(crate) fn last_run(&self) -> &str {
        match self {
            Self::Harness(workflow) => &workflow.last_run,
        }
    }

    pub(super) fn matches(&self, launch: &Launch) -> bool {
        matches!(
            (self, launch),
            (Self::Harness(_), Launch::Harness { .. })
        )
    }

    pub(crate) fn install(&self, id: &str, state: &mut Store) {
        match self {
            Self::Harness(workflow) => {
                state
                    .harness_workflows
                    .insert(id.to_owned(), workflow.clone());
            }
        }
    }

    pub(super) fn validate_update(&self, after: &Self) -> Result<()> {
        let invalid = || "invalid native workflow update";
        let (
            profile_same,
            fingerprint_same,
            source_same,
            last_run_same,
            before_revision,
            after_revision,
        ) = match (self, after) {
            (Self::Harness(before), Self::Harness(after)) if before.harness == after.harness => (
                before.profile == after.profile,
                before.fingerprint == after.fingerprint,
                before.source.id == after.source.id && before.source.page == after.source.page,
                before.last_run == after.last_run,
                before.revision,
                after.revision,
            ),
            _ => return Err(invalid().into()),
        };
        if !profile_same
            || !fingerprint_same
            || !source_same
            || !last_run_same
            || !(after_revision == before_revision
                || before_revision.checked_add(1) == Some(after_revision))
        {
            return Err(invalid().into());
        }

        let binding_valid = match (self, after) {
            (Self::Harness(before), Self::Harness(after)) => {
                before.binding.can_become(&after.binding)
            }
            _ => false,
        };
        if binding_valid {
            Ok(())
        } else {
            Err(invalid().into())
        }
    }
}
