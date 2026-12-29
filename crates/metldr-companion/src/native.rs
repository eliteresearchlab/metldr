mod config;
mod install;
mod installation;
pub(super) use config::Fixture;
pub(super) use installation::{apps_root, private_folder};

#[cfg(test)]
pub(super) use crate::wire::read_frame;
#[cfg(test)]
pub(super) use config::{parse_bootstrap_config, valid_parent_window_arg};

use crate::{
    Result,
    flow::{Event, Owner, drain_texts},
    history::History,
    transport::{Action, Transport},
};
use config::{Config, Mode};
use std::{
    sync::{
        atomic::Ordering,
        mpsc::{self, RecvTimeoutError},
    },
    time::Instant,
};

pub(super) fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(result) = install::command(&args) {
        return result;
    }
    #[cfg(unix)]
    if let [command, flag, app] = args.as_slice()
        && (command.as_str(), flag.as_str()) == ("mcp", "--app")
    {
        return crate::apps::bridge(app);
    }
    let config = Config::load(&args)?;
    if let Mode::Bridge = config.mode {
        let bridge = config
            .bridge
            .as_ref()
            .ok_or("bridge configuration absent")?;
        return crate::transport::bridge(
            &bridge.socket,
            &bridge.capability,
            &config.extension_origin,
        );
    }
    let (disk, mut history) = History::load(config.state.clone())?;
    let scope = history.selection()?;
    let state = history.edit(|edit| edit.project(&scope, None))?;
    let mut agent_runtime = crate::agent_settings::Runtime::default();
    agent_runtime.apps = crate::apps::Runtime::open(&config.state);
    for kind in crate::agent_settings::Kind::ALL {
        if matches!(
            state.agent_settings.slot(kind).selection,
            crate::agent_settings::Selection::Unmanaged
        ) && let Some(profile) = config.agent_profile(kind)?
        {
            agent_runtime.profiles.insert(kind.harness().key, profile);
        }
    }
    let transport = match config.mode {
        Mode::Stdio => Transport::stdio(),
        Mode::SocketOwner => {
            let bridge = config.bridge.ok_or("owner bridge configuration absent")?;
            Transport::socket(bridge.socket, bridge.capability, config.extension_origin)?
        }
        Mode::Bridge => unreachable!(),
    };
    use crate::provider_settings::Protocol;
    let browser_route = if state.providers.managed(Protocol::Messages) {
        None
    } else {
        config
            .browser_route
            .map(|r| r.bind(config.fixture.as_ref().map(|fixture| fixture.address)))
            .transpose()?
    };
    let responses_route = if state.providers.managed(Protocol::Responses) {
        None
    } else {
        config
            .responses_route
            .map(|r| r.bind_responses(config.fixture.as_ref().map(|fixture| fixture.address)))
            .transpose()?
    };
    let google_route = if state.providers.managed(Protocol::GoogleInteractions) {
        None
    } else {
        config
            .google_route
            .map(|r| r.bind_google(config.fixture.as_ref().map(|fixture| fixture.address)))
            .transpose()?
    };
    let chat_route = if state.providers.managed(Protocol::ChatCompletions) {
        None
    } else {
        config
            .chat_route
            .map(|r| {
                r.bind_chat_completions(config.fixture.as_ref().map(|fixture| fixture.address))
            })
            .transpose()?
    };
    let (tx, rx) = mpsc::sync_channel(64);
    let mut owner = Owner {
        agent_runtime,
        fixture: config.fixture,
        browser_route,
        responses_route,
        google_route,
        chat_route,
        ..Owner::new(transport, disk, state, history, tx)
    };
    owner.persist_records(|edit, scope| {
        edit.recover(scope)?;
        Ok(((), Some(edit.project_latest(scope)?)))
    })?;
    owner.transport.start(owner.tx.clone())?;
    owner.refresh_agent_profiles();
    // Without its socket a connected app is told to ask for metldr; the chats work as before.
    let _ = owner.agent_runtime.apps.listen(&owner.tx);
    if owner.state.providers.slots.values().any(|s| {
        matches!(
            s.selection,
            crate::provider_settings::Selection::Configured { .. }
        )
    }) || !owner.state.providers.retired.is_empty()
    {
        owner.provider_load(None)?;
    }
    owner.reply_view(None, "ready", true)?;
    #[cfg(target_os = "linux")]
    let mut updates = config.updates;
    #[cfg(target_os = "linux")]
    if updates.is_some() {
        owner.transport.emit(install::update::query())?;
    }
    let mut closed = false;
    let mut input_error = None;
    // The first event drained behind a streamed delta batch that was not a delta for that run.
    // It is handled next, so events keep their order.
    let mut carried: Option<Event> = None;
    let mut next_text = Instant::now();
    loop {
        // Each check returns when it is next due. Everything else wakes the owner through `tx`.
        let deadline = [
            owner.history_pins.expire_idle(Instant::now()),
            owner.expire_secret_entry(),
            owner.settings.check_deadline()?,
            if closed { None } else { owner.transport.poll(&owner.tx)? },
        ]
        .into_iter()
        .flatten()
        .min();
        if closed
            && carried.is_none()
            && owner.operations.is_empty()
            && owner.settings.job.is_none()
        {
            break;
        }
        let event = if let Some(event) = carried.take() {
            event
        } else if let Some(at) = deadline {
            let wait = at.saturating_duration_since(Instant::now());
            match rx.recv_timeout(wait) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(error) => return Err(error.into()),
            }
        } else {
            rx.recv()?
        };
        match event {
            Event::CorrectionReady { run, target } => owner.correction_ready(&run, target)?,
            Event::CorrectionDispatch {
                run,
                request,
                target,
                ack,
            } => {
                owner.correction_dispatch(&run, &request, target, ack)?;
            }
            Event::CorrectionFinished {
                run,
                request,
                outcome,
            } => {
                owner.correction_finished(&run, &request, outcome)?;
            }
            Event::CorrectionClosed { run } => owner.correction_closed(&run)?,
            Event::AppCall(call) => owner.app_call(call)?,
            Event::Provider(completion) => owner.provider_completed(completion)?,
            Event::BrowserIo(call) => owner.browser_io_call(call)?,
            Event::Browser(event) => owner.browser_event(event)?,
            Event::BrowserSettings { run, ack } => owner.browser_settings_read(&run, ack)?,
            Event::Input(input) => match owner.transport.input(input)? {
                Action::Connected => {
                    owner.invalidate_history();
                    owner.subscribers.clear();
                    if !closed {
                        owner.reply_view(None, "ready", true)?;
                    }
                }
                #[cfg(target_os = "linux")]
                Action::Request(request) if !closed && install::update::receive(&mut updates, &request) => {}
                Action::Request(request) if !closed => owner.request(request)?,
                Action::Detached => {
                    owner.invalidate_history();
                    owner.subscribers.clear();
                    owner.disconnect_pi_ui()?;
                    owner.disconnect_codex_input()?;
                    let runs: Vec<_> = owner
                        .operations
                        .iter()
                        .filter(|(_, operation)| operation.browser_io.is_some())
                        .map(|(run, _)| run.clone())
                        .collect();
                    for run in runs {
                        owner.browser_io_finish(&run);
                        owner.cancel_browser_approval(&run);
                        owner.cancel_native_permissions(&run);
                    }
                }
                Action::Shutdown(error) => {
                    owner.invalidate_history();
                    owner.disconnect_pi_ui()?;
                    owner.disconnect_codex_input()?;
                    for operation in owner.operations.values_mut() {
                        drop(operation.browser_io.take());
                    }
                    closed = true;
                    input_error = error;
                    for operation in owner.operations.values() {
                        operation.stop.store(true, Ordering::Release);
                    }
                    let runs: Vec<_> = owner.operations.keys().cloned().collect();
                    for run in runs {
                        owner.cancel_browser_approval(&run);
                        owner.cancel_native_permissions(&run);
                    }
                }
                _ => (),
            },
            Event::Text { run, change } => {
                let (changes, next) = drain_texts(&rx, &run, change, next_text);
                carried = next;
                let start = Instant::now();
                owner.texts(&run, changes)?;
                // An update carries the whole answer, so a long one waits for more text.
                next_text = Instant::now() + 4 * start.elapsed();
            }
            Event::Presentation { run, update, ack } => owner.presentation(&run, update, ack)?,
            Event::Settled {
                run,
                result,
                ledger,
            } => owner.settled(&run, result, ledger, closed)?,
            Event::ToolProgress { run, call } => owner.tool_progress(&run, call)?,
            Event::PiUi { run, change } => owner.pi_ui_change(&run, change)?,
            Event::CodexInput {
                run,
                key,
                prompt,
                answer,
            } => owner.codex_input_offer(&run, key, prompt, answer)?,
            Event::CodexInputWithdraw { run, key } => owner.codex_input_withdraw(&run, &key)?,
            Event::NativePermission {
                run,
                key,
                details,
                ack,
            } => owner.native_permission(&run, key, details, ack)?,
            Event::NativePermissionResolved { run, key } => {
                owner.native_permission_resolved(&run, key)?
            }
            Event::HarnessSettled {
                run,
                result,
                released,
            } => owner.agent_settled(&run, result, closed, released)?,
            Event::HarnessBound {
                run,
                workflow,
                session,
                native,
                selection,
                sticky,
                ack,
            } => owner.harness_bound(&run, &workflow, session, native, selection, sticky, ack)?,
            Event::HarnessActivity { run, activity } => owner.harness_activity(&run, activity)?,
        }
        owner.end_revoked_loan()?;
    }
    drop(rx);
    owner.transport.finish()?;
    if let Some(error) = input_error {
        return Err(error.into());
    }
    Ok(())
}
