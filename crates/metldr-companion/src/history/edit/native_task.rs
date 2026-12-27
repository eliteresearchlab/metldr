use super::{Edit, Execution, NativeWorkflow, Selection, record, storage};
use crate::{
    Result,
    agent_model::Launch,
    history::schema::*,
    model::{Run, Store, View},
};
use std::collections::BTreeMap;

#[derive(Clone)]
pub(crate) struct NativeTask {
    pub run: Run,
    pub launch: Launch,
    pub workflow: NativeWorkflow,
    pub(super) versions: [u64; 3],
    pub(super) execution: Execution,
}

pub(super) fn workflow_id(launch: &Launch) -> Result<&str> {
    match launch {
        Launch::Harness { workflow, .. } => Ok(workflow),
        _ => Err("task has no native workflow".into()),
    }
}

impl Edit<'_> {
    pub(crate) fn native_task(&self, execution: &Execution, id: &str) -> Result<NativeTask> {
        Ok(self.native_read(execution, id)?.task)
    }

    pub(super) fn load_native_workflow(
        &self,
        conversation: &str,
        id: &str,
        launch: &Launch,
    ) -> Result<Record<NativeWorkflow>> {
        storage(|| {
            if !matches!(launch, Launch::Harness { .. }) {
                return Err("task has no native workflow".into());
            }
            let saved: Record<NativeWorkflow> =
                record(self.write, HARNESS, id)?.ok_or("native workflow is absent")?;
            let source = saved.value.source();
            if saved.conversation != conversation
                || !self.valid_id(id)
                || self
                    .source_in(conversation, &source.id)?
                    .is_none_or(|known| known.page != source.page)
            {
                return Err("native workflow ownership or source differs".into());
            }
            Ok(saved)
        })
    }

    pub(super) fn native_state(&self, task: &NativeTask) -> Result<Store> {
        let name = workflow_id(&task.launch)?;
        if !task.workflow.matches(&task.launch) {
            return Err("native workflow kind differs".into());
        }
        let mut state = Store {
            schema: crate::STORE_VERSION,
            view: View {
                sequence: self.profile.sequence,
                store: self.profile.store.clone(),
                source: Some(task.workflow.source().clone()),
                runs: vec![task.run.clone()],
            },
            next: self.profile.next,
            starts: BTreeMap::new(),
            launches: BTreeMap::from([(task.run.id.clone(), task.launch.clone())]),
            harness_workflows: Default::default(),
            browser_actions: BTreeMap::new(),
            providers: self.profile.providers.clone(),
            agent_settings: self.profile.agents.clone(),
        };
        if task.workflow.last_run() != task.run.id {
            let id = task.workflow.last_run();
            let execution = self.execution(id)?;
            if execution.conversation != task.execution.conversation {
                return Err("native last run ownership differs".into());
            }
            let run = self.run(&execution, id)?;
            let launch: Record<Launch> =
                record(self.write, LAUNCHES, id)?.ok_or("native workflow last launch is absent")?;
            if launch.conversation != task.execution.conversation {
                return Err("native last launch ownership differs".into());
            }
            state.view.runs.push(run);
            state.launches.insert(id.into(), launch.value);
        }
        state.view.runs.sort_by_key(|run| {
            run.id
                .rsplit(':')
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(u64::MAX)
        });
        task.workflow.install(name, &mut state);
        state.validate()?;
        Ok(state)
    }

    pub(crate) fn project_execution(&self, execution: &Execution) -> Result<Store> {
        self.checked((|| {
            let mut state = self.native_read(execution, execution.run())?.state;
            state.view.sequence = self
                .profile
                .sequence
                .checked_add(u64::from(self.changed))
                .ok_or("native view sequence exhausted")?;
            state.validate()?;
            Ok(state)
        })())
    }

    pub(super) fn project_native(&self, scope: &Selection, id: &str) -> Result<Store> {
        let execution = self.current_execution(scope, id)?;
        let mut state = self.project_execution(&execution)?;
        state.view.source = self.selected_source(scope)?;
        state.validate()?;
        Ok(state)
    }

    pub(super) fn save_native_workflow(
        &self,
        conversation: &str,
        name: &str,
        workflow: &NativeWorkflow,
        revision: u64,
    ) -> Result<()> {
        super::native_choices::update_index(
            self.write,
            &self.profile,
            conversation,
            name,
            workflow,
        )?;
        self.write.open_table(HARNESS)?.insert(
            name,
            encode(&Record {
                conversation: conversation.to_owned(),
                revision,
                value: workflow,
            })?
            .as_slice(),
        )?;
        Ok(())
    }
}
