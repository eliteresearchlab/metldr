use super::{History, fixture::Directory, schema::*};
use crate::{
    agent_model::Launch,
    agent_settings::{Kind, Profile, Receipt, Selection as AgentSelection},
    flow::{Event, Owner},
    model::{Command, Page, Request, Source, Status},
    store::Disk,
    transport::Transport,
};
use redb::ReadableDatabase;
use std::{
    collections::BTreeMap,
    fs, io,
    path::PathBuf,
    sync::{Arc, mpsc},
};

#[derive(Clone, Copy)]
enum Engine {
    Pi,
    Codex,
    OpenCode,
}
impl Engine {
    fn kind(self) -> Kind {
        match self {
            Self::Pi => Kind::Pi,
            Self::Codex => Kind::Codex,
            Self::OpenCode => Kind::Opencode,
        }
    }
    fn profile(self, dir: &PathBuf, exe: &PathBuf) -> Profile {
        let workspace = dir.join("workspace");
        match self {
            Self::Pi => Profile::Pi {
                executable: exe.clone(),
                workspace,
                session_dir: dir.join("sessions"),
                provider: "owned-provider".into(),
                model: "owned-model".into(),
                offline: true,
            },
            Self::Codex => Profile::Codex {
                executable: exe.clone(),
                workspace,
            },
            Self::OpenCode => Profile::Opencode {
                executable: exe.clone(),
                workspace,
            },
        }
    }
    fn initial(self, source: &str) -> crate::model::ConversationAction {
        match self {
            Self::Pi => crate::model::ConversationAction::HarnessPrompt {
                harness: "pi".into(),
                source: source.into(),
                text: "first prompt".into(),
                mode: None,
            },
            Self::Codex => crate::model::ConversationAction::HarnessPrompt {
                harness: "codex".into(),
                source: source.into(),
                text: "first prompt".into(),
                mode: Some(crate::codex_input::TurnMode::Configured),
            },
            Self::OpenCode => crate::model::ConversationAction::HarnessPrompt {
                harness: "opencode".into(),
                source: source.into(),
                text: "first prompt".into(),
                mode: None,
            },
        }
    }
    fn followup(self, workflow: &str, revision: u64) -> crate::model::ConversationAction {
        match self {
            Self::Pi => crate::model::ConversationAction::HarnessFollowUp {
                harness: "pi".into(),
                workflow: workflow.into(),
                revision, source: None,
                text: "second prompt".into(),
                mode: None,
            },
            Self::Codex => crate::model::ConversationAction::HarnessFollowUp {
                harness: "codex".into(),
                workflow: workflow.into(),
                revision, source: None,
                text: "second prompt".into(),
                mode: Some(crate::codex_input::TurnMode::Configured),
            },
            Self::OpenCode => crate::model::ConversationAction::HarnessFollowUp {
                harness: "opencode".into(),
                workflow: workflow.into(),
                revision, source: None,
                text: "second prompt".into(),
                mode: None,
            },
        }
    }
}

fn scoped(owner: &Owner, action: crate::model::ConversationAction) -> Command {
    Command::Conversation {
        scope: crate::history_io::Scope::from(&crate::tests::owner_scope(owner)),
        action,
    }
}

fn setup(
    engine: Engine,
    directory: &Directory,
) -> crate::Result<(
    Owner,
    mpsc::Receiver<Event>,
    Arc<std::sync::Mutex<Vec<u8>>>,
    Vec<u8>,
)> {
    let workspace = directory.0.join("workspace");
    let sessions = directory.0.join("sessions");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&sessions)?;
    let executable = fs::canonicalize("/usr/bin/true")?;
    let (disk, mut state) = Disk::open(directory.0.clone())?;
    let source = state.id()?;
    state.view.source = Some(Source {
        id: source.clone(),
        page: Page {
            tab: 17,
            document: "owned-document".into(),
            url: "https://owned.invalid/article".into(),
            title: "Owned page".into(),
            text: "Saved source text".into(),
        },
    });
    let slot = state.agent_settings.slots.get_mut(&engine.kind()).unwrap();
    slot.revision = 1;
    slot.selection = AgentSelection::Configured {
        profile: engine.profile(&directory.0, &executable),
    };
    slot.last_change = Some(Receipt {
        request: "owned-profile".into(),
        expected_revision: 0,
        digest: "a".repeat(64),
    });
    disk.save(&state)?;
    let original = fs::read(directory.0.join("snapshot.json"))?;
    let path = directory.0.join("history.redb");
    let mut history = History::import_new(&path, &original, disk.lease())?;
    let selection = history.selection()?;
    let state = history.edit(|edit| edit.project(&selection, None))?;
    let (transport, frames) = Transport::captured();
    let (tx, rx) = mpsc::sync_channel::<Event>(16);
    let owner = Owner::new(transport, disk, state, history, tx);
    Ok((owner, rx, frames, original))
}

