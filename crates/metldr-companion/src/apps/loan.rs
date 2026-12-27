//! One tab lent to one desktop app: a browser run whose calls come from the app.

use super::{Loan, Receipt, label};
use crate::{
    Result,
    agent::Outcome,
    agent_model::{Launch, digest},
    browser_io::{Client, Slot},
    browser_mcp::Session,
    browser_worker::Tools,
    flow::{Operation, Owner},
};
use serde_json::json;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

/// A loan ends after this long without a call.
const IDLE: Duration = Duration::from_secs(300);

impl Owner {
    pub(crate) fn app_lend(
        &mut self,
        id: &str,
        scope: &crate::history::Selection,
        app: &str,
        source_id: &str,
    ) -> Result<()> {
        let apps = &self.agent_runtime.apps;
        let allowed = apps.root.as_ref().is_some_and(|root| {
            matches!(Receipt::load(root, app), Ok(Some(receipt))
                if receipt.allowed && !receipt.key.is_empty() && receipt.profile == apps.profile)
        });
        if !allowed {
            return Err("this app is not allowed to use metldr".into());
        }
        let source = self.state.view.source.as_ref().filter(|source| source.id == source_id);
        if source.is_some_and(|source| crate::model::protected_page(&source.page.url)) {
            return Err("this page cannot be lent".into());
        }
        let name = label(app);
        let digest = digest(&json!({"operation":"app_lend","app":app,"source":source_id}))?;
        let launch = Launch::App { input_digest: digest.clone(), app: app.to_owned() };
        let text = format!("Lend this tab to {name}");
        let Some((run, source)) = self.admit_browser(id, scope, source_id, &text, &digest, launch)? else {
            return Ok(());
        };
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let client = Client { run: run.clone(), tx: self.tx.clone() };
        let (slot, events) = Slot::new(source.page.tab);
        let (calls, door) = mpsc::channel(8);
        let busy = Arc::new(());
        let lease = busy.clone();
        let worker = self.spawn_provider(&run, move |run, _, _| {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            runtime.block_on(async {
                let tools = Tools::new(client, (&source.page).into(), events, worker_stop.clone());
                let failed = Arc::new(AtomicBool::new(false));
                let end = ended(&worker_stop, &failed, &lease);
                match Session::lent(run, door).run(name, tools, &worker_stop, &failed, end).await.0 {
                    Outcome::Complete => Ok(()),
                    Outcome::Failed(error) => Err(error.into()),
                    _ => Err("stopped".into()),
                }
            })
        });
        let operation = Operation { stop, worker, correction: None, browser_io: Some(Box::new(slot)) };
        self.operations.insert(run.clone(), operation);
        let apps = &mut self.agent_runtime.apps;
        apps.asks.remove(app);
        apps.loan = Some(Loan { app: app.to_owned(), run: run.clone(), calls, busy });
        self.emit(self.started_reply(id, scope, &run)?)
    }
}

/// Waits for Stop, a failed step or a quiet spell. The owner and this wait each hold `busy`;
/// every further holder is a call that still runs.
async fn ended(stop: &AtomicBool, failed: &AtomicBool, busy: &Arc<()>) -> Result<Outcome> {
    let mut quiet = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if stop.load(Ordering::Acquire) {
            return Ok(Outcome::Cancelled);
        }
        if Arc::strong_count(busy) > 2 {
            quiet = Instant::now();
        }
        if failed.load(Ordering::Acquire) || quiet.elapsed() > IDLE {
            return Ok(Outcome::Complete);
        }
    }
}
