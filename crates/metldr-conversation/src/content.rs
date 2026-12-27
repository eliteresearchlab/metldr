use std::{borrow::Cow, collections::HashSet};

use serde::{Deserialize, Deserializer, Serialize};

use crate::key::validate_id;
use crate::projection::{Projection, from_native_entries};
use crate::{ArtifactId, MAX_MESSAGES, MAX_TEXT_BYTES, MAX_TOOLS, MessageKey, ToolId};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactCompletion {
    #[default]
    Streaming,
    Completed,
    Interrupted,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ArtifactPresentation {
    #[default]
    Table,
    Chart,
    Generated {
        revision: u64,
        completion: ArtifactCompletion,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Completion {
    Streaming,
    FinalSnapshot,
    StreamEnded,
    Interrupted,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Entry {
    Message {
        key: MessageKey,
        text: String,
        completion: Completion,
    },
    Tool {
        id: ToolId,
    },
    Artifact {
        id: ArtifactId,
        #[serde(default)]
        presentation: ArtifactPresentation,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ContentKind {
    Flat(String),
    Native(Vec<Entry>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Content(ContentKind);

impl Default for Content {
    fn default() -> Self {
        Self(ContentKind::Flat(String::new()))
    }
}

impl Content {
    pub fn flat(text: String) -> Result<Self, String> {
        let content = Self(ContentKind::Flat(text));
        content.validate()?;
        Ok(content)
    }

    pub fn native() -> Self {
        Self(ContentKind::Native(Vec::new()))
    }

    pub fn is_native(&self) -> bool {
        matches!(&self.0, ContentKind::Native(_))
    }

    pub fn text(&self) -> Cow<'_, str> {
        match &self.0 {
            ContentKind::Flat(text) => Cow::Borrowed(text),
            ContentKind::Native(_) => Cow::Owned(self.text_parts().collect()),
        }
    }

    pub fn text_parts(&self) -> impl Iterator<Item = &str> {
        let (flat, entries): (Option<&str>, &[Entry]) = match &self.0 {
            ContentKind::Flat(text) => (Some(text), &[]),
            ContentKind::Native(entries) => (None, entries),
        };
        flat.into_iter()
            .chain(entries.iter().filter_map(|entry| match entry {
                Entry::Message { text, .. } => Some(text.as_str()),
                Entry::Tool { .. } | Entry::Artifact { .. } => None,
            }))
    }

    pub fn len(&self) -> usize {
        match &self.0 {
            ContentKind::Flat(text) => text.len(),
            ContentKind::Native(entries) => entries
                .iter()
                .map(|entry| match entry {
                    Entry::Message { text, .. } => text.len(),
                    Entry::Tool { .. } | Entry::Artifact { .. } => 0,
                })
                .sum(),
        }
    }

    /// Applies one change. A refused change leaves the content as it was.
    pub fn change(&mut self, change: Change) -> Result<bool, String> {
        let changed = self.apply(change)?;
        if changed {
            self.make_room();
        }
        Ok(changed)
    }

    /// Drops the oldest messages and tools until the rest fits, so a run of any length
    /// keeps its newest part. One text that is too long by itself keeps its beginning.
    fn make_room(&mut self) {
        let mut bytes = self.len();
        let entries = match &mut self.0 {
            ContentKind::Flat(text) => return cut(text),
            ContentKind::Native(entries) => entries,
        };
        let (mut messages, mut tools) = (0, 0);
        for entry in entries.iter() {
            match entry {
                Entry::Message { .. } => messages += 1,
                Entry::Tool { .. } => tools += 1,
                Entry::Artifact { .. } => (),
            }
        }
        if bytes <= MAX_TEXT_BYTES && messages <= MAX_MESSAGES && tools <= MAX_TOOLS {
            return;
        }
        entries.retain_mut(|entry| match entry {
            Entry::Message { text, .. } => {
                let old = messages > 1 && (bytes > MAX_TEXT_BYTES || messages > MAX_MESSAGES);
                if old {
                    messages -= 1;
                    bytes -= text.len();
                } else {
                    cut(text);
                }
                !old
            }
            Entry::Tool { .. } if tools > MAX_TOOLS => {
                tools -= 1;
                false
            }
            _ => true,
        });
    }

    fn apply(&mut self, change: Change) -> Result<bool, String> {
        match (&mut self.0, change) {
            (ContentKind::Flat(text), Change::FlatAppend(delta)) => {
                if delta.is_empty() || text.ends_with(CUT) {
                    return Ok(false);
                }
                text.push_str(&delta);
                Ok(true)
            }
            (ContentKind::Native(entries), Change::Begin(key)) => {
                key.validate()?;
                if find_message(entries, &key).is_some() {
                    return Err("message key already exists".into());
                }
                entries.push(Entry::Message {
                    key,
                    text: String::new(),
                    completion: Completion::Streaming,
                });
                Ok(true)
            }
            (ContentKind::Native(entries), Change::Append { key, text }) => {
                key.validate()?;
                match find_message(entries, &key) {
                    Some(index) => match &mut entries[index] {
                        Entry::Message {
                            text: current,
                            completion: Completion::Streaming,
                            ..
                        } => {
                            if text.is_empty() || current.ends_with(CUT) {
                                return Ok(false);
                            }
                            current.push_str(&text);
                            Ok(true)
                        }
                        Entry::Message { .. } => Err("cannot append to a completed message".into()),
                        Entry::Tool { .. } | Entry::Artifact { .. } => unreachable!(),
                    },
                    None => {
                        entries.push(Entry::Message {
                            key,
                            text,
                            completion: Completion::Streaming,
                        });
                        Ok(true)
                    }
                }
            }
            (ContentKind::Native(entries), Change::Final { key, mut text }) => {
                key.validate()?;
                cut(&mut text);
                match find_message(entries, &key) {
                    Some(index) => match &mut entries[index] {
                        Entry::Message {
                            text: current,
                            completion,
                            ..
                        } if *completion == Completion::FinalSnapshot => {
                            if *current == text {
                                Ok(false)
                            } else {
                                Err("conflicting final snapshot".into())
                            }
                        }
                        Entry::Message {
                            text: current,
                            completion,
                            ..
                        } => {
                            *current = text;
                            *completion = Completion::FinalSnapshot;
                            Ok(true)
                        }
                        Entry::Tool { .. } | Entry::Artifact { .. } => unreachable!(),
                    },
                    None => {
                        entries.push(Entry::Message {
                            key,
                            text,
                            completion: Completion::FinalSnapshot,
                        });
                        Ok(true)
                    }
                }
            }
            (ContentKind::Native(entries), Change::Artifact(id)) => {
                append_artifact(entries, id, ArtifactPresentation::Table)
            }
            (ContentKind::Native(entries), Change::Chart(id)) => {
                append_artifact(entries, id, ArtifactPresentation::Chart)
            }
            (
                ContentKind::Native(entries),
                Change::Generated {
                    id,
                    revision,
                    completion,
                },
            ) => {
                if revision == 0 {
                    return Err("generated artifact revision must be positive".into());
                }
                if let Some(index) = entries.iter().position(
                    |entry| matches!(entry, Entry::Artifact { id: current, .. } if *current == id),
                ) {
                    let Entry::Artifact { presentation, .. } = &mut entries[index] else {
                        unreachable!()
                    };
                    let ArtifactPresentation::Generated {
                        revision: previous_revision,
                        completion: previous_completion,
                    } = presentation
                    else {
                        return Err("static artifact cannot become generated content".into());
                    };
                    if *previous_revision == revision && *previous_completion == completion {
                        return Ok(false);
                    }
                    if *previous_completion != ArtifactCompletion::Streaming
                        || previous_revision.checked_add(1) != Some(revision)
                    {
                        return Err("generated artifact revision or completion differs".into());
                    }
                    *previous_revision = revision;
                    *previous_completion = completion;
                    return Ok(true);
                }
                if revision != 1 || completion != ArtifactCompletion::Streaming {
                    return Err("generated artifact must begin at streaming revision one".into());
                }
                push_artifact(
                    entries,
                    id,
                    ArtifactPresentation::Generated {
                        revision,
                        completion,
                    },
                )
            }
            (ContentKind::Flat(_), _) => Err("native changes require native content".into()),
            (ContentKind::Native(_), Change::FlatAppend(_)) => {
                Err("flat append requires flat content".into())
            }
        }
    }

    pub fn observe_tool(&mut self, id: ToolId) -> Result<bool, String> {
        let ContentKind::Native(entries) = &mut self.0 else {
            return Err("tools require native content".into());
        };
        if entries
            .iter()
            .any(|entry| matches!(entry, Entry::Tool { id: current } if current == &id))
        {
            return Ok(false);
        }
        entries.push(Entry::Tool { id });
        self.make_room();
        Ok(true)
    }

    pub fn end(&mut self, ending: Ending) -> Result<bool, String> {
        let ContentKind::Native(entries) = &mut self.0 else {
            return Ok(false);
        };
        let completion = match ending {
            Ending::Complete => Completion::StreamEnded,
            Ending::Interrupted => Completion::Interrupted,
        };
        let mut changed = false;
        for entry in entries {
            if let Entry::Message {
                completion: state @ Completion::Streaming,
                ..
            } = entry
            {
                *state = completion.clone();
                changed = true;
            }
        }
        Ok(changed)
    }

    pub fn projection(&self) -> Projection {
        match &self.0 {
            ContentKind::Flat(output) => Projection {
                output: output.clone(),
                conversation: Vec::new(),
            },
            ContentKind::Native(entries) => from_native_entries(entries, self.len()),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        match &self.0 {
            ContentKind::Flat(text) => check_text(text),
            ContentKind::Native(entries) => {
                let (mut messages, mut tools) = (HashSet::new(), HashSet::new());
                let mut bytes = 0;
                let mut artifacts: Vec<&ArtifactId> = Vec::new();
                let mut open_text = false;
                for entry in entries {
                    match entry {
                        Entry::Message {
                            key,
                            text,
                            completion,
                        } => {
                            key.validate()?;
                            if !messages.insert(key) {
                                return Err("duplicate message key".into());
                            }
                            bytes += text.len();
                            open_text |= *completion == Completion::Streaming;
                        }
                        Entry::Tool { id } => {
                            validate_id(id.as_str(), "tool id")?;
                            if !tools.insert(id) {
                                return Err("duplicate tool id".into());
                            }
                        }
                        Entry::Artifact { id, presentation } => {
                            if open_text {
                                return Err("artifact requires completed preceding text".into());
                            }
                            if artifacts.contains(&id) || artifacts.len() >= crate::MAX_ARTIFACTS {
                                return Err("duplicate or too many artifact references".into());
                            }
                            artifacts.push(id);
                            if matches!(
                                presentation,
                                ArtifactPresentation::Generated { revision: 0, .. }
                            ) {
                                return Err("generated artifact revision must be positive".into());
                            }
                        }
                    }
                }
                if messages.len() > MAX_MESSAGES {
                    return Err("too many messages".into());
                }
                if tools.len() > MAX_TOOLS {
                    return Err("too many observed tools".into());
                }
                if bytes > MAX_TEXT_BYTES {
                    return Err("content is too long".into());
                }
                Ok(())
            }
        }
    }
}

impl Serialize for Content {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.validate().map_err(serde::ser::Error::custom)?;
        match &self.0 {
            ContentKind::Flat(text) => serializer.serialize_str(text),
            ContentKind::Native(entries) => NativeContent { entries }.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Content {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Encoded {
            Flat(String),
            Native(NativeContentOwned),
        }
        let content = match Encoded::deserialize(deserializer)? {
            Encoded::Flat(text) => Self(ContentKind::Flat(text)),
            Encoded::Native(native) => Self(ContentKind::Native(native.entries)),
        };
        content.validate().map_err(serde::de::Error::custom)?;
        Ok(content)
    }
}

#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct NativeContent<'a> {
    entries: &'a [Entry],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeContentOwned {
    entries: Vec<Entry>,
}

fn find_message(entries: &[Entry], key: &MessageKey) -> Option<usize> {
    entries
        .iter()
        .position(|entry| matches!(entry, Entry::Message { key: current, .. } if current == key))
}

fn append_artifact(
    entries: &mut Vec<Entry>,
    id: ArtifactId,
    presentation: ArtifactPresentation,
) -> Result<bool, String> {
    if let Some(Entry::Artifact {
        presentation: previous,
        ..
    }) = entries
        .iter()
        .find(|entry| matches!(entry, Entry::Artifact { id: current, .. } if *current == id))
    {
        return if *previous == presentation {
            Ok(false)
        } else {
            Err("artifact cannot change presentation kind".into())
        };
    }
    push_artifact(entries, id, presentation)
}

fn push_artifact(
    entries: &mut Vec<Entry>,
    id: ArtifactId,
    presentation: ArtifactPresentation,
) -> Result<bool, String> {
    let mut artifacts = 0;
    for entry in entries.iter() {
        match entry {
            Entry::Message { completion: Completion::Streaming, .. } => {
                return Err("artifact requires completed preceding text".into());
            }
            Entry::Artifact { .. } => artifacts += 1,
            _ => (),
        }
    }
    if artifacts >= crate::MAX_ARTIFACTS {
        return Err("too many artifact references".into());
    }
    entries.push(Entry::Artifact { id, presentation });
    Ok(true)
}

/// Ends a text that was too long to keep whole.
const CUT: &str = "\n\n_The rest of this answer is too long to keep here._";

fn cut(text: &mut String) {
    if text.len() > MAX_TEXT_BYTES {
        text.truncate(text.floor_char_boundary(MAX_TEXT_BYTES - CUT.len()));
        text.push_str(CUT);
    }
}

fn check_text(text: &str) -> Result<(), String> {
    if text.len() > MAX_TEXT_BYTES {
        Err("content is too long".into())
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Change {
    FlatAppend(String),
    Begin(MessageKey),
    Append {
        key: MessageKey,
        text: String,
    },
    Final {
        key: MessageKey,
        text: String,
    },
    Artifact(ArtifactId),
    Chart(ArtifactId),
    Generated {
        id: ArtifactId,
        revision: u64,
        completion: ArtifactCompletion,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ending {
    Complete,
    Interrupted,
}
