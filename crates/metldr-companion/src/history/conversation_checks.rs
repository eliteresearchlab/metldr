use super::{
    ConversationBusy, ConversationChange, History, Selection,
    fixture::{self, Directory},
    schema::*,
};
use crate::{
    Result,
    agent_model::Launch,
    model::{Run, Status},
};
use redb::{ReadableDatabase, ReadableTableMetadata};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn profile(history: &History) -> Result<Value> {
    let read = history.db.begin_read()?;
    let meta = read.open_table(META)?;
    Ok(serde_json::from_slice(
        meta.get("profile")?.ok_or("profile missing")?.value(),
    )?)
}
fn counts(history: &History) -> Result<(u64, u64, u64)> {
    let read = history.db.begin_read()?;
    Ok((
        read.open_table(CONVERSATIONS)?.len()?,
        read.open_table(CONVERSATION_ORDER)?.len()?,
        read.open_table(SELECTIONS)?.len()?,
    ))
}
fn select(
    history: &mut History,
    expected: &Selection,
    request: &str,
    conversation: &str,
) -> Result<Selection> {
    history.edit(|tx| {
        Ok(tx
            .change_conversation(
                expected,
                request,
                ConversationChange::Select {
                    conversation: conversation.into(),
                },
            )?
            .current)
    })
}

