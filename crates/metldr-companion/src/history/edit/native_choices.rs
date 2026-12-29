use super::{Edit, History, NativeWorkflow, Selection, selection, storage};
use crate::{
    Result,
    agent_model::Launch,
    agent_settings::Kind,
    history::schema::*,
    model::{Run, Source, Store, View},
};
use redb::{ReadTransaction, ReadableDatabase, ReadableTable, TableDefinition, WriteTransaction};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const LIMIT: usize = 16;

#[derive(Default)]
pub(crate) struct NativeChoices(BTreeMap<Kind, Vec<Choice>>);

#[derive(Serialize)]
struct Choice {
    workflow: String,
    source: String,
    profile: String,
    revision: u64,
    ready: bool,
}

impl NativeChoices {
    pub(crate) fn apply(&self, view: &mut Value) -> Result<()> {
        for kind in Kind::ALL {
            let field = match kind {
                Kind::Pi => "pi_sessions",
                Kind::Codex => "codex_sessions",
                Kind::Opencode => "opencode_sessions",
                Kind::Claude => "claude_sessions",
            };
            view[field] = match self.0.get(&kind) {
                Some(choices) => serde_json::to_value(choices)?,
                None => json!([]),
            };
        }
        Ok(())
    }
}

/// One chat keeps its agent sessions on every page it visits (B1.12.4b), so the page is not
/// part of the key.
fn bucket(conversation: &str, kind: Kind, fingerprint: &str) -> Result<String> {
    crate::agent_model::digest(&(conversation, kind, fingerprint))
}

fn number(profile: &Profile, id: &str) -> Result<u64> {
    id.strip_prefix(&format!("{}:", profile.store))
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|number| *number > 0 && *number < profile.next)
        .ok_or_else(|| "invalid native choice identity".into())
}

enum Reader<'a> {
    Staged(&'a WriteTransaction),
    Committed(&'a ReadTransaction),
}

struct Entry {
    conversation: String,
    head: u64,
    kind: Kind,
    choice: Choice,
}

impl Reader<'_> {
    fn value<T: DeserializeOwned>(
        &self,
        definition: TableDefinition<&str, &[u8]>,
        id: &str,
    ) -> Result<T> {
        fn read<T: DeserializeOwned>(
            table: &impl ReadableTable<&'static str, &'static [u8]>,
            id: &str,
        ) -> Result<T> {
            let row = table.get(id)?.ok_or("native choice record is absent")?;
            decode(row.value())
        }
        match self {
            Self::Staged(tx) => read(&tx.open_table(definition)?, id),
            Self::Committed(tx) => read(&tx.open_table(definition)?, id),
        }
    }

    fn record<T: DeserializeOwned>(
        &self,
        definition: TableDefinition<&str, &[u8]>,
        id: &str,
    ) -> Result<Record<T>> {
        let record: Record<T> = self.value(definition, id)?;
        if record.revision == 0 {
            return Err("invalid native choice record revision".into());
        }
        Ok(record)
    }

    fn entry(&self, profile: &Profile, id: &str) -> Result<Entry> {
        number(profile, id)?;
        let saved: Record<NativeWorkflow> = self.record(HARNESS, id)?;
        let workflow = saved.value;
        let kind = crate::harness_model::adapter(&workflow.harness)?.kind;
        let source = workflow.source();
        let conversation: Conversation = self.value(CONVERSATIONS, &saved.conversation)?;
        conversation_number(profile, &saved.conversation)?;
        let provenance: Record<Provenance> = self.record(SOURCES, &source.id)?;
        let run: Record<Run> = self.record(RUNS, workflow.last_run())?;
        let launch: Record<Launch> = self.record(LAUNCHES, workflow.last_run())?;
        let head = number(profile, workflow.last_run())?;
        if conversation.id != saved.conversation
            || provenance.conversation != saved.conversation
            || run.conversation != saved.conversation
            || launch.conversation != saved.conversation
            || run.value.id != workflow.last_run()
            || run.value.source != source.id
            || super::native_task::workflow_id(&launch.value)? != id
            || !workflow.matches(&launch.value)
            || !matches!(&provenance.value, Provenance::Known { source: known } if known.id == source.id && known.page == source.page)
        {
            return Err("native choice ownership or head differs".into());
        }
        let terminal = run.value.status.terminal();
        let mut state = Store {
            schema: crate::STORE_VERSION,
            view: View {
                sequence: profile.sequence,
                store: profile.store.clone(),
                source: Some(source.clone()),
                runs: vec![run.value],
            },
            next: profile.next,
            starts: BTreeMap::new(),
            launches: BTreeMap::from([(workflow.last_run().to_owned(), launch.value)]),
            harness_workflows: Default::default(),
            browser_actions: BTreeMap::new(),
            providers: profile.providers.clone(),
            agent_settings: profile.agents.clone(),
        };
        workflow.install(id, &mut state);
        state.validate()?;
        let ready = terminal && matches!(workflow.binding.resume(&workflow.harness), Ok(Some(_)));
        Ok(Entry {
            conversation: saved.conversation,
            head,
            kind,
            choice: Choice {
                workflow: id.into(),
                source: source.id.clone(),
                profile: workflow.fingerprint,
                revision: workflow.revision,
                ready,
            },
        })
    }

    fn rows(&self, bucket: &str) -> Result<Vec<(u64, String)>> {
        fn rows(
            table: &impl ReadableTable<(&'static str, u64), &'static str>,
            bucket: &str,
        ) -> Result<Vec<(u64, String)>> {
            table
                .range((bucket, 0)..=(bucket, u64::MAX))?
                .rev()
                .take(LIMIT)
                .map(|row| {
                    let (key, value) = row?;
                    Ok((key.value().1, value.value().to_owned()))
                })
                .collect()
        }
        match self {
            Self::Staged(tx) => rows(&tx.open_table(NATIVE_CHOICES)?, bucket),
            Self::Committed(tx) => rows(&tx.open_table(NATIVE_CHOICES)?, bucket),
        }
    }

    fn choices(
        &self,
        profile: &Profile,
        scope: &Selection,
        source: Option<&Source>,
        profiles: &BTreeMap<Kind, String>,
    ) -> Result<NativeChoices> {
        if selection(profile) != *scope {
            return Err("native choices selection changed".into());
        }
        let conversation: Conversation = self.value(CONVERSATIONS, &scope.conversation)?;
        if conversation.id != scope.conversation
            || conversation.source.as_deref() != source.map(|s| s.id.as_str())
        {
            return Err("native choices source changed".into());
        }
        let mut choices = NativeChoices::default();
        let Some(source) = source else {
            return Ok(choices);
        };
        let known: Record<Provenance> = self.record(SOURCES, &source.id)?;
        if known.conversation != scope.conversation
            || !matches!(known.value, Provenance::Known { source: saved } if saved.id == source.id && saved.page == source.page)
        {
            return Err("native choices saved source differs".into());
        }
        for kind in Kind::ALL {
            let Some(fingerprint) = profiles.get(&kind) else {
                continue;
            };
            let key = bucket(&scope.conversation, kind, fingerprint)?;
            let mut selected = Vec::new();
            for (head, id) in self.rows(&key)? {
                let entry = self.entry(profile, &id)?;
                if entry.conversation != scope.conversation
                    || entry.kind != kind
                    || entry.head != head
                    || &entry.choice.profile != fingerprint
                {
                    return Err("native choice index differs from saved workflow".into());
                }
                selected.push(entry.choice);
            }
            choices.0.insert(kind, selected);
        }
        Ok(choices)
    }
}

impl History {
    pub(crate) fn current_choices(
        &self,
        source: Option<&Source>,
        profiles: &BTreeMap<Kind, String>,
    ) -> Result<(Selection, NativeChoices)> {
        storage(|| {
            let read = self.db.begin_read()?;
            let reader = Reader::Committed(&read);
            let profile: Profile = reader.value(META, "profile")?;
            profile.validate()?;
            let scope = selection(&profile);
            let choices = reader.choices(&profile, &scope, source, profiles)?;
            Ok((scope, choices))
        })
    }
}

impl Edit<'_> {
    pub(crate) fn native_choices(
        &self,
        scope: &Selection,
        source: Option<&Source>,
        profiles: &BTreeMap<Kind, String>,
    ) -> Result<NativeChoices> {
        self.checked(storage(|| {
            Reader::Staged(self.write).choices(&self.profile, scope, source, profiles)
        }))
    }
}