fn stop(owner: &mut Owner) {
    for (_, mut operation) in std::mem::take(&mut owner.operations) {
        operation
            .stop
            .store(true, std::sync::atomic::Ordering::Relaxed);
        drop(operation.browser_io.take());
        operation.worker.join().expect("owned native worker");
    }
}

fn reopen(owner: Owner) -> crate::Result<Owner> {
    assert!(owner.operations.is_empty());
    drop(owner.record_history);
    let mut history = History::open(
        &owner.disk.directory.join("history.redb"),
        owner.disk.lease(),
    )?;
    let scope = history.selection()?;
    let state = history.edit(|edit| edit.project(&scope, None))?;
    Ok(Owner {
        state,
        record_history: history,
        history_pins: Default::default(),
        browser_view: BTreeMap::new(),
        agent_runtime: Default::default(),
        ..owner
    })
}

fn task(owner: &mut Owner, run: &str) -> crate::Result<super::edit::NativeTask> {
    let history = &mut owner.record_history;
    let selection = history.selection()?;
    history.edit(|edit| {
        edit.current_execution(&selection, run)
            .and_then(|execution| edit.native_task(&execution, run))
    })
}

fn saved_start(history: &History, request: &str) -> crate::Result<Start> {
    let read = history.db.begin_read()?;
    let table = read.open_table(STARTS)?;
    let value = table
        .get(request)?
        .ok_or("native start receipt is absent")?;
    decode(value.value())
}

fn captured_frames(
    bytes: &Arc<std::sync::Mutex<Vec<u8>>>,
) -> crate::Result<Vec<serde_json::Value>> {
    let bytes = bytes.lock().unwrap();
    let mut cursor = io::Cursor::new(bytes.as_slice());
    let mut result = Vec::new();
    while let Some(frame) = crate::wire::read_raw(&mut cursor, crate::FRAME_MAX)? {
        result.push(serde_json::from_slice(&frame)?);
    }
    Ok(result)
}

fn seed_bound_and_terminal(owner: &mut Owner, run: &str, dir: &PathBuf) -> crate::Result<String> {
    let mut task = task(owner, run)?;
    let workflow_id = match &task.launch {
        Launch::Harness { workflow, .. } => workflow.clone(),
        _ => unreachable!(),
    };
    task.run.status = Status::Complete;
    let w = &mut task.workflow;
    // Codex keeps its provider and model per turn; OpenCode binds its model and mode.
    w.binding = if w.harness == "pi" {
        let path = dir.join("sessions").join("session.jsonl");
        fs::write(&path, b"owned session\n")?;
        let path = fs::canonicalize(path)?;
        crate::harness_model::Binding::Bound { session: "owned-session".into(), native: Some(path.to_str().ok_or("non UTF8 path")?.into()), selection: None }
    } else if w.harness == "codex" {
        crate::harness_model::Binding::Bound { session: "thread-fixture-1".into(), native: Some("owned-session".into()), selection: None }
    } else {
        crate::harness_model::Binding::Bound { session: "session_fixture_1".into(), native: None, selection: Some(crate::harness_model::Selection { model: "owned-model".into(), mode: Some("build".into()), provider: None }) }
    };
    w.revision += 1;
    match &mut task.launch {
        Launch::Harness { harness, selection, .. } => {
            *selection = Some(if harness == "codex" || harness == "pi" {
                crate::harness_model::Selection { model: "owned-model".into(), mode: None, provider: Some("owned-provider".into()) }
            } else {
                crate::harness_model::Selection { model: "owned-model".into(), mode: Some("build".into()), provider: None }
            })
        }
        _ => (),
    }
    let history = &mut owner.record_history;
    let selection = history.selection()?;
    history.edit(|edit| {
        edit.current_execution(&selection, &task.run.id)
            .and_then(|execution| edit.put_native(&execution, task))
    })?;
    Ok(workflow_id)
}

