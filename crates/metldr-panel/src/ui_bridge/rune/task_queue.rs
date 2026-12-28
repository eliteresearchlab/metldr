use super::*;
use crate::composer::Destination;
use crate::flow::FlowClient;
use crate::model::{
    AgentKind, AgentProfile, BrowserActionPhase, CodexProfileView, CorrectionState, PageView,
    PiProfileView, PlanState, RunId, RunRoute, RunStatus, RunView, SourceId, SourceStatus,
};
use crate::ui_bridge::connection::UiConnectionSnapshot;
use std::cell::Cell;
use std::rc::{Rc, Weak};

#[derive(Clone)]
pub(super) struct TaskFence {
    core: Weak<Core>,
    flow: FlowClient,
    run: RunId,
    source: SourceId,
    tab: i32,
    document: String,
    url: String,
    route: RunRoute,
    destination: Option<Destination>,
    selection: String,
    mode: Mode,
    task_tab: bool,
    pi_profile: Option<PiProfileView>,
    codex_profile: Option<CodexProfileView>,
    opencode_profile: Option<CodexProfileView>,
    claude_profile: Option<AgentProfile>,
}

impl TaskFence {
    pub(super) fn selection(&self) -> &str {
        &self.selection
    }

    fn source_matches(&self, view: &PageView) -> bool {
        source_matches(view, &self.source, self.tab, &self.document, &self.url)
    }

    fn profiles_match(&self, view: &PageView) -> bool {
        view.pi_profile == self.pi_profile
            && view.codex_profile == self.codex_profile
            && view.opencode_profile == self.opencode_profile
            && claude_profile(view) == self.claude_profile
    }

    fn destination_matches(&self, destination: &Destination) -> bool {
        destination_matches(&self.route, self.destination.as_ref(), destination)
    }

    fn run_matches(&self, view: &PageView, run: &RunView) -> bool {
        run.status == RunStatus::Complete
            && run.route == self.route
            && view.active_run().is_none()
            && !pending_correction_run(run)
    }

    /// Rechecks the refreshed view immediately before the fresh run is dispatched.
    pub(super) fn matches_refreshed(&self, view: &PageView, flow: &FlowClient, destination: &Destination) -> bool {
        view.source_epoch == flow.source_epoch()
            && flow.same_connection(&self.flow)
            && self.source_matches(view)
            && self.profiles_match(view)
            && !pending_approval(view)
            && view.runs.iter().find(|run| run.id == self.run).is_some_and(|run| self.run_matches(view, run))
            && self.destination_matches(destination)
    }
}
pub(super) struct Delivery {
    pub(super) request: String,
    pub(super) core: Weak<Core>,
    pub(super) cancelled: Rc<Cell<bool>>,
}

fn source_matches(view: &PageView, source: &SourceId, tab: i32, document: &str, url: &str) -> bool {
    matches!(view.source_status, SourceStatus::Current | SourceStatus::Changed)
        && view.source.as_ref().is_some_and(|current| {
            &current.id == source
                && current.tab == tab
                && current.document == document
                && current.url == url
        })
}

fn destination_matches(route: &RunRoute, expected: Option<&Destination>, destination: &Destination) -> bool {
    match route {
        RunRoute::Harness { harness, workflow, .. } => {
            let (agent, resolved) = match destination {
                Destination::Continue { workflow, .. } => ("pi", workflow),
                Destination::ContinueCodex { workflow, .. } => ("codex", workflow),
                Destination::ContinueOpenCode { workflow, .. } => ("opencode", workflow),
                Destination::ContinueClaude { workflow, .. } => ("claude", workflow),
                _ => return false,
            };
            agent == harness.as_str() && resolved == workflow
        }
        _ => expected == Some(destination),
    }
}

fn claude_profile(view: &PageView) -> Option<AgentProfile> {
    view.agent_settings.agents.iter()
        .find(|row| row.agent == AgentKind::Claude)
        .and_then(|row| row.profile.clone())
}

fn connected(core: &Core) -> bool {
    let snapshot = UiConnectionSnapshot::read(core);
    snapshot.connected() && !snapshot.reconnecting() && !snapshot.stale() && !snapshot.uncertain()
}

fn page_blocked(core: &Core, view: &PageView) -> bool {
    core.page.invalidated.get()
        || core.page.recovery.borrow().active()
        || core.page.settings.borrow().blocked()
        || view.provider_settings.busy
        || view.provider_settings.pending.is_some()
        || view.agent_settings.busy
}

fn candidate<T>(state: &State, read: impl FnOnce(&Rc<Core>, &PageView, &RunView) -> T) -> Option<T> {
    let core = state.core()?;
    if core.ensure_current().is_err() || !connected(core) {
        return None;
    }
    let view = core.page.view.borrow();
    if page_blocked(core, &view) || core.page.navigating.get() {
        return None;
    }
    if !matches!(*core.owner.borrow(), Owner::Running { .. } | Owner::Observing(_)) {
        return None;
    }
    if view.selection != core.scope
        || !matches!(view.source_status, SourceStatus::Current | SourceStatus::Changed)
        || view.source.is_none()
    {
        return None;
    }
    let run_id = view.active_run()?;
    let run = view.runs.iter().find(|run| &run.id == run_id && run.status == RunStatus::Running)?;
    Some(read(core, &view, run))
}

