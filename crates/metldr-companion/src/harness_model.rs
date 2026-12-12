//! Saved state for harnesses on the generic path (B1.12). A harness is named by its
//! registry key; its native session id is the continuation key.

use crate::{
    Result,
    agent_model::{Launch, digest},
    model::{Source, Store},
};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool, mpsc},
};

/// One harness on the generic path. Adding a harness is one adapter module and one entry
/// in [`ADAPTERS`].
pub(crate) struct Adapter {
    pub key: &'static str,
    pub kind: crate::agent_settings::Kind,
    pub valid_session: fn(&str) -> Result<()>,
    /// This harness also needs its on-disk session file to resume.
    pub session_file: bool,
    /// Whether a running turn takes steering corrections (Pi and Codex).
    pub steering: bool,
    /// Whether a turn takes a mode (Codex: configured or plan).
    pub modes: bool,
    pub execute: Execute,
}

/// Runs one job: its stop flag, the flow's event sender, browser notices and, for an agent
/// that takes steering, its corrections.
pub(crate) type Execute = fn(
    Job,
    Arc<AtomicBool>,
    mpsc::SyncSender<crate::flow::Event>,
    tokio::sync::mpsc::Receiver<crate::browser_io::Notice>,
    Option<crate::native_correction::Receiver>,
);

pub(crate) const ADAPTERS: &[Adapter] = &[
    Adapter {
        key: "pi",
        kind: crate::agent_settings::Kind::Pi,
        valid_session: crate::agent::valid_session,
        session_file: true,
        steering: true,
        modes: false,
        execute: crate::agent::execute,
    },
    Adapter {
        key: "claude",
        kind: crate::agent_settings::Kind::Claude,
        valid_session: crate::claude::valid_session,
        session_file: false,
        steering: false,
        modes: false,
        execute: crate::claude::execute,
    },
    Adapter {
        key: "opencode",
        kind: crate::agent_settings::Kind::Opencode,
        valid_session: crate::opencode::valid_session,
        session_file: false,
        steering: false,
        modes: false,
        execute: crate::opencode::execute,
    },
    Adapter {
        key: "codex",
        kind: crate::agent_settings::Kind::Codex,
        valid_session: crate::codex::valid_session,
        session_file: false,
        steering: true,
        modes: true,
        execute: crate::codex::execute,
    },
];

pub(crate) fn adapter(key: &str) -> Result<&'static Adapter> {
    ADAPTERS
        .iter()
        .find(|adapter| adapter.key == key)
        .ok_or_else(|| "unknown harness".into())
}

/// Whether `key` names a harness of settings kind `kind`.
pub(crate) fn is_kind(key: &str, kind: crate::agent_settings::Kind) -> bool {
    adapter(key).is_ok_and(|adapter| adapter.kind == kind)
}

/// One run handed to a harness adapter.
pub(crate) struct Job {
    pub run: String,
    pub workflow: String,
    pub profile: Profile,
    pub binding: Binding,
    pub source: Source,
    pub target: crate::browser_action::Target,
    pub text: String,
    /// The turn's mode, for a harness that takes one.
    pub mode: Option<crate::codex_input::TurnMode>,
    /// The companion's state directory, where a harness keeps its per run files.
    pub directory: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    pub executable: PathBuf,
    pub workspace: PathBuf,
    /// Where the harness keeps its session files, for a harness that is told (Pi).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_dir: Option<PathBuf>,
    /// The provider and model every session runs with, for a harness that is told (Pi).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    /// Whether the harness runs without its network features (Pi).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub offline: bool,
}

impl Profile {
    pub fn validate(&self) -> Result<()> {
        self.selection.as_ref().map(Selection::validate).transpose()?;
        for path in [&self.executable, &self.workspace].into_iter().chain(&self.session_dir) {
            if !path.is_absolute()
                || path.to_string_lossy().len() > 2048
                || path
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                return Err("invalid agent profile path".into());
            }
        }
        Ok(())
    }
}

/// Checks a harness's own session key kept beside its session id.
pub(crate) fn valid_native(native: Option<&str>) -> Result<()> {
    if native.is_some_and(|s| s.is_empty() || s.len() > 2048 || s.chars().any(char::is_control)) {
        return Err("invalid harness native session identity".into());
    }
    Ok(())
}

/// Checks a native session id for `harness`.
pub(crate) fn valid_session(harness: &str, session: &str) -> Result<()> {
    (adapter(harness)?.valid_session)(session)
}

/// The model a harness session runs with, as the harness reports it once the session opens,
/// with its mode (OpenCode) or provider (Codex).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