fn actual_owner_native_starts_are_record_durable_and_snapshot_compatible() -> crate::Result<()> {
    for engine in [Engine::Pi, Engine::Codex, Engine::OpenCode] {
        let directory = Directory::new("native-start")?;
        let (mut owner, _rx, frames, original) = setup(engine, &directory)?;
        let source = owner.state.view.source.as_ref().unwrap().id.clone();
        let request = match engine {
            Engine::Pi => "first-pi",
            Engine::Codex => "first-codex",
            Engine::OpenCode => "first-opencode",
        }
        .to_owned();
        let command = engine.initial(&source);
        owner.request(Request {
            v: crate::WIRE_VERSION,
            request: request.clone(),
            command: scoped(&owner, engine.initial(&source)),
        })?;
        let run = owner.state.view.runs.last().unwrap().id.clone();
        let prepared_receipt = saved_start(&owner.record_history, &request)?;
        assert_eq!(owner.operations.len(), 1);
        assert!(owner.operations.contains_key(&run));
        let first = task(&mut owner, &run)?;
        assert_eq!(first.run.status, Status::Running);
        assert!(matches!(
            &first.launch,
            Launch::Harness { harness, selection: None, .. }
                if crate::harness_model::is_kind(harness, engine.kind())
        ));
        let revision = first.workflow.revision;
        assert_eq!(revision, 2);
        assert_eq!(first.run.source, source);
        let history = &mut owner.record_history;
        let selection = history.selection()?;
        let initial_target = history.edit(|edit| {
            edit.current_execution(&selection, &run)
                .and_then(|execution| edit.native_initial_target(&execution, &run))
        })?;
        assert_eq!(
            initial_target,
            crate::browser_action::Target::from(&owner.state.view.source.as_ref().unwrap().page)
        );
        assert_eq!(
            owner.agent_runtime.states.get(&engine.kind()),
            Some(&"ready")
        );
        assert_eq!(fs::read(directory.0.join("snapshot.json"))?, original);
        assert!(
            captured_frames(&frames)?
                .iter()
                .any(|frame| frame["kind"] == "started" && frame["run"] == run)
        );
        stop(&mut owner);

        let workflow = seed_bound_and_terminal(&mut owner, &run, &directory.0)?;
        let follow = engine.followup(&workflow, 3);
        owner.request(Request {
            v: crate::WIRE_VERSION,
            request: "follow-up".into(),
            command: scoped(&owner, follow),
        })?;
        let next = owner.state.view.runs.last().unwrap().id.clone();
        let next_task = task(&mut owner, &next)?;
        let next_revision = next_task.workflow.revision;
        assert_eq!(next_revision, 4);
        assert_eq!(next_task.run.source, source);
        let history = &mut owner.record_history;
        let selected = history.selection()?;
        assert_eq!(
            history.edit(|edit| edit
                .current_execution(&selected, &next)
                .and_then(|execution| edit.native_initial_target(&execution, &next)))?,
            initial_target
        );
        stop(&mut owner);
        seed_bound_and_terminal(&mut owner, &next, &directory.0)?;

        owner.request(Request {
            v: crate::WIRE_VERSION,
            request: "new-capture".into(),
            command: Command::Conversation {
                scope: crate::history_io::Scope::from(&owner.record_history.selection()?),
                action: crate::model::ConversationAction::Capture {
                    expected_source: Some(source.clone()),
                    page: Page {
                        tab: 18,
                        document: "new-document".into(),
                        url: "https://owned.invalid/new".into(),
                        title: "New page".into(),
                        text: "New current source".into(),
                    },
                },
            },
        })?;
        assert_ne!(owner.state.view.source.as_ref().unwrap().id, source);
        // A follow-up after a new capture moves the same session to the new page (B1.12.4b).
        let moved_to = owner.state.view.source.clone().unwrap();
        let mut moved = engine.followup(&workflow, 5);
        match &mut moved {
            crate::model::ConversationAction::HarnessFollowUp { source, .. } => {
                *source = Some(moved_to.id.clone())
            }
            _ => unreachable!(),
        }
        owner.request(Request {
            v: crate::WIRE_VERSION,
            request: "moved-follow-up".into(),
            command: scoped(&owner, moved),
        })?;
        let moved_run = owner.state.view.runs.last().unwrap().id.clone();
        let moved_task = task(&mut owner, &moved_run)?;
        assert_eq!(moved_task.run.source, moved_to.id);
        assert_eq!(moved_task.workflow.source().id, moved_to.id);
        let history = &mut owner.record_history;
        let selected = history.selection()?;
        assert_eq!(
            history.edit(|edit| edit
                .current_execution(&selected, &moved_run)
                .and_then(|execution| edit.native_initial_target(&execution, &moved_run)))?,
            crate::browser_action::Target::from(&moved_to.page)
        );
        stop(&mut owner);
        seed_bound_and_terminal(&mut owner, &moved_run, &directory.0)?;

        owner = reopen(owner)?;
        let saved = saved_start(&owner.record_history, &request)?;
        assert_eq!(saved.run, run);
        if matches!(engine, Engine::Pi) {
            let pi = task(&mut owner, &moved_run)?.workflow;
            let profiles = BTreeMap::from([(Kind::Pi, pi.fingerprint)]);
            let ready = |owner: &Owner| -> crate::Result<bool> {
                let mut view = serde_json::json!({});
                let (selected, choices) = owner.record_history
                    .current_choices(owner.state.view.source.as_ref(), &profiles)?;
                assert_eq!(selected, owner.record_history.selection()?);
                choices.apply(&mut view)?;
                view["pi_sessions"][0]["ready"]
                    .as_bool()
                    .ok_or("missing Pi choice".into())
            };
            assert!(ready(&owner)?);
            fs::remove_file(directory.0.join("sessions/session.jsonl"))?;
            assert!(!ready(&owner)?);
            let count = owner.state.view.runs.len();
            owner.request(Request {
                v: crate::WIRE_VERSION,
                request: "missing-session".into(),
                command: scoped(&owner, engine.followup(&workflow, pi.revision)),
            })?;
            assert_eq!(owner.state.view.runs.len(), count);
            assert!(owner.operations.is_empty());
        }
        owner.request(Request {
            v: crate::WIRE_VERSION,
            request: request.clone(),
            command: scoped(&owner, command),
        })?;
        assert!(owner.operations.is_empty());
        assert!(
            captured_frames(&frames)?
                .iter()
                .any(|frame| frame["kind"] == "started" && frame["run"] == run)
        );
        let mut changed = engine.initial(&source);
        match &mut changed {
            crate::model::ConversationAction::HarnessPrompt { text, .. } => {
                *text = "changed request".into()
            }
            _ => unreachable!(),
        }
        let count = owner.state.view.runs.len();
        frames.lock().unwrap().clear();
        owner.request(Request {
            v: crate::WIRE_VERSION,
            request: request.clone(),
            command: scoped(&owner, changed),
        })?;
        assert_eq!(owner.state.view.runs.len(), count);
        assert!(owner.operations.is_empty());
        assert!(
            captured_frames(&frames)?
                .iter()
                .all(|frame| frame["kind"] != "started")
        );
        assert!(
            captured_frames(&frames)?
                .iter()
                .any(|frame| frame["kind"] == "error")
        );

        let original_selection = owner.record_history.selection()?;
        owner.request(Request {
            v: crate::WIRE_VERSION,
            request: "remove-global-profile".into(),
            command: Command::AgentRemove {
                agent: engine.kind(),
                expected_revision: 1,
            },
        })?;
        assert_eq!(
            owner.state.agent_settings.slots[&engine.kind()].selection,
            AgentSelection::Removed
        );
        owner.request(Request {
            v: crate::WIRE_VERSION,
            request: "switch-conversation".into(),
            command: Command::ConversationChange {
                scope: crate::history_io::Scope::from(&original_selection),
                change: crate::history::ConversationChange::Create,
            },
        })?;
        assert_ne!(
            owner.record_history.selection()?.conversation,
            original_selection.conversation
        );

        frames.lock().unwrap().clear();
        owner.request(Request {
            v: crate::WIRE_VERSION,
            request: request.clone(),
            command: Command::Conversation {
                scope: crate::history_io::Scope::from(&original_selection),
                action: engine.initial(&source),
            },
        })?;
        let replay = saved_start(&owner.record_history, &request)?;
        assert_eq!(replay.run, prepared_receipt.run);
        assert_eq!(replay.conversation, prepared_receipt.conversation);
        assert_eq!(replay.format, prepared_receipt.format);
        assert!(owner.operations.is_empty());
        assert!(captured_frames(&frames)?.iter().any(|frame| {
            frame["kind"] == "started"
                && frame["run"] == run
                && frame["scope"]
                    == serde_json::to_value(crate::history_io::Scope::from(&original_selection))
                        .unwrap()
        }));
        assert!(
            captured_frames(&frames)?
                .iter()
                .all(|frame| frame["kind"] != "error")
        );

        let count = owner.state.view.runs.len();
        frames.lock().unwrap().clear();
        owner.request(Request {
            v: crate::WIRE_VERSION,
            request: "new-request-under-old-scope".into(),
            command: Command::Conversation {
                scope: crate::history_io::Scope::from(&original_selection),
                action: engine.initial(&source),
            },
        })?;
        assert_eq!(owner.state.view.runs.len(), count);
        assert!(owner.operations.is_empty());
        assert!(
            captured_frames(&frames)?
                .iter()
                .all(|frame| frame["kind"] != "started")
        );
        assert!(
            captured_frames(&frames)?
                .iter()
                .any(|frame| frame["kind"] == "error")
        );
    }
    Ok(())
}

