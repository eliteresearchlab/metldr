use super::*;
use metldr_browser_tools::Call;
use metldr_sse::Sse;

fn events(tool: bool) -> Vec<Value> {
    let mut v = vec![
        json!({"event_type":"interaction.created","interaction":{"id":"owned-turn","model":"owned-model","status":"in_progress"}}),
    ];
    v.extend([
        json!({"event_type":"step.start","index":0,"step":{"type":"thought","signature":"partial"}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_summary","content":{"type":"text","text":"Check the live page."}}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_signature","signature":"final-opaque-signature"}}),
        json!({"event_type":"step.stop","index":0}),
        json!({"event_type":"step.start","index":1,"step":{"type":"model_output","content":[]}}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"text","text":"North "}}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"text","text":"🌍 ready"}}),
        json!({"event_type":"step.stop","index":1}),
    ]);
    if tool {
        v.extend([
            json!({"event_type":"step.start","index":2,"step":{"type":"function_call","id":"owned-call","name":"snapshot_page","arguments":{}}}),
            json!({"event_type":"step.delta","index":2,"delta":{"type":"arguments_delta","arguments":"{"}}),
            json!({"event_type":"step.delta","index":2,"delta":{"type":"arguments_delta","arguments":"}"}}),
            json!({"event_type":"step.stop","index":2}),
        ]);
    }
    v.push(json!({"event_type":"interaction.completed","interaction":{"id":"owned-turn","model":"owned-model","status":if tool {"requires_action"} else {"completed"}}}));
    v
}

fn replay(v: &[Value], size: usize) -> Result<(Reply, String, Vec<TextEvent>)> {
    let mut wire = String::new();
    for value in v {
        wire.push_str(&format!(
            "event: {}\r\ndata: {value}\r\n\r\n",
            value["event_type"].as_str().unwrap()
        ));
    }
    let mut sse = Sse::new("Google");
    let mut state = Interactions::default();
    let mut text = String::new();
    let mut events = Vec::new();
    for mut chunk in wire.as_bytes().chunks(size) {
        while let Some((event, data)) = sse.next(&mut chunk)? {
            for event in state.frame(&event, &data)? {
                if let TextEvent::Delta(delta) = &event {
                    text.push_str(delta);
                }
                events.push(event);
            }
        }
    }
    sse.finish()?;
    Ok((state.finish()?, text, events))
}

#[test]
fn streams_unicode_and_retains_complete_stateless_steps() {
    for size in [1, 2, 7, 127, 4096] {
        let (turn, text, emitted) = replay(&events(true), size).unwrap();
        assert_eq!(text, "North 🌍 ready");
        assert_eq!(
            emitted
                .iter()
                .filter(|event| matches!(event, TextEvent::Final(_)))
                .count(),
            1
        );
        assert_eq!(
            emitted.last(),
            Some(&TextEvent::Final("North 🌍 ready".into()))
        );
        assert_eq!(
            turn.calls[0].call,
            Call::Snapshot {
                args: serde_json::json!({})
            }
        );
        let mut input = turn.history;
        Interactions::answer(&mut input, "owned-call", "seen".into());
        assert_eq!(
            input[0],
            json!({"type":"thought","signature":"final-opaque-signature","summary":[{"type":"text","text":"Check the live page."}]})
        );
        assert_eq!(
            input[1],
            json!({"type":"model_output","content":[{"type":"text","text":"North 🌍 ready"}]})
        );
        assert_eq!(input[2]["id"], "owned-call");
        assert_eq!(
            input[3],
            json!({"type":"function_result","name":"snapshot_page","call_id":"owned-call","result":[{"type":"text","text":"seen"}]})
        );
        assert!(replay(&events(false), size).unwrap().0.calls.is_empty());
    }
}

#[test]
fn rejects_partial_failed_and_contradictory_streams() {
    let valid = events(true);
    for end in 0..valid.len() {
        assert!(replay(&valid[..end], 1).is_err());
    }
    for mutation in 0..8 {
        let mut bad = valid.clone();
        let last = bad.len() - 1;
        match mutation {
            0 => bad[last]["interaction"]["id"] = json!("wrong"),
            1 => bad[last]["interaction"]["status"] = json!("completed"),
            2 => bad[last]["interaction"]["status"] = json!("incomplete"),
            3 => bad[last]["interaction"]["model"] = json!("changed"),
            4 => bad[10]["index"] = json!(99),
            5 => bad[12]["event_type"] = json!("step.delta"),
            6 => bad[last]["interaction"]["steps"] = json!([]),
            _ => bad[9]["step"]["name"] = json!("unsupported_browser_tool"),
        }
        assert!(replay(&bad, 7).is_err(), "mutation {mutation}");
    }
    for (tool, status) in [(true, "completed"), (false, "requires_action")] {
        let mut bad = events(tool);
        bad.insert(bad.len()-1,json!({"event_type":"interaction.status_update","interaction_id":"owned-turn","status":status}));
        assert!(replay(&bad, 1).is_err());
    }
    let mut wrong_parent = valid.clone();
    wrong_parent.insert(12,json!({"event_type":"step.delta","index":2,"delta":{"type":"thought_signature","signature":"misplaced"}}));
    assert!(replay(&wrong_parent, 1).is_err());
    let mut no_op = valid.clone();
    no_op.insert(
        12,
        json!({"event_type":"step.delta","index":2,"delta":{"type":"arguments_delta"}}),
    );
    assert!(replay(&no_op, 1).is_ok());
    let mut state = Interactions::default();
    assert!(state.frame("done", "[DONE]").is_err());
    let mut state = Interactions::default();
    for v in &valid {
        state
            .frame(v["event_type"].as_str().unwrap(), &v.to_string())
            .unwrap();
    }
    state.frame("done", "[DONE]").unwrap();
    assert!(state.frame("done", "[DONE]").is_err());
    assert!(state.frame("interaction.status_update", "{}").is_err());
}

