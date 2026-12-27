use super::{Edit, Execution, NativeTask, native_task::workflow_id, storage};
use crate::{
    Result,
    agent_model::{Activity, Launch},
    history::schema::*,
    model::Status,
};
use metldr_conversation::MAX_REPORTS;

impl Edit<'_> {
    pub(crate) fn change_native(
        &mut self,
        execution: &Execution,
        change: impl FnOnce(&mut NativeTask) -> Result<bool>,
    ) -> Result<bool> {
        // The callback can only edit its draft. No write can intervene before validation.
        let before = self.native_task(execution, execution.run())?;
        let mut task = before.clone();
        if !change(&mut task)? {
            return Ok(false);
        }
        self.save_native(execution, task, Some(before))?;
        Ok(true)
    }

    pub(crate) fn put_native(&mut self, execution: &Execution, task: NativeTask) -> Result<()> {
        self.save_native(execution, task, None)
    }

    fn save_native(
        &mut self,
        execution: &Execution,
        mut task: NativeTask,
        current: Option<NativeTask>,
    ) -> Result<()> {
        let result = (|| {
            self.require_execution(execution, &task.run.id)?;
            if task.execution != *execution {
                return Err("native task draft execution changed".into());
            }
            self.require_browser_finalized(execution, &task.run)?;
            let before = match current {
                Some(before) => before,
                None => self.native_task(execution, &task.run.id)?,
            };
            crate::native_correction::validate_update(&before.run, &task.run)?;
            crate::native_correction::validate_route(&task.run, &task.launch)?;
            if task.versions != before.versions {
                return Err("native task draft is stale".into());
            }
            if task.run.source != before.run.source
                || task.run.kind != before.run.kind
                || task.run.question != before.run.question
                || workflow_id(&task.launch)? != workflow_id(&before.launch)?
                || task.launch.input_digest() != before.launch.input_digest()
                || std::mem::discriminant(&task.launch) != std::mem::discriminant(&before.launch)
            {
                return Err("native task identity or route changed".into());
            }
            let workflow_changed = before.workflow.validate_update(&task.workflow)?;
            validate_launch(&before.launch, &task.launch)?;
            let selected = matches!(
                (&before.launch, &task.launch),
                (
                    Launch::Harness {
                        selection: None,
                        ..
                    },
                    Launch::Harness {
                        selection: Some(_),
                        ..
                    }
                )
            );
            if ((before.workflow.pending() && task.workflow.bound()) || selected)
                && (!task.workflow.bound()
                    || before.workflow.revision.checked_add(1) != Some(task.workflow.revision))
            {
                return Err("native binding acknowledgement has no matching revision".into());
            }
            if before.run.output.is_native() && !task.run.output.is_native() {
                return Err("native output mode changed".into());
            }
            if before.run.status.terminal() {
                if before.run.status != Status::Interrupted
                    || before.run != task.run
                    || before.launch != task.launch
                    || task.workflow.revision != before.workflow.revision
                    || task.workflow.pending()
                    || task.workflow.bound()
                {
                    return Err("completed native task cannot be rewritten".into());
                }
            } else if before.run.status == Status::StopRequested
                && task.run.status == Status::Running
            {
                return Err("stopped native task cannot resume".into());
            }
            if task.run.status.terminal() {
                task.run
                    .output
                    .end(if task.run.status == Status::Complete {
                        metldr_conversation::Ending::Complete
                    } else {
                        metldr_conversation::Ending::Interrupted
                    })?;
            }
            self.native_state(&task)?;
            let run_changed = before.run != task.run;
            let launch_changed = before.launch != task.launch;
            if !run_changed && !launch_changed && !workflow_changed {
                return Ok(());
            }
            storage(|| {
                if run_changed {
                    super::super::summary::put_run(
                        self.write,
                        &Record {
                            conversation: execution.conversation.clone(),
                            revision: before.versions[0]
                                .checked_add(1)
                                .ok_or("native run revision exhausted")?,
                            value: &task.run,
                        },
                    )?;
                }
                if launch_changed {
                    self.write.open_table(LAUNCHES)?.insert(
                        task.run.id.as_str(),
                        encode(&Record {
                            conversation: execution.conversation.clone(),
                            revision: before.versions[1]
                                .checked_add(1)
                                .ok_or("native launch revision exhausted")?,
                            value: &task.launch,
                        })?
                        .as_slice(),
                    )?;
                }
                if workflow_changed {
                    self.save_native_workflow(
                        &execution.conversation,
                        workflow_id(&task.launch)?,
                        &task.workflow,
                        before.versions[2]
                            .checked_add(1)
                            .ok_or("native workflow revision exhausted")?,
                    )?;
                }
                if task.run.status.terminal() {
                    self.write
                        .open_table(ACTIVE_RUNS)?
                        .remove(task.run.id.as_str())?;
                }
                Ok(())
            })?;
            self.changed = true;
            Ok(())
        })();
        self.checked(result)
    }
}

fn validate_launch(before: &Launch, after: &Launch) -> Result<()> {
    match (before, after) {
        (
            Launch::Harness {
                activity: a,
                harness: ha,
                workflow: wa,
                selection: old,
                ..
            },
            Launch::Harness {
                activity: b,
                harness: hb,
                workflow: wb,
                selection: new,
                ..
            },
        ) if ha == hb && wa == wb => {
            if old.is_some() && old != new {
                return Err("harness launch selection changed".into());
            }
            if !continues(a, b) && !(a.len() == MAX_REPORTS && continues(&a[1..], b)) {
                return Err("native activity history changed".into());
            }
            Ok(())
        }
        _ => Err("native launch kind changed".into()),
    }
}

/// Saved reports stay as they are: a running tool may gain progress and new reports follow them.
/// Only a full list gives up its oldest report.
fn continues(before: &[Activity], after: &[Activity]) -> bool {
    if after.len() < before.len() {
        return false;
    }
    for (at, old) in before.iter().enumerate() {
        let new = &after[at];
        if old == new {
            continue;
        }
        let Some(call) = &new.call else { return false };
        // A later report for this call owns progress or has already closed it.
        if before[at + 1..].iter().any(|report| {
            report
                .call
                .as_ref()
                .is_some_and(|later| later.id == call.id)
        }) {
            return false;
        }
        let mut expected = old.clone();
        crate::tool_report::coalesce(std::slice::from_mut(&mut expected), call.clone());
        if expected != *new {
            return false;
        }
    }
    true
}

#[test]
fn only_the_last_report_for_a_call_can_gain_progress() -> Result<()> {
    use crate::tool_report::{Call, Preview, coalesce};
    let started = Activity {
        tool: "search".into(),
        phase: "started".into(),
        outcome: None,
        call: Some(Call::new("one")?),
    };
    let mut before = [started.clone(), started];
    before[1].call = Some(Call::new("two")?);
    let mut after = before.clone();
    let mut progress = Call::new("one")?;
    progress.output = Some(Preview::text("partial", 2048));
    assert!(coalesce(&mut after, progress));
    assert!(continues(&before, &after));

    before[1].phase = "completed".into();
    before[1].call = before[0].call.clone();
    after[1] = before[1].clone();
    assert!(!continues(&before, &after));
    Ok(())
}