fn native_start_publication_failure_and_corrupt_followup_never_dispatch() -> crate::Result<()> {
    for engine in [Engine::Codex, Engine::OpenCode] {
        let directory = Directory::new("native-start")?;
        let (mut owner, _rx, frames, _) = setup(engine, &directory)?;
        let source = owner.state.view.source.as_ref().unwrap().id.clone();
        owner.prepare_agent(engine.kind())?;
        frames.lock().unwrap().clear();
        owner.transport.fail_next_emit();
        let command = engine.initial(&source);
        assert!(
            owner
                .request(Request {
                    v: crate::WIRE_VERSION,
                    request: "publish-fails".into(),
                    command: scoped(&owner, command)
                })
                .is_err()
        );
        assert!(owner.operations.is_empty());
        assert!(frames.lock().unwrap().is_empty());
        let history = &mut owner.record_history;
        let selection = history.selection()?;
        let run = saved_start(history, "publish-fails")?.run;
        assert_eq!(
            history.edit(|edit| Ok(edit
                .current_execution(&selection, &run)
                .and_then(|execution| edit.native_task(&execution, &run))?
                .run
                .status))?,
            Status::Running
        );
        owner = reopen(owner)?;
        let command = engine.initial(&source);
        owner.request(Request {
            v: crate::WIRE_VERSION,
            request: "publish-fails".into(),
            command: scoped(&owner, command),
        })?;
        assert!(owner.operations.is_empty());

        let bound_dir = Directory::new("native-start")?;
        let (mut corrupt, _rx, corrupt_frames, _) = setup(engine, &bound_dir)?;
        let source = corrupt.state.view.source.as_ref().unwrap().id.clone();
        let command = engine.initial(&source);
        corrupt.request(Request {
            v: crate::WIRE_VERSION,
            request: "before-corrupt".into(),
            command: scoped(&corrupt, command),
        })?;
        let run = corrupt.state.view.runs.last().unwrap().id.clone();
        stop(&mut corrupt);
        let workflow = seed_bound_and_terminal(&mut corrupt, &run, &bound_dir.0)?;
        let number = run.rsplit(':').next().unwrap().parse::<u64>()?;
        let history = &corrupt.record_history;
        let write = history.db.begin_write()?;
        assert!(
            write
                .open_table(WORKFLOW_RUNS)?
                .remove((workflow.as_str(), number))?
                .is_some()
        );
        write.commit()?;
        let count = corrupt.state.view.runs.len();
        corrupt_frames.lock().unwrap().clear();
        assert!(
            corrupt
                .request(Request {
                    v: crate::WIRE_VERSION,
                    request: "corrupt-followup".into(),
                    command: scoped(&corrupt, engine.followup(&workflow, 3))
                })
                .is_err()
        );
        assert!(corrupt.operations.is_empty());
        assert!(corrupt_frames.lock().unwrap().is_empty());
        assert_eq!(corrupt.state.view.runs.len(), count);
        let read = corrupt.record_history.db.begin_read()?;
        assert!(read.open_table(STARTS)?.get("corrupt-followup")?.is_none());
    }
    Ok(())
}

