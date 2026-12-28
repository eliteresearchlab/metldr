use crate::{
    Result,
    model::Store,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(super) fn digest(value: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Activity {
    pub tool: String,
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<crate::tool_report::Call>,
}
impl Activity {
    pub fn valid(&self) -> bool {
        !self.tool.is_empty()
            && self.tool.len() <= 128
            && matches!(self.phase.as_str(), "started" | "completed" | "failed")
            && match (self.phase.as_str(), self.outcome.as_deref()) {
                ("started", None)
                | ("completed", None | Some("succeeded" | "unspecified"))
                | ("failed", None | Some("failed" | "declined")) => true,
                _ => false,
            }
            && self.call.as_ref().is_none_or(|call| call.valid())
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Launch {
    LegacyUnspecified,
    Messages {
        input_digest: String,
        model: String,
    },
    ConfiguredGoogle {
        input_digest: String,
        binding: crate::https_profile::Binding,
    },
    ConfiguredChat {
        input_digest: String,
        binding: crate::https_profile::Binding,
    },
    ConfiguredResponses {
        input_digest: String,
        binding: crate::https_profile::Binding,
    },
    ConfiguredMessages {
        input_digest: String,
        binding: crate::https_profile::Binding,
    },
    Fixture {
        input_digest: String,
    },
    Text {
        input_digest: String,
        protocol: crate::provider_settings::Protocol,
        binding: crate::https_profile::Binding,
    },
    /// A tab lent to a desktop app, which works on it through metldr's tools (B1.11).
    App {
        input_digest: String,
        app: String,
    },
    /// A run on the generic harness path, named by its registry key (B1.12).
    Harness {
        input_digest: String,
        harness: String,
        workflow: String,
        /// The model and mode the session reported, once it opened (OpenCode).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selection: Option<crate::harness_model::Selection>,
        activity: Vec<Activity>,
    },
}
impl Launch {
    /// The native workflow a launched agent runs in; `None` for flat runs.
    pub fn native_workflow(&self) -> Option<&str> {
        match self {
            Self::Harness { workflow, .. } => Some(workflow),
            _ => None,
        }
    }

    /// The name a user knows this route by.
    pub fn label(&self) -> &'static str {
        use metldr_harness::HarnessId;
        match self {
            Self::Harness { harness, .. } => HarnessId::from_key(harness).map_or("Agent", |id| id.label()),
            Self::App { app, .. } => metldr_harness::detect::app_label(app).unwrap_or("Desktop app"),
            Self::Messages { .. } | Self::ConfiguredMessages { .. } => "Messages",
            Self::ConfiguredResponses { .. } => "Responses",
            Self::ConfiguredGoogle { .. } => "Google",
            Self::ConfiguredChat { .. } => "Chat Completions",
            _ => "Agent",
        }
    }

    /// Tool reports of a launched agent; `None` for flat runs.
    pub fn activity(&self) -> Option<&[Activity]> {
        match self {
            Self::Harness { activity, .. } => Some(activity),
            _ => None,
        }
    }

    pub fn activity_mut(&mut self) -> Option<&mut Vec<Activity>> {
        match self {
            Self::Harness { activity, .. } => Some(activity),
            _ => None,
        }
    }

    pub fn input_digest(&self) -> Option<&str> {
        match self {
            Self::LegacyUnspecified => None,
            Self::Messages { input_digest, .. }
            | Self::ConfiguredResponses { input_digest, .. }
            | Self::ConfiguredGoogle { input_digest, .. }
            | Self::ConfiguredChat { input_digest, .. }
            | Self::ConfiguredMessages { input_digest, .. }
            | Self::Fixture { input_digest }
            | Self::App { input_digest, .. }
            | Self::Harness { input_digest, .. } => Some(input_digest),
            Self::Text { input_digest, .. } => Some(input_digest),
        }
    }
}

pub(super) fn validate(state: &Store) -> Result<()> {
    if state.schema != crate::STORE_VERSION
        || state.launches.len() != state.view.runs.len()
    {
        return Err("invalid versioned execution store".into());
    }
    for run in &state.view.runs {
        let launch = state.launches.get(&run.id).ok_or("missing launch record")?;
        if launch
            .input_digest()
            .is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("invalid input digest".into());
        }
        if (run.kind == "browser")
            != matches!(
                launch,
                Launch::Messages { .. }
                    | Launch::ConfiguredMessages { .. }
                    | Launch::ConfiguredResponses { .. }
                    | Launch::ConfiguredGoogle { .. }
                    | Launch::ConfiguredChat { .. }
                    | Launch::App { .. }
            )
            || matches!(launch, Launch::Messages { model, .. } if model != crate::https_profile::FIXTURE_MODEL)
        {
            return Err("invalid browser route".into());
        }
        if let Launch::Text { binding, .. } = launch {
            binding.validate()?;
            validate_text_run(run)?;
        }
        if let Launch::ConfiguredMessages { binding, .. }
        | Launch::ConfiguredResponses { binding, .. }
        | Launch::ConfiguredGoogle { binding, .. }
        | Launch::ConfiguredChat { binding, .. } = launch
        {
            binding.validate()?;
        }
        if run.kind == "agent" && !matches!(launch, Launch::Harness { .. }) {
            return Err("agent task has no native launch".into());
        }
    }
    Ok(())
}

fn validate_text_run(run: &crate::model::Run) -> Result<()> {
    let valid = (run.kind == "summary" && run.question.is_none())
        || (run.kind == "answer"
            && run
                .question
                .as_ref()
                .is_some_and(|question| metldr_conversation::valid_question(question)));
    if !valid {
        return Err("invalid text task record".into());
    }
    Ok(())
}

#[cfg(test)]
mod text_checks {
    use super::*;

    fn run(kind: &str, question: Option<&str>, native: bool) -> crate::model::Run {
        crate::model::Run {
            id: "store:1".into(),
            source: "store:1".into(),
            kind: kind.into(),
            question: question.map(str::to_owned),
            status: crate::model::Status::Complete,
            output: if native {
                metldr_conversation::Content::native()
            } else {
                Default::default()
            },
            error: None,
            corrections: Vec::new(),
            ledger: None,
        }
    }

    #[test]
    fn text_launch_accepts_flat_and_native_summary_or_answer() {
        for native in [false, true] {
            assert!(validate_text_run(&run("summary", None, native)).is_ok());
            assert!(validate_text_run(&run("answer", Some("Question?"), native)).is_ok());
            for invalid in [
                run("summary", Some("Question?"), native),
                run("answer", None, native),
                run("answer", Some("  "), native),
            ] {
                assert!(validate_text_run(&invalid).is_err());
            }
        }
    }
}