#[test]
fn actual_conversations_keep_receipts_scopes_settings_and_native_history() -> Result<()> {
    let directory = Directory::new("conversations")?;
    let disk = crate::store::Disk::lock(directory.0.clone())?;
    let path = directory.0.join("history.redb");
    let mut legacy = fixture::legacy();
    let codex = legacy
        .harness_workflows
        .values_mut()
        .find(|workflow| workflow.harness == "codex")
        .expect("fixture has a Codex session");
    codex.binding = crate::harness_model::Binding::Bound {
        session: "thread-fixture-1".into(),
        native: Some("session-fixture-1".into()),
        selection: None,
    };
    legacy
        .starts
        .insert("old-run".into(), legacy.view.runs[0].id.clone());
    let mut history = History::import_new(&path, &serde_json::to_vec(&legacy)?, disk.lease())?;
    let original = history.selection()?;
    let before = profile(&history)?;
    let rejected =
        history.edit(|tx| tx.change_conversation(&original, "busy", ConversationChange::Create));
    assert!(rejected.unwrap_err().is::<ConversationBusy>());
    assert_eq!(profile(&history)?, before);
    assert_eq!(counts(&history)?, (1, 1, 0));
    history.edit(|tx| tx.recover(&original))?;
    let settled = profile(&history)?;
    let aborted: Result<()> = history.edit(|tx| {
        tx.change_conversation(&original, "aborted", ConversationChange::Create)?;
        let _ = tx.change_conversation(&original, "caught-stale", ConversationChange::Create);
        Ok(())
    });
    assert!(aborted.is_err());
    assert_eq!(profile(&history)?, settled);
    assert_eq!(counts(&history)?, (1, 1, 0));
    let b = history
        .edit(|tx| tx.change_conversation(&original, "new-b", ConversationChange::Create))?
        .current;
    assert_eq!(b.epoch, original.epoch + 1);
    let empty = history.edit(|tx| tx.project_latest(&b))?;
    assert!(empty.view.source.is_none() && empty.view.runs.is_empty());
    assert_eq!(
        serde_json::to_value(&empty.providers)?,
        settled["providers"]
    );
    assert_eq!(
        serde_json::to_value(&empty.agent_settings)?,
        settled["agents"]
    );

    let digest = "b".repeat(64);
    let run = history.edit(|tx| {
        let mut page = legacy.view.source.as_ref().unwrap().page.clone();
        page.title = "Work in B".into();
        let source = tx.new_source(&b, page)?;
        let run = Run {
            id: tx.id()?,
            source: source.id,
            kind: "summary".into(),
            question: None,
            status: Status::Running,
            output: Default::default(),
            error: None,
            corrections: Vec::new(),
            ledger: None,
        };
        tx.admit(
            &b,
            "b-task",
            run.clone(),
            Launch::Fixture {
                input_digest: digest.clone(),
            },
        )?;
        Ok(run)
    })?;
    let while_active = profile(&history)?;
    assert!(
        select(&mut history, &b, "busy-select", &original.conversation)
            .unwrap_err()
            .is::<ConversationBusy>()
    );
    let retry = history
        .edit(|tx| tx.change_conversation(&original, "new-b", ConversationChange::Create))?;
    assert_eq!(retry.original, b);
    assert_eq!(retry.current, b);
    assert_eq!(profile(&history)?, while_active);
    history.edit(|tx| {
        let mut stopped = run.clone();
        stopped.status = Status::Cancelled;
        tx.current_execution(&b, &stopped.id)
            .and_then(|execution| tx.put_run(&execution, stopped))
    })?;
    let mut current = select(&mut history, &b, "select-a", &original.conversation)?;
    assert_ne!(current.epoch, original.epoch);
    assert!(history.edit(|tx| tx.runs_page(&original, None)).is_err());
    let a_runs = history.edit(|tx| tx.runs_page(&current, None))?;
    assert_eq!(a_runs.runs.len(), 11);
    assert!(
        a_runs
            .runs
            .iter()
            .any(|row| row.id == legacy.view.runs[0].id)
    );
    current = select(&mut history, &current, "select-b", &b.conversation)?;
    let visible = history.edit(|tx| tx.project_latest(&current))?;
    assert_eq!(visible.view.runs[0].id, run.id);
    assert_eq!(
        visible.view.source.as_ref().unwrap().page.title,
        "Work in B"
    );
    let after_switch = profile(&history)?;
    let retry = history
        .edit(|tx| tx.change_conversation(&original, "new-b", ConversationChange::Create))?;
    assert_eq!(retry.original, b);
    assert_eq!(retry.current, current);
    assert_eq!(profile(&history)?, after_switch);
    assert!(
        history
            .edit(|tx| tx.change_conversation(&current, "new-b", ConversationChange::Create))
            .is_err()
    );
    assert!(select(&mut history, &original, "new-b", &b.conversation).is_err());
    assert!(
        history
            .edit(|tx| tx.change_conversation(&current, "old-run", ConversationChange::Create))
            .is_err()
    );
    assert!(
        history
            .edit(|tx| tx.change_conversation(&current, "b-task", ConversationChange::Create))
            .is_err()
    );
    assert!(
        history
            .edit(|tx| tx.duplicate(&current, "new-b", &digest))
            .is_err()
    );
    assert!(
        history
            .edit(|tx| tx.native_request_workflow(&current, "new-b"))
            .is_err()
    );
    let retried_run = history
        .edit(|tx| tx.duplicate(&b, "b-task", &digest))?
        .unwrap();
    assert_eq!(retried_run.run, run.id);
    assert_eq!(history.selection()?, current);
    assert_eq!(profile(&history)?, after_switch);

    let mut ids = BTreeSet::from([original.conversation.clone(), b.conversation.clone()]);
    for n in 0..17 {
        current = history.edit(|tx| {
            Ok(tx
                .change_conversation(&current, &format!("new-{n}"), ConversationChange::Create)?
                .current)
        })?;
        ids.insert(current.conversation.clone());
    }
    let page = history.edit(|tx| tx.conversations_page(&current, None, false))?;
    assert_eq!(page.conversations.len(), 16);
    assert!(serde_json::to_vec(&page)?.len() <= 32_768);
    let encoded = serde_json::to_value(&page)?;
    assert!(encoded["epoch"].is_string() && encoded["sequence"].is_string());
    assert!(page.conversations.windows(2).all(|rows| {
        rows[0]
            .id
            .rsplit(':')
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap()
            > rows[1]
                .id
                .rsplit(':')
                .next()
                .unwrap()
                .parse::<u64>()
                .unwrap()
    }));
    let old_scope = current;
    current = history.edit(|tx| {
        Ok(tx
            .change_conversation(&old_scope, "later", ConversationChange::Create)?
            .current)
    })?;
    assert!(
        history
            .edit(|tx| tx.conversations_page(&old_scope, page.next.as_ref(), false))
            .is_err()
    );
    let earlier = history.edit(|tx| tx.conversations_page(&current, page.next.as_ref(), false))?;
    assert_eq!(earlier.conversations.len(), 3);
    assert!(earlier.next.is_none());
    let listed: BTreeSet<_> = page
        .conversations
        .into_iter()
        .chain(earlier.conversations)
        .map(|row| row.id)
        .collect();
    assert_eq!(listed, ids);
    for query in ["work in b", "wrok in b"] {
        let found = history.edit(|tx| tx.search_conversations(&current, query, false))?;
        assert_eq!(found.conversations[0].id, b.conversation);
        assert_eq!(found.conversations[0].status, Some(Status::Cancelled));
        assert!(found.next.is_none());
    }
    let fresh = history.edit(|tx| tx.search_conversations(&current, "new conversation", false))?;
    assert_eq!(fresh.conversations.len(), 16);
    assert!(fresh.conversations.iter().all(|row| row.status.is_none()));
    assert!(
        history
            .edit(|tx| tx.search_conversations(&current, "current source", true))?
            .conversations
            .is_empty()
    );
    let unfinished = history.edit(|tx| tx.conversations_page(&current, None, true))?;
    assert_eq!(
        unfinished
            .conversations
            .iter()
            .map(|row| &row.id)
            .collect::<Vec<_>>(),
        [&b.conversation]
    );
    assert!(unfinished.next.is_none());
    let others = history.edit(|tx| tx.search_conversations(&current, "!new", false))?;
    assert!(
        others
            .conversations
            .iter()
            .all(|row| row.id != current.conversation)
    );
    assert!(
        others
            .conversations
            .iter()
            .any(|row| row.id == b.conversation)
    );
    for query in ["", "   ", "a\nb"] {
        assert!(
            history
                .edit(|tx| tx.search_conversations(&current, query, false))
                .is_err()
        );
    }
    let before_recovery = profile(&history)?;
    history.edit(|tx| tx.recover(&current))?;
    assert_eq!(profile(&history)?, before_recovery);
    drop(history);
    let mut reopened = History::open(&path, disk.lease())?;
    assert_eq!(reopened.selection()?, current);
    assert_eq!(profile(&reopened)?, before_recovery);
    let retry = reopened
        .edit(|tx| tx.change_conversation(&original, "new-b", ConversationChange::Create))?;
    assert_eq!(retry.original, b);
    assert_eq!(retry.current, current);
    current = select(&mut reopened, &current, "reopen-a", &original.conversation)?;
    let task = reopened.edit(|tx| {
        let id = &legacy.view.runs[9].id;
        tx.current_execution(&current, id)
            .and_then(|execution| tx.native_task(&execution, id))
    })?;
    let workflow = task.workflow;
    assert_eq!(
        workflow.binding.resume(&workflow.harness)?.unwrap(),
        "thread-fixture-1"
    );
    let unknown = reopened.edit(|tx| {
        let id = &legacy.view.runs[10].id;
        tx.current_execution(&current, id)
            .and_then(|execution| tx.native_task(&execution, id))
    })?;
    let workflow = unknown.workflow;
    assert!(workflow.binding.resume(&workflow.harness).is_err());
    let final_profile = profile(&reopened)?;
    assert_eq!(final_profile["providers"], settled["providers"]);
    assert_eq!(final_profile["agents"], settled["agents"]);
    assert_eq!(counts(&reopened)?.0, 20);
    assert_eq!(counts(&reopened)?.1, 20);
    assert_eq!(final_profile["format"], json!(FORMAT));
    Ok(())
}

