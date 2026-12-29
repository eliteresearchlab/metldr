use crate::{
    Result,
    agent_model::Launch,
    history::{
        context::Route,
        edit::{NativeWorkflow, native_choices},
        schema::*,
        summary::{self, RUN_HEADERS, SOURCE_HEADERS},
    },
    model::{Run, Status},
};
use redb::{ReadableTable, ReadableTableMetadata, TableDefinition, WriteTransaction};
use serde::Deserialize;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

#[derive(Deserialize)]
struct Owner<'a> {
    #[serde(borrow)]
    conversation: Cow<'a, str>,
}

#[derive(Deserialize)]
struct ArtifactOwner<'a> {
    #[serde(borrow)]
    conversation: Cow<'a, str>,
    #[serde(borrow)]
    value: ArtifactRef<'a>,
}

#[derive(Deserialize)]
struct ArtifactRef<'a> {
    #[serde(borrow)]
    run: Cow<'a, str>,
}

#[derive(Deserialize)]
struct ActionOwner<'a> {
    #[serde(borrow)]
    conversation: Cow<'a, str>,
    #[serde(borrow)]
    value: ActionRef<'a>,
}

#[derive(Deserialize)]
struct ActionRef<'a> {
    #[serde(borrow)]
    proposal: ProposalRef<'a>,
}

#[derive(Deserialize)]
struct ProposalRef<'a> {
    #[serde(borrow)]
    run: Cow<'a, str>,
    #[serde(borrow)]
    tool_use_id: Cow<'a, str>,
}

fn owned_runs(
    write: &WriteTransaction,
    table_def: TableDefinition<&'static str, &'static [u8]>,
    target: &str,
    run_ids: &BTreeSet<String>,
) -> Result<Vec<String>> {
    let mut keys = Vec::new();
    for entry in write.open_table(table_def)?.iter()? {
        let (key, bytes) = entry?;
        let id = key.value();
        let owner: Owner<'_> = decode(bytes.value())?;
        if owner.conversation == target {
            if !run_ids.contains(id) {
                return Err("owned record belongs to unlisted deleted run".into());
            }
            keys.push(id.to_owned());
        } else if run_ids.contains(id) {
            return Err("owned record ownership differs".into());
        }
    }
    Ok(keys)
}

fn remove_keys<V: redb::Value + 'static>(
    write: &WriteTransaction,
    table_def: TableDefinition<&'static str, V>,
    keys: impl IntoIterator<Item = impl AsRef<str>>,
) -> Result<()> {
    let mut table = write.open_table(table_def)?;
    for key in keys {
        table.remove(key.as_ref())?;
    }
    Ok(())
}

