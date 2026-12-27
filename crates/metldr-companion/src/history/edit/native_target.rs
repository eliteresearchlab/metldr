use super::{Edit, Execution, NativeTask, Selection, record, storage};
use crate::{
    Result,
    agent_model::Launch,
    browser_action::Target,
    history::schema::*,
    model::{Run, Store},
};
use redb::ReadableTable;

pub(super) struct NativeRead {
    pub(super) task: NativeTask,
    pub(super) state: Store,
    target: NativeTarget,
}

impl Edit<'_> {
    pub(crate) fn native_initial_target(&self, expected: &Execution, run: &str) -> Result<Target> {
        Ok(self.native_read(expected, run)?.target.initial)
    }

    pub(super) fn native_read(&self, expected: &Execution, run: &str) -> Result<NativeRead> {
        let record = self.checked(self.run_record(expected, run))?;
        self.native_read_record(expected, record, None)
    }

    pub(super) fn native_read_record(
        &self,
        expected: &Execution,
        record: Record<Run>,
        launch: Option<Record<Launch>>,
    ) -> Result<NativeRead> {
        let result = (|| {
            if record.value.kind != "agent" {
                return Err("browser target requires a native agent run".into());
            }
            storage(|| {
                let saved = self.native_target_record(expected, record, launch)?;
                let source = saved.task.workflow.source();
                let number = expected
                    .run()
                    .rsplit(':')
                    .next()
                    .ok_or("invalid native run identity")?
                    .parse::<u64>()?;
                let prior = {
                    let table = self.write.open_table(WORKFLOW_RUNS)?;
                    table
                        .range(
                            (saved.target.workflow.as_str(), 0)
                                ..(saved.target.workflow.as_str(), number),
                        )?
                        .next_back()
                        .transpose()?
                        .map(|(key, id)| (key.value().1, id.value().to_owned()))
                };
                let initial = match prior {
                    Some((number, prior)) => {
                        let prior_execution = self.execution(&prior)?;
                        if prior_execution.conversation != expected.conversation {
                            return Err("preceding native workflow ownership differs".into());
                        }
                        let record = self
                            .saved_run(&prior)?
                            .ok_or("native target run is absent")?;
                        let previous = self.native_target_record(&prior_execution, record, None)?;
                        if previous.target.workflow != saved.target.workflow
                            || prior.rsplit(':').next().unwrap().parse::<u64>()? != number
                        {
                            return Err("preceding native workflow index differs".into());
                        }
                        // A session that moved with its chat starts on the newly captured page.
                        if previous.task.run.source == saved.task.run.source {
                            previous.target.current
                        } else {
                            Target::from(&source.page)
                        }
                    }
                    None => Target::from(&source.page),
                };
                if saved.target.initial != initial {
                    return Err("native initial target differs from preceding destination".into());
                }
                Ok(saved)
            })
        })();
        self.checked(result)
    }

    #[cfg(test)]
    pub(crate) fn native_latest(
        &self,
        expected: &Selection,
        workflow: &str,
    ) -> Result<(String, Target)> {
        let (task, target) = self.latest_native_task(expected, workflow)?;
        Ok((task.run.id, target))
    }

    pub(super) fn latest_native_task(
        &self,
        expected: &Selection,
        workflow: &str,
    ) -> Result<(NativeTask, Target)> {
        let result = (|| {
            self.require_selection(expected)?;
            let entry = storage(|| {
                let table = self.write.open_table(WORKFLOW_RUNS)?;
                Ok(table
                    .range((workflow, 0)..=(workflow, u64::MAX))?
                    .next_back()
                    .transpose()?
                    .map(|(key, id)| (key.value().1, id.value().to_owned())))
            })?;
            let Some((number, id)) = entry else {
                return if self.native_workflow_saved(workflow)? {
                    storage(|| Err("native workflow order is absent".into()))
                } else {
                    Err("unknown native workflow".into())
                };
            };
            let run = storage(|| {
                self.saved_run(&id)?
                    .ok_or_else(|| "indexed native run is absent".into())
            })?;
            if run.conversation != expected.conversation {
                return Err("workflow belongs to a different conversation".into());
            }
            storage(|| {
                if id.rsplit(':').next().unwrap().parse::<u64>()? != number {
                    return Err("latest native run order differs".into());
                }
                let execution = self.current_execution(expected, &id)?;
                let saved = self.native_read(&execution, &id)?;
                if saved.target.workflow != workflow {
                    return Err("native workflow index differs".into());
                }
                Ok((saved.task, saved.target.current))
            })
        })();
        self.checked(result)
    }

    fn native_target_record(
        &self,
        expected: &Execution,
        run: Record<Run>,
        launch: Option<Record<Launch>>,
    ) -> Result<NativeRead> {
        let id = run.value.id.as_str();
        let launch = match launch {
            Some(launch) => launch,
            None => record(self.write, LAUNCHES, id)?.ok_or("native target launch is absent")?,
        };
        let target: Record<NativeTarget> =
            record(self.write, NATIVE_TARGETS, id)?.ok_or("native target is absent")?;
        if run.conversation != expected.conversation
            || launch.conversation != run.conversation
            || target.conversation != run.conversation
        {
            return Err("native target ownership differs".into());
        }
        target.value.initial.validate()?;
        target.value.current.validate()?;
        let head = self
            .write
            .open_table(NAVIGATION_HEADS)?
            .get(id)?
            .map(|head| head.value().to_owned());
        if target.value.navigation != head {
            return Err("native target navigation head differs".into());
        }
        if let Some(navigation) = &target.value.navigation {
            if !self.valid_id(navigation) {
                return Err("invalid native target navigation identity".into());
            }
            let action: Record<crate::browser_action::Action> =
                record(self.write, ACTIONS, navigation)?
                    .ok_or("native target navigation is absent")?;
            action.value.validate()?;
            if action.conversation != expected.conversation
                || action.value.id != *navigation
                || action.value.proposal.run != id
            {
                return Err("native target navigation ownership differs".into());
            }
            match action.value.state {
                crate::browser_action::Phase::Settled {
                    outcome: crate::browser_action::Outcome::Navigated { binding, url, .. },
                } if target.value.current.tab == binding.tab
                    && target.value.current.document == binding.document
                    && target.value.current.url == url => {}
                _ => return Err("native target differs from verified navigation".into()),
            }
        } else if target.value.current != target.value.initial {
            return Err("native destination changed without navigation".into());
        }
        let name = super::native_task::workflow_id(&launch.value)?;
        let workflow = self.load_native_workflow(&expected.conversation, name, &launch.value)?;
        if name != target.value.workflow {
            return Err("native target workflow differs".into());
        }
        let number = id
            .rsplit(':')
            .next()
            .ok_or("invalid native target identity")?
            .parse::<u64>()?;
        if self
            .write
            .open_table(WORKFLOW_RUNS)?
            .get((target.value.workflow.as_str(), number))?
            .is_none_or(|saved| saved.value() != id)
        {
            return Err("native target order differs".into());
        }
        let task = NativeTask {
            run: run.value,
            launch: launch.value,
            workflow: workflow.value,
            versions: [run.revision, launch.revision, workflow.revision],
            execution: expected.clone(),
        };
        Ok(NativeRead {
            state: self.native_state(&task)?,
            task,
            target: target.value,
        })
    }
}
