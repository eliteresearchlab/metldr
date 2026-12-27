use super::Outcome;
use crate::{
    Result,
    browser_io::{Client, Notice},
    browser_mcp::Server,
    browser_worker::Tools,
    flow::Event,
    harness_model::Job,
    native_correction::Receiver,
};
use metldr_pi_session::McpServer;
use sha2::{Digest, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

pub(super) fn name(run: &str) -> String {
    // Pi shortens names over 64 bytes, including mcp__<server>__. Keep the
    // full tool suffix and leave the persistent store id out of the prompt.
    format!("metldr_{:.24x}", Sha256::digest(run))
}

pub(crate) fn execute(
    job: Job,
    stop: Arc<AtomicBool>,
    tx: mpsc::SyncSender<Event>,
    events: tokio::sync::mpsc::Receiver<Notice>,
    corrections: Option<Receiver>,
) -> Result<(Outcome, bool)> {
    let corrections = corrections.ok_or("Pi turn has no correction channel")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    Ok(runtime.block_on(execute_inner(job, stop, &tx, events, corrections)))
}

async fn execute_inner(
    job: Job,
    stop: Arc<AtomicBool>,
    tx: &mpsc::SyncSender<Event>,
    events: tokio::sync::mpsc::Receiver<Notice>,
    corrections: Receiver,
) -> (Outcome, bool) {
    if stop.load(Ordering::Acquire) {
        return (Outcome::Cancelled, true);
    }
    let server = match Server::bind(&job.run).await {
        Ok(server) => server,
        Err(error) => return (Outcome::Failed(error.to_string()), true),
    };
    let (address, token) = server.endpoint();
    let ready = server.ready();
    let registration =
        McpServer::http(name(&job.run), address, token, job.directory.join("pi-browser"));
    let registration = match registration {
        Ok(registration) => registration,
        Err(error) => return (Outcome::Failed(error.to_string()), true),
    };
    let failed = Arc::new(AtomicBool::new(false));
    let tools = Tools::new(
        Client {
            run: job.run.clone(),
            tx: tx.clone(),
        },
        job.target.clone(),
        events,
        stop.clone(),
    );
    let worker_stop = stop.clone();
    let worker_failed = failed.clone();
    let worker_tx = tx.clone();
    let worker = tokio::task::spawn_blocking(move || {
        let mut corrections = corrections;
        let result = super::native(
            &job,
            &worker_stop,
            &worker_failed,
            &ready,
            &mut corrections,
            registration,
            &worker_tx,
        );
        let close = corrections.close();
        let outcome = result?;
        close?;
        Ok(outcome)
    });
    server.run("Pi", tools, &stop, &failed, async { worker.await? }).await
}
