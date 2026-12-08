use crate::{
    Result,
    agent_model::Launch,
    harness_model::Binding,
    model::{Source, Store},
};

/// A saved agent workflow: one harness session and the runs it continued.
pub(crate) type NativeWorkflow = crate::harness_model::Workflow;

impl NativeWorkflow {
    pub(super) fn pending(&self) -> bool {
        matches!(self.binding, Binding::Pending)
    }

    pub(super) fn bound(&self) -> bool {
        matches!(self.binding, Binding::Bound { .. })
    }

    pub(super) fn validate_continuation(&self, after: &Self, run: &str) -> Result<()> {
        if !self.bound()
            || after.last_run != run
            || self.revision.checked_add(1) != Some(after.revision)
        {
            return Err("native continuation is not ready or changed revision".into());
        }
        let mut restored = after.clone();
        restored.last_run = self.last_run.clone();
        restored.revision = self.revision;
        restored.source = self.source.clone();
        if serde_json::to_vec(self)? != serde_json::to_vec(&restored)? {
            return Err("native continuation changed its profile source or binding".into());
        }
        Ok(())
    }

    /// Moves the workflow to the chat's current page; admission checks that it is selected.
    pub(crate) fn set_source(&mut self, source: Source) {
        self.source = source;
    }

    pub(crate) fn source(&self) -> &Source {
        &self.source
    }

    pub(crate) fn last_run(&self) -> &str {
        &self.last_run
    }

    pub(super) fn matches(&self, launch: &Launch) -> bool {
        matches!(launch, Launch::Harness { harness, .. } if *harness == self.harness)
    }

    pub(crate) fn install(&self, id: &str, state: &mut Store) {
        state.harness_workflows.insert(id.to_owned(), self.clone());
    }

    pub(super) fn validate_update(&self, after: &Self) -> Result<()> {
        if self.harness != after.harness
            || self.profile != after.profile
            || self.fingerprint != after.fingerprint
            || self.source.id != after.source.id
            || self.source.page != after.source.page
            || self.last_run != after.last_run
            || !(after.revision == self.revision
                || self.revision.checked_add(1) == Some(after.revision))
            || !self.binding.can_become(&after.binding)
        {
            return Err("invalid native workflow update".into());
        }
        Ok(())
    }
}
