use super::*;
use crate::model::{CodexFormField, CodexInputPrompt, CodexInputView, RunStatus};
use serde_json::{Map, Value, json};

mod answer;
mod display;
pub use answer::{UiCodexAnswer, UiCodexFieldAnswer, UiCodexQuestionAnswer};
pub use display::UiCodexSnapshot;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Key {
    run: RunId,
    request: RunId,
}
impl Key {
    pub(super) fn offered(&self, ui: Option<&CodexInputView>) -> bool {
        ui.is_some_and(|ui| {
            ui.run == self.run && ui.pending.iter().any(|p| p.request == self.request)
        })
    }
}

pub(super) type Operation = reply::Operation<Key>;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct State {
    connected: bool,
    stale: bool,
    ready: bool,
    recovery_required: bool,
    running: bool,
    ui: Option<CodexInputView>,
    operation: Operation,
}
impl State {
    fn read(core: &Core) -> Self {
        let view = core.page.view.borrow();
        let ui = view.codex_input.clone();
        let running = ui
            .as_ref()
            .and_then(|ui| view.runs.iter().find(|r| r.id == ui.run))
            .is_some_and(|run| {
                run.route.is_harness("codex") && run.status == RunStatus::Running
            });
        Self {
            connected: core.flow().is_connected(),
            stale: core.page.invalidated.get()
                || view.selection != core.scope
                || !core
                    .page
                    .current
                    .borrow()
                    .upgrade()
                    .is_some_and(|p| std::ptr::eq(p.as_ref(), core)),
            ready: core.owner.borrow().readable().is_ok()
                && !core.page.recovery.borrow().active()
                && !matches!(*core.owner.borrow(), Owner::Uncertain),
            recovery_required: matches!(*core.owner.borrow(), Owner::Uncertain),
            running,
            ui,
            operation: core.codex_operation.borrow().clone(),
        }
    }
    fn enabled(&self) -> bool {
        self.connected
            && !self.stale
            && self.ready
            && self.running
            && matches!(self.operation, Operation::Idle)
    }
}

impl Core {
    pub(super) fn rune_codex_requests(
        &self,
    ) -> (
        Vec<(RunId, crate::model::CodexInputPending, bool)>,
        Option<String>,
    ) {
        let state = State::read(self);
        let notice = UiCodexSnapshot {
            state: state.clone(),
        }
        .notice();
        let enabled = state.enabled();
        let rows = state
            .ui
            .map(|ui| {
                ui.pending
                    .into_iter()
                    .map(|pending| (ui.run.clone(), pending, enabled))
                    .collect()
            })
            .unwrap_or_default();
        (rows, notice)
    }

    pub(super) fn rune_codex_reply(
        self: &Rc<Self>,
        run: RunId,
        request: RunId,
        answer: UiCodexAnswer,
        tx: &mut ::rune::Tx,
    ) -> Result<impl Future<Output = Result<(), FlowError>> + 'static, FlowError> {
        let action = match &answer.kind {
            answer::Kind::Questions(_) => "questions",
            answer::Kind::Form(_) => "form",
            answer::Kind::Skip => "skip",
            answer::Kind::Allow => "allow",
            answer::Kind::Deny => "deny",
            answer::Kind::Cancel => "cancel",
        };
        if !tx.consume_activation(&rune_reply_key("codex", &run, &request, action)) {
            return Err(FlowError::InvalidInput(
                "Use a current action to answer the request.".into(),
            ));
        }
        self.reserve_codex_reply(Key { run, request }, answer)
    }

    fn reserve_codex_reply(
        self: &Rc<Self>,
        key: Key,
        answer: UiCodexAnswer,
    ) -> Result<impl Future<Output = Result<(), FlowError>> + 'static, FlowError> {
        let state = State::read(self);
        let prompt = state
            .ui
            .as_ref()
            .filter(|ui| ui.run == key.run)
            .and_then(|ui| ui.pending.iter().find(|p| p.request == key.request))
            .map(|p| &p.prompt)
            .ok_or_else(|| {
                FlowError::InvalidInput("This Codex request is no longer available.".into())
            })?;
        if !state.enabled() {
            return Err(FlowError::InvalidInput(
                "This Codex reply is no longer available.".into(),
            ));
        }
        let reply = answer
            .validate(prompt)
            .and_then(ValidatedReply::bounded)
            .map_err(FlowError::InvalidInput)?;
        *self.codex_operation.borrow_mut() = Operation::Sending(key.clone());
        self.page.notify();
        let core = Rc::clone(self);
        Ok(async move {
            let result = core
                .flow()
                .codex_input_reply(
                    core.scope.clone(),
                    key.run.clone(),
                    key.request.clone(),
                    reply,
                )
                .await;
            core.settle(&core.codex_operation, key, result)
        })
    }
}

