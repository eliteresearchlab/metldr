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

    fn same_profile(&self, after: &Self) -> bool {
        // Path equality normalizes separators and dots. Keep the exact saved launch paths.
        let a = &self.profile;
        let b = &after.profile;
        self.harness == after.harness
            && self.fingerprint == after.fingerprint
            && a.executable.as_os_str() == b.executable.as_os_str()
            && a.workspace.as_os_str() == b.workspace.as_os_str()
            && a.session_dir.as_deref().map(std::path::Path::as_os_str)
                == b.session_dir.as_deref().map(std::path::Path::as_os_str)
            && a.selection == b.selection
            && a.offline == b.offline
    }

    pub(super) fn validate_continuation(&self, after: &Self, run: &str) -> Result<()> {
        if !self.bound()
            || after.last_run != run
            || self.revision.checked_add(1) != Some(after.revision)
        {
            return Err("native continuation is not ready or changed revision".into());
        }
        if !self.same_profile(after) || self.binding != after.binding {
            return Err("native continuation changed its profile or binding".into());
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

    /// Only the revision and binding may change within a run. Report whether to persist them.
    pub(super) fn validate_update(&self, after: &Self) -> Result<bool> {
        if !self.same_profile(after)
            || self.source.id != after.source.id
            || self.source.page != after.source.page
            || self.last_run != after.last_run
            || !(after.revision == self.revision
                || self.revision.checked_add(1) == Some(after.revision))
            || !self.binding.can_become(&after.binding)
        {
            return Err("invalid native workflow update".into());
        }
        Ok(self.revision != after.revision || self.binding != after.binding)
    }
}

#[cfg(test)]
#[test]
fn continuing_pi_can_change_pages_but_not_the_profile_or_session_file() {
    let mut original = crate::history::fixture::legacy()
        .harness_workflows
        .into_values()
        .find(|w| w.harness == "pi")
        .unwrap();
    original.binding = Binding::Bound {
        session: "pi-session-1".into(),
        native: Some("/owned/sessions/pi-session-1.jsonl".into()),
        selection: None,
    };
    let mut next = original.clone();
    next.last_run = "next".into();
    next.revision += 1;
    next.source.id = "another-page".into();
    assert!(original.validate_continuation(&next, "next").is_ok());
    next.profile.workspace.push(".");
    assert!(original.validate_continuation(&next, "next").is_err());
    next.profile = original.profile.clone();
    if let Binding::Bound { native, .. } = &mut next.binding {
        *native = Some("/owned/sessions/other.jsonl".into());
    }
    assert!(original.validate_continuation(&next, "next").is_err());
}
