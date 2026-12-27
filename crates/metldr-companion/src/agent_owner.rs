use crate::{
    Result,
    agent::Outcome,
    flow::Owner,
    model::Status,
};

impl Owner {
    pub(super) fn duplicate(
        &mut self,
        scope: &crate::history::Selection,
        id: &str,
        input_digest: &str,
    ) -> Result<bool> {
        let Some(started) = self
            .record_history
            .edit(|edit| edit.duplicate(scope, id, input_digest))?
        else {
            return Ok(false);
        };
        let run = started.run;
        self.emit(self.started_reply(id, scope, &run)?)?;
        Ok(true)
    }

    pub(super) fn agent_settled(
        &mut self,
        run: &str,
        result: Outcome,
        disconnected: bool,
        released: bool,
    ) -> Result<()> {
        self.stopping.remove(run);
        let mut operation = self.operations.remove(run).ok_or({
            if self.operations.is_empty() {
                "agent settlement without operation"
            } else {
                "agent settlement run mismatch"
            }
        })?;
        drop(operation.browser_io.take());
        operation
            .worker
            .join()
            .map_err(|_| "agent worker panicked")?;
        let pending = self.detach_inputs(run);
        let saved = self.record_execution(run, |edit, execution| {
            let uncertain = edit.finish_browser(execution, run)?;
            let mut task = edit.native_task(execution, run)?;
            crate::native_correction::finish(
                &mut task.run,
                "The run ended before the correction was sent.",
                "The run ended without a correction reply. Delivery is unknown.",
            )?;
            let correction_uncertain = task.run.corrections.iter().any(|receipt| {
                matches!(
                    receipt.state,
                    crate::native_correction::Phase::Uncertain { .. }
                )
            });
            if !released || disconnected || uncertain || correction_uncertain
                || matches!(result, Outcome::CancelledBeforeFirstPrompt)
            {
                task.workflow.binding.block_recovery();
            }
            task.run.status = if disconnected {
                Status::Interrupted
            } else {
                match &result {
                    Outcome::Complete => Status::Complete,
                    Outcome::Cancelled | Outcome::CancelledBeforeFirstPrompt => Status::Cancelled,
                    Outcome::Failed(_) => Status::Failed,
                }
            };
            if let Outcome::Failed(error) = &result {
                task.run.error = Some(error.chars().take(200).collect());
            }
            edit.put_native(execution, task)?;
            Ok(())
        });
        if let Err(error) = saved {
            self.restore_inputs(pending);
            return Err(error);
        }
        self.cancel_browser_approval(run);
        pending.cancel();
        Ok(())
    }
}