#[test]
fn actual_owner_native_start_admission_and_failure_boundaries() -> crate::Result<()> {
    for engine in [Engine::Pi, Engine::Codex, Engine::OpenCode] {
        let directory = Directory::new("native-start")?;
        let (mut owner, _rx, _, _) = setup(engine, &directory)?;
        let scope = crate::tests::owner_scope(&owner);
        let source = owner.state.view.source.as_ref().unwrap().id.clone();
        owner.record_change(|edit, _| {
            let run = edit.id()?;
            edit.admit(
                &scope,
                "different-start-family",
                crate::model::Run {
                    id: run.clone(),
                    source: source.clone(),
                    kind: "answer".into(),
                    question: Some("Original fixture request".into()),
                    status: Status::Running,
                    output: Default::default(),
                    error: None,
                    corrections: Vec::new(),
                    ledger: None,
                },
                Launch::Fixture {
                    input_digest: "f".repeat(64),
                },
            )?;
            let mut record = edit
                .current_execution(&scope, &run)
                .and_then(|execution| edit.run(&execution, &run))?;
            record.status = Status::Complete;
            edit.current_execution(&scope, &record.id)
                .and_then(|execution| edit.put_run(&execution, record))?;
            Ok(((), Some(edit.project(&scope, Some(&run))?)))
        })?;
        let error = owner
            .command(
                "different-start-family",
                scoped(&owner, engine.initial(&source)),
            )
            .unwrap_err();
        assert!(
            !super::is_failure(error.as_ref()),
            "request reuse must be a refusal, not a storage failure: {error}"
        );
        assert!(owner.operations.is_empty());
    }
    actual_owner_native_starts_are_record_durable_and_snapshot_compatible()?;
    native_start_publication_failure_and_corrupt_followup_never_dispatch()?;
    Ok(())
}

