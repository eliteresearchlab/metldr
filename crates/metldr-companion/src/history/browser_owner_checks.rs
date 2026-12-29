use super::{History, fixture::Directory};
use crate::{
    agent::Outcome as AgentOutcome,
    agent_model::{Launch, digest},
    browser_action::{Action, Binding, Intent, Outcome, Phase, Proposal},
    browser_owner::Event,
    harness_model::{self, Workflow},
    flow::{Operation, Owner},
    model::{Command, Page, Request, Run, Source, Status},
    store::Disk,
    transport::Transport,
};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool, mpsc},
};

fn make_owner_without_plan(directory: &Directory) -> crate::Result<(Owner, String)> {
    let (disk, mut state) = Disk::open(directory.0.clone())?;
    let source_id = state.id()?;
    let run = state.id()?;
    let workflow_id = state.id()?;
    let source = Source {
        id: source_id.clone(),
        page: Page {
            tab: 17,
            document: "document-1".into(),
            url: "http://127.0.0.1:4567/article".into(),
            title: "Owned page".into(),
            text: "Saved source text".into(),
        },
    };
    state.view.source = Some(source.clone());
    state.view.runs.push(Run {
        id: run.clone(),
        source: source_id,
        kind: "agent".into(),
        question: Some("browser lifecycle acceptance".into()),
        status: Status::Running,
        output: Default::default(),
        error: None,
        corrections: Vec::new(),
        ledger: None,
    });
    let profile = harness_model::Profile {
        executable: PathBuf::from("/usr/bin/true"),
        workspace: directory.0.join("workspace"),
        session_dir: None,
        selection: None,
        offline: false,
    };
    let workflow = Workflow {
        harness: "codex".into(),
        fingerprint: digest(&profile)?,
        profile,
        source,
        revision: 1,
        last_run: run.clone(),
        binding: harness_model::Binding::Bound {
            session: "thread-fixture-1".into(),
            native: Some("codex-session-fixture".into()),
            selection: None,
        },
    };
    state.harness_workflows.insert(workflow_id.clone(), workflow);
    state.launches.insert(
        run.clone(),
        Launch::Harness {
            input_digest: "a".repeat(64),
            harness: "codex".into(),
            workflow: workflow_id,
            selection: None,
            activity: vec![],
        },
    );
    disk.save(&state)?;
    let original = fs::read(directory.0.join("snapshot.json"))?;
    let mut history =
        History::import_new(&directory.0.join("history.redb"), &original, disk.lease())?;
    let selection = history.selection()?;
    let state = history.edit(|edit| edit.project(&selection, Some(&run)))?;
    let (transport, _) = Transport::captured();
    let (tx, _) = mpsc::sync_channel(16);
    Ok((
        Owner {
            operations: BTreeMap::from([(
                run.clone(),
                Operation {
                    stop: Arc::new(AtomicBool::new(false)),
                    worker: std::thread::spawn(|| {}),
                    correction: None,
                    browser_io: None,
                },
            )]),
            ..Owner::new(transport, disk, state, history, tx)
        },
        run,
    ))
}

fn make_owner(directory: &Directory) -> crate::Result<(Owner, String)> {
    let (mut owner, run) = make_owner_without_plan(directory)?;
    approve_fixture_plan(&mut owner.record_history, &run)?;
    Ok((owner, run))
}

fn saved_binding(owner: &Owner) -> &harness_model::Binding {
    let workflows = &owner.state.harness_workflows;
    assert_eq!(workflows.len(), 1);
    &workflows.first_key_value().unwrap().1.binding
}

pub(crate) fn approve_fixture_plan(history: &mut History, run: &str) -> crate::Result<()> {
    history.edit(|edit| {
        let execution = edit.execution(run)?;
        let plan = edit.propose_plan(&execution, plan())?;
        edit.review_reply(&execution, plan.revision, true, "panel-fixture")
    })
}

fn proposal(run: &str, tool: &str, binding: &Binding, url: &str, intent: Intent) -> Proposal {
    Proposal {
        run: run.into(),
        tool_use_id: tool.into(),
        binding: binding.clone(),
        url: url.into(),
        intent,
    }
}

fn page_binding() -> Binding {
    Binding {
        tab: 17,
        document: "document-1".into(),
        target: "target-1".into(),
        frame: "frame-1".into(),
        session: "session-1".into(),
        unique_context: "context-1".into(),
        grant_revision: 1,
    }
}

fn field_proposal(run: &str, tool: &str) -> Proposal {
    proposal(run, tool, &page_binding(), "http://127.0.0.1:4567/article", field())
}

fn field() -> Intent {
    Intent::act(
        "fill",
        serde_json::json!({"ref":"e1","value":"new@example.invalid"}),
        &[("e1", "textbox", "Email")],
    )
}

