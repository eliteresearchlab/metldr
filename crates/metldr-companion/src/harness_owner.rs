//! Owner side of harnesses on the generic path (B1.12): start a run, confirm its native session
//! and record its activity. One adapter per harness does the native work.

use crate::{
    Result,
    agent::Outcome,
    agent_model::{Activity, Launch},
    flow::{Event, Operation, Owner},
    model::ConversationAction,
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, atomic::AtomicBool, mpsc},
    thread,
};

impl Owner {
    pub(super) fn spawn_harness(
        &self,
        run: &str,
        work: impl FnOnce() -> Result<(Outcome, bool)> + Send + 'static,
    ) -> thread::JoinHandle<()> {
        let tx = self.tx.clone();
        let run = run.to_owned();
        thread::spawn(move || {
            // A panic cannot confirm release of the session. Do not resume it.
            let (result, released) = catch_unwind(AssertUnwindSafe(|| {
                work().unwrap_or_else(|error| (Outcome::Failed(error.to_string()), true))
            }))
            .unwrap_or_else(|_| {
                (Outcome::Failed("Agent worker stopped unexpectedly.".into()), false)
            });
            let _ = tx.send(Event::HarnessSettled {
                run,
                result,
                released,
            });
        })
    }

    pub(super) fn harness_start(
        &mut self,
        request: &str,
        scope: &crate::history::Selection,
        command: ConversationAction,
    ) -> Result<()> {
        let (harness, mode) = match &command {
            ConversationAction::HarnessPrompt { harness, mode, .. }
            | ConversationAction::HarnessFollowUp { harness, mode, .. } => (harness, *mode),
            _ => return Err("invalid harness command".into()),
        };
        let adapter = crate::harness_model::adapter(harness)?;
        if mode.is_some() && !adapter.modes {
            return Err("this agent takes no turn mode".into());
        }
        self.prepare_agent(adapter.kind)?;
        let harness = adapter.kind.harness();
        let profile = self
            .agent_runtime
            .profiles
            .get(harness.key)
            .cloned()
            .ok_or("no trusted profile is configured for this agent")?;
        let Some(admission) = self.admit_native_start(
            request,
            scope,
            &command,
            crate::agent_settings::NativeProfile(harness.key, profile),
        )?
        else {
            return Ok(());
        };
        let crate::native_start::Admission {
            run,
            workflow,
            value,
            text,
            target,
        } = admission;
        let job = crate::harness_model::Job {
            run: run.clone(),
            workflow,
            profile: value.profile,
            binding: value.binding,
            source: value.source,
            target,
            text,
            mode,
            directory: self.disk.directory.clone(),
        };
        let (slot, events) = crate::browser_io::Slot::new(job.target.tab);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let tx = self.tx.clone();
        let (correction, corrections) = if harness.capabilities.steering {
            let (slot, receiver) = crate::native_correction::channel(&run, &tx);
            (Some(slot), Some(receiver))
        } else {
            (None, None)
        };
        let execute = adapter.execute;
        let worker = self.spawn_harness(&run, move || {
            execute(job, worker_stop, tx, events, corrections)
        });
        self.operations.insert(
            run.clone(),
            Operation {
                stop,
                worker,
                correction,
                browser_io: Some(Box::new(slot)),
            },
        );
        self.emit(self.started_reply(request, scope, &run)?)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn harness_bound(
        &mut self,
        run: &str,
        workflow: &str,
        session: String,
        native: Option<String>,
        selection: Option<crate::harness_model::Selection>,
        sticky: bool,
        ack: mpsc::SyncSender<std::result::Result<bool, String>>,
    ) -> Result<()> {
        let result = self.native_change(run, move |_, launch, w| {
            crate::harness_model::valid_session(&w.harness, &session)?;
            crate::harness_model::valid_native(native.as_deref())?;
            selection.as_ref().map(crate::harness_model::Selection::validate).transpose()?;
            if w.last_run != run {
                return Err("harness binding workflow mismatch".into());
            }
            let bound = crate::harness_model::Binding::Bound {
                session,
                native,
                selection: if sticky { selection.clone() } else { None },
            };
            match &w.binding {
                old @ crate::harness_model::Binding::Bound { .. } if old != &bound => {
                    return Err("harness session identity or selection changed".into());
                }
                crate::harness_model::Binding::ReleaseUnknown { .. } => {
                    return Err("harness session ownership is unknown".into());
                }
                _ => (),
            }
            let Launch::Harness {
                workflow: launched,
                selection: launched_selection,
                ..
            } = launch
            else {
                return Err("harness binding has no launch".into());
            };
            if launched.as_str() != workflow || launched_selection.is_some() {
                return Err("harness launch binding changed or repeated".into());
            }
            // A newly recorded selection is a binding acknowledgement too, so it moves the revision.
            let changed = w.binding != bound || selection.is_some();
            *launched_selection = selection;
            w.binding = bound;
            if changed {
                w.revision = w
                    .revision
                    .checked_add(1)
                    .ok_or("harness workflow revision exhausted")?;
            }
            Ok(true)
        });
        crate::flow::acknowledge(ack, result)
    }

    pub(super) fn harness_activity(&mut self, run: &str, activity: Activity) -> Result<()> {
        self.native_change(run, move |task, launch, _| {
            let Launch::Harness {
                activity: events, ..
            } = launch
            else {
                return Err("harness activity has no launch".into());
            };
            if !activity.valid() {
                return Err("invalid harness activity".into());
            }
            if let Some(call) = &activity.call {
                task.output
                    .observe_tool(metldr_conversation::ToolId::new(call.id.clone())?)?;
            }
            if events.len() == metldr_conversation::MAX_REPORTS {
                events.remove(0);
            }
            events.push(activity);
            Ok(true)
        })?;
        Ok(())
    }
}