/// Removes one idle conversation and every table entry owned by it. Cross-conversation
/// references abort the transaction. `STARTS` and `SELECTIONS` keep ID/epoch/hash receipts only.
pub(super) fn remove_conversation(
    write: &WriteTransaction,
    profile: &Profile,
    target: &str,
) -> Result<()> {
    let target_number = conversation_number(profile, target)?;
    if write.open_table(ACTIVE_RUNS)?.len()? != 0 || write.open_table(OPEN_ACTIONS)?.len()? != 0 {
        return Err("conversation has unfinished work".into());
    }
    let mut run_ids = BTreeSet::new();
    let mut run_meta = BTreeMap::<String, (String, Status)>::new();
    let mut source_ids = BTreeSet::new();
    let mut expected_artifacts = BTreeSet::new();
    let mut artifact_ids = BTreeSet::new();
    let mut workflow_ids = BTreeSet::new();
    let mut workflow_runs = Vec::new();
    let mut context_keys = Vec::new();
    let mut harness_ids = Vec::new();
    let mut action_rows = Vec::new();

    {
        let conversations = write.open_table(CONVERSATIONS)?;
        let row: Conversation = decode(
            conversations
                .get(target)?
                .ok_or("conversation is absent")?
                .value(),
        )?;
        if row.id != target
            || write
                .open_table(CONVERSATION_ORDER)?
                .get(target_number)?
                .is_none_or(|v| v.value() != target)
        {
            return Err("saved conversation differs".into());
        }
        for entry in write
            .open_table(RUN_ORDER)?
            .range((target, 0)..=(target, u64::MAX))?
        {
            let (key, value) = entry?;
            let id = value.value();
            if record_number(profile, id)? != key.value().1 || !run_ids.insert(id.to_owned()) {
                return Err("listed run order or ownership differs".into());
            }
        }
        for entry in write.open_table(SOURCE_HEADERS)?.iter()? {
            let (key, value) = entry?;
            if value.value().0 == target {
                source_ids.insert(key.value().to_owned());
            }
        }
        if !source_ids.is_empty() {
            for entry in conversations.iter()? {
                let (key, bytes) = entry?;
                let row: Conversation = decode(bytes.value())?;
                if key.value() != target
                    && row
                        .source
                        .as_deref()
                        .is_some_and(|s| source_ids.contains(s))
                {
                    return Err("deleted source is selected by another conversation".into());
                }
            }
        }
        for entry in write.open_table(RUN_HEADERS)?.iter()? {
            let (key, value) = entry?;
            let id = key.value();
            let fields = value.value();
            if fields.0 == target {
                if !run_ids.contains(id) {
                    return Err("conversation run missing from run order".into());
                }
                run_meta.insert(
                    id.to_owned(),
                    (fields.2.to_owned(), summary::checked_status(fields)?),
                );
            } else if source_ids.contains(fields.2) {
                return Err("deleted source is referenced by another conversation".into());
            }
        }
        if run_meta.len() != run_ids.len() {
            return Err("listed run is absent".into());
        }
        let runs = write.open_table(RUNS)?;
        for id in &run_ids {
            let record: Record<Run> = decode(
                runs.get(id.as_str())?
                    .ok_or("listed run is absent")?
                    .value(),
            )?;
            if record.conversation != target || record.value.id != *id {
                return Err("saved run ownership differs".into());
            }
            for artifact in crate::history::artifacts::artifact_refs(&record.value) {
                expected_artifacts.insert(artifact.as_str().to_owned());
            }
        }
        let mut seen_launches = 0usize;
        for entry in write.open_table(LAUNCHES)?.iter()? {
            let (key, bytes) = entry?;
            let id = key.value();
            if run_ids.contains(id) {
                let record: Record<Launch> = decode(bytes.value())?;
                if record.conversation != target {
                    return Err("launch ownership differs".into());
                }
                seen_launches += 1;
                let number = record_number(profile, id)?;
                if let Launch::Harness { workflow, .. } = &record.value {
                    workflow_ids.insert(workflow.clone());
                    workflow_runs.push((workflow.clone(), number, id.to_owned()));
                }
                let (source, status) = &run_meta[id];
                if *status == Status::Complete
                    && let Some(route) = Route::from_launch(&record.value)
                {
                    context_keys.push((route.key(target, source)?, number, id.to_owned()));
                }
            } else if decode::<Owner<'_>>(bytes.value())?.conversation == target {
                return Err("launch belongs to unlisted deleted run".into());
            }
        }
        if seen_launches != run_ids.len() {
            return Err("deleted run launch is absent".into());
        }
        for entry in write.open_table(HARNESS)?.iter()? {
            let (key, bytes) = entry?;
            let id = key.value();
            let record: Record<NativeWorkflow> = decode(bytes.value())?;
            if record.conversation == target {
                harness_ids.push((id.to_owned(), record.value));
            } else if workflow_ids.contains(id)
                || source_ids.contains(&record.value.source().id)
                || run_ids.contains(record.value.last_run())
            {
                return Err("deleted workflow is referenced by another conversation".into());
            }
        }
        for entry in write.open_table(ARTIFACTS)?.iter()? {
            let (key, bytes) = entry?;
            let id = key.value();
            let owner: ArtifactOwner<'_> = decode(bytes.value())?;
            if owner.conversation == target {
                if !run_ids.contains(owner.value.run.as_ref()) {
                    return Err("artifact belongs to unlisted deleted run".into());
                }
                artifact_ids.insert(id.to_owned());
            } else if run_ids.contains(owner.value.run.as_ref()) {
                return Err("deleted run artifact is owned elsewhere".into());
            }
        }
        if artifact_ids != expected_artifacts {
            return Err("deleted conversation artifact references differ".into());
        }
        for entry in write.open_table(ACTIONS)?.iter()? {
            let (key, bytes) = entry?;
            let id = key.value();
            let owner: ActionOwner<'_> = decode(bytes.value())?;
            if owner.conversation == target {
                if !run_ids.contains(owner.value.proposal.run.as_ref()) {
                    return Err("action belongs to unlisted deleted run".into());
                }
                action_rows.push((
                    id.to_owned(),
                    owner.value.proposal.run.into_owned(),
                    record_number(profile, id)?,
                    owner.value.proposal.tool_use_id.into_owned(),
                ));
            } else if run_ids.contains(owner.value.proposal.run.as_ref()) {
                return Err("deleted run action is owned elsewhere".into());
            }
        }
    }
    let target_runs = owned_runs(write, NATIVE_TARGETS, target, &run_ids)?;
    let plan_runs = owned_runs(write, TASK_PLANS, target, &run_ids)?;

    write.open_table(CONVERSATIONS)?.remove(target)?;
    write
        .open_table(CONVERSATION_ORDER)?
        .remove(target_number)?;
    write.open_table(APPROVAL_MODES)?.remove(target)?;
    write
        .open_table(RUN_ORDER)?
        .retain_in((target, 0)..=(target, u64::MAX), |_, _| false)?;
    remove_keys(write, RUNS, &run_ids)?;
    remove_keys(write, RUN_HEADERS, &run_ids)?;
    remove_keys(write, LAUNCHES, &run_ids)?;
    remove_keys(write, NAVIGATION_HEADS, &run_ids)?;
    remove_keys(write, UNCERTAIN_RUNS, &run_ids)?;
    remove_keys(write, SOURCES, &source_ids)?;
    remove_keys(write, SOURCE_HEADERS, &source_ids)?;
    remove_keys(write, ARTIFACTS, &artifact_ids)?;
    remove_keys(write, NATIVE_TARGETS, &target_runs)?;
    remove_keys(write, TASK_PLANS, &plan_runs)?;

    let mut context = write.open_table(CONTEXT)?;
    for (key, number, id) in &context_keys {
        if context
            .remove((key.as_str(), *number))?
            .is_some_and(|v| v.value() != id)
        {
            return Err("completed context index ownership differs".into());
        }
    }
    drop(context);
    let mut wf_runs = write.open_table(WORKFLOW_RUNS)?;
    for (workflow, number, id) in &workflow_runs {
        if wf_runs
            .remove((workflow.as_str(), *number))?
            .is_some_and(|v| v.value() != id)
        {
            return Err("workflow run index ownership differs".into());
        }
    }
    drop(wf_runs);
    let mut grants = write.open_table(NAVIGATION_GRANTS)?;
    for id in &run_ids {
        grants.retain_in((id.as_str(), 0)..=(id.as_str(), u64::MAX), |_, _| false)?;
    }
    drop(grants);
    let mut actions = write.open_table(ACTIONS)?;
    let mut action_order = write.open_table(ACTION_ORDER)?;
    let mut action_by_tool = write.open_table(ACTION_BY_TOOL)?;
    for (id, run_id, number, tool_use_id) in &action_rows {
        actions.remove(id.as_str())?;
        if action_order
            .remove((run_id.as_str(), *number, id.as_str()))?
            .is_some_and(|v| v.value() != id.as_str())
        {
            return Err("action order index ownership differs".into());
        }
        if action_by_tool
            .remove((run_id.as_str(), tool_use_id.as_str()))?
            .is_some_and(|v| v.value() != id.as_str())
        {
            return Err("action tool index ownership differs".into());
        }
    }
    drop((actions, action_order, action_by_tool));
    for (id, workflow) in &harness_ids {
        native_choices::remove_index(write, profile, target, id, workflow)?;
    }
    remove_keys(write, HARNESS, harness_ids.iter().map(|(id, _)| id))?;
    Ok(())
}
