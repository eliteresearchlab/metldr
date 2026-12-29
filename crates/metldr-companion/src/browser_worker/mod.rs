mod engine;
mod fields;

pub(super) use fields::{Refusal, belongs_to};
pub(crate) use fields::Tools;
pub(crate) use metldr_browser_tools::{BROWSER_POLICY, Call, decode_call, definitions};

use crate::{
    Result,
    browser_io::{Client, Slot},
    flow::{Operation, Owner},
    https_profile::Profile,
    model::{Run, Status},
};
use serde_json::json;
use std::sync::{Arc, atomic::AtomicBool};

use metldr_chat_completions::Chat;
use metldr_google_interactions::Interactions;
use metldr_messages::Messages;
use metldr_responses::Responses;

/// The most browser steps in one task; the model answers with what it has after them.
const MAX_TOOL_CALLS: usize = 48;

enum Route {
    Messages(Profile),
    Responses(Profile),
    Google(Profile),
    Chat(Profile),
}

impl Route {
    fn public(&self) -> serde_json::Value {
        match self {
            Self::Messages(profile) => profile.public(),
            Self::Responses(Profile::Https { binding, .. }) => binding.public_responses(),
            Self::Responses(Profile::Fixture { .. }) => unreachable!("Responses requires HTTPS"),
            Self::Google(Profile::Https { binding, .. }) => binding.public_google(),
            Self::Google(Profile::Fixture { .. }) => unreachable!("Google requires HTTPS"),
            Self::Chat(Profile::Https { binding, .. }) => binding.public_chat_completions(),
            Self::Chat(Profile::Fixture { .. }) => unreachable!("Chat requires HTTPS"),
        }
    }
    fn launch(&self, digest: String) -> crate::agent_model::Launch {
        use crate::agent_model::Launch;
        match self {
            Self::Messages(Profile::Fixture { .. }) => Launch::Messages {
                input_digest: digest,
                model: crate::https_profile::FIXTURE_MODEL.into(),
            },
            Self::Messages(Profile::Https { binding, .. }) => Launch::ConfiguredMessages {
                input_digest: digest,
                binding: binding.clone(),
            },
            Self::Responses(Profile::Https { binding, .. }) => Launch::ConfiguredResponses {
                input_digest: digest,
                binding: binding.clone(),
            },
            Self::Google(Profile::Https { binding, .. }) => Launch::ConfiguredGoogle {
                input_digest: digest,
                binding: binding.clone(),
            },
            Self::Chat(Profile::Https { binding, .. }) => Launch::ConfiguredChat {
                input_digest: digest,
                binding: binding.clone(),
            },
            Self::Google(Profile::Fixture { .. }) => unreachable!("Google requires HTTPS"),
            Self::Responses(Profile::Fixture { .. }) => unreachable!("Responses requires HTTPS"),
            Self::Chat(Profile::Fixture { .. }) => unreachable!("Chat requires HTTPS"),
        }
    }
}

impl Owner {
    pub(super) fn browser_start(
        &mut self,
        id: &str,
        scope: &crate::history::Selection,
        source_id: &str,
        text: &str,
        fingerprint: Option<&str>,
    ) -> Result<()> {
        let profile = self
            .browser_route
            .clone()
            .ok_or("Messages browser route is unavailable")?;
        match &profile {
            Profile::Fixture { .. } if fingerprint.is_some() => {
                return Err("Messages fixture route does not accept a fingerprint".into());
            }
            Profile::Https { binding, .. } if fingerprint != Some(binding.fingerprint.as_str()) => {
                return Err("Messages route configuration changed".into());
            }
            _ => {}
        }
        self.start_browser(id, scope, source_id, text, Route::Messages(profile))
    }

    pub(super) fn responses_start(
        &mut self,
        id: &str,
        scope: &crate::history::Selection,
        source_id: &str,
        text: &str,
        fingerprint: &str,
    ) -> Result<()> {
        let profile = self
            .responses_route
            .clone()
            .ok_or("Responses browser route is unavailable")?;
        if !matches!(&profile, Profile::Https { binding, .. } if binding.fingerprint == fingerprint)
        {
            return Err("Responses route configuration changed".into());
        }
        self.start_browser(id, scope, source_id, text, Route::Responses(profile))
    }

    pub(super) fn google_start(
        &mut self,
        id: &str,
        scope: &crate::history::Selection,
        source_id: &str,
        text: &str,
        fingerprint: &str,
    ) -> Result<()> {
        let profile = self
            .google_route
            .clone()
            .ok_or("Google browser route is unavailable")?;
        if !matches!(&profile, Profile::Https { binding, .. } if binding.fingerprint == fingerprint)
        {
            return Err("Google route configuration changed".into());
        }
        self.start_browser(id, scope, source_id, text, Route::Google(profile))
    }

    pub(super) fn chat_start(
        &mut self,
        id: &str,
        scope: &crate::history::Selection,
        source_id: &str,
        text: &str,
        fingerprint: &str,
    ) -> Result<()> {
        let profile = self
            .chat_route
            .clone()
            .ok_or("Chat Completions browser route is unavailable")?;
        if !matches!(&profile, Profile::Https { binding, .. } if binding.fingerprint == fingerprint)
        {
            return Err("Chat Completions route configuration changed".into());
        }
        self.start_browser(id, scope, source_id, text, Route::Chat(profile))
    }