pub(super) fn update_index(
    write: &WriteTransaction,
    profile: &Profile,
    conversation: &str,
    id: &str,
    workflow: &NativeWorkflow,
) -> Result<()> {
    let kind = crate::harness_model::adapter(&workflow.harness)?.kind;
    let new_bucket = bucket(conversation, kind, &workflow.fingerprint)?;
    let new_head = number(profile, workflow.last_run())?;
    let old = super::record::<NativeWorkflow>(write, HARNESS, id)?;
    let mut order = write.open_table(NATIVE_CHOICES)?;
    if let Some(old) = old {
        if old.conversation != conversation
            || old.value.harness != workflow.harness
            || old.value.fingerprint != workflow.fingerprint
        {
            return Err("native choice update changed ownership".into());
        }
        let old_head = number(profile, old.value.last_run())?;
        if order
            .get((new_bucket.as_str(), old_head))?
            .map(|value| value.value() == id)
            != Some(true)
        {
            return Err("native choice previous index is absent or changed".into());
        }
        if old_head != new_head {
            order.remove((new_bucket.as_str(), old_head))?;
        }
    }
    if let Some(previous) = order.insert((new_bucket.as_str(), new_head), id)?
        && previous.value() != id
    {
        return Err("native choice index collision".into());
    }
    Ok(())
}

pub(super) fn remove_index(
    write: &WriteTransaction,
    profile: &Profile,
    conversation: &str,
    id: &str,
    workflow: &NativeWorkflow,
) -> Result<()> {
    let kind = crate::harness_model::adapter(&workflow.harness)?.kind;
    let key = bucket(conversation, kind, &workflow.fingerprint)?;
    let head = number(profile, workflow.last_run())?;
    let mut order = write.open_table(NATIVE_CHOICES)?;
    if order
        .get((key.as_str(), head))?
        .map(|value| value.value() == id)
        != Some(true)
    {
        return Err("native choice index is absent or changed".into());
    }
    order.remove((key.as_str(), head))?;
    Ok(())
}

#[cfg(test)]
pub(in crate::history) fn backfill<'a>(
    write: &WriteTransaction,
    profile: &Profile,
    ids: impl Iterator<Item = &'a str>,
) -> Result<()> {
    use redb::ReadableTableMetadata;
    let mut order = write.open_table(NATIVE_CHOICES)?;
    if order.len()? != 0 {
        return Err("native choices upgrade index is not empty".into());
    }
    let reader = Reader::Staged(write);
    for id in ids {
        let entry = reader.entry(profile, id)?;
        let key = bucket(&entry.conversation, entry.kind, &entry.choice.profile)?;
        if order.insert((key.as_str(), entry.head), id)?.is_some() {
            return Err("native choices upgrade index collision".into());
        }
    }
    Ok(())
}