pub(super) fn can_wait(state: &State) -> bool {
    candidate(state, |_, _, _| ()).is_some()
}

pub(super) fn fence(state: &State) -> Option<Rc<TaskFence>> {
    candidate(state, |core, view, run| {
        let source = view.source.as_ref()?;
        let destination = if matches!(&run.route, RunRoute::Harness { .. }) {
            None
        } else {
            Some(crate::composer::resolve(view, &state.selection).ok()?)
        };
        Some(TaskFence {
            core: Rc::downgrade(core),
            flow: core.flow(),
            run: run.id.clone(),
            source: source.id.clone(),
            tab: source.tab,
            document: source.document.clone(),
            url: source.url.clone(),
            route: run.route.clone(),
            destination,
            selection: state.selection.clone(),
            mode: state.mode,
            task_tab: state.task_tab.enabled,
            pi_profile: view.pi_profile.clone(),
            codex_profile: view.codex_profile.clone(),
            opencode_profile: view.opencode_profile.clone(),
            claude_profile: claude_profile(view),
        })
    })?
    .map(Rc::new)
}

fn pending_approval(view: &PageView) -> bool {
    !view.native_permissions.is_empty()
        || view.browser_actions.iter().any(|action| action.phase == BrowserActionPhase::Pending)
        || view.task_plan.as_ref().is_some_and(|plan| plan.state == PlanState::Proposed)
        || view.pi_ui.as_ref().is_some_and(|ui| !ui.pending.is_empty())
        || view.codex_input.as_ref().is_some_and(|ui| !ui.pending.is_empty())
}

fn pending_correction_run(run: &RunView) -> bool {
    run.corrections.entries.iter().any(|receipt| {
        matches!(
            &receipt.state,
            CorrectionState::Pending | CorrectionState::Dispatching | CorrectionState::Uncertain { .. }
        )
    })
}

fn pending_correction(state: &State, core: &Core, run: &RunView) -> bool {
    state.corrections.pending() || core.correction_operation.borrow().blocked() || pending_correction_run(run)
}

fn same_context(state: &State, core: &Core, view: &PageView, fence: &TaskFence) -> bool {
    if core.ensure_current().is_err() || !core.flow().same_connection(&fence.flow) || !connected(core) {
        return false;
    }
    if page_blocked(core, view) || core.page.navigating.get() {
        return false;
    }
    if matches!(*core.owner.borrow(), Owner::Uncertain | Owner::Retired | Owner::Navigating(_)) {
        return false;
    }
    if view.selection != core.scope {
        return false;
    }
    if state.selection != fence.selection
        || state.mode != fence.mode
        || state.task_tab.enabled != fence.task_tab
    {
        return false;
    }
    fence.source_matches(view) && fence.profiles_match(view)
}

fn delivery_ready(state: &State, core: &Core, view: &PageView, run: &RunView, fence: &TaskFence) -> bool {
    if !state.can_send()
        || !fence.source_matches(view)
        || !fence.profiles_match(view)
        || !fence.run_matches(view, run)
        || pending_approval(view)
        || pending_correction(state, core, run)
    {
        return false;
    }
    crate::composer::resolve(view, &state.selection)
        .ok()
        .is_some_and(|destination| fence.destination_matches(&destination))
}

enum Step {
    Keep,
    Cancel,
    Deliver,
}

fn step(state: &State, fence: &TaskFence) -> Step {
    let Some(core) = state.core() else { return Step::Cancel };
    if !fence.core.upgrade().is_some_and(|owner| Rc::ptr_eq(&owner, core)) {
        return Step::Cancel;
    }
    let view = core.page.view.borrow();
    if !same_context(state, core, &view, fence) {
        return Step::Cancel;
    }
    let Some(run) = view.runs.iter().find(|run| run.id == fence.run) else { return Step::Cancel };
    match run.status {
        RunStatus::Running => {
            if view.active_run() != Some(&fence.run) {
                return Step::Cancel;
            }
            Step::Keep
        }
        RunStatus::StopRequested | RunStatus::Cancelled | RunStatus::Failed | RunStatus::Interrupted => Step::Cancel,
        RunStatus::Complete => {
            if view.active_run().is_some() {
                return Step::Cancel;
            }
            match &*core.owner.borrow() {
                Owner::Idle => {}
                Owner::Running { native, .. } if native == &fence.run => return Step::Keep,
                Owner::Observing(native) if native == &fence.run => return Step::Keep,
                _ => return Step::Cancel,
            }
            if state.dictation.active() {
                return Step::Keep;
            }
            if state.updates.as_ref().is_none_or(|updates| updates.presentation.borrow().error.is_some())
                || !delivery_ready(state, core, &view, run, fence)
            {
                return Step::Cancel;
            }
            Step::Deliver
        }
    }
}