#[test]
fn claude_keeps_the_saved_id_on_provider_error_but_retires_failed_starts() -> crate::Result<()> {
    check_claude_failure(None, false)?;
    check_claude_failure(Some(("error_during_execution", 0)), false)?;
    check_claude_failure(Some(("success", 1)), true)
}

fn check_claude_failure(result: Option<(&str, u32)>, reusable: bool) -> crate::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let directory = Directory::new("early-exit")?;
    let (mut owner, rx, _, _) = setup(Engine::Codex, &directory)?;
    let executable = if result.is_some() {
        let path = directory.0.join("claude");
        fs::write(&path, "#!/bin/sh\nread -r prompt\ncat result\nexit 1\n")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        path
    } else {
        fs::canonicalize("/usr/bin/true")?
    };
    owner.agent_save("save", 0, Profile::Claude {
        executable,
        workspace: directory.0.join("workspace"),
    })?;
    let source = owner.state.view.source.as_ref().unwrap().id.clone();
    let scope = owner.record_history.selection()?;
    owner.harness_start("start", &scope, crate::model::ConversationAction::HarnessPrompt {
        harness: "claude".into(), source, text: "hello".into(), mode: None,
    })?;
    let next = || rx.recv_timeout(std::time::Duration::from_secs(3));
    let Event::HarnessBound { run, workflow, session, ack, .. } = next()? else {
        panic!("expected binding");
    };
    if let Some((subtype, turns)) = result {
        let line = serde_json::json!({
            "type":"result", "subtype":subtype, "is_error":true, "num_turns":turns, "session_id":session
        });
        fs::write(directory.0.join("workspace/result"), format!("{line}\n"))?;
    }
    owner.harness_bound(&run, &workflow, session.clone(), None, None, false, ack)?;
    let Event::HarnessSettled { result, released, .. } = next()? else {
        panic!("expected settlement");
    };
    owner.agent_settled(&run, result, false, released)?;
    let saved = task(&mut owner, &run)?;
    assert_eq!(saved.run.status, Status::Failed);
    let resume = saved.workflow.binding.resume("claude");
    if reusable {
        assert_eq!(resume?, Some(session.as_str()));
    } else {
        assert!(resume.is_err());
    }
    Ok(())
}
