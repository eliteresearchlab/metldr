use crate::{Result, model::Source};
use redb::TableDefinition;
use serde::{Deserialize, Serialize};
use std::io::{self, Write};

pub(super) const FORMAT: u8 = 26;
const RECORD_MAX: usize = 2 * 1024 * 1024;
pub(super) const META: TableDefinition<&str, &[u8]> = TableDefinition::new("metadata");
pub(super) const CONVERSATIONS: TableDefinition<&str, &[u8]> =
    TableDefinition::new("conversations");
pub(super) const CONVERSATION_ORDER: TableDefinition<u64, &str> =
    TableDefinition::new("conversation_order");
pub(super) const SELECTIONS: TableDefinition<&str, &[u8]> =
    TableDefinition::new("selection_receipts");
pub(super) const SOURCES: TableDefinition<&str, &[u8]> = TableDefinition::new("sources");
pub(super) const RUNS: TableDefinition<&str, &[u8]> = TableDefinition::new("runs");
pub(super) const ARTIFACTS: TableDefinition<&str, &[u8]> = TableDefinition::new("artifacts");
pub(super) const LAUNCHES: TableDefinition<&str, &[u8]> = TableDefinition::new("launches");
pub(super) const STARTS: TableDefinition<&str, &[u8]> = TableDefinition::new("starts");
pub(super) const ACTIVE_RUNS: TableDefinition<&str, ()> = TableDefinition::new("active_runs");
pub(super) const CONTEXT: TableDefinition<(&str, u64), &str> =
    TableDefinition::new("completed_context");
pub(super) const WORKFLOW_RUNS: TableDefinition<(&str, u64), &str> =
    TableDefinition::new("workflow_runs");
pub(super) const NATIVE_TARGETS: TableDefinition<&str, &[u8]> =
    TableDefinition::new("native_targets");
pub(super) const NAVIGATION_HEADS: TableDefinition<&str, &str> =
    TableDefinition::new("navigation_heads");
/// All agents share one table keyed by workflow name. Each record identifies its harness.
pub(super) const HARNESS: TableDefinition<&str, &[u8]> = TableDefinition::new("harness_workflows");
pub(super) const ACTIONS: TableDefinition<&str, &[u8]> = TableDefinition::new("actions");
pub(super) const TASK_PLANS: TableDefinition<&str, &[u8]> = TableDefinition::new("task_plans");
/// Each chat's approval mode as `ApprovalMode::byte`; a chat without an entry asks.
pub(super) const APPROVAL_MODES: TableDefinition<&str, u8> = TableDefinition::new("approval_modes");
pub(super) const RUN_ORDER: TableDefinition<(&str, u64), &str> = TableDefinition::new("run_order");
pub(super) const ACTION_ORDER: TableDefinition<(&str, u64, &str), &str> =
    TableDefinition::new("action_order");
pub(super) const ACTION_BY_TOOL: TableDefinition<(&str, &str), &str> =
    TableDefinition::new("action_by_tool");
pub(super) const OPEN_ACTIONS: TableDefinition<&str, &str> = TableDefinition::new("open_actions");
pub(super) const NAVIGATION_GRANTS: TableDefinition<(&str, u64), &str> =
    TableDefinition::new("navigation_grants");
pub(super) const UNCERTAIN_RUNS: TableDefinition<&str, &str> =
    TableDefinition::new("uncertain_runs");
pub(super) const NATIVE_CHOICES: TableDefinition<(&str, u64), &str> =
    TableDefinition::new("native_choices");

// A write creates these tables. A read must find them all without repairing a partial store.
macro_rules! open_base_tables {
    ($tx:expr) => {{
        for table in [
            META,
            CONVERSATIONS,
            SOURCES,
            RUNS,
            LAUNCHES,
            STARTS,
            NATIVE_TARGETS,
            ACTIONS,
            ARTIFACTS,
            HARNESS,
            SELECTIONS,
        ] {
            $tx.open_table(table)?;
        }
        for table in [
            CONTEXT,
            WORKFLOW_RUNS,
            RUN_ORDER,
            NAVIGATION_GRANTS,
            NATIVE_CHOICES,
        ] {
            $tx.open_table(table)?;
        }
        for table in [NAVIGATION_HEADS, OPEN_ACTIONS, UNCERTAIN_RUNS] {
            $tx.open_table(table)?;
        }
        $tx.open_table(CONVERSATION_ORDER)?;
        $tx.open_table(ACTIVE_RUNS)?;
        $tx.open_table(ACTION_ORDER)?;
        $tx.open_table(ACTION_BY_TOOL)?;
        $tx.open_table(super::summary::RUN_HEADERS)?;
        $tx.open_table(super::summary::SOURCE_HEADERS)?;
    }};
}

