use super::*;

pub struct UiCodexSnapshot {
    pub(super) state: State,
}
impl UiCodexSnapshot {
    pub fn notice(&self) -> Option<String> {
        if self.state.stale {
            Some("The conversation changed. Reload to check Codex requests.".into())
        } else if !self.state.connected {
            Some("Connection lost. Reload to check Codex requests.".into())
        } else if self.state.recovery_required {
            Some("Reload to check saved work before replying.".into())
        } else if !self.state.ready {
            Some("Opening conversation.".into())
        } else {
            match self.state.operation {
                Operation::Idle => None,
                Operation::Sending(_) => Some("Sending reply to Codex.".into()),
                Operation::Waiting(_) => {
                    Some("Reply received. Waiting for the request to close.".into())
                }
                Operation::Uncertain(_) => Some(
                    "The reply result is unconfirmed. Reload to check the request before replying again."
                        .into(),
                ),
            }
        }
    }
}

