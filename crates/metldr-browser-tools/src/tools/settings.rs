use crate::{Call, Definition, Result, SETTINGS_TOOL};
use serde_json::{Map, Value, json};

pub const NAME: &str = SETTINGS_TOOL;

pub fn definition() -> Definition {
    Definition {
        name: NAME,
        description: "Read this run's provider and agent setting states, revisions, sources, runtime availability and Pi offline mode. No free text, credentials, endpoints or paths. Only the user can edit in Settings.",
        input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
    }
}

pub fn decode(object: Map<String, Value>) -> Result<Call> {
    // Any argument is a request to set a value, which agents never do.
    if object.is_empty() {
        Ok(Call::Settings)
    } else {
        Err("settings are read-only for agents".into())
    }
}