pub(super) fn require_base_tables(read: &redb::ReadTransaction) -> Result<()> {
    open_base_tables!(read);
    Ok(())
}

pub(super) fn initialize(
    db: &redb::Database,
    profile: &Profile,
    conversation: &Conversation,
) -> Result<redb::WriteTransaction> {
    let mut write = db.begin_write()?;
    write.set_durability(redb::Durability::Immediate)?;
    write.set_two_phase_commit(true);
    open_base_tables!(write);
    write
        .open_table(META)?
        .insert("profile", encode(profile)?.as_slice())?;
    write
        .open_table(CONVERSATIONS)?
        .insert(conversation.id.as_str(), encode(conversation)?.as_slice())?;
    write.open_table(CONVERSATION_ORDER)?.insert(
        conversation_number(profile, &conversation.id)?,
        conversation.id.as_str(),
    )?;
    Ok(write)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub format: u8,
    pub store: String,
    pub next: u64,
    pub sequence: u64,
    pub selected: String,
    pub epoch: u64,
    pub providers: crate::provider_settings::Settings,
    pub agents: crate::agent_settings::Settings,
}

impl Profile {
    pub(super) fn validate(&self) -> Result<()> {
        if self.format != FORMAT {
            return Err(format!(
                "unsupported history format {}, expected {FORMAT}",
                self.format
            )
            .into());
        }
        if self.store.len() != 32
            || !self.store.bytes().all(|b| b.is_ascii_hexdigit())
            || self.next == 0
            || self.epoch == 0
        {
            return Err("unsupported or invalid history profile".into());
        }
        self.providers.validate()?;
        self.agents.validate()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Conversation {
    pub id: String,
    pub title: String,
    pub source: Option<String>,
}

// Imported runs, actions and workflows can have zero-padded numbers.
pub(super) fn record_number(profile: &Profile, id: &str) -> Result<u64> {
    id.strip_prefix(&profile.store)
        .and_then(|suffix| suffix.strip_prefix(':'))
        .and_then(|digits| digits.parse::<u64>().ok())
        .filter(|number| *number > 0 && *number < profile.next)
        .ok_or_else(|| "invalid saved record identity".into())
}

pub(super) fn conversation_number(profile: &Profile, id: &str) -> Result<u64> {
    let suffix = id
        .strip_prefix(profile.store.as_str())
        .and_then(|rest| rest.strip_prefix(':'))
        .ok_or("invalid conversation identity")?;
    let number = suffix
        .parse::<u64>()
        .ok()
        .filter(|number| *number > 0 && *number < profile.next)
        .ok_or("invalid conversation identity")?;
    if suffix.starts_with(['0', '+']) {
        return Err("noncanonical conversation identity".into());
    }
    Ok(number)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record<T> {
    pub conversation: String,
    pub revision: u64,
    pub value: T,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NativeTarget {
    pub workflow: String,
    pub initial: crate::browser_action::Target,
    pub current: crate::browser_action::Target,
    pub navigation: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Provenance {
    Known { source: Source },
    LegacyUnavailable { id: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Start {
    pub conversation: String,
    pub run: String,
    pub format: ReceiptFormat,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReceiptFormat {
    LegacyUnscoped,
    Scoped { epoch: u64, digest: String },
}

pub(super) fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    struct Bounded(Vec<u8>);
    impl Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > RECORD_MAX - self.0.len() {
                return Err(io::Error::other("history record exceeds bound"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut output = Bounded(Vec::new());
    serde_json::to_writer(&mut output, value)?;
    Ok(output.0)
}

pub(super) fn decode<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T> {
    if bytes.len() > RECORD_MAX {
        return Err("saved history record exceeds bound".into());
    }
    Ok(serde_json::from_slice(bytes)?)
}
