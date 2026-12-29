//! Assistant message text with observed tool positions: no browser, network, process or storage
//! dependency, so native hosts and wasm share one validated form.

mod chart;
mod content;
mod generated;
mod key;
mod price;
mod projection;
mod table;
mod usage;

pub use chart::{Chart, ChartDatum, ChartKind, MAX_CHART_BYTES, MAX_CHART_EXPORT_BYTES, escape_html, file_name};
pub use content::{ArtifactCompletion, ArtifactPresentation, Change, Completion, Content, Ending};
pub use generated::{
    AnswerHeight, AnswerView, CompleteSource, GeneratedAnswer, GeneratedUpdate, MAX_GENERATED_BYTES,
};
pub use key::{ArtifactId, MessageKey, ToolId};
pub use price::{Price, price};
pub use projection::{Display, EntryRef, ProjectedEntry, Projection};
pub use table::{MAX_TABLE_BYTES, MAX_TABLE_ROWS, Table};
pub use usage::{Ledger, MAX_LEDGER_STEPS, Step, Usage};

/// Ordered assistant text. A final snapshot closes the current message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TextEvent {
    Delta(String),
    Final(String),
}

impl TextEvent {
    /// The message that ends a reply the provider stopped at its length limit.
    pub fn cut_short() -> [Self; 2] {
        const NOTE: &str = "\n\n*The answer stopped at its length limit. Ask to continue.*";
        [Self::Delta(NOTE.into()), Self::Final(NOTE.into())]
    }
}

/// Why a reply has no text when the length limit went to the model's reasoning.
pub const ALL_REASONING: &str =
    "The model spent the whole answer on thinking. Ask again or choose another model.";
/// Why a browser step failed at the model's length limit.
pub const STEP_TOO_LONG: &str =
    "The model reached its length limit before it finished this step. Ask for less at once.";
/// Why a service returned no answer.
pub const DECLINED: &str = "The model declined this request. Rephrase it or choose another model.";

/// What a run keeps. A longer run goes on: its oldest messages and tools make room for the newest.
pub const MAX_MESSAGES: usize = 256;
pub const MAX_TOOLS: usize = 256;
/// Tool reports kept with a run: a start and an end for each tool.
pub const MAX_REPORTS: usize = 2 * MAX_TOOLS;
pub const MAX_TEXT_BYTES: usize = 65_536;
/// The longest question or correction.
pub const MAX_QUESTION_BYTES: usize = 16_384;
/// The longest review of one step an agent asks permission for.
pub const MAX_REVIEW_BYTES: usize = 65_536;

/// Whether `text` can be sent as a question or a correction.
pub fn valid_question(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_QUESTION_BYTES
}
pub const MAX_ARTIFACTS: usize = 4;
const MAX_ID_BYTES: usize = 128;

#[cfg(test)]
mod checks {
    use super::*;

    #[test]
    fn ordered_artifact_references_roundtrip_without_owning_payloads() {
        let first = MessageKey::observed(1).unwrap();
        let second = MessageKey::observed(2).unwrap();
        let artifact = ArtifactId::new("owned:1".into()).unwrap();
        let mut content = Content::native();
        content
            .change(Change::Append {
                key: first.clone(),
                text: "Before".into(),
            })
            .unwrap();
        assert!(content.change(Change::Artifact(artifact.clone())).is_err());
        content
            .change(Change::Final {
                key: first,
                text: "Before".into(),
            })
            .unwrap();
        assert!(content.change(Change::Artifact(artifact.clone())).unwrap());
        assert!(!content.change(Change::Artifact(artifact.clone())).unwrap());
        content
            .change(Change::Final {
                key: second,
                text: "After".into(),
            })
            .unwrap();
        let encoded = serde_json::to_string(&content).unwrap();
        let restored: Content = serde_json::from_str(&encoded).unwrap();
        assert_eq!(restored, content);
        let display = Display::new(restored.projection()).unwrap();
        assert!(
            matches!(&display.entries().collect::<Vec<_>>()[..], [EntryRef::Message {text:"Before",..}, EntryRef::Artifact { id, presentation: ArtifactPresentation::Table }, EntryRef::Message {text:"After",..}] if *id == &artifact)
        );
        assert_eq!(display.text(), "BeforeAfter");
        assert_eq!(restored.text_parts().collect::<String>(), "BeforeAfter");
        assert_eq!(
            Content::flat("é🌱".into())
                .unwrap()
                .text_parts()
                .collect::<String>(),
            "é🌱"
        );
        assert!(
            Content::flat("old history".into())
                .unwrap()
                .change(Change::Artifact(artifact))
                .is_err()
        );
        for invalid in ["", "bad\nkey", &"x".repeat(129)] {
            assert!(serde_json::from_value::<ArtifactId>(serde_json::json!(invalid)).is_err());
        }
        for number in 2..=MAX_ARTIFACTS {
            content
                .change(Change::Artifact(
                    ArtifactId::new(format!("owned:{number}")).unwrap(),
                ))
                .unwrap();
        }
        let unchanged = content.clone();
        assert!(
            content
                .change(Change::Artifact(
                    ArtifactId::new("owned:extra".into()).unwrap()
                ))
                .is_err()
        );
        assert_eq!(content, unchanged);
        let mut projection = restored.projection();
        if let ProjectedEntry::Message { completion, .. } = &mut projection.conversation[0] {
            *completion = Completion::Streaming;
        }
        assert!(Display::new(projection).is_err());
    }

