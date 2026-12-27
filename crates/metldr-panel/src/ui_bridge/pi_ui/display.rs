use super::*;

pub struct UiPiSnapshot {
    pub(super) state: State,
}

impl UiPiSnapshot {

    pub fn busy(&self) -> bool {
        !self.state.ready || !matches!(self.state.operation, Operation::Idle)
    }

    pub fn uncertain(&self) -> bool {
        self.state.recovery_required || matches!(self.state.operation, Operation::Uncertain(_))
    }

    pub fn notice(&self) -> Option<String> {
        if self.state.stale {
            return Some("The conversation changed. Reload to check Pi UI requests.".into());
        }
        if !self.state.connected {
            return Some("Connection lost. Reload to check Pi UI requests.".into());
        }
        if self.state.recovery_required {
            return Some("Reload to check saved work before replying.".into());
        }
        if !self.state.ready {
            return Some("Opening conversation.".into());
        }
        match self.state.operation {
            Operation::Idle => None,
            Operation::Sending(_) => Some("Sending reply to Pi.".into()),
            Operation::Waiting(_) => {
                Some("Reply received. Waiting for the request to close.".into())
            }
            Operation::Uncertain(_) => Some(
                "The reply result is unconfirmed. Reload to check the request before replying again."
                    .into(),
            ),
        }
    }

    pub fn editor_enabled(&self) -> bool {
        self.state.connected
            && !self.state.stale
            && self.state.ready
            && !self.uncertain()
            && self.state.workflow.is_some()
            && self.state.ui.as_ref().is_some_and(|ui| ui.editor.is_some())
    }
}



