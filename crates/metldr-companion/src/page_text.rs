use crate::{
    Result,
    flow::{Operation, Owner},
    history::Selection,
    https_profile::Profile,
    model::{Run, Source, Status},
    provider_settings::Protocol,
};
use metldr_core::page::ANSWER;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::{Arc, atomic::AtomicBool};

const INPUT_MAX: usize = 131_072;

#[cfg(test)]
mod checks;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Prompt {
    Summary,
    Answer { text: String },
}

impl Prompt {
    fn question(&self) -> Option<&str> {
        match self {
            Self::Summary => None,
            Self::Answer { text } => Some(text),
        }
    }
}

fn input(history: &[Run], source: &Source, prompt: &Prompt) -> Result<String> {
    // Escaping can only grow the text. If a turn cannot fit, no older turn survives.
    let mut remaining = INPUT_MAX;
    let mut turns = Vec::with_capacity(history.len());
    for run in history.iter().rev() {
        let output = run.output.text();
        let Some(left) = remaining.checked_sub(output.len()) else {
            break;
        };
        remaining = left;
        turns.push(json!({"kind":run.kind,"question":run.question,"output":output}));
    }
    turns.reverse();
    let mut body = json!({"request":prompt,"source":{"title":source.page.title,
        "url":source.page.url,"text":source.page.text},"history":[]});
    body["history"] = serde_json::Value::Array(turns);
    loop {
        let input = body.to_string();
        if input.len() <= INPUT_MAX {
            return Ok(input);
        }
        let turns = body["history"].as_array_mut().expect("history is an array");
        if turns.is_empty() {
            return Err("saved page and request exceed the text context limit".into());
        }
        turns.remove(0);
    }
}

impl Owner {
    pub(super) fn page_text_start(
        &mut self,
        id: &str,
        scope: &Selection,
        source_id: &str,
        protocol: Protocol,
        fingerprint: &str,
        prompt: Prompt,
    ) -> Result<()> {
        if prompt
            .question()
            .is_some_and(|text| !metldr_conversation::valid_question(text))
        {
            return Err("invalid page question".into());
        }
        let profile = self
            .provider_route(protocol)
            .cloned()
            .ok_or("page question provider is unavailable")?;
        let binding = match &profile {
            Profile::Https { binding, .. } if binding.fingerprint == fingerprint => binding.clone(),
            _ => return Err("page question provider changed; choose it again".into()),
        };
        let digest = crate::agent_model::digest(&json!({"operation":"page_text",
            "source":source_id,"protocol":protocol,"binding":binding,"prompt":prompt}))?;
        if self.duplicate(scope, id, &digest)? {
            return Ok(());
        }
        self.require_conversation(scope)?;
        let unavailable = !self.operations.is_empty();
        let (run, input) = self.record_change(|edit, _| {
            if unavailable {
                return Err("another run is active".into());
            }
            let source = edit
                .selected_source(scope)?
                .filter(|source| source.id == source_id)
                .ok_or("page question source is not the current saved page")?;
            let history = edit.text_context(scope, &source.id, protocol, fingerprint)?;
            let input = input(&history, &source, &prompt)?;
            let run = edit.id()?;
            let record = Run {
                id: run.clone(),
                source: source_id.into(),
                kind: if matches!(prompt, Prompt::Summary) {
                    "summary"
                } else {
                    "answer"
                }
                .into(),
                question: prompt.question().map(str::to_owned),
                status: Status::Running,
                output: metldr_conversation::Content::native(),
                error: None,
                corrections: Vec::new(),
                ledger: None,
            };
            edit.admit(
                scope,
                id,
                record,
                crate::agent_model::Launch::Text {
                    input_digest: digest.clone(),
                    protocol,
                    binding: binding.clone(),
                },
            )?;
            let projected = edit.project(scope, Some(&run))?;
            Ok(((run, input), Some(projected)))
        })?;
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = self.spawn_provider(&run, move |worker_run, tx, recorder| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(async {
                let mut output = crate::direct_output::DirectOutput::new(worker_run, tx);
                recorder.begin_step();
                let mut emit = |event| {
                    recorder.text();
                    output.accept(event)
                };
                let usage = match protocol {
                    Protocol::ChromeAi => {
                        return Err("Chrome's built-in model runs in the extension".into());
                    }
                    Protocol::SystemOne => {
                        return Err("a decision connection cannot answer page questions".into());
                    }
                    Protocol::Messages => {
                        profile
                            .client::<metldr_messages::Messages>()?
                            .text(ANSWER, &input, &worker_stop, &mut emit)
                            .await?
                    }
                    Protocol::Responses => {
                        drop(emit);
                        return crate::presentation::run(
                            profile.client()?,
                            ANSWER,
                            &input,
                            worker_run,
                            tx,
                            &worker_stop,
                            &mut output,
                            recorder,
                        )
                        .await;
                    }
                    Protocol::GoogleInteractions => {
                        profile
                            .client::<metldr_google_interactions::Interactions>()?
                            .text(ANSWER, &input, &worker_stop, &mut emit)
                            .await?
                    }
                    Protocol::ChatCompletions => {
                        profile
                            .client::<metldr_chat_completions::Chat>()?
                            .text(ANSWER, &input, &worker_stop, &mut emit)
                            .await?
                    }
                };
                recorder.end_step(Some(usage), false);
                Ok(())
            })
        });
        self.operations.insert(
            run.clone(),
            Operation {
                stop,
                worker,
                correction: None,
                browser_io: None,
            },
        );
        self.emit(self.started_reply(id, scope, &run)?)
    }
}