#[test]
fn interleaved_model_steps_follow_step_order() {
    let mut v = events(false)[..5].to_vec();
    v.extend([
        json!({"event_type":"step.start","index":1,"step":{"type":"model_output","content":[]}}),
        json!({"event_type":"step.start","index":2,"step":{"type":"model_output","content":[]}}),
    ]);
    for (index, text) in [(1, "A"), (2, "X"), (1, "B"), (2, "Y")] {
        v.push(
            json!({"event_type":"step.delta","index":index,"delta":{"type":"text","text":text}}),
        );
    }
    for index in [2, 1] {
        v.push(json!({"event_type":"step.stop","index":index}));
    }
    v.push(json!({"event_type":"interaction.completed","interaction":{"id":"owned-turn","status":"completed"}}));
    let (_, text, emitted) = replay(&v, 1).unwrap();
    assert_eq!(text, "ABXY");
    let snapshots: Vec<_> = emitted
        .iter()
        .filter_map(|event| match event {
            TextEvent::Final(text) => Some(text.as_str()),
            TextEvent::Delta(_) => None,
        })
        .collect();
    assert_eq!(snapshots, ["AB", "XY"]);
}

#[test]
fn closes_completed_output_before_leaving_later_interrupted_output_partial() {
    let input = [
        json!({"event_type":"interaction.created","interaction":{"id":"owned-turn"}}),
        json!({"event_type":"step.start","index":0,"step":{"type":"thought"}}),
        json!({"event_type":"step.start","index":1,"step":{"type":"function_call","id":"owned-call","name":"snapshot_page","arguments":{}}}),
        json!({"event_type":"step.start","index":2,"step":{"type":"model_output","content":[]}}),
        json!({"event_type":"step.delta","index":2,"delta":{"type":"text","text":"first"}}),
        json!({"event_type":"step.stop","index":2}),
        json!({"event_type":"step.start","index":3,"step":{"type":"model_output","content":[]}}),
        json!({"event_type":"step.delta","index":3,"delta":{"type":"text","text":"partial"}}),
        json!({"event_type":"step.stop","index":0}),
        json!({"event_type":"step.stop","index":1}),
    ];
    let mut state = Interactions::default();
    let mut emitted = Vec::new();
    for value in input {
        emitted.extend(
            state
                .frame(value["event_type"].as_str().unwrap(), &value.to_string())
                .unwrap(),
        );
    }
    assert_eq!(
        emitted,
        [
            TextEvent::Delta("first".into()),
            TextEvent::Final("first".into()),
            TextEvent::Delta("partial".into()),
        ]
    );
}

#[test]
fn a_browser_request_offers_the_tools_and_two_calls_keep_their_order() {
    let request = Interactions::browse("owned-model", "page".into());
    assert_eq!(request["store"], false);
    assert_eq!(request["generation_config"]["tool_choice"], "validated");
    assert_eq!(request["tools"].as_array().unwrap().len(), definitions().len());
    assert_eq!(request["tools"][4]["parameters"], definitions()[4].input_schema);

    let mut both = events(true);
    let done = both.pop().unwrap();
    both.extend([
        json!({"event_type":"step.start","index":3,"step":{"type":"function_call","id":"second","name":"status","arguments":{}}}),
        json!({"event_type":"step.stop","index":3}),
        json!({"event_type":"step.added_later"}),
        done,
    ]);
    let ids: Vec<_> = replay(&both, 7).unwrap().0.calls.into_iter().map(|call| call.id).collect();
    assert_eq!(ids, ["owned-call", "second"]);
}

#[test]
fn a_reply_that_reaches_its_token_limit_is_kept_but_a_browser_step_is_not() {
    let mut events = events(false);
    // The last step never stops: the limit arrived first.
    events.remove(8);
    events.last_mut().unwrap()["interaction"]["status"] = json!("incomplete");
    let run = |bounds| {
        let mut state = Interactions::new(bounds);
        for event in &events {
            state.frame("", &event.to_string())?;
        }
        state.finish()
    };
    assert!(run(Bounds::REPLY).unwrap().cut);
    assert_eq!(run(Bounds::STEP).err().unwrap().to_string(), STEP_TOO_LONG);
}

#[test]
fn picture_with_a_question() {
    let turn = Turn { pictures: &["/9j/".into()], ..Turn::user("What is here?") };
    let request = Interactions::text("fixture", 100, "", &[turn]);
    assert_eq!(request["input"][0]["content"][1], json!({"type":"image","mime_type":"image/jpeg","data":"/9j/"}));
}
