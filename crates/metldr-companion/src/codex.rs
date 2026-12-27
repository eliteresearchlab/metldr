//! The Codex adapter on the generic harness path (B1.12): it runs the installed CLI's app server
//! with MetLDR's browser tools, forwards steering corrections and native approvals and input
//! forms, and binds the thread with the provider and model it opened with.

use crate::native_correction::Receiver;
use crate::{
    Result,
    agent::{self, Outcome},
    browser_io::{Client, Notice},
    browser_worker::{BROWSER_POLICY, Tools, decode_call, definitions},
    flow::Event,
    harness_model::{Job, Selection},
};
use metldr_codex_session::{CodexSession, Thread, ThreadId, ToolSpec};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

mod approval;
mod input;
mod review;
mod stream;

/// Checks a saved Codex thread id.
pub(crate) fn valid_session(thread: &str) -> Result<()> {
    ThreadId::saved(thread).map(|_| ())
}

pub(crate) fn execute(
    job: Job,
    stop: Arc<AtomicBool>,
    tx: mpsc::SyncSender<Event>,
    events: tokio::sync::mpsc::Receiver<Notice>,
    corrections: Option<Receiver>,
) -> Result<(Outcome, bool)> {
    let mut corrections = corrections.ok_or("Codex turn has no correction channel")?;
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })
        .map(|runtime| runtime.block_on(execute_inner(&job, &stop, &tx, events, &mut corrections)));
    let close = corrections.close();
    let outcome = result?;
    close?;
    Ok(outcome)
}

async fn execute_inner(
    job: &Job,
    stop: &Arc<AtomicBool>,
    tx: &mpsc::SyncSender<Event>,
    events: tokio::sync::mpsc::Receiver<Notice>,
    corrections: &mut Receiver,
) -> (Outcome, bool) {
    if stop.load(Ordering::Acquire) {
        return (Outcome::Cancelled, true);
    }
    let thread = match job.binding.resume("codex").and_then(|id| id.map(ThreadId::saved).transpose()) {
        Ok(Some(id)) => Thread::Resume(id),
        Ok(None) => Thread::New {
            tools: definitions()
                .into_iter()
                .map(|definition| ToolSpec {
                    name: definition.name.into(),
                    description: definition.description.into(),
                    input_schema: definition.input_schema,
                })
                .collect(),
        },
        Err(error) => return (Outcome::Failed(error.to_string()), false),
    };
    let mut session =
        match CodexSession::open(&job.profile.executable, &job.profile.workspace, thread).await {
            Ok(session) => session,
            Err(error) => return (Outcome::Failed(error.to_string()), false),
        };
    let mut tools = Tools::new(
        Client {
            run: job.run.clone(),
            tx: tx.clone(),
        },
        job.target.clone(),
        events,
        stop.clone(),
    );
    let result = stream::run(job, &mut session, &mut tools, stop, tx, corrections).await;
    let browser_closed = tools.close().await;
    match (browser_closed, session.close().await) {
        (Ok(()), Ok(exit)) if exit.code == Some(0) && !exit.forced && exit.drained => (
            result.unwrap_or_else(|error| Outcome::Failed(error.to_string())),
            true,
        ),
        (Err(_), _) => (
            Outcome::Failed("Browser release was not confirmed after the Codex turn".into()),
            false,
        ),
        (Ok(()), Ok(exit)) => (
            Outcome::Failed(format!(
                "Codex shutdown was not confirmed: exit {:?}, forced {}, drained {}",
                exit.code, exit.forced, exit.drained
            )),
            false,
        ),
        (Ok(()), Err(_)) => (
            Outcome::Failed("Codex process shutdown failed".into()),
            false,
        ),
    }
}
