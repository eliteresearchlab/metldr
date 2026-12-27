use crate::{
    Result,
    flow::Owner,
    history::{Commit, Edit, Execution, Selection},
    model::{Status, Store},
};
use std::{io, sync::atomic::Ordering};

#[cfg(test)]
mod fixture;

enum RecordProjection {
    View(Option<Store>),
    Execution(Execution),
}

impl Owner {
    pub(super) fn record_change<T>(
        &mut self,
        change: impl FnOnce(&mut Edit<'_>, &Selection) -> Result<(T, Option<Store>)>,
    ) -> Result<T> {
        let (result, changed) = self.persist_records(change)?;
        if changed {
            self.publish()?;
        }
        Ok(result)
    }

    pub(super) fn persist_records<T>(
        &mut self,
        change: impl FnOnce(&mut Edit<'_>, &Selection) -> Result<(T, Option<Store>)>,
    ) -> Result<(T, bool)> {
        self.persist_record_change(Commit::Durable, |edit, selection| {
            let (result, projection) = change(edit, selection)?;
            Ok((result, RecordProjection::View(projection)))
        })
    }

    pub(super) fn record_execution<T>(
        &mut self,
        run: &str,
        change: impl FnOnce(&mut Edit<'_>, &Execution) -> Result<T>,
    ) -> Result<T> {
        self.record_execution_as(Commit::Durable, run, change)
    }

    /// Records intermediate streamed output for `run` as a `Commit::Streamed` edit. Use only for
    /// streamed deltas; settle and every other terminal or acknowledged change uses
    /// `record_execution`.
    pub(super) fn record_streamed_execution<T>(
        &mut self,
        run: &str,
        change: impl FnOnce(&mut Edit<'_>, &Execution) -> Result<T>,
    ) -> Result<T> {
        self.record_execution_as(Commit::Streamed, run, change)
    }

    fn record_execution_as<T>(
        &mut self,
        commit: Commit,
        run: &str,
        change: impl FnOnce(&mut Edit<'_>, &Execution) -> Result<T>,
    ) -> Result<T> {
        let (result, publish) = self.persist_execution_as(commit, run, change)?;
        if publish {
            self.publish()?;
        }
        Ok(result)
    }

    pub(super) fn persist_execution<T>(
        &mut self,
        run: &str,
        change: impl FnOnce(&mut Edit<'_>, &Execution) -> Result<T>,
    ) -> Result<(T, bool)> {
        self.persist_execution_as(Commit::Durable, run, change)
    }

    fn persist_execution_as<T>(
        &mut self,
        commit: Commit,
        run: &str,
        change: impl FnOnce(&mut Edit<'_>, &Execution) -> Result<T>,
    ) -> Result<(T, bool)> {
        self.persist_record_change(commit, |edit, _| {
            let execution = edit.execution(run)?;
            let result = change(edit, &execution)?;
            Ok((result, RecordProjection::Execution(execution)))
        })
    }

    fn persist_record_change<T>(
        &mut self,
        commit: Commit,
        change: impl FnOnce(&mut Edit<'_>, &Selection) -> Result<(T, RecordProjection)>,
    ) -> Result<(T, bool)> {
        let (history, view) = self.view_parts();
        let result = (|| {
            let selection = history.selection()?;
            history.edit_as(commit, |edit| {
                let (result, request) = change(edit, &selection)?;
                let current = edit.selection();
                let projection = match request {
                    RecordProjection::View(projection) => {
                        if edit.changed() && projection.is_none() {
                            return Err(io::Error::other(
                                "record change has no publication projection",
                            )
                            .into());
                        }
                        projection
                    }
                    RecordProjection::Execution(execution) => {
                        if edit.changed() && execution.conversation() == current.conversation {
                            Some(edit.project(&current, Some(execution.run()))?)
                        } else {
                            None
                        }
                    }
                };
                let publish = edit.changed() && projection.is_some();
                let projection = projection
                    .map(|state| -> Result<_> {
                        let run_ids: Vec<_> =
                            state.view.runs.iter().map(|run| run.id.as_str()).collect();
                        let browser_view = edit.browser_view(&current, &run_ids)?;
                        let choices = edit.native_choices(
                            &current,
                            state.view.source.as_ref(),
                            &view.native_fingerprints()?,
                        )?;
                        let plan = edit.plan_view(&current, &state)?;
                        view.preflight(&state, &browser_view, &current, &choices, plan)?;
                        Ok((state, browser_view))
                    })
                    .transpose()?;
                Ok((result, projection, publish, current != selection))
            })
        })();
        let (result, projection, changed, selection_changed) = result?;
        if let Some((state, browser_view)) = projection {
            self.state = state;
            self.browser_view = browser_view;
        }
        if selection_changed {
            self.invalidate_history();
        }
        Ok((result, changed))
    }

    pub(super) fn stop_run(&mut self, id: &str, run: &str) -> Result<()> {
        // The stop is already durable and the run told; repeating it writes nothing.
        if self.stopping.contains(run) {
            return self.reply_stop(id, "stopping", run);
        }
        let terminal = self.record_change(|edit, scope| {
            let execution = edit.current_execution(scope, run)?;
            Ok((edit.run(&execution, run)?.status.terminal(), None))
        })?;
        if terminal {
            return self.reply_stop(id, "already_terminal", run);
        }
        let pending = self.detach_inputs(run);
        let saved = self.record_change(|edit, scope| {
            let execution = edit.current_execution(scope, run)?;
            edit.prevent_browser(&execution, run, "user stopped before dispatch")?;
            let mut record = edit.run(&execution, run)?;
            record.status = Status::StopRequested;
            edit.put_run(&execution, record)?;
            Ok(((), Some(edit.project(scope, Some(run))?)))
        });
        if let Some(operation) = self.operations.get(run) {
            operation.stop.store(true, Ordering::Release);
        }
        if let Err(error) = saved {
            self.restore_inputs(pending);
            return Err(error);
        }
        self.cancel_browser_approval(run);
        pending.cancel();
        self.stopping.insert(run.to_owned());
        self.reply_stop(id, "stopping", run)
    }
}
