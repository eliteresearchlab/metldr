//! A plain loopback model that the owner checks drive runs with. Only tests build it.

use crate::{
    Result,
    agent_model::{Launch, digest},
    flow::{Event, Operation, Owner},
    history::Selection,
    model::{ConversationAction, Run, Source, Status, check_page_fields},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, atomic::AtomicBool},
    thread,
};

impl Owner {
    pub(crate) fn fixture_start(
        &mut self,
        id: &str,
        scope: &Selection,
        start: ConversationAction,
    ) -> Result<()> {
        let fixture = self.fixture.as_ref().ok_or("fixture is not configured")?;
        let origin = fixture.origin.clone();
        let address = fixture.address;
        let input_digest =
            digest(&json!({"command":&start,"origin":origin,"model":"metldr-fixture"}))?;
        if self.duplicate(scope, id, &input_digest)? {
            return Ok(());
        }
        self.require_conversation(scope)?;
        if !self.operations.is_empty() {
            return Err("another run is active".into());
        }
        let (run, body) = self.record_change(|edit, _| {
            let (kind, question) = match start {
                ConversationAction::Summarize { page } => {
                    check_fixture_page(&page, &origin)?;
                    edit.new_source(scope, page)?;
                    ("summary", None)
                }
                ConversationAction::Ask { source, text } => {
                    check_question(&text)?;
                    if edit
                        .selected_source(scope)?
                        .is_none_or(|saved| saved.id != source)
                    {
                        return Err("source is not current saved source".into());
                    }
                    ("answer", Some(text))
                }
                _ => return Err("invalid fixture command".into()),
            };
            let source = edit.selected_source(scope)?.ok_or("no selected source")?;
            let context = edit.fixture_context(scope, &source.id)?;
            let body = fixture_body(&source, kind, question.as_deref(), context.iter())?;
            let run = edit.id()?;
            edit.admit(
                scope,
                id,
                Run {
                    id: run.clone(),
                    source: source.id,
                    kind: kind.into(),
                    question,
                    status: Status::Running,
                    output: Default::default(),
                    error: None,
                    corrections: Vec::new(),
                    ledger: None,
                },
                Launch::Fixture { input_digest },
            )?;
            Ok(((run.clone(), body), Some(edit.project(scope, Some(&run))?)))
        })?;
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker_run = run.clone();
        let tx = self.tx.clone();
        let worker = thread::spawn(move || {
            let result = crate::provider::provider(address, &body, &worker_run, &worker_stop, &tx)
                .map_err(|e| e.to_string());
            let _ = tx.send(Event::Settled {
                run: worker_run,
                result,
                ledger: None,
            });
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

fn check_question(text: &str) -> Result<()> {
    if !metldr_conversation::valid_question(text) {
        return Err("invalid question".into());
    }
    Ok(())
}

fn check_fixture_page(page: &crate::model::Page, origin: &str) -> Result<()> {
    check_page_fields(page)?;
    if page.url != format!("{origin}/article") && page.url != format!("{origin}/decoy") {
        return Err("page is outside the owned fixture grant".into());
    }
    Ok(())
}

fn fixture_body<'a>(
    source: &Source,
    kind: &str,
    question: Option<&str>,
    history: impl Iterator<Item = &'a Run>,
) -> Result<Value> {
    let mut history: Vec<_> = history
        .map(|run| json!({"kind":run.kind,"question":run.question,"output":run.output.text()}))
        .collect();
    loop {
        let body = json!({"model":"metldr-fixture","instruction":if kind == "summary" {"summarize"} else {"answer"},
            "source":{"title":source.page.title,"url":source.page.url,"text":source.page.text},"question":question,"history":history});
        if serde_json::to_vec(&body)?.len() <= 32768 {
            return Ok(body);
        }
        if history.is_empty() {
            return Err("fixture source and request exceed the input limit".into());
        }
        history.remove(0);
    }
}