#[test]
fn delete_selected_replaces_chat_clears_data_and_replays_after_reopen() -> Result<()> {
    let directory = Directory::new("delete-conversation")?;
    let disk = crate::store::Disk::lock(directory.0.clone())?;
    let path = directory.0.join("history.redb");
    let legacy = fixture::legacy();
    let mut history = History::import_new(&path, &serde_json::to_vec(&legacy)?, disk.lease())?;
    let original = history.selection()?;
    let missing = history
        .edit(|tx| tx.change_conversation(&original, "del-a", ConversationChange::CheckDelete))
        .unwrap_err();
    assert!(matches!(
        missing.downcast_ref::<crate::history_io::ReadError>(),
        Some(crate::history_io::ReadError::Stale)
    ));
    let busy = history
        .edit(|tx| tx.change_conversation(&original, "del-busy", ConversationChange::Delete));
    assert!(busy.unwrap_err().is::<ConversationBusy>());
    history.edit(|tx| tx.recover(&original))?;
    let saved_profile = profile(&history)?;
    let b = history
        .edit(|tx| tx.change_conversation(&original, "keep-b", ConversationChange::Create))?
        .current;
    let a = select(&mut history, &b, "back-a", &original.conversation)?;
    let old_run = legacy.view.runs[0].id.clone();
    let deleted =
        history.edit(|tx| tx.change_conversation(&a, "del-a", ConversationChange::Delete))?;
    assert_ne!(deleted.original.conversation, original.conversation);
    assert_ne!(deleted.original.conversation, b.conversation);
    assert_eq!(deleted.current, deleted.original);
    assert_eq!(counts(&history)?, (2, 2, 3));
    {
        let read = history.db.begin_read()?;
        assert!(
            read.open_table(CONVERSATIONS)?
                .get(original.conversation.as_str())?
                .is_none()
        );
        let old_num = conversation_number(
            &serde_json::from_value(profile(&history)?)?,
            &original.conversation,
        )?;
        assert!(read.open_table(CONVERSATION_ORDER)?.get(old_num)?.is_none());
        assert!(read.open_table(RUNS)?.get(old_run.as_str())?.is_none());
        assert_eq!(
            read.open_table(super::summary::RUN_HEADERS)?.len()?,
            read.open_table(RUNS)?.len()?
        );
        assert_eq!(
            read.open_table(super::summary::SOURCE_HEADERS)?.len()?,
            read.open_table(SOURCES)?.len()?
        );
        assert!(
            read.open_table(RUN_ORDER)?
                .range(
                    (original.conversation.as_str(), 0)
                        ..=(original.conversation.as_str(), u64::MAX)
                )?
                .next()
                .is_none()
        );
        assert!(
            read.open_table(CONVERSATIONS)?
                .get(b.conversation.as_str())?
                .is_some()
        );
        let receipt = read
            .open_table(SELECTIONS)?
            .get("del-a")?
            .ok_or("delete receipt missing")?;
        let text = String::from_utf8_lossy(receipt.value());
        if let Some(q) = legacy.view.runs[0].question.as_deref() {
            assert!(!text.contains(q));
        }
    }
    drop(history);
    let mut reopened = History::open(&path, disk.lease())?;
    assert_eq!(reopened.selection()?, deleted.current);
    let replay =
        reopened.edit(|tx| tx.change_conversation(&a, "del-a", ConversationChange::Delete))?;
    assert_eq!(replay.original, deleted.original);
    assert_eq!(replay.current, deleted.current);
    let checked =
        reopened.edit(|tx| tx.change_conversation(&a, "del-a", ConversationChange::CheckDelete))?;
    assert_eq!(checked.original, deleted.original);
    assert_eq!(checked.current, deleted.current);
    assert_eq!(counts(&reopened)?, (2, 2, 3));
    assert!(
        reopened
            .edit(|tx| tx.change_conversation(&b, "del-a", ConversationChange::Delete))
            .is_err()
    );
    let final_profile = profile(&reopened)?;
    assert_eq!(final_profile["providers"], saved_profile["providers"]);
    assert_eq!(final_profile["agents"], saved_profile["agents"]);
    Ok(())
}