fn acted() -> Outcome {
    Outcome::Acted {
        result: "{\"filled\":1}".into(),
    }
}

fn approve_dispatch_settle(
    owner: &mut Owner,
    proposal: Proposal,
    outcome: Outcome,
) -> crate::Result<Action> {
    let reply = propose_only(owner, proposal)?;
    let dispatched = approve_dispatch(owner, reply)?;
    let action = dispatched.id.clone();
    if let Intent::Navigate { destination } = &dispatched.proposal.intent {
        let (slot, _events) = crate::browser_io::Slot::new(dispatched.proposal.binding.tab);
        owner
            .operations
            .get_mut(&dispatched.proposal.run)
            .unwrap()
            .browser_io = Some(Box::new(slot));
        owner.browser_view.clear();
        let (ack, mut rpc_reply) = tokio::sync::oneshot::channel();
        owner.browser_io_call(crate::browser_io::Call {
            run: dispatched.proposal.run.clone(),
            operation: crate::browser_io::Operation::Navigate {
                action: dispatched.id.clone(),
                revision: dispatched.revision,
                binding: dispatched.proposal.binding.clone(),
                url: dispatched.proposal.url.clone(),
                destination: destination.clone(),
                params: serde_json::json!({"url":destination}),
            },
            ack,
        })?;
        assert!(matches!(
            rpc_reply.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        owner.browser_io_reply(
            &dispatched.proposal.run,
            1,
            crate::browser_io::WireReply::Ok {
                value: serde_json::json!({"loaderId":"loader-2"}),
            },
        );
        assert!(rpc_reply.try_recv()?.is_ok());
    }
    let (ack, reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Observed {
        action,
        revision: dispatched.revision,
        outcome,
        ack,
    })?;
    let settled = reply.blocking_recv()?.map_err(std::io::Error::other)?;
    Ok(settled)
}

fn saved_action(owner: &mut Owner, id: &str) -> crate::Result<Action> {
    let history = &mut owner.record_history;
    let selection = history.selection()?;
    history.edit(|edit| {
        edit.current_action_execution(&selection, id)
            .and_then(|execution| edit.browser_action(&execution, id))
    })
}

#[test]
fn actual_owner_browser_lifecycle_is_record_durable_and_fails_closed() -> crate::Result<()> {
    let directory = Directory::new("browser-owner")?;
    let (mut owner, run) = make_owner(&directory)?;
    let mut binding = page_binding();
    let initial_binding = binding.clone();
    let source_url = "http://127.0.0.1:4567/article";
    let requested_destination = "https://example.test/redirect";
    let destination = "https://other.test/catalog?q=two#details";
    for refused in [
        "chrome://settings/",
        "file:///tmp/owned",
        "https://user:secret@example.test/",
        "https://example.test:0/",
        "https:///report",
    ] {
        let (ack, reply) = tokio::sync::oneshot::channel();
        owner.browser_event(Event::Proposed {
            proposal: proposal(
                &run,
                "invalid-destination",
                &binding,
                source_url,
                Intent::Navigate {
                    destination: refused.into(),
                },
            ),
            ack,
            budget: None,
        })?;
        assert!(reply.blocking_recv()?.is_err(), "admitted {refused}");
        assert!(owner.browser_approval.is_none());
    }
    assert!(
        owner
            .record_history
            .edit(|edit| {
                let execution = edit.execution(&run)?;
                edit.browser_by_tool(&execution, &run, "invalid-destination")
            })?
            .is_none()
    );
    let mut navigation = proposal(
        &run,
        "tool-0",
        &binding,
        source_url,
        Intent::Navigate {
            destination: requested_destination.into(),
        },
    );
    navigation
        .validate()
        .expect("approved ordinary website destination must be admitted");
    let mut next_binding = binding.clone();
    next_binding.document = "document-2".into();
    next_binding.unique_context = "context-2".into();
    next_binding.grant_revision = 2;
    let nav = approve_dispatch_settle(
        &mut owner,
        navigation.clone(),
        Outcome::Navigated {
            binding: next_binding.clone(),
            url: destination.into(),
            loader: "loader-2".into(),
            evidence: Default::default(),
        },
    )?;
    assert!(matches!(
        &nav.state,
        Phase::Settled {
            outcome: Outcome::Navigated { .. }
        }
    ));
    binding = next_binding;
    for index in 1..17 {
        let (intent, outcome) = if index == 1 {
            (
                Intent::act(
                    "scroll",
                    serde_json::json!({"ref":"e2","deltaY":500}),
                    &[("e2", "region", "Results")],
                ),
                acted(),
            )
        } else {
            (field(), acted())
        };
        approve_dispatch_settle(
            &mut owner,
            proposal(
                &run,
                &format!("tool-{index}"),
                &binding,
                destination,
                intent,
            ),
            outcome,
        )?;
    }
    assert_eq!(owner.browser_view.len(), 16);
    assert!(!owner.browser_view.contains_key(&nav.id));
    let oldest = saved_action(&mut owner, &nav.id)?;
    assert_eq!(oldest, nav);
    let history_path = owner.disk.directory.join("history.redb");
    drop(owner.record_history);
    let mut history = History::open(&history_path, owner.disk.lease())?;
    let scope = history.selection()?;
    let (latest, target) = history.edit(|edit| {
        let task = edit
            .current_execution(&scope, &run)
            .and_then(|execution| edit.native_task(&execution, &run))?;
        let Launch::Harness { workflow, .. } = task.launch else {
            return Err("fixture launch changed".into());
        };
        edit.native_latest(&scope, &workflow)
    })?;
    assert_eq!(latest, run);
    assert_eq!(target.document, binding.document);
    assert_eq!(target.url, destination);
    owner.record_history = history;

    navigation.tool_use_id = "stale-grant".into();
    navigation.intent = field();
    let (ack, reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Proposed {
        proposal: navigation.clone(),
        ack,
        budget: None,
    })?;
    assert!(reply.blocking_recv()?.is_err());

    let pending = proposal(&run, "pending-stop", &binding, destination, field());
    let (ack, reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Proposed {
        proposal: pending,
        ack,
        budget: None,
    })?;
    let pending_id = owner.browser_approval.as_ref().unwrap().action.clone();
    owner.request(Request {
        v: crate::WIRE_VERSION,
        request: "stop-pending".into(),
        command: Command::Conversation {
            scope: crate::history_io::Scope::from(&crate::tests::owner_scope(&owner)),
            action: crate::model::ConversationAction::Stop { run: run.clone() },
        },
    })?;
    assert!(reply.blocking_recv()?.is_err());
    let prevented = saved_action(&mut owner, &pending_id)?;
    assert!(matches!(
        prevented.state,
        Phase::Settled {
            outcome: Outcome::Prevented { .. }
        }
    ));
    assert!(
        owner
            .operations
            .get(&run)
            .unwrap()
            .stop
            .load(std::sync::atomic::Ordering::Acquire)
    );
    let (ack, reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Proposed {
        proposal: {
            let mut retry = navigation.clone();
            retry.tool_use_id = "tool-0".into();
            retry.intent = Intent::Navigate {
                destination: requested_destination.into(),
            };
            retry
        },
        ack,
        budget: None,
    })?;
    assert_eq!(reply.blocking_recv()?.unwrap(), nav);
    assert!(owner.browser_approval.is_none());
    owner.agent_settled(&run, AgentOutcome::Cancelled, false, true)?;
    assert!(matches!(
        saved_binding(&owner),
        harness_model::Binding::Bound { .. }
    ));

    let second_dir = Directory::new("browser-owner")?;
    let (mut stopped, stopped_run) = make_owner(&second_dir)?;
    let pending = proposal(
        &stopped_run,
        "dispatched-stop",
        &initial_binding,
        source_url,
        field(),
    );
    let (ack, reply) = tokio::sync::oneshot::channel();
    stopped.browser_event(Event::Proposed {
        proposal: pending,
        ack,
        budget: None,
    })?;
    let action = stopped.browser_approval.as_ref().unwrap().action.clone();
    stopped.browser_decide(&action, 1, true)?;
    let approved = reply.blocking_recv()?.unwrap();
    let (ack, reply) = tokio::sync::oneshot::channel();
    stopped.browser_event(Event::Dispatch {
        action: action.clone(),
        revision: approved.revision,
        ack,
    })?;
    let _dispatched = reply.blocking_recv()?.unwrap();
    stopped.request(Request {
        v: crate::WIRE_VERSION,
        request: "stop-dispatched".into(),
        command: Command::Conversation {
            scope: crate::history_io::Scope::from(&crate::tests::owner_scope(&stopped)),
            action: crate::model::ConversationAction::Stop {
                run: stopped_run.clone(),
            },
        },
    })?;
    stopped.agent_settled(&stopped_run, AgentOutcome::Cancelled, false, true)?;
    let uncertain = saved_action(&mut stopped, &action)?;
    assert!(matches!(
        uncertain.state,
        Phase::Settled {
            outcome: Outcome::Uncertain { .. }
        }
    ));
    assert!(matches!(
        saved_binding(&stopped),
        harness_model::Binding::ReleaseUnknown { .. }
    ));

    let failure_dir = Directory::new("browser-owner")?;
    let (mut failed_owner, failed_run) = make_owner(&failure_dir)?;
    let pending = proposal(
        &failed_run,
        "publication-fails",
        &initial_binding,
        source_url,
        field(),
    );
    let (ack, reply) = tokio::sync::oneshot::channel();
    failed_owner.transport.fail_next_emit();
    assert!(
        failed_owner
            .browser_event(Event::Proposed {
                proposal: pending,
                ack,
                budget: None,
            })
            .is_err()
    );
    assert!(reply.blocking_recv()?.is_err());
    assert!(failed_owner.browser_approval.is_none());
    failed_owner.browser_io_finish(&failed_run);
    failed_owner
        .operations
        .remove(&failed_run)
        .unwrap()
        .worker
        .join()
        .map_err(|_| "fixture worker panicked")?;
    let history_path = failed_owner.disk.directory.join("history.redb");
    drop(failed_owner.record_history);
    let mut reopened = History::open(&history_path, failed_owner.disk.lease())?;
    let selection = reopened.selection()?;
    let durable = reopened
        .edit(|edit| {
            edit.current_execution(&selection, &failed_run)
                .and_then(|execution| {
                    edit.browser_by_tool(&execution, &failed_run, "publication-fails")
                })
        })?
        .ok_or("published proposal was not durable")?;
    assert!(matches!(durable.state, Phase::Pending));

    let corrupt_dir = Directory::new("browser-owner")?;
    let (mut corrupt, corrupt_run) = make_owner(&corrupt_dir)?;
    let (ack, reply) = tokio::sync::oneshot::channel();
    corrupt.browser_event(Event::Proposed {
        proposal: proposal(
            &corrupt_run,
            "corrupt-index",
            &initial_binding,
            source_url,
            field(),
        ),
        ack,
        budget: None,
    })?;
    let action = corrupt.browser_approval.as_ref().unwrap().action.clone();
    corrupt.browser_decide(&action, 1, true)?;
    let approved = reply.blocking_recv()?.unwrap();
    let number = action.rsplit(':').next().unwrap().parse::<u64>()?;
    {
        let history = &corrupt.record_history;
        let write = history.db.begin_write()?;
        assert!(
            write
                .open_table(super::schema::ACTION_ORDER)?
                .remove((corrupt_run.as_str(), number, action.as_str()))?
                .is_some()
        );
        write.commit()?;
    }
    let (transport, frames) = Transport::captured();
    corrupt.transport = transport;
    let (ack, reply) = tokio::sync::oneshot::channel();
    let error = corrupt
        .browser_event(Event::Dispatch {
            action,
            revision: approved.revision,
            ack,
        })
        .unwrap_err();
    assert!(super::is_failure(error.as_ref()));
    assert!(reply.blocking_recv()?.is_err());
    assert!(frames.lock().unwrap().is_empty());
    corrupt.browser_io_finish(&corrupt_run);
    corrupt
        .operations
        .remove(&corrupt_run)
        .unwrap()
        .worker
        .join()
        .map_err(|_| "fixture worker panicked")?;
    Ok(())
}

fn plan() -> super::edit::plans::TaskPlan {
    use super::edit::plans::{PlanState, TaskPlan};
    TaskPlan {
        proposer: String::new(),
        goal: "Update a field".into(),
        intended_effects: vec!["Change the field".into()],
        scope: "Current page".into(),
        revision: 0,
        state: PlanState::Proposed,
        approver_request: None,
    }
}

fn propose_plan(owner: &mut Owner, run: &str) -> crate::Result<super::edit::plans::TaskPlan> {
    owner.record_history.edit(|edit| {
        let execution = edit.execution(run)?;
        edit.propose_plan(&execution, plan())
    })
}

fn panel_plan_reply(owner: &mut Owner, run: &str, revision: u32, id: &str) -> crate::Result<()> {
    let scope = crate::history_io::Scope::from(&owner.record_history.selection()?);
    owner.command(
        id,
        Command::Conversation {
            scope,
            action: crate::model::ConversationAction::PlanReply {
                run: run.into(),
                revision,
                approve: true,
            },
        },
    )
}

#[test]
fn restart_retires_the_prompt_but_keeps_the_proposed_plan() -> crate::Result<()> {
    for reviewed in [false, true] {
        let directory = Directory::new("browser-owner")?;
        let (mut owner, run) = make_owner_without_plan(&directory)?;
        let proposed = propose_plan(&mut owner, &run)?;
        if reviewed {
            panel_plan_reply(&mut owner, &run, proposed.revision, "panel-1")?;
        }
        drop(owner);

        let disk = Disk::lock(directory.0.clone())?;
        let mut history = History::open(&directory.0.join("history.redb"), disk.lease())?;
        let selection = history.selection()?;
        history.edit(|edit| edit.recover(&selection))?;
        history.edit(|edit| {
            let state = edit.project_latest(&selection)?;
            assert_eq!(state.view.runs.last().unwrap().status, Status::Interrupted);
            let execution = edit.current_execution(&selection, &run)?;
            let saved = edit.task_plan(&execution)?.unwrap();
            assert_eq!(saved.approver_request.as_deref(), reviewed.then_some("panel-1"));
            assert_eq!(edit.plan_view(&selection, &state)?.is_some(), reviewed);
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn plan_approval_binds_revision_and_request() -> crate::Result<()> {
    use super::edit::plans::{PlanError, PlanState};
    let directory = Directory::new("browser-owner")?;
    let (mut owner, run) = make_owner_without_plan(&directory)?;
    let proposed = propose_plan(&mut owner, &run)?;
    let selection = owner.record_history.selection()?;
    let projected = owner
        .record_history
        .edit(|edit| edit.plan_view(&selection, &owner.state))?
        .unwrap();
    assert_eq!(projected["run"], run);
    assert_eq!(projected["revision"], proposed.revision);
    assert_eq!(projected["state"], "proposed");
    assert_eq!(projected["proposer"], "Codex");
    let invalid = panel_plan_reply(&mut owner, &run, proposed.revision, "").unwrap_err();
    assert_eq!(
        invalid.downcast_ref::<PlanError>(),
        Some(&PlanError::Untrusted)
    );
    let before = owner.state.view.sequence;
    panel_plan_reply(&mut owner, &run, proposed.revision, "panel-1")?;
    assert!(owner.state.view.sequence > before);
    let saved = owner
        .record_history
        .edit(|edit| {
            let execution = edit.execution(&run)?;
            edit.task_plan(&execution)
        })?
        .unwrap();
    assert_eq!(saved.state, PlanState::Approved);
    assert_eq!(saved.approver_request.as_deref(), Some("panel-1"));
    let duplicate = panel_plan_reply(&mut owner, &run, proposed.revision, "panel-2").unwrap_err();
    assert_eq!(
        duplicate.downcast_ref::<PlanError>(),
        Some(&PlanError::AlreadyReviewed)
    );
    Ok(())
}

#[test]
fn stale_plan_reply_is_rejected() -> crate::Result<()> {
    use super::edit::plans::PlanError;
    let directory = Directory::new("browser-owner")?;
    let (mut owner, run) = make_owner_without_plan(&directory)?;
    let first = propose_plan(&mut owner, &run)?;
    assert_eq!(propose_plan(&mut owner, &run)?.revision, first.revision + 1);
    let error = panel_plan_reply(&mut owner, &run, first.revision, "panel-1").unwrap_err();
    assert_eq!(error.downcast_ref::<PlanError>(), Some(&PlanError::Stale));
    Ok(())
}

#[test]
fn plan_survives_history_reopen() -> crate::Result<()> {
    let directory = Directory::new("browser-owner")?;
    let (mut owner, run) = make_owner_without_plan(&directory)?;
    let plan = propose_plan(&mut owner, &run)?;
    let lease = owner.disk.lease();
    drop(owner);
    let mut history = History::open(&directory.0.join("history.redb"), lease)?;
    let saved = history.edit(|edit| {
        let execution = edit.execution(&run)?;
        edit.task_plan(&execution)
    })?;
    assert_eq!(saved, Some(plan));
    Ok(())
}

#[test]
fn effect_without_plan_is_refused() -> crate::Result<()> {
    let directory = Directory::new("browser-owner")?;
    let (mut owner, run) = make_owner_without_plan(&directory)?;
    let reply = propose_only(&mut owner, field_proposal(&run, "without-plan"))?;
    assert!(
        reply
            .blocking_recv()?
            .unwrap_err()
            .contains("propose_task_plan")
    );
    assert!(owner.browser_approval.is_none());
    Ok(())
}

#[test]
fn effect_is_held_until_plan_approval() -> crate::Result<()> {
    let directory = Directory::new("browser-owner")?;
    let (mut owner, run) = make_owner_without_plan(&directory)?;
    let (ack, plan_reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Plan {
        run: run.clone(),
        goal: "Update a field".into(),
        intended_effects: vec!["Change the field".into()],
        scope: "Current page".into(),
        ack,
    })?;
    let revision = plan_reply.blocking_recv()?.map_err(std::io::Error::other)?;
    // A step its app gave up on is dropped while it waits for the plan, and only that step.
    let gone = propose_only(&mut owner, field_proposal(&run, "tool-gone"))?;
    assert!(!withdraw(&mut owner, &run, "tool-other")?);
    assert!(withdraw(&mut owner, &run, "tool-gone")?);
    assert_eq!(gone.blocking_recv()?.unwrap_err(), crate::browser_owner::WITHDRAWN);
    let mut reply = propose_only(&mut owner, field_proposal(&run, "tool-plan"))?;
    assert!(owner.browser_approval.is_none());
    assert!(matches!(
        reply.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    panel_plan_reply(&mut owner, &run, revision, "panel-1")?;
    // So is one that waits for its own approval; one the reader approved is past that.
    assert!(owner.browser_approval.is_some() && !withdraw(&mut owner, &run, "tool-other")?);
    assert!(withdraw(&mut owner, &run, "tool-plan")?);
    assert_eq!(reply.blocking_recv()?.unwrap_err(), crate::browser_owner::WITHDRAWN);
    assert!(owner.browser_approval.is_none());
    let reply = propose_only(&mut owner, field_proposal(&run, "tool-again"))?;
    approve_dispatch(&mut owner, reply)?;
    assert!(!withdraw(&mut owner, &run, "tool-again")?);
    Ok(())
}

#[test]
fn declining_plan_releases_held_action_and_allows_replanning() -> crate::Result<()> {
    let directory = Directory::new("browser-owner")?;
    let (mut owner, run) = make_owner_without_plan(&directory)?;
    let plan = propose_plan(&mut owner, &run)?;
    let mut reply = propose_only(&mut owner, field_proposal(&run, "declined-tool"))?;
    assert!(owner.browser_approval.is_none());
    assert!(matches!(
        reply.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    let scope = crate::history_io::Scope::from(&owner.record_history.selection()?);
    owner.command(
        "panel-decline",
        Command::Conversation {
            scope,
            action: crate::model::ConversationAction::PlanReply {
                run: run.clone(),
                revision: plan.revision,
                approve: false,
            },
        },
    )?;
    assert_eq!(reply.try_recv()?, Err("task plan declined".into()));
    assert!(owner.browser_approval.is_none());
    let next = propose_plan(&mut owner, &run)?;
    assert_eq!(next.revision, plan.revision + 1);
    panel_plan_reply(&mut owner, &run, next.revision, "panel-approve")?;
    let reply = propose_only(&mut owner, field_proposal(&run, "next-tool"))?;
    approve_dispatch(&mut owner, reply)?;
    Ok(())
}

fn session_command(
    owner: &mut Owner,
    id: &str,
    action: crate::model::ConversationAction,
) -> crate::Result<()> {
    let scope = crate::history_io::Scope::from(&owner.record_history.selection()?);
    owner.command(id, Command::Conversation { scope, action })
}

type ProposalReply = tokio::sync::oneshot::Receiver<std::result::Result<Action, String>>;

fn approve_dispatch(owner: &mut Owner, reply: ProposalReply) -> crate::Result<Action> {
    let action = owner.browser_approval.as_ref().unwrap().action.clone();
    owner.browser_decide(&action, 1, true)?;
    let approved = reply.blocking_recv()?.map_err(std::io::Error::other)?;
    let (ack, reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Dispatch {
        action: action.clone(),
        revision: approved.revision,
        ack,
    })?;
    let dispatched = reply.blocking_recv()?.map_err(std::io::Error::other)?;
    assert_eq!(dispatched.id, action);
    assert_eq!(dispatched.state, Phase::Dispatching);
    Ok(dispatched)
}

fn propose_only(owner: &mut Owner, proposal: Proposal) -> crate::Result<ProposalReply> {
    let (ack, reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Proposed {
        proposal,
        ack,
        budget: None,
    })?;
    Ok(reply)
}

fn withdraw(owner: &mut Owner, run: &str, tool: &str) -> crate::Result<bool> {
    let (ack, reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Withdraw { run: run.into(), tool: tool.into(), ack })?;
    Ok(reply.blocking_recv()?.map_err(std::io::Error::other)?)
}

#[test]
fn approval_mode_decides_what_asks() -> crate::Result<()> {
    use crate::{browser_owner::ApprovalMode, model::ConversationAction::SetApprovalMode};
    let directory = Directory::new("browser-owner")?;
    let (mut owner, run) = make_owner_without_plan(&directory)?;
    session_command(&mut owner, "panel-auto", SetApprovalMode { mode: ApprovalMode::Auto })?;
    // Auto still asks for the plan.
    let plan = propose_plan(&mut owner, &run)?;
    assert_eq!(plan.state, crate::history::PlanState::Proposed);
    panel_plan_reply(&mut owner, &run, plan.revision, "panel-approve")?;
    let binding = page_binding();
    let url = "http://127.0.0.1:4567/article";
    // A step that cannot submit or delete runs without asking.
    let reply = propose_only(&mut owner, proposal(&run, "auto-1", &binding, url, field()))?;
    assert!(owner.browser_approval.is_none());
    let auto = reply.blocking_recv()?.map_err(std::io::Error::other)?;
    assert_eq!(auto.state, Phase::Approved);
    let (ack, reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Dispatch { action: auto.id.clone(), revision: auto.revision, ack })?;
    let dispatched = reply.blocking_recv()?.map_err(std::io::Error::other)?;
    let (ack, reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Observed { action: auto.id, revision: dispatched.revision, outcome: acted(), ack })?;
    reply.blocking_recv()?.map_err(std::io::Error::other)?;
    // A click that sends asks.
    let send = Intent::act("click", serde_json::json!({"ref":"e3"}), &[("e3", "button", "Send")]);
    let mut reply = propose_only(&mut owner, proposal(&run, "auto-2", &binding, url, send))?;
    assert!(owner.browser_approval.is_some());
    assert!(matches!(reply.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));
    let send = owner.browser_approval.as_ref().unwrap().action.clone();
    owner.browser_decide(&send, 1, false)?;
    // Full access approves the next plan revision as it is proposed.
    session_command(&mut owner, "panel-full", SetApprovalMode { mode: ApprovalMode::Full })?;
    let (ack, reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Plan {
        run: run.clone(),
        goal: "Fill the field again".into(),
        intended_effects: vec!["The field changes".into()],
        scope: "This page".into(),
        ack,
    })?;
    let revision = reply.blocking_recv()?.map_err(std::io::Error::other)?;
    let replanned = owner.record_history.edit(|edit| {
        let execution = edit.execution(&run)?;
        edit.task_plan(&execution)
    })?;
    assert!(replanned.is_some_and(|plan| plan.revision == revision
        && plan.state == crate::history::PlanState::Approved));
    Ok(())
}

fn secret_intent(reference: &str) -> Intent {
    Intent::Secret {
        element: crate::browser_action::element("e4", "textbox", "Password"),
        secret: crate::browser_action::SecretKind::Password,
        reference: reference.into(),
        expires_at_ms: crate::browser_owner::now_ms() + crate::browser_action::SECRET_TTL_MS,
    }
}

fn secret_entry(owner: &mut Owner, id: &str, action: &str, secret: &str) -> crate::Result<()> {
    session_command(
        owner,
        id,
        crate::model::ConversationAction::SecretEntry {
            action: action.into(),
            revision: 1,
            secret: serde_json::from_value(serde_json::json!(secret))?,
        },
    )
}

#[test]
fn secret_entry_needs_its_own_consent_and_reaches_only_the_page() -> crate::Result<()> {
    use crate::{browser_owner::ApprovalMode, model::ConversationAction::SetApprovalMode};
    const SECRET: &str = "synthetic-Secret-7f3a";
    let directory = Directory::new("browser-owner")?;
    let (mut owner, run) = make_owner_without_plan(&directory)?;
    let (transport, frames) = Transport::captured();
    owner.transport = transport;
    let plan = propose_plan(&mut owner, &run)?;
    panel_plan_reply(&mut owner, &run, plan.revision, "panel-approve")?;
    // Even Full access asks for a secret.
    session_command(&mut owner, "panel-full", SetApprovalMode { mode: ApprovalMode::Full })?;
    let binding = page_binding();
    let url = "http://127.0.0.1:4567/article";
    let reference = "0123456789abcdef0123456789abcdef";
    let mut reply = propose_only(
        &mut owner,
        proposal(&run, "secret-1", &binding, url, secret_intent(reference)),
    )?;
    let action = owner.browser_approval.as_ref().unwrap().action.clone();
    assert!(matches!(
        reply.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    assert!(owner.browser_decide(&action, 1, true).is_err());
    let (slot, _events) = crate::browser_io::Slot::new(17);
    owner.operations.get_mut(&run).unwrap().browser_io = Some(Box::new(slot));
    secret_entry(&mut owner, "panel-secret", &action, SECRET)?;
    let approved = reply.blocking_recv()?.map_err(std::io::Error::other)?;
    assert_eq!(approved.state, Phase::Approved);
    let (ack, reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Dispatch {
        action: action.clone(),
        revision: approved.revision,
        ack,
    })?;
    let dispatched = reply.blocking_recv()?.map_err(std::io::Error::other)?;
    let enter = |owner: &mut Owner| {
        let (ack, rpc) = tokio::sync::oneshot::channel();
        owner
            .browser_io_call(crate::browser_io::Call {
                run: run.clone(),
                operation: crate::browser_io::Operation::EnterSecret {
                    action: action.clone(),
                    revision: dispatched.revision,
                    binding: binding.clone(),
                    url: url.into(),
                    session: None,
                    params: serde_json::json!({"text":""}),
                },
                ack,
            })
            .map(|()| rpc)
    };
    // Without its open act window the entry is refused before anything is sent.
    frames.lock().unwrap().clear();
    assert!(enter(&mut owner)?.blocking_recv()?.is_err());
    let (ack, _window) = tokio::sync::oneshot::channel();
    owner.browser_io_call(crate::browser_io::Call {
        run: run.clone(),
        operation: crate::browser_io::Operation::ActBegin {
            action: action.clone(),
            revision: dispatched.revision,
            binding: binding.clone(),
            url: url.into(),
        },
        ack,
    })?;
    frames.lock().unwrap().clear();
    let _rpc = enter(&mut owner)?;
    let sent = String::from_utf8_lossy(&frames.lock().unwrap()).into_owned();
    assert!(sent.contains(&format!(r#""text":"{SECRET}""#)), "{sent}");
    assert!(sent.contains(r#""method":"Input.insertText""#), "{sent}");
    assert!(sent.contains(r#""op":"command""#) && !sent.contains("metldr-secret"));
    // The secret is single use: a replayed entry finds nothing to send.
    assert!(enter(&mut owner)?.blocking_recv()?.is_err());
    let (ack, reply) = tokio::sync::oneshot::channel();
    owner.browser_event(Event::Observed {
        action: action.clone(),
        revision: dispatched.revision,
        outcome: Outcome::SecretEntered {
            reference: reference.into(),
        },
        ack,
    })?;
    let settled = reply.blocking_recv()?.map_err(std::io::Error::other)?;
    let Phase::Settled { outcome } = settled.state else {
        panic!("secret entry did not settle");
    };
    let model_result = serde_json::to_string(&outcome)?;
    assert_eq!(
        model_result,
        format!(r#"{{"kind":"secret_entered","reference":"{reference}"}}"#)
    );
    drop(owner);
    let saved = fs::read(directory.0.join("history.redb"))?;
    assert!(
        !saved.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()),
        "history holds the secret"
    );
    Ok(())
}

#[test]
fn stop_prevents_a_pending_secret_entry_and_drops_a_held_secret() -> crate::Result<()> {
    let directory = Directory::new("browser-owner")?;
    let (mut owner, run) = make_owner(&directory)?;
    let binding = page_binding();
    let url = "http://127.0.0.1:4567/article";
    let (slot, _events) = crate::browser_io::Slot::new(17);
    owner.operations.get_mut(&run).unwrap().browser_io = Some(Box::new(slot));
    let reply = propose_only(
        &mut owner,
        proposal(
            &run,
            "secret-1",
            &binding,
            url,
            secret_intent(&"a".repeat(32)),
        ),
    )?;
    owner.cancel_browser_approval(&run);
    assert!(
        reply.blocking_recv()?.is_err(),
        "a stopped entry must not be approved"
    );
    assert!(owner.browser_approval.is_none());
    // An entry approved before Stop loses its secret before dispatch.
    owner.record_history.edit(|edit| {
        let execution = edit.execution(&run)?;
        edit.prevent_browser(&execution, &run, "browser action stopped before dispatch")
    })?;
    let reply = propose_only(
        &mut owner,
        proposal(
            &run,
            "secret-2",
            &binding,
            url,
            secret_intent(&"b".repeat(32)),
        ),
    )?;
    let action = owner.browser_approval.as_ref().unwrap().action.clone();
    secret_entry(&mut owner, "panel-secret", &action, "synthetic-held")?;
    reply.blocking_recv()?.map_err(std::io::Error::other)?;
    owner.cancel_browser_approval(&run);
    let slot = owner
        .operations
        .get_mut(&run)
        .unwrap()
        .browser_io
        .as_mut()
        .unwrap();
    assert!(slot.take_secret(None).is_none());
    Ok(())
}

#[test]
fn a_panicked_worker_releases_its_approval_and_ends_on_disconnect() -> crate::Result<()> {
    let directory = Directory::new("worker-panic")?;
    let (mut owner, run) = make_owner(&directory)?;
    let reply = propose_only(&mut owner, field_proposal(&run, "waiting"))?;
    assert!(owner.browser_approval.is_some());
    let (tx, rx) = mpsc::sync_channel(1);
    owner.tx = tx;
    let worker = owner.spawn_harness(&run, || panic!("worker stopped"));
    owner.operations.get_mut(&run).unwrap().worker = worker;
    let crate::flow::Event::HarnessSettled { run, result, released } =
        rx.recv_timeout(std::time::Duration::from_secs(2))?
    else {
        panic!("expected settlement");
    };
    assert!(!released);
    owner.agent_settled(&run, result, true, released)?;
    assert!(owner.operations.is_empty() && owner.browser_approval.is_none());
    assert!(reply.blocking_recv()?.is_err());
    assert_eq!(owner.state.view.runs[0].status, Status::Interrupted);
    Ok(())
}

#[test]
fn stopping_before_the_first_prompt_retires_only_the_new_session() -> crate::Result<()> {
    for new in [true, false] {
        let directory = Directory::new("stop-before-prompt")?;
        let (mut owner, run) = make_owner_without_plan(&directory)?;
        let before = if new { &harness_model::Binding::Pending } else { saved_binding(&owner) };
        let result = AgentOutcome::stopped_before_prompt(before);
        owner.agent_settled(&run, result, false, true)?;
        assert_eq!(owner.state.view.runs[0].status, Status::Cancelled);
        assert_eq!(saved_binding(&owner).resume("codex").is_err(), new);
    }
    Ok(())
}