    #[test]
    fn generated_artifact_revisions_are_ordered_monotone_and_legacy_tables_default() {
        let id = ArtifactId::new("owned:generated".into()).unwrap();
        let mut content = Content::native();
        content
            .change(Change::Final {
                key: MessageKey::observed(1).unwrap(),
                text: "Before".into(),
            })
            .unwrap();
        let first = Change::Generated {
            id: id.clone(),
            revision: 1,
            completion: ArtifactCompletion::Streaming,
        };
        assert!(content.change(first.clone()).unwrap());
        assert!(!content.change(first).unwrap());
        assert!(
            content
                .change(Change::Generated {
                    id: id.clone(),
                    revision: 2,
                    completion: ArtifactCompletion::Streaming,
                })
                .unwrap()
        );
        assert!(
            content
                .change(Change::Generated {
                    id: id.clone(),
                    revision: 3,
                    completion: ArtifactCompletion::Completed,
                })
                .unwrap()
        );
        assert!(
            content
                .change(Change::Generated {
                    id: id.clone(),
                    revision: 4,
                    completion: ArtifactCompletion::Streaming,
                })
                .is_err()
        );
        assert!(content.change(Change::Artifact(id.clone())).is_err());
        content
            .change(Change::Final {
                key: MessageKey::observed(2).unwrap(),
                text: "After".into(),
            })
            .unwrap();
        assert!(matches!(
            content.projection().conversation.as_slice(),
            [
                ProjectedEntry::Message { .. },
                ProjectedEntry::Artifact {
                    id: projected,
                    presentation: ArtifactPresentation::Generated {
                        revision: 3,
                        completion: ArtifactCompletion::Completed
                    }
                },
                ProjectedEntry::Message { .. }
            ] if projected == &id
        ));
        let legacy: Content = serde_json::from_value(serde_json::json!({
            "entries": [{"kind":"artifact", "id":"owned:legacy"}]
        }))
        .unwrap();
        assert!(matches!(
            legacy.projection().conversation.as_slice(),
            [ProjectedEntry::Artifact {
                presentation: ArtifactPresentation::Table,
                ..
            }]
        ));
        assert!(
            content
                .change(Change::Generated {
                    id: ArtifactId::new("owned:zero".into()).unwrap(),
                    revision: 0,
                    completion: ArtifactCompletion::Streaming,
                })
                .is_err()
        );
    }

    #[test]
    fn a_long_run_keeps_its_newest_messages_tools_and_text() {
        let mut content = Content::native();
        for number in 1..=600 {
            let id = |kind| format!("{kind}-{number}");
            content.observe_tool(ToolId::new(id("tool")).unwrap()).unwrap();
            content
                .change(Change::Append {
                    key: MessageKey::native(id("message")).unwrap(),
                    text: format!("step {number} "),
                })
                .unwrap();
        }
        let display = Display::new(content.projection()).unwrap();
        let kept = display.entries().collect::<Vec<_>>();
        assert_eq!(kept.len(), MAX_MESSAGES + MAX_TOOLS);
        assert!(matches!(kept.last(), Some(EntryRef::Message { text: "step 600 ", .. })));
        content
            .change(Change::Final {
                key: MessageKey::native("answer".into()).unwrap(),
                text: "x".repeat(MAX_TEXT_BYTES),
            })
            .unwrap();
        assert_eq!(content.text(), "x".repeat(MAX_TEXT_BYTES));
        content.validate().unwrap();
    }