impl Selection {
    pub fn validate(&self) -> Result<()> {
        let invalid = |s: &str| s.trim().is_empty() || s.len() > 128 || s.chars().any(char::is_control);
        if invalid(&self.model) || self.mode.as_deref().is_some_and(invalid) || self.provider.as_deref().is_some_and(invalid) {
            return Err("invalid harness model selection".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Binding {
    Pending,
    Bound {
        session: String,
        /// The harness's own key for the session, which stays the same across turns: the
        /// session id inside a resumable thread (Codex) or the session file (Pi).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        native: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selection: Option<Selection>,
    },
    ReleaseUnknown { previous: Option<String> },
}

impl Binding {
    pub fn block_recovery(&mut self) {
        let previous = match self {
            Self::Pending => None,
            Self::Bound { session, .. } => Some(session.clone()),
            Self::ReleaseUnknown { .. } => return,
        };
        *self = Self::ReleaseUnknown { previous };
    }

    /// Whether a saved workflow may move from this binding to `after`.
    pub fn can_become(&self, after: &Self) -> bool {
        match (self, after) {
            (Self::Pending, Self::Pending | Self::Bound { .. })
            | (Self::Pending, Self::ReleaseUnknown { previous: None }) => true,
            (Self::Bound { session: a, native: m, selection: x }, Self::Bound { session: b, native: n, selection: y }) => a == b && m == n && x == y,
            (
                Self::Bound { session, .. },
                Self::ReleaseUnknown {
                    previous: Some(previous),
                },
            ) => session == previous,
            (Self::ReleaseUnknown { previous: a }, Self::ReleaseUnknown { previous: b }) => a == b,
            _ => false,
        }
    }

    /// The argument a harness needs to resume (session file or id), or none for a new session.
    pub fn resume(&self, harness: &str) -> Result<Option<&str>> {
        match self {
            Self::Pending => Ok(None),
            Self::Bound { session, native, selection } => {
                let adapter = adapter(harness)?;
                (adapter.valid_session)(session)?;
                valid_native(native.as_deref())?;
                selection.as_ref().map(Selection::validate).transpose()?;
                if adapter.session_file {
                    let file = native.as_ref().ok_or("saved session has no file")?;
                    let path = std::path::Path::new(file);
                    if !path.is_absolute() || !path.is_file() || path.canonicalize()? != path {
                        return Err("saved session file is missing or changed".into());
                    }
                    return Ok(Some(file));
                }
                Ok(Some(session))
            }
            Self::ReleaseUnknown { .. } => Err("harness session ownership is unknown".into()),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Workflow {
    pub harness: String,
    pub profile: Profile,
    pub fingerprint: String,
    pub source: Source,
    pub revision: u64,
    pub last_run: String,
    pub binding: Binding,
}

impl Workflow {
    pub fn validate(&self) -> Result<()> {
        let adapter = adapter(&self.harness)?;
        if adapter.session_file != self.profile.session_dir.is_some()
            || (adapter.session_file
                && self.profile.selection.as_ref().is_none_or(|s| s.provider.is_none()))
            || self.revision == 0
            || self.fingerprint != digest(&self.profile)?
        {
            return Err("invalid harness workflow".into());
        }
        self.profile.validate()?;
        crate::model::check_page_fields(&self.source.page)?;
        match &self.binding {
            Binding::Bound { session, native, selection } => {
                selection.as_ref().map(Selection::validate).transpose()?;
                valid_native(native.as_deref())?;
                // A Pi session file lies in the profile's session folder.
                if let Some(folder) = &self.profile.session_dir {
                    let file = native.as_ref().ok_or("saved session has no file")?;
                    let file = std::path::Path::new(file);
                    if file.parent() != Some(folder.as_path())
                        || file.extension().is_none_or(|s| s != "jsonl")
                    {
                        return Err("invalid native session binding".into());
                    }
                }
                valid_session(&self.harness, session)
            }
            Binding::ReleaseUnknown {
                previous: Some(session),
            } => valid_session(&self.harness, session),
            _ => Ok(()),
        }
    }
}

/// Checks saved harness workflows against the runs that launched them.
pub(crate) fn validate(state: &Store) -> Result<()> {
    if state.harness_workflows.len() > 16 {
        return Err("too many native workflows".into());
    }
    let valid_id = |id: &str| {
        id.strip_prefix(&format!("{}:", state.view.store))
            .and_then(|s| s.parse::<u64>().ok())
            .is_some_and(|n| n > 0 && n < state.next)
    };
    let launched = |run: &str| match state.launches.get(run) {
        Some(Launch::Harness {
            harness, workflow, ..
        }) => Some((harness, workflow)),
        _ => None,
    };
    for run in &state.view.runs {
        let Some(Launch::Harness { harness, workflow, selection, activity, .. }) = state.launches.get(&run.id) else {
            continue;
        };
        let w = state
            .harness_workflows
            .get(workflow)
            .ok_or("missing harness workflow")?;
        if run.kind != "agent" || (run.id == w.last_run && run.source != w.source.id) || &w.harness != harness {
            return Err("invalid harness task record".into());
        }
        if activity.len() > 64 || activity.iter().any(|a| !a.valid()) {
            return Err("invalid harness activity".into());
        }
        if let Some(selection) = selection {
            selection.validate()?;
            if let Binding::Bound { selection: Some(bound), .. } = &w.binding
                && bound != selection
            {
                return Err("harness launch selection differs from its bound session".into());
            }
        }
    }
    for (id, w) in &state.harness_workflows {
        w.validate()?;
        let last = state
            .view
            .runs
            .iter()
            .rev()
            .find(|run| launched(&run.id).is_some_and(|(_, w)| w == id));
        if !valid_id(id)
            || !valid_id(&w.source.id)
            || last.is_none_or(|run| run.id != w.last_run)
        {
            return Err("invalid harness workflow identity".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings_resume_only_a_valid_bound_session() {
        let session = "07070707-0707-4707-8707-070707070707";
        assert_eq!(Binding::Pending.resume("claude").unwrap(), None);
        let bound = Binding::Bound {
            session: session.into(),
            native: None,
            selection: None,
        };
        assert_eq!(bound.resume("claude").unwrap(), Some(session));
        assert!(bound.resume("pi").is_err());
        assert!(
            Binding::Bound {
                session: "../x".into(),
                native: None,
                selection: None,
            }
            .resume("claude")
            .is_err()
        );
        let mut lost = bound.clone();
        lost.block_recovery();
        assert!(lost.resume("claude").is_err());
        assert!(adapter("gemini").is_err());
    }
}
