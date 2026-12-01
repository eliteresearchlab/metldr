use crate::{
    Result,
    agent_model::{Launch, Profile, digest},
    model::Store,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn browser_actions(actions: &BTreeMap<String, crate::browser_action::Action>) -> Value {
    Value::Array(
        actions
            .values()
            .map(|action| {
                let p = &action.proposal;
                let phase = match &action.state {
                    crate::browser_action::Phase::Pending => "pending",
                    crate::browser_action::Phase::Approved => "approved",
                    crate::browser_action::Phase::Dispatching => "dispatching",
                    crate::browser_action::Phase::Settled { .. } => "settled",
                };
                let mut value = json!({"id":action.id,"revision":action.revision,"run":p.run,
                    "tab":p.binding.tab,"document":p.binding.document,"url":p.url,"phase":phase});
                match &p.intent {
                    crate::browser_action::Intent::Navigate { destination } => {
                        value["kind"] = json!("navigate");
                        value["destination"] = json!(destination);
                    }
                    crate::browser_action::Intent::Act {
                        tool,
                        args,
                        elements,
                    } => {
                        value["kind"] = json!("act");
                        value["tool"] = json!(tool);
                        value["args"] = args.clone();
                        value["elements"] = json!(elements);
                    }
                    crate::browser_action::Intent::Secret {
                        element,
                        secret,
                        reference,
                        expires_at_ms,
                    } => {
                        value["kind"] = json!("enter_secret");
                        value["element"] = json!(element);
                        value["secret"] = json!(secret);
                        value["reference"] = json!(reference);
                        value["expires_at_ms"] = json!(expires_at_ms);
                    }
                }
                if let crate::browser_action::Phase::Settled { outcome } = &action.state {
                    use crate::browser_action::Outcome;
                    value["outcome"] = json!(match outcome {
                        Outcome::Navigated { .. } => "verified",
                        Outcome::Acted { .. } => "acted",
                        Outcome::SecretEntered { .. } => "secret_entered",
                        Outcome::Prevented { .. } => "prevented",
                        Outcome::Uncertain { .. } => "uncertain",
                    });
                    match outcome {
                        Outcome::Prevented { reason } | Outcome::Uncertain { reason } => {
                            value["reason"] = json!(reason);
                        }
                        Outcome::Acted { result } => value["result"] = json!(result),
                        _ => {}
                    }
                }
                value
            })
            .collect(),
    )
}

pub(super) fn render(
    state: &Store,
    profile: Option<&Profile>,
    codex_profile: Option<&crate::codex_model::Profile>,
    harness_profiles: &BTreeMap<&'static str, crate::harness_model::Profile>,
    native_permissions: &std::collections::BTreeMap<String, crate::flow::PendingPermission>,
    pi_ui: &BTreeMap<String, crate::pi_ui::State>,
    codex_input: &BTreeMap<String, crate::codex_input::State>,
    browser_route: Option<&crate::https_profile::Profile>,
    responses_route: Option<&crate::https_profile::Profile>,
    google_route: Option<&crate::https_profile::Profile>,
    chat_route: Option<&crate::https_profile::Profile>,
    fixture_available: bool,
    native_choices: Option<&crate::history::NativeChoices>,
) -> Result<Value> {
    let mut view = serde_json::to_value(&state.view)?;
    view["pi_ui"] = state
        .view
        .runs
        .iter()
        .find_map(|run| pi_ui.get_key_value(&run.id))
        .map(|(run, ui)| ui.public(run))
        .transpose()?
        .unwrap_or(Value::Null);
    view["codex_input"] = state
        .view
        .runs
        .iter()
        .find_map(|run| codex_input.get_key_value(&run.id))
        .map(|(run, input)| input.public(run))
        .transpose()?
        .unwrap_or(Value::Null);
    view["fixture_available"] = json!(fixture_available);
    view["browser_route"] = browser_route
        .map(|route| route.public())
        .unwrap_or(Value::Null);
    view["responses_route"] = match responses_route {
        Some(crate::https_profile::Profile::Https { binding, .. }) => binding.public_responses(),
        _ => Value::Null,
    };
    view["google_route"] = match google_route {
        Some(crate::https_profile::Profile::Https { binding, .. }) => binding.public_google(),
        _ => Value::Null,
    };
    view["chat_route"] = match chat_route {
        Some(crate::https_profile::Profile::Https { binding, .. }) => {
            binding.public_chat_completions()
        }
        _ => Value::Null,
    };
    if !state.browser_actions.is_empty() {
        view["browser_actions"] = browser_actions(&state.browser_actions);
    }
    for run in view["runs"].as_array_mut().ok_or("invalid internal view")? {
        let record = state
            .view
            .runs
            .iter()
            .find(|record| Some(record.id.as_str()) == run["id"].as_str())
            .ok_or("missing run")?;
        *run = run_record(state, record)?;
        run["corrections"] = crate::native_correction::public(record, true);
    }
    let fingerprint = profile.map(digest).transpose()?;
    view["pi_profile"] = match (profile, &fingerprint) {
        (Some(p), Some(f)) => json!({"fingerprint":f,"provider":p.provider,"model":p.model}),
        _ => Value::Null,
    };
    view["agent_sessions"]=Value::Array(state.workflows.iter().map(|(id,w)| {
        let ready=fingerprint.as_deref()==Some(&w.fingerprint) && state.view.runs.iter().any(|r|r.id==w.last_run && r.status.terminal()) && w.binding.resume_path().is_ok_and(|path|path.is_some());
        json!({"workflow":id,"source":w.source.id,"profile":w.fingerprint,"revision":w.revision,"ready":ready})
    }).collect());
    let fingerprint = codex_profile.map(digest).transpose()?;
    view["codex_profile"] = fingerprint
        .as_ref()
        .map(|fingerprint| json!({"fingerprint":fingerprint}))
        .unwrap_or(Value::Null);
    view["codex_sessions"] = Value::Array(state.codex_workflows.iter().map(|(id,w)| {
        let ready = fingerprint.as_deref() == Some(&w.fingerprint) && state.view.runs.iter().any(|r|r.id == w.last_run && r.status.terminal()) && w.binding.resume().is_ok_and(|id|id.is_some());
        json!({"workflow":id,"source":w.source.id,"profile":w.fingerprint,"revision":w.revision,"ready":ready})
    }).collect());
    // Harnesses on the generic path, each under its registry key: the ready profile's
    // fingerprint, and the saved sessions a later turn can continue.
    for (key, profile) in harness_profiles {
        let fingerprint = digest(profile)?;
        view[format!("{key}_profile")] = json!({"fingerprint":fingerprint});
        view[format!("{key}_sessions")] = Value::Array(state.harness_workflows.iter().filter(|(_, w)| w.harness == *key).map(|(id,w)| {
            let ready = fingerprint == w.fingerprint && state.view.runs.iter().any(|r|r.id == w.last_run && r.status.terminal()) && w.binding.resume(&w.harness).is_ok_and(|id|id.is_some());
            json!({"workflow":id,"source":w.source.id,"profile":w.fingerprint,"revision":w.revision,"ready":ready})
        }).collect());
    }
    for key in ["opencode", "claude"] {
        if !harness_profiles.contains_key(key) {
            view[format!("{key}_profile")] = Value::Null;
        }
    }
    view["native_permissions"] = Value::Array(native_permissions.iter().filter(|(_,pending)| {
        state.view.runs.iter().any(|run| run.id == pending.run)
    }).map(|(request,pending)| {
        let details=&pending.details;
        json!({"run":pending.run,"request":request,"agent":details["agent"],"tool":details["tool"],"title":details["title"],"input":details["input"],"options":details["options"]})
    }).collect());
    if let Some(choices) = native_choices {
        choices.apply(&mut view)?;
    }
    Ok(view)
}

pub(super) fn run_record(state: &Store, record: &crate::model::Run) -> Result<Value> {
    let mut run = serde_json::to_value(record)?;
    run["corrections"] = crate::native_correction::public(record, false);
    let projection = record.output.projection();
    run["output"] = json!(projection.output);
    run["conversation"] = serde_json::to_value(projection.conversation)?;
    let launch = state.launches.get(&record.id).ok_or("missing launch")?;
    run["route"] = match launch {
        Launch::Messages { model, .. } => json!({"kind":"messages","model":model}),
        Launch::ConfiguredMessages { binding, .. } => binding.public(),
        Launch::ConfiguredResponses { binding, .. } => binding.public_responses(),
        Launch::ConfiguredGoogle { binding, .. } => binding.public_google(),
        Launch::ConfiguredChat { binding, .. } => binding.public_chat_completions(),
        Launch::Text {
            protocol, binding, ..
        } => json!({
            "kind":"text",
            "protocol":protocol.name(),
            "endpoint":binding.endpoint,
            "model":binding.model,
            "revision":binding.revision,
            "fingerprint":binding.fingerprint
        }),
        Launch::LegacyUnspecified => json!({"kind":"legacy_unspecified"}),
        Launch::Fixture { .. } => json!({"kind":"fixture"}),
        Launch::Pi { workflow, .. } => {
            let w = state.workflows.get(workflow).ok_or("missing workflow")?;
            json!({"kind":"pi","workflow":workflow,"provider":w.profile.provider,"model":w.profile.model})
        }
        Launch::Codex {
            workflow,
            selection,
            ..
        } => {
            json!({"kind":"codex","workflow":workflow,"provider":selection.as_ref().map(|s|&s.provider),"model":selection.as_ref().map(|s|&s.model)})
        }
        Launch::Harness {
            harness,
            workflow,
            selection,
            ..
        } => json!({"kind":"harness","harness":harness,"workflow":workflow,"model":selection.as_ref().map(|s|&s.model),"mode":selection.as_ref().map(|s|&s.mode)}),
    };
    run["activity"] = match launch.activity() {
        Some(activity) => serde_json::to_value(activity)?,
        None => json!([]),
    };
    Ok(run)
}
