use super::{History, fixture, schema::*};
use crate::{Result, model::Store};
use redb::{ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::PathBuf};

struct OwnedDirectory(PathBuf);
impl OwnedDirectory {
    fn new() -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".tmp");
        fs::create_dir_all(&root).unwrap();
        let path = root.join(format!("history-import-{}", crate::store::new_id().unwrap()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for OwnedDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn records<T: DeserializeOwned + Serialize>(
    read: &redb::ReadTransaction,
    definition: TableDefinition<&str, &[u8]>,
    selected: &str,
) -> Result<BTreeMap<String, Value>> {
    let table = read.open_table(definition)?;
    let mut records = BTreeMap::new();
    for row in table.iter()? {
        let (id, bytes) = row?;
        let record: Record<T> = decode(bytes.value())?;
        assert_eq!(record.conversation, selected);
        assert_eq!(record.revision, 1);
        records.insert(id.value().to_owned(), serde_json::to_value(record.value)?);
    }
    Ok(records)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn upgrade_starts_empty_once_and_never_reopens_old_history() -> Result<()> {
    let directory = OwnedDirectory::new();
    let old = directory.0.join("history.redb");
    let snapshot = directory.0.join("snapshot.json");
    let legacy = fixture::legacy();
    let original = serde_json::to_vec(&legacy)?;
    fs::write(&snapshot, &original)?;
    {
        let disk = crate::store::Disk::lock(directory.0.clone())?;
        let history = History::import_new(&old, &original, disk.lease())?;
        let write = history.db.begin_write()?;
        {
            let mut meta = write.open_table(META)?;
            let mut profile: Profile = decode(meta.get("profile")?.unwrap().value())?;
            profile.format = 25;
            meta.insert("profile", encode(&profile)?.as_slice())?;
        }
        write.commit()?;
    }
    let old_bytes = fs::read(&old)?;
    let fresh = {
        let (_disk, mut history) = History::load(directory.0.clone())?;
        let selected = history.selection()?;
        let state = history.edit(|edit| edit.project_latest(&selected))?;
        assert_ne!(selected.store, legacy.view.store);
        assert!(state.view.runs.is_empty() && state.view.source.is_none());
        assert!(state.harness_workflows.is_empty() && state.browser_actions.is_empty());
        assert_eq!(state.agent_settings, Default::default());
        assert_eq!(
            serde_json::to_value(state.providers)?,
            serde_json::to_value(crate::provider_settings::Settings::default())?
        );
        selected
    };
    {
        let (_disk, reopened) = History::load(directory.0.clone())?;
        assert_eq!(reopened.selection()?, fresh);
    }
    let current = directory.0.join("history-v26.redb");
    fs::write(&current, b"invalid current database")?;
    assert!(History::load(directory.0.clone()).is_err());
    assert_eq!(fs::read(current)?, b"invalid current database");
    assert!(fs::read(old)? == old_bytes);
    assert!(fs::read(snapshot)? == original);
    Ok(())
}

#[test]
fn imports_actual_legacy_graph_without_normalizing_or_replaying() -> Result<()> {
    let directory = OwnedDirectory::new();
    let disk = crate::store::Disk::lock(directory.0.clone())?;
    let mut legacy = fixture::legacy();
    for (index, run) in legacy.view.runs.iter().enumerate() {
        legacy
            .starts
            .insert(format!("request:{index}"), run.id.clone());
    }
    legacy.validate()?;
    let mut original = serde_json::to_vec_pretty(&legacy)?;
    original.extend_from_slice(b"\n \t");
    assert!(original.len() <= crate::STORE_MAX);
    let expected = serde_json::to_value(&legacy)?;
    let selected = format!("{}:60", legacy.view.store);
    let path = directory.0.join("history.redb");
    let history = History::import_new(&path, &original, disk.lease())?;
    drop(history);
    let history = History::open(&path, disk.lease())?;
    let read = history.db.begin_read()?;
    let meta = read.open_table(META)?;
    assert_eq!(meta.get("legacy_snapshot")?.unwrap().value(), original);
    let profile: Profile = decode(meta.get("profile")?.unwrap().value())?;
    assert_eq!(profile.format, FORMAT);
    let choices = read.open_table(NATIVE_CHOICES)?;
    assert_eq!(choices.len()?, legacy.harness_workflows.len() as u64);
    for (id, workflow) in &legacy.harness_workflows {
        let kind = crate::harness_model::adapter(&workflow.harness)?.kind;
        let key = crate::agent_model::digest(&(&selected, kind, &workflow.fingerprint))?;
        let (store, number) = workflow.last_run.split_once(':').unwrap();
        assert_eq!(store, profile.store);
        let head = number.parse::<u64>()?;
        assert_eq!(choices.get((key.as_str(), head))?.unwrap().value(), id);
    }
    assert_eq!(profile.store, legacy.view.store);
    assert_eq!(profile.sequence, 42);
    assert_eq!(profile.next, 61);
    assert_eq!(profile.epoch, 1);
    assert_eq!(profile.selected, selected);
    assert_eq!(
        serde_json::to_value(&profile.providers)?,
        expected["providers"]
    );
    assert_eq!(
        serde_json::to_value(&profile.agents)?,
        expected["agent_settings"]
    );
    let conversations = read.open_table(CONVERSATIONS)?;
    assert_eq!(conversations.len()?, 1);
    let conversation: Conversation =
        decode(conversations.get(selected.as_str())?.unwrap().value())?;
    assert_eq!(conversation.id, selected);
    assert_eq!(conversation.title, "Current source");
    assert_eq!(
        conversation.source.as_deref(),
        Some(legacy.view.source.as_ref().unwrap().id.as_str())
    );

    let runs = records::<crate::model::Run>(&read, RUNS, &selected)?;
    assert_eq!(runs.len(), 11);
    for run in expected["view"]["runs"].as_array().unwrap() {
        assert_eq!(&runs[run["id"].as_str().unwrap()], run);
    }
    for (values, field) in [
        (
            records::<crate::agent_model::Launch>(&read, LAUNCHES, &selected)?,
            "launches",
        ),
        (
            records::<crate::harness_model::Workflow>(&read, HARNESS, &selected)?,
            "harness_workflows",
        ),
        (
            records::<crate::browser_action::Action>(&read, ACTIONS, &selected)?,
            "browser_actions",
        ),
    ] {
        assert_eq!(serde_json::to_value(values)?, expected[field]);
    }
    let order = read.open_table(RUN_ORDER)?;
    assert_eq!(order.len()?, 11);
    let indexed: Vec<_> = order
        .iter()?
        .map(|row| {
            row.map(|(key, id)| {
                let (conversation, number) = key.value();
                (conversation.to_owned(), number, id.value().to_owned())
            })
        })
        .collect::<std::result::Result<_, _>>()?;
    for (index, (conversation, number, id)) in indexed.iter().enumerate() {
        assert_eq!(conversation, &selected);
        assert_eq!(*number, index as u64 + 1);
        assert_eq!(id, &legacy.view.runs[index].id);
        assert_eq!(runs[id]["id"], *id);
    }
    let receipts = read.open_table(STARTS)?;
    assert_eq!(receipts.len()?, 11);
    for (request, run) in &legacy.starts {
        let receipt: Start = decode(receipts.get(request.as_str())?.unwrap().value())?;
        assert_eq!(receipt.conversation, selected);
        assert_eq!(&receipt.run, run);
        assert_eq!(receipt.format, ReceiptFormat::LegacyUnscoped);
    }
    let sources = records::<Provenance>(&read, SOURCES, &selected)?;
    assert_eq!(sources.len(), 12);
    for source in legacy
        .view
        .source
        .iter()
        .chain(legacy.harness_workflows.values().map(|w| &w.source))
    {
        assert_eq!(sources[&source.id], json!({"kind":"known","source":source}));
    }
    for run in legacy.view.runs.iter().take(8) {
        assert_eq!(
            sources[&run.source],
            json!({"kind":"legacy_unavailable","id":run.source})
        );
    }
    let actions = records::<crate::browser_action::Action>(&read, ACTIONS, &selected)?;
    let action_order = read.open_table(ACTION_ORDER)?;
    assert_eq!(action_order.len()?, 3);
    for row in action_order.iter()? {
        let (key, value) = row?;
        let (run, number, exact_id) = key.value();
        let action = &actions[value.value()];
        assert_eq!(action["proposal"]["run"], run);
        assert_eq!(
            number,
            value.value().rsplit(':').next().unwrap().parse::<u64>()?
        );
        assert_eq!(action["id"], value.value());
        assert_eq!(exact_id, value.value());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
    }
    let mut bound = legacy.clone();
    for workflow in bound.harness_workflows.values_mut() {
        if let crate::harness_model::Binding::ReleaseUnknown {
            previous: Some(session),
        } = &workflow.binding
        {
            // OpenCode binds its model and mode with the session; Codex keeps them per turn.
            let selection = (workflow.harness == "opencode").then(|| crate::harness_model::Selection {
                model: "fixture-model".into(),
                mode: Some("build".into()),
                provider: None,
            });
            // Pi keeps its session file beside the session id.
            let native = (workflow.harness == "pi").then(|| format!("/owned/sessions/{session}.jsonl"));
            workflow.binding = crate::harness_model::Binding::Bound { session: session.clone(), native, selection };
        } else {
            panic!("fixture harness binding changed");
        }
    }
    bound.validate()?;
    let bound_path = directory.0.join("bound.redb");
    drop(History::import_new(
        &bound_path,
        &serde_json::to_vec(&bound)?,
        disk.lease(),
    )?);
    let bound_history = History::open(&bound_path, disk.lease())?;
    let bound_read = bound_history.db.begin_read()?;
    assert_eq!(
        serde_json::to_value(records::<crate::harness_model::Workflow>(
            &bound_read,
            HARNESS,
            &selected
        )?)?,
        serde_json::to_value(&bound.harness_workflows)?
    );
    println!(
        "history import passed: {} exact input bytes, 11 runs, 11 receipts, 12 sources, 3 native workflows, 3 actions",
        original.len()
    );
    Ok(())
}

#[test]
fn refuses_invalid_imports_and_existing_destinations_without_overwrite() -> Result<()> {
    let directory = OwnedDirectory::new();
    let disk = crate::store::Disk::lock(directory.0.clone())?;
    let legacy = fixture::legacy();
    legacy.validate()?;
    let original = serde_json::to_vec(&legacy)?;
    let path = directory.0.join("history.redb");
    for (label, bytes) in [
        ("malformed", b"{bad".to_vec()),
        ("oversized", vec![b' '; crate::STORE_MAX + 1]),
    ] {
        assert!(
            History::import_new(&path, &bytes, disk.lease()).is_err(),
            "{label}"
        );
        assert!(!path.exists());
    }
    let mut conflict = legacy.clone();
    let source = conflict.harness_workflows.values_mut().next().unwrap();
    source.source.id = conflict.view.source.as_ref().unwrap().id.clone();
    let id = source.source.id.clone();
    conflict.view.runs[8].source = id;
    conflict.browser_actions.clear();
    conflict.validate()?;
    let error = History::import_new(&path, &serde_json::to_vec(&conflict)?, disk.lease())
        .err()
        .unwrap();
    assert_eq!(error.to_string(), "legacy source copies conflict");
    assert!(!path.exists());
    let mut exhausted = legacy.clone();
    exhausted.next = u64::MAX;
    exhausted.validate()?;
    assert!(History::import_new(&path, &serde_json::to_vec(&exhausted)?, disk.lease()).is_err());
    assert!(!path.exists());
    fs::write(&path, b"existing destination sentinel")?;
    assert!(History::import_new(&path, &original, disk.lease()).is_err());
    assert_eq!(fs::read(&path)?, b"existing destination sentinel");
    assert!(History::open(&path, disk.lease()).is_err());
    assert_eq!(fs::read(&path)?, b"existing destination sentinel");
    let empty = directory.0.join("empty.redb");
    fs::write(&empty, b"")?;
    assert!(History::open(&empty, disk.lease()).is_err());
    assert!(fs::read(&empty)?.is_empty());
    let missing = directory.0.join("missing.redb");
    assert!(History::open(&missing, disk.lease()).is_err());
    assert!(!missing.exists());
    let malformed: Store = serde_json::from_slice(&original)?;
    assert_eq!(serde_json::to_vec(&malformed)?, original);
    println!("history import refusals passed without destination overwrite or fallback");
    Ok(())
}
