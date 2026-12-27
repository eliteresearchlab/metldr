use super::*;

impl State {
    pub(super) fn busy(&self) -> bool {
        !self.ready || !matches!(self.operation, Operation::Idle)
    }

    fn uncertain(&self) -> bool {
        self.recovery_required || matches!(self.operation, Operation::Uncertain(_))
    }

    pub(super) fn notice(&self) -> Option<String> {
        if self.stale {
            return Some("The conversation changed. Reload to check Pi UI requests.".into());
        }
        if !self.connected {
            return Some("Connection lost. Reload to check Pi UI requests.".into());
        }
        if self.recovery_required {
            return Some("Reload to check saved work before replying.".into());
        }
        if !self.ready {
            return Some("Opening conversation.".into());
        }
        match self.operation {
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

    pub(super) fn editor_enabled(&self) -> bool {
        self.connected
            && !self.stale
            && self.ready
            && !self.uncertain()
            && self.workflow.is_some()
            && self.ui.as_ref().is_some_and(|ui| ui.editor.is_some())
    }
}