struct ValidatedReply {
    companion: Value,
    native: Value,
}

impl ValidatedReply {
    fn bounded(self) -> Result<Value, String> {
        if serde_json::to_vec(&self.native).map_or(true, |bytes| bytes.len() > 16 * 1024) {
            return Err("Shorten the answer. Codex accepts up to 16 KiB.".into());
        }
        Ok(self.companion)
    }
}

impl UiCodexAnswer {
    fn validate(self, prompt: &CodexInputPrompt) -> Result<ValidatedReply, String> {
        use answer::Kind;
        match (self.kind, prompt) {
            (Kind::Skip, CodexInputPrompt::Questions { .. }) => Ok(ValidatedReply {
                companion: json!({"kind":"questions","value":{}}),
                native: json!({"answers":{}}),
            }),
            (Kind::Questions(rows), CodexInputPrompt::Questions { questions, .. }) => {
                let mut values = Map::new();
                let mut native = Map::new();
                for row in rows {
                    let question = questions
                        .iter()
                        .find(|q| q.id == row.id)
                        .ok_or("Unknown question.")?;
                    if values.contains_key(&row.id) {
                        return Err("Question IDs must be unique.".into());
                    }
                    if row.values.is_empty() || row.values.len() > 16 {
                        return Err("Choose between 1 and 16 answers for every question.".into());
                    }
                    for value in &row.values {
                        let other = question.other
                            && !value.is_empty()
                            && !question.options.iter().any(|o| o.label == *value);
                        if !question.options.iter().any(|o| o.label == *value)
                            && !(other && value.chars().count() <= 4096)
                        {
                            return Err("Question answer was not offered.".into());
                        }
                    }
                    let answers = Value::Array(row.values.into_iter().map(Value::String).collect());
                    values.insert(row.id.clone(), answers.clone());
                    native.insert(row.id, json!({"answers":answers}));
                }
                if values.len() != questions.len() {
                    return Err("Choose an answer for every question, or use Skip.".into());
                }
                Ok(ValidatedReply {
                    companion: json!({"kind":"questions","value":values}),
                    native: json!({"answers":native}),
                })
            }
            (Kind::Form(rows), CodexInputPrompt::McpForm { fields, .. }) => {
                let values = validate_fields(rows, fields)?;
                Ok(ValidatedReply {
                    companion: json!({"kind":"accept","value":values}),
                    native: json!({"action":"accept","content":values}),
                })
            }
            (Kind::Allow, CodexInputPrompt::McpToolApproval { .. }) => Ok(ValidatedReply {
                companion: json!({"kind":"accept","value":{}}),
                native: json!({"action":"accept","content":{}}),
            }),
            (
                Kind::Deny,
                CodexInputPrompt::McpForm { .. } | CodexInputPrompt::McpToolApproval { .. },
            ) => Ok(ValidatedReply {
                companion: json!({"kind":"decline"}),
                native: json!({"action":"decline","content":null}),
            }),
            (
                Kind::Cancel,
                CodexInputPrompt::McpForm { .. } | CodexInputPrompt::McpToolApproval { .. },
            ) => Ok(ValidatedReply {
                companion: json!({"kind":"cancel"}),
                native: json!({"action":"cancel","content":null}),
            }),
            _ => Err("This answer does not match the current Codex request.".into()),
        }
    }
}
fn validate_fields(
    rows: Vec<answer::Field>,
    fields: &[CodexFormField],
) -> Result<Map<String, Value>, String> {
    let mut values = Map::new();
    for row in rows {
        let field = fields
            .iter()
            .find(|field| field.name == row.name)
            .ok_or("Unknown form field.")?;
        if values.contains_key(&row.name) {
            return Err("Form field names must be unique.".into());
        }
        let count = row.value.chars().count();
        if count < field.min_chars as usize
            || count > field.max_chars as usize
            || field
                .choices
                .as_ref()
                .is_some_and(|choices| !choices.contains(&row.value))
        {
            return Err("Form value is outside the allowed range.".into());
        }
        values.insert(row.name, Value::String(row.value));
    }
    if values.len() != fields.len() {
        return Err("Complete every form field.".into());
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CodexQuestion, CodexQuestionOption};
    use answer::{Field, Kind, Question};
    #[test]
    fn activation_keys_bind_operation_and_request() {
        let id = |n| {
            serde_json::from_value(json!(format!("0123456789abcdef0123456789abcdef:{n}"))).unwrap()
        };
        let (run, request, other) = (id(1), id(2), id(3));
        let key = rune_reply_key("codex", &run, &request, "questions");
        assert_ne!(key, rune_reply_key("codex", &run, &request, "cancel"));
        assert_ne!(key, rune_reply_key("codex", &run, &request, "form"));
        assert_ne!(
            rune_reply_key(
                "native",
                &run,
                &request,
                &serde_json::to_string(&None::<String>).unwrap()
            ),
            rune_reply_key(
                "native",
                &run,
                &request,
                &serde_json::to_string(&Some("null")).unwrap()
            ),
        );
        assert_ne!(key, rune_reply_key("codex", &run, &other, "questions"));
        assert_ne!(key, rune_reply_key("native", &run, &request, "questions"));
        assert_ne!(key, rune_reply_key("codex", &other, &request, "questions"));
    }

    #[test]
    fn validates_complete_unicode_answers_and_distinct_mcp_outcomes() {
        let q = CodexInputPrompt::Questions {
            item: "setup".into(),
            is_blocking: true,
            questions: vec![CodexQuestion {
                id: "x".into(),
                header: String::new(),
                text: String::new(),
                other: true,
                options: vec![CodexQuestionOption {
                    label: "<b>raw🌱</b>".into(),
                    description: String::new(),
                }],
            }],
        };
        let submitted = UiCodexAnswer {
            kind: Kind::Questions(vec![Question {
                id: "x".into(),
                values: vec!["<b>raw🌱</b>".into()],
            }]),
        }
        .validate(&q)
        .unwrap();
        assert_eq!(submitted.companion["value"]["x"][0], "<b>raw🌱</b>");
        assert_eq!(
            submitted.native["answers"]["x"]["answers"][0],
            "<b>raw🌱</b>"
        );
        let skipped = UiCodexAnswer { kind: Kind::Skip }.validate(&q).unwrap();
        assert_eq!(skipped.companion["value"], json!({}));
        assert_eq!(skipped.native, json!({"answers":{}}));
        let field = CodexFormField {
            name: "name".into(),
            title: String::new(),
            description: None,
            min_chars: 1,
            max_chars: 1,
            choices: None,
            default: None,
        };
        let form = CodexInputPrompt::McpForm {
            server: "s".into(),
            message: String::new(),
            fields: vec![field],
        };
        assert!(
            UiCodexAnswer {
                kind: Kind::Form(vec![Field {
                    name: "name".into(),
                    value: "🌱".into()
                }])
            }
            .validate(&form)
            .is_ok()
        );
        assert!(
            UiCodexAnswer {
                kind: Kind::Questions(vec![])
            }
            .validate(&q)
            .is_err()
        );
        assert!(
            UiCodexAnswer {
                kind: Kind::Form(vec![
                    Field {
                        name: "name".into(),
                        value: "🌱".into()
                    },
                    Field {
                        name: "name".into(),
                        value: "🌱".into()
                    },
                ])
            }
            .validate(&form)
            .is_err()
        );
        let approval = CodexInputPrompt::McpToolApproval {
            server: "s".into(),
            message: String::new(),
            review: "{}".into(),
        };
        assert_eq!(
            UiCodexAnswer { kind: Kind::Deny }
                .validate(&approval)
                .unwrap()
                .companion["kind"],
            "decline"
        );
        assert_eq!(
            UiCodexAnswer { kind: Kind::Cancel }
                .validate(&approval)
                .unwrap()
                .companion["kind"],
            "cancel"
        );
        let id = |n| {
            serde_json::from_value(json!(format!("0123456789abcdef0123456789abcdef:{n}"))).unwrap()
        };
        let key = Key {
            run: id(1),
            request: id(2),
        };
        assert!(!key.offered(None));
        let fields = ["a", "b", "c", "d"].map(|name| CodexFormField {
            name: name.into(),
            title: String::new(),
            description: None,
            min_chars: 0,
            max_chars: 4096,
            choices: None,
            default: None,
        });
        let values = ["a", "b", "c", "d"].map(|name| Field {
            name: name.into(),
            value: "x".repeat(if name == "d" { 4038 } else { 4096 }),
        });
        let boundary = UiCodexAnswer {
            kind: Kind::Form(values.into()),
        }
        .validate(&CodexInputPrompt::McpForm {
            server: "s".into(),
            message: String::new(),
            fields: fields.into(),
        })
        .unwrap();
        assert_eq!(
            serde_json::to_vec(&boundary.companion).unwrap().len(),
            16381
        );
        assert_eq!(serde_json::to_vec(&boundary.native).unwrap().len(), 16385);
        assert!(boundary.bounded().is_err());
    }
}

pub(super) fn rune_reply_key(kind: &str, run: &RunId, request: &RunId, action: &str) -> String {
    // The kind is fixed and run ids are hex, a colon and digits, so a newline join is unambiguous.
    let parts = [kind, run.as_str(), request.as_str(), action];
    let mut key = String::with_capacity(parts.iter().map(|part| part.len() + 1).sum());
    for (index, part) in parts.into_iter().enumerate() {
        if index > 0 {
            key.push('\n');
        }
        key.push_str(part);
    }
    key
}