    fn start_browser(
        &mut self,
        id: &str,
        scope: &crate::history::Selection,
        source_id: &str,
        text: &str,
        route: Route,
    ) -> Result<()> {
        let identity = match &route {
            Route::Messages(Profile::Fixture { .. }) => {
                json!({"source":source_id,"text":text,"origin":self.fixture.as_ref().map(|fixture| fixture.origin.as_str()),"model":crate::https_profile::FIXTURE_MODEL})
            }
            _ => {
                json!({"source":source_id,"text":text,"origin":self.fixture.as_ref().map(|fixture| fixture.origin.as_str()),"route":route.public()})
            }
        };
        let digest = crate::agent_model::digest(&identity)?;
        let Some((run, source)) =
            self.admit_browser(id, scope, source_id, text, &digest, route.launch(digest.clone()))?
        else {
            return Ok(());
        };
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let client = Client {
            run: run.clone(),
            tx: self.tx.clone(),
        };
        let (slot, events) = Slot::new(source.page.tab);
        let instruction = text.to_owned();
        let worker = self.spawn_provider(&run, move |_, _, recorder| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(async {
                let page = &source.page;
                let mut tools =
                    Tools::new(client.clone(), page.into(), events, worker_stop.clone());
                let prompt = metldr_browser_tools::Prompt {
                    instruction: &instruction,
                    title: &page.title,
                    url: &page.url,
                    text: &page.text,
                };
                let (browser, stop) = (&mut tools, &worker_stop);
                let result = match &route {
                    Route::Messages(profile) => {
                        execute::<Messages>(profile, prompt, browser, &client, stop, recorder)
                            .await
                    }
                    Route::Responses(profile) => {
                        execute::<Responses>(profile, prompt, browser, &client, stop, recorder)
                            .await
                    }
                    Route::Google(profile) => {
                        execute::<Interactions>(
                            profile, prompt, browser, &client, stop, recorder,
                        )
                        .await
                    }
                    Route::Chat(profile) => {
                        execute::<Chat>(profile, prompt, browser, &client, stop, recorder).await
                    }
                };
                let detached = tools.close().await;
                match (result, detached) {
                    (_, Err(error)) => Err(error),
                    (Err(error), Ok(())) => Err(error),
                    (Ok(()), Ok(())) => Ok(()),
                }
            })
        });
        self.operations.insert(
            run.clone(),
            Operation {
                stop,
                worker,
                correction: None,
                browser_io: Some(Box::new(slot)),
            },
        );
        self.emit(self.started_reply(id, scope, &run)?)
    }
}

impl Owner {
    /// Saves a new browser run on the chat's page; `None` when this request already made one.
    pub(super) fn admit_browser(
        &mut self,
        id: &str,
        scope: &crate::history::Selection,
        source_id: &str,
        text: &str,
        digest: &str,
        launch: crate::agent_model::Launch,
    ) -> Result<Option<(String, crate::model::Source)>> {
        if self.duplicate(scope, id, digest)? {
            return Ok(None);
        }
        self.require_conversation(scope)?;
        if !self.operations.is_empty() {
            return Err("another run is active".into());
        }
        if !metldr_conversation::valid_question(text) {
            return Err("invalid browser task instruction".into());
        }
        self.record_change(|edit, _| {
            let source = edit
                .selected_source(scope)?
                .filter(|source| source.id == source_id)
                .ok_or("browser task source is stale")?;
            let run = edit.id()?;
            edit.admit(
                scope,
                id,
                Run {
                    id: run.clone(),
                    source: source.id.clone(),
                    kind: "browser".into(),
                    question: Some(text.into()),
                    status: Status::Running,
                    output: metldr_conversation::Content::native(),
                    error: None,
                    corrections: Vec::new(),
                    ledger: None,
                },
                launch,
            )?;
            let projection = edit.project(scope, Some(&run))?;
            Ok((Some((run, source)), Some(projection)))
        })
    }
}

async fn execute<W: metldr_sse::Wire>(
    profile: &Profile,
    prompt: metldr_browser_tools::Prompt<'_>,
    tools: &mut Tools,
    client: &Client,
    stop: &AtomicBool,
    recorder: &mut crate::ledger::Recorder,
) -> Result<()> {
    let mut conversation = profile.client::<W>()?.start(prompt);
    let mut output = crate::direct_output::DirectOutput::new(&client.run, &client.tx);
    let mut remaining = MAX_TOOL_CALLS;
    loop {
        let request = conversation.needs_request();
        if request {
            recorder.begin_step();
        }
        let invocation = conversation
            .next(stop, remaining, |event| {
                recorder.text();
                output.accept(event)
            })
            .await?;
        if request {
            recorder.end_step(conversation.usage(), invocation.is_some());
        }
        let Some(invocation) = invocation else {
            return Ok(());
        };
        remaining -= invocation.call.step_count();
        let result = match tools
            .dispatch(&invocation.id, invocation.call, stop, None)
            .await
        {
            Ok(result) => result,
            Err(error) if error.is::<Refusal>() => {
                std::sync::Arc::new(json!({"error": error.to_string()}))
            }
            Err(error) => return Err(error),
        };
        conversation.submit_tool_result(&result)?;
    }
}
