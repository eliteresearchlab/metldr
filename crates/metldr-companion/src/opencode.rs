//! The OpenCode adapter on the generic harness path (B1.12): it runs the installed CLI over
//! ACP with the per-run MetLDR browser MCP server, turns its permission requests into native
//! permission cards, and binds the session with the model and mode it opened with.

use crate::{
    Result,
    agent::{self, Outcome},
    browser_io::{Client, Notice},
    browser_mcp::Server,
    browser_worker::{BROWSER_POLICY, Tools},
    flow::Event,
    harness_model::{Job, Selection},
};
use metldr_opencode_session::{McpServer, OpenCodeSession, Session, SessionId};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

mod stream;

/// Checks a saved OpenCode session id.
pub(crate) fn valid_session(session: &str) -> Result<()> {
    SessionId::saved(session).map(|_| ())
}

/// The model and mode among OpenCode's config options: each exactly once, with a current value.
fn selection(options: &[Value]) -> Result<Selection> {
    let (mut model, mut mode) = (None, None);
    if options.len() > 64 {
        return Err("too many OpenCode config options".into());
    }
    for option in options {
        let slot = match option["id"].as_str() {
            Some("model") => &mut model,
            Some("mode") => &mut mode,
            _ => continue,
        };
        let value = option["currentValue"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
            .ok_or("OpenCode config option has invalid current value")?;
        if slot.replace(value.to_owned()).is_some() {
            return Err("duplicate OpenCode model or mode option".into());
        }
    }
    let selection = Selection {
        model: model.ok_or("OpenCode model option missing")?,
        mode: Some(mode.ok_or("OpenCode mode option missing")?),
        provider: None,
    };
    selection.validate()?;
    Ok(selection)
}

pub(crate) fn execute(
    job: Job,
    stop: Arc<AtomicBool>,
    tx: mpsc::SyncSender<Event>,
    events: tokio::sync::mpsc::Receiver<Notice>,
    _corrections: Option<crate::native_correction::Receiver>,
) {
    let result = (|| -> Result<(Outcome, bool)> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok(runtime.block_on(execute_inner(&job, stop, &tx, events)))
    })();
    let (result, released) =
        result.unwrap_or_else(|error| (Outcome::Failed(error.to_string()), true));
    let _ = tx.send(Event::HarnessSettled {
        run: job.run,
        result,
        released,
    });
}

async fn execute_inner(
    job: &Job,
    stop: Arc<AtomicBool>,
    tx: &mpsc::SyncSender<Event>,
    events: tokio::sync::mpsc::Receiver<Notice>,
) -> (Outcome, bool) {
    if stop.load(Ordering::Acquire) {
        return (Outcome::Cancelled, true);
    }
    let server = match Server::bind(&job.run).await {
        Ok(server) => server,
        Err(error) => return (Outcome::Failed(error.to_string()), true),
    };
    let (address, token) = server.endpoint();
    let declarations = [McpServer::Http {
        name: "metldr".into(),
        url: format!("http://{address}/mcp"),
        headers: vec![("Authorization".into(), format!("Bearer {token}"))],
    }];
    let done = Arc::new(AtomicBool::new(false));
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
    let native = async {
        let result = native(job, &declarations, &stop, &failed, tx).await;
        done.store(true, Ordering::Release);
        result
    };
    let browser = async {
        let (result, released) = server
            .serve(tools, stop.clone(), done.clone(), failed.clone())
            .await;
        if result.is_err() || (!done.load(Ordering::Acquire) && !stop.load(Ordering::Acquire)) {
            failed.store(true, Ordering::Release);
        }
        (result, released)
    };
    let (native, (browser, browser_released)) = tokio::join!(native, browser);
    let released = browser_released && native.as_ref().is_ok_and(|(_, released)| *released);
    let outcome = match (native, browser) {
        (Ok((outcome, _)), Ok(())) => outcome,
        (Err(error), Ok(())) => Outcome::Failed(error.to_string()),
        (_, Err(error)) => Outcome::Failed(format!("OpenCode browser task failed: {error}")),
    };
    (outcome, released)
}

async fn native(
    job: &Job,
    servers: &[McpServer],
    stop: &AtomicBool,
    failed: &AtomicBool,
    tx: &mpsc::SyncSender<Event>,
) -> Result<(Outcome, bool)> {
    let session = match job.binding.resume("opencode")? {
        Some(id) => Session::Resume(SessionId::saved(&id)?),
        None => Session::New,
    };
    let mut session = OpenCodeSession::open(
        &job.profile.executable,
        &job.profile.workspace,
        session,
        servers,
    )
    .await?;
    let result=async {
        if failed.load(Ordering::Acquire) { return Err("OpenCode browser service ended before its prompt".into()); }
        let selection = selection(session.config_options())?;
        let (ack,receipt)=mpsc::sync_channel(1);
        tx.try_send(Event::HarnessBound {run:job.run.clone(),workflow:job.workflow.clone(),session:session.id().as_str().into(),native:None,selection:Some(selection.clone()),sticky:true,ack})
            .map_err(|_|"OpenCode binding owner is unavailable")?;
        let bound_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let ready = loop {
            match receipt.try_recv() {
                Ok(ready) => break ready?,
                Err(mpsc::TryRecvError::Disconnected) => return Err("OpenCode binding owner ended".into()),
                Err(mpsc::TryRecvError::Empty) => (),
            }
            if stop.load(Ordering::Acquire) { return Ok(Outcome::Cancelled); }
            if failed.load(Ordering::Acquire) || tokio::time::Instant::now() >= bound_deadline {
                return Err("OpenCode binding was not confirmed".into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        if !ready || stop.load(Ordering::Acquire) { return Ok(Outcome::Cancelled); }
        let message=format!("{}\n\n{BROWSER_POLICY}\nmetldr browser tools are available through tools.metldr in your normal execute tool. Native tool permissions and metldr browser approvals are separate decisions.",agent::message(&job.text,&job.source)?);
        session.prompt(&message).await?;
        stream::run(job,&mut session,&selection,stop,failed,tx).await
    }.await;
    if result.is_err() {
        let _ = session.cancel().await;
    }
    let exit = session.close().await?;
    if exit.code != Some(0) || exit.forced || !exit.drained {
        return Err("OpenCode shutdown was not confirmed with drained output".into());
    }
    Ok((
        result.unwrap_or_else(|error: Box<dyn std::error::Error + Send + Sync>| {
            Outcome::Failed(error.to_string())
        }),
        true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selection_reads_one_current_model_and_mode() {
        let options = [
            json!({"id":"model","currentValue":"vendor/model"}),
            json!({"id":"mode","currentValue":"build"}),
            json!({"id":"temperature"}),
        ];
        assert_eq!(
            selection(&options).unwrap(),
            Selection { model: "vendor/model".into(), mode: Some("build".into()), provider: None }
        );
        let duplicate = [options[0].clone(), options[0].clone(), options[1].clone()];
        assert!(selection(&duplicate).is_err());
    }
}