#[test]
fn predelete_receipts_for_deleted_chat_reject_without_failure() -> Result<()> {
    let directory = Directory::new("deleted-receipt-replay")?;
    let disk = crate::store::Disk::lock(directory.0.clone())?;
    let path = directory.0.join("history.redb");
    let mut legacy = fixture::legacy();
    legacy
        .starts
        .insert("old-run".into(), legacy.view.runs[0].id.clone());
    let mut history = History::import_new(&path, &serde_json::to_vec(&legacy)?, disk.lease())?;
    let original = history.selection()?;
    history.edit(|tx| tx.recover(&original))?;
    let b = history
        .edit(|tx| tx.change_conversation(&original, "keep-b", ConversationChange::Create))?
        .current;
    let a = select(&mut history, &b, "back-a", &original.conversation)?;
    history.edit(|tx| tx.change_conversation(&a, "del-a", ConversationChange::Delete))?;
    let digest = "a".repeat(64);
    for result in [
        history
            .edit(|tx| tx.change_conversation(&original, "keep-b", ConversationChange::Create))
            .map(|_| ()),
        history
            .edit(|tx| {
                tx.change_conversation(
                    &b,
                    "back-a",
                    ConversationChange::Select {
                        conversation: original.conversation.clone(),
                    },
                )
            })
            .map(|_| ()),
        history
            .edit(|tx| tx.duplicate(&original, "old-run", &digest))
            .map(|_| ()),
    ] {
        let error = result.unwrap_err();
        assert!(
            !super::is_failure(error.as_ref()),
            "unexpected failure: {error}"
        );
        assert!(
            matches!(
                error.downcast_ref::<crate::history_io::ReadError>(),
                Some(crate::history_io::ReadError::Stale)
            ),
            "expected stale error, got: {error}"
        );
    }
    let wrong_scope = history
        .edit(|tx| tx.duplicate(&b, "old-run", &digest))
        .err()
        .expect("deleted run identity cannot be reused");
    assert!(!super::is_failure(wrong_scope.as_ref()));
    let reused_as_change = history
        .edit(|tx| tx.change_conversation(&b, "old-run", ConversationChange::Create))
        .unwrap_err();
    assert!(!super::is_failure(reused_as_change.as_ref()));
    drop(history);
    let reopened = History::open(&path, disk.lease())?;
    assert!(reopened.selection()?.conversation != original.conversation);
    Ok(())
}
