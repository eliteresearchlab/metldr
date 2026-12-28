use crate::{Call, Definition, Result, RUN_STEPS_TOOL};
use serde_json::{Map, Value, json};

pub const NAME: &str = RUN_STEPS_TOOL;
/// The shortest and longest batch `run_steps` accepts.
pub const MIN_STEPS: usize = 2;
pub const MAX_STEPS: usize = 12;

pub fn definition() -> Definition {
    Definition {
        name: NAME,
        description: "Run 2 to 12 browser tools in order with known arguments. Plan separately. Finish actions before snapshot_page or navigate_page. Each approval still applies. Returns an array through the first prevented step. No nesting.",
        input_schema: json!({
            "type":"object",
            "properties":{
                "steps":{
                    "type":"array",
                    "minItems":MIN_STEPS,
                    "maxItems":MAX_STEPS,
                    "items":{
                        "type":"object",
                        "properties":{
                            "name":{"type":"string"},
                            "arguments":{"type":"object"}
                        },
                        "required":["name","arguments"],
                        "additionalProperties":false
                    }
                }
            },
            "required":["steps"],
            "additionalProperties":false
        }),
    }
}

pub fn decode(mut object: Map<String, Value>) -> Result<Call> {
    if object.len() != 1 {
        return Err("run_steps needs one steps batch".into());
    }
    let Some(Value::Array(steps)) = object.remove("steps") else {
        return Err("invalid run_steps input".into());
    };
    if !(MIN_STEPS..=MAX_STEPS).contains(&steps.len()) {
        return Err(format!("run_steps needs {MIN_STEPS} to {MAX_STEPS} steps").into());
    }
    let mut calls = Vec::with_capacity(steps.len());
    let mut observed = false;
    for step in steps {
        let call = decode_step(step)?;
        match &call {
            Call::Act { .. } | Call::EnterSecret { .. } if observed => {
                return Err("read the new snapshot before acting on it".into());
            }
            Call::Snapshot { args } if observed && args.get("within").is_some() => {
                return Err("read the new snapshot before using its refs".into());
            }
            Call::Snapshot { .. } | Call::Navigate { .. } => observed = true,
            _ => {}
        }
        calls.push(call);
    }
    Ok(Call::Steps(calls))
}

fn decode_step(value: Value) -> Result<Call> {
    let Value::Object(mut step) = value else {
        return Err("run_steps steps must be objects".into());
    };
    if step.len() != 2 {
        return Err("run_steps steps need only name and arguments".into());
    }
    let Some(Value::String(name)) = step.remove("name") else {
        return Err("run_steps step needs a tool name".into());
    };
    let Some(arguments) = step.remove("arguments") else {
        return Err("run_steps step needs arguments".into());
    };
    if name == NAME || name == super::plan::NAME {
        return Err("run_steps cannot contain run_steps or propose_task_plan".into());
    }
    crate::decode_call(&name, arguments)
}
