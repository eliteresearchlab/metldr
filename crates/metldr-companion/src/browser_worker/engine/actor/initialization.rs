use super::*;
use std::sync::atomic::AtomicUsize;

/// Page setup commands before `Runtime.runIfWaitingForDebugger`.
const PAGE_SETUP: usize = 9;
const AUTO_ATTACH: usize = 6;

impl Actor {
    pub(super) fn initialize(&mut self, session: Option<String>, page: bool) -> Result<()> {
        let deadline = if self.ready.is_some() {
            self.init_deadline
        } else {
            Instant::now() + TIMEOUT
        };
        if !page {
            return self.initialize_step(Initialization {
                session,
                page,
                step: 0,
                deadline,
                remaining: None,
            });
        }
        // Chrome may announce a child before the parent's frame tree reply arrives. Chain
        // auto-attach to that reply so we can verify the parent before accepting the child.
        let remaining = Arc::new(AtomicUsize::new(PAGE_SETUP - 1));
        for step in 0..PAGE_SETUP {
            if step == AUTO_ATTACH {
                continue;
            }
            self.initialize_step(Initialization {
                session: session.clone(),
                page,
                step,
                deadline,
                remaining: Some(remaining.clone()),
            })?;
        }
        Ok(())
    }
    pub(super) fn initialize_step(&mut self, init: Initialization) -> Result<()> {
        let command = if !init.page {
            (init.step == 0).then(|| ("Runtime.runIfWaitingForDebugger", json!({})))
        } else {
            match init.step {
                0 => Some(("Page.enable", json!({}))),
                1 => Some(("Page.getFrameTree", json!({}))),
                2 => Some(("Runtime.enable", json!({}))),
                3 => Some(("Page.setLifecycleEventsEnabled", json!({"enabled":true}))),
                4 => Some(("Network.enable", json!({}))),
                5 => Some(("Network.setCacheDisabled", json!({"cacheDisabled":false}))),
                AUTO_ATTACH => Some((
                    "Target.setAutoAttach",
                    json!({"autoAttach":true,"flatten":true,"waitForDebuggerOnStart":false}),
                )),
                7 => Some(("Performance.enable", json!({}))),
                8 => Some(("Log.enable", json!({}))),
                PAGE_SETUP => {
                    // Every setup command, including Runtime.enable and Log.enable, has answered,
                    // so the replay of earlier output is over.
                    self.page_logs.arm_session(init.session.as_deref());
                    Some(("Runtime.runIfWaitingForDebugger", json!({})))
                }
                _ => None,
            }
        };
        if let Some((method, params)) = command {
            self.queue(method, init.session.clone(), params, Work::Init(init), None)
        } else {
            self.contexts.ready(init.session.as_deref())?;
            Ok(())
        }
    }
    /// Advances setup after one reply: the last pipelined page reply releases the final step.
    pub(super) fn initialized(&mut self, mut init: Initialization) -> Result<()> {
        if init.page && init.step == 1 {
            init.step = AUTO_ATTACH;
            return self.initialize_step(init);
        }
        if let Some(remaining) = init.remaining.take() {
            if remaining.fetch_sub(1, Ordering::AcqRel) != 1 {
                return Ok(());
            }
            init.step = PAGE_SETUP;
            return self.initialize_step(init);
        }
        init.step += 1;
        self.initialize_step(init)
    }
}