fn deliver(state: &mut State, fence: &TaskFence) {
    let submitted = match &state.next {
        Some(queued) => queued.submitted(&state.draft.text),
        None => return,
    };
    let Some(core) = state.core().cloned() else {
        state.cancel_next();
        return;
    };
    let Some(submitted) = submitted else {
        state.cancel_next();
        return;
    };
    if let Some(updates) = &state.updates {
        updates.presentation.borrow_mut().accepted_queue = None;
    }
    match state.start_task_delivery(fence, submitted) {
        Ok((request, cancelled)) => {
            state.task_delivery = Some(Delivery { request, core: Rc::downgrade(&core), cancelled });
        }
        Err(_) => state.cancel_next(),
    }
}

fn poll_delivery(state: &mut State) -> bool {
    let Some(delivery) = state.task_delivery.as_ref() else { return false };
    let request = delivery.request.clone();
    let current = delivery.core.upgrade().is_some_and(|owner| {
        state.core().is_some_and(|core| Rc::ptr_eq(&owner, core))
    });
    let accepted = state.updates.as_ref()
        .and_then(|updates| updates.presentation.borrow_mut().accepted_queue.take());
    if let Some(accepted) = accepted
        && accepted == request
        && current
    {
        state.task_delivery = None;
        if let Some(queued) = state.next.take()
            && matches!(&queued.fence, NextFence::Task(_))
            && queued.matches(&state.draft.text)
        {
            let confirmed = queued.confirmed().to_owned();
            state.settle_sent(&confirmed, true);
        }
        return true;
    }
    let error = state.updates.as_ref().is_some_and(|updates| updates.presentation.borrow().error.is_some());
    if !current || error || !state.running() {
        state.cancel_next();
        return true;
    }
    false
}

pub(super) fn upkeep(state: &mut State) -> bool {
    let mut changed = poll_delivery(state);
    if state.task_delivery.is_some() {
        return changed;
    }
    let fence = match &state.next {
        Some(queued) => match &queued.fence {
            NextFence::Task(fence) => Rc::clone(fence),
            NextFence::Gateway(_) => return changed,
        },
        None => return changed,
    };
    match step(state, fence.as_ref()) {
        Step::Keep => {}
        Step::Cancel => {
            state.cancel_next();
            changed = true;
        }
        Step::Deliver => {
            deliver(state, fence.as_ref());
            changed = true;
        }
    }
    changed
}

pub(super) fn poll(state: &mut State) {
    let _ = upkeep(state);
}

#[cfg(test)]
mod checks {
    use super::*;
    use serde_json::json;

    const PAGE: &str = r#"{"approval_mode":"ask","sequence":2,"store":"0123456789abcdef0123456789abcdef","selection":{"store":"0123456789abcdef0123456789abcdef","conversation":"0123456789abcdef0123456789abcdef:100","epoch":"1"},"source":{"id":"0123456789abcdef0123456789abcdef:1","tab":4,"document":"doc-1","url":"http://127.0.0.1/article","title":"Page","text":"Text"},"runs":[],"native_correction":null,"pi_profile":null,"pi_sessions":[],"browser_route":null}"#;

    fn run_id(n: u32) -> RunId {
        serde_json::from_value(json!(format!("0123456789abcdef0123456789abcdef:{n}"))).unwrap()
    }

    #[test]
    fn source_match_needs_current_or_changed_and_the_exact_document() {
        let mut view = PageView::decode(PAGE.as_bytes()).unwrap();
        let source = view.source.as_ref().unwrap().id.clone();
        for status in [SourceStatus::Current, SourceStatus::Changed] {
            view.source_status = status;
            assert!(source_matches(&view, &source, 4, "doc-1", "http://127.0.0.1/article"));
        }
        for status in [SourceStatus::Checking, SourceStatus::Saved] {
            view.source_status = status;
            assert!(!source_matches(&view, &source, 4, "doc-1", "http://127.0.0.1/article"));
        }
        view.source_status = SourceStatus::Current;
        assert!(!source_matches(&view, &source, 5, "doc-1", "http://127.0.0.1/article"));
        assert!(!source_matches(&view, &source, 4, "doc-2", "http://127.0.0.1/article"));
        assert!(!source_matches(&view, &source, 4, "doc-1", "http://127.0.0.1/other"));
    }

    #[test]
    fn harness_destination_keeps_the_same_agent_and_workflow() {
        let workflow = run_id(1);
        let route = RunRoute::Harness {
            harness: "codex".into(),
            workflow: workflow.clone(),
            model: None,
            mode: None,
            provider: None,
        };
        let destination = Destination::ContinueCodex { workflow: workflow.clone(), revision: 3 };
        assert!(destination_matches(&route, None, &destination));
        assert!(!destination_matches(&route, None, &Destination::Continue { workflow, revision: 3 }));
        assert!(!destination_matches(
            &route,
            None,
            &Destination::ContinueCodex { workflow: run_id(2), revision: 3 }
        ));
        assert!(!destination_matches(&route, None, &Destination::Codex));
        assert!(destination_matches(&RunRoute::Fixture, Some(&Destination::Pi), &Destination::Pi));
        assert!(!destination_matches(&RunRoute::Fixture, Some(&Destination::Pi), &Destination::Codex));
    }
}