    #[test]
    fn transitions_projection_bounds_and_serde_are_validated() {
        let mut content = Content::native();
        let first = MessageKey::native("first".into()).unwrap();
        let second = MessageKey::native("second".into()).unwrap();
        let tool = ToolId::new("tool-1".into()).unwrap();
        content
            .change(Change::Append {
                key: first.clone(),
                text: "provisional".into(),
            })
            .unwrap();
        content
            .change(Change::Final {
                key: first.clone(),
                text: "same".into(),
            })
            .unwrap();
        content.observe_tool(tool.clone()).unwrap();
        content
            .change(Change::Final {
                key: second.clone(),
                text: "same".into(),
            })
            .unwrap();

        let projection = content.projection();
        assert_eq!(projection.output, "samesame");
        assert!(matches!(
            &projection.conversation[..],
            [
                ProjectedEntry::Message { key: a, start: 0, end: 4, .. },
                ProjectedEntry::Tool { id },
                ProjectedEntry::Message { key: b, start: 4, end: 8, .. }
            ] if a == &first && b == &second && id == &tool
        ));
        let roundtrip: Content =
            serde_json::from_str(&serde_json::to_string(&content).unwrap()).unwrap();
        assert_eq!(roundtrip, content);
        assert!(
            serde_json::from_value::<Content>(serde_json::json!({
                "entries": [],
                "extra": true
            }))
            .is_err()
        );

        let mut bounded = Content::native();
        let key = MessageKey::native("bounded".into()).unwrap();
        bounded.change(Change::Begin(key.clone())).unwrap();
        bounded
            .change(Change::Append {
                key: key.clone(),
                text: "x".repeat(MAX_TEXT_BYTES),
            })
            .unwrap();
        for text in ["é", "more"] {
            bounded
                .change(Change::Append {
                    key: key.clone(),
                    text: text.into(),
                })
                .unwrap();
        }
        assert!(bounded.len() <= MAX_TEXT_BYTES && bounded.text().ends_with("keep here._"));
        assert!(matches!(
            Display::new(bounded.projection()).unwrap().entries().next(),
            Some(EntryRef::Message {
                completion: Completion::Streaming,
                ..
            })
        ));

        let final_key = MessageKey::native("final".into()).unwrap();
        let open_key = MessageKey::native("open".into()).unwrap();
        let mut complete = Content::native();
        complete
            .change(Change::Final {
                key: final_key.clone(),
                text: "fixed".into(),
            })
            .unwrap();
        complete.change(Change::Begin(open_key.clone())).unwrap();
        complete
            .change(Change::Append {
                key: open_key,
                text: "live".into(),
            })
            .unwrap();
        let completed = complete.clone();
        assert_eq!(
            complete.change(Change::Append {
                key: final_key.clone(),
                text: String::new(),
            }),
            Err("cannot append to a completed message".into())
        );
        assert_eq!(complete, completed);
        assert_eq!(
            complete.change(Change::Append {
                key: MessageKey::Observed { ordinal: 0 },
                text: String::new(),
            }),
            Err("message ordinal must be positive".into())
        );
        complete.end(Ending::Complete).unwrap();
        let complete_display = Display::new(complete.projection()).unwrap();
        let entries: Vec<_> = complete_display.entries().collect();
        assert!(matches!(
            entries.as_slice(),
            [
                EntryRef::Message {
                    text: "fixed",
                    completion: Completion::FinalSnapshot,
                    ..
                },
                EntryRef::Message {
                    text: "live",
                    completion: Completion::StreamEnded,
                    ..
                }
            ]
        ));

        let mut interrupted = Content::native();
        interrupted
            .change(Change::Final {
                key: final_key,
                text: "fixed".into(),
            })
            .unwrap();
        interrupted
            .change(Change::Begin(MessageKey::observed(1).unwrap()))
            .unwrap();
        interrupted.end(Ending::Interrupted).unwrap();
        let interrupted_display = Display::new(interrupted.projection()).unwrap();
        let entries: Vec<_> = interrupted_display.entries().collect();
        assert!(matches!(
            entries.as_slice(),
            [
                EntryRef::Message {
                    completion: Completion::FinalSnapshot,
                    ..
                },
                EntryRef::Message {
                    completion: Completion::Interrupted,
                    ..
                }
            ]
        ));
    }
}
