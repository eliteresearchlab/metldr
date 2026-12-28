use super::*;
use metldr_browser_tools::Call;
use metldr_sse::Sse;

fn initial() -> Value {
    json!({"type":"message_start","message":{"id":"msg_1","type":"message",
        "role":"assistant","model":"fixture-model","content":[],"stop_reason":null,
        "stop_sequence":null,"usage":{"input_tokens":10,"cache_creation_input_tokens":4,"cache_read_input_tokens":30,"output_tokens":0}}})
}

fn stop(reason: &str) -> Vec<Value> {
    vec![
        json!({"type":"message_delta","delta":{"stop_reason":reason,"stop_sequence":null},"usage":{"output_tokens":12}}),
        json!({"type":"message_stop"}),
    ]
}

fn text_and_call() -> Vec<Value> {
    let mut events = vec![
        initial(),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","metadata":"kept"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"private thought"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"opaque-"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"signature"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"redacted_thinking","data":"opaque encrypted bytes"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"Read বাংলা 🦀"}}),
        json!({"type":"content_block_stop","index":2}),
        json!({"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"call_1","name":"snapshot_page","input":{}}}),
        json!({"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"{"}}),
        json!({"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"}"}}),
        json!({"type":"content_block_stop","index":3}),
    ];
    events.extend(stop("tool_use"));
    events
}

fn replay(events: &[Value], chunk: usize) -> Result<(Reply, String)> {
    let bytes: Vec<u8> = events
        .iter()
        .flat_map(|e| {
            format!(
                "event: {}\r\ndata: {e}\r\n\r\n",
                e["type"].as_str().unwrap()
            )
            .into_bytes()
        })
        .collect();
    let mut parser = Sse::new("Messages");
    let mut state = Messages::default();
    let mut visible = String::new();
    for mut bytes in bytes.chunks(chunk) {
        while let Some((event, data)) = parser.next(&mut bytes)? {
            match state.frame(&event, &data)? {
                Some(TextEvent::Delta(text)) => visible.push_str(&text),
                Some(TextEvent::Final(text)) => assert_eq!(text, visible),
                None => {}
            }
        }
    }
    parser.finish()?;
    Ok((state.finish()?, visible))
}

#[test]
fn streams_unicode_and_preserves_exact_tool_continuation() {
    for chunk in [1, 2, 7, 127, 4096] {
        let (turn, text) = replay(&text_and_call(), chunk).unwrap();
        assert_eq!(text, "Read বাংলা 🦀");
        assert_eq!(
            turn.calls[0].call,
            Call::Snapshot {
                args: serde_json::json!({})
            }
        );
        let counted = turn.usage.unwrap();
        let usage = (Some(44), Some(30), Some(4), Some(12));
        assert_eq!(
            (
                counted.input,
                counted.cached,
                counted.written,
                counted.output
            ),
            usage
        );
        let expected = json!([
            {"type":"thinking","thinking":"private thought","signature":"opaque-signature","metadata":"kept"},
            {"type":"redacted_thinking","data":"opaque encrypted bytes"},
            {"type":"text","text":"Read বাংলা 🦀"},
            {"type":"tool_use","id":"call_1","name":"snapshot_page","input":{}}
        ]);
        let mut history = turn.history;
        Messages::answer(&mut history, "call_1", "one".into());
        Messages::answer(&mut history, "call_2", "two".into());
        assert_eq!(
            json!(history),
            json!([{"role":"assistant","content":expected},{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"call_1","content":"one"},
                {"type":"tool_result","tool_use_id":"call_2","content":"two"}]}])
        );
    }
}

#[test]
fn rejects_truncated_contradictory_or_incomplete_action_streams() {
    let events = text_and_call();
    for end in 0..events.len() {
        assert!(replay(&events[..end], 1).is_err());
    }
    for replacement in [
        json!({"type":"content_block_stop","index":9}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"wrong parent"}}),
    ] {
        let mut bad = events.clone();
        bad[4] = replacement;
        assert!(replay(&bad, 2).is_err());
    }
    for reason in [
        "end_turn",
        "max_tokens",
        "pause_turn",
        "refusal",
        "model_context_window_exceeded",
    ] {
        let mut bad = events.clone();
        bad[15]["delta"]["stop_reason"] = json!(reason);
        assert!(replay(&bad, 7).is_err());
    }
    let mut bad = events.clone();
    bad.insert(16,json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":13}}));
    assert!(replay(&bad, 7).is_err());
    let mut bad = events.clone();
    bad[13]["delta"]["partial_json"] = json!("broken}");
    assert!(replay(&bad, 1).is_err());
    let mut bad = events.clone();
    // An alias is answered by the dated model behind it.
    bad[0]["message"]["model"] = json!("fixture-model-20260101");
    assert!(replay(&bad, 1).is_ok());
    let mut bad = events.clone();
    bad.insert(
        16,
        json!({"type":"error","error":{"message":"private details"}}),
    );
    assert!(replay(&bad, 7).is_err());
    let mut bad = events.clone();
    bad.push(events[8].clone());
    assert!(replay(&bad, 127).is_err());
    let mut future = events.clone();
    future.insert(1, json!({"type":"future_event","data":"ignored"}));
    future.push(json!({"type":"ping"}));
    assert!(replay(&future, 2).is_ok());
}

#[test]
fn emits_visible_text_before_terminal_and_in_content_order() {
    let mut state = Messages::default();
    let events = text_and_call();
    let mut partial = String::new();
    for e in &events[..15] {
        if let Some(TextEvent::Delta(s)) = state
            .frame(e["type"].as_str().unwrap(), &e.to_string())
            .unwrap()
        {
            partial.push_str(&s);
        }
    }
    assert_eq!(partial, "Read বাংলা 🦀");
    assert!(state.finish().is_err());
    let mut events = vec![
        initial(),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"A"}}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":"X"}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Y"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"B"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"content_block_stop","index":0}),
    ];
    events.extend(stop("end_turn"));
    assert_eq!(replay(&events, 1).unwrap().1, "ABXY");

    let mut state = Messages::default();
    assert!(
        state
            .frame("message_start", &initial().to_string())
            .unwrap()
            .is_none()
    );
    for event in [
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"private","signature":"sig"}}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":"A"}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"B"}}),
    ] {
        assert!(
            state
                .frame(event["type"].as_str().unwrap(), &event.to_string())
                .unwrap()
                .is_none()
        );
    }
    let close = json!({"type":"content_block_stop","index":0});
    assert_eq!(
        state
            .frame("content_block_stop", &close.to_string())
            .unwrap(),
        Some(TextEvent::Delta("AB".into()))
    );
}

#[test]
fn a_browser_request_offers_the_tools() {
    let request = Messages::browse("fixture-model", "page".into());
    assert_eq!(request["max_tokens"], Messages::STEP.tokens);
    assert_eq!(request["system"], BROWSER_POLICY);
    let tools = request["tools"].as_array().unwrap();
    assert_eq!(tools.len(), definitions().len());
    assert_eq!(tools[4]["name"], "type");
    assert_eq!(tools[4]["input_schema"], definitions()[4].input_schema);
}

#[test]
fn a_reply_that_reaches_its_token_limit_is_kept_but_a_browser_step_is_not() {
    let mut events = vec![
        initial(),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"x".repeat(20_000)}}),
        json!({"type":"content_block_stop","index":0}),
    ];
    events.extend(stop("max_tokens"));
    let run = |bounds| {
        let mut state = Messages::new(bounds);
        for event in &events {
            state.frame("", &event.to_string())?;
        }
        state.finish()
    };
    assert!(run(Bounds::REPLY).unwrap().cut);
    let step = Bounds { text: 65_536, ..Bounds::STEP };
    assert_eq!(run(step).err().unwrap().to_string(), STEP_TOO_LONG);
}

#[test]
fn a_repeated_page_is_saved_and_a_single_text_is_not() {
    let page = Turn { shared: 4, ..Turn::user("page question") };
    let request = Messages::text("fixture-model", 2048, "Be brief.", &[page]);
    let content = &request["messages"][0]["content"];
    assert_eq!(content[0]["text"], "page");
    assert_eq!(content[0]["cache_control"], request["cache_control"]);
    assert_eq!(content[1], json!({"type":"text","text":" question"}));
    let single = Messages::text("fixture-model", 2048, "Be brief.", &[Turn::user("word")]);
    assert!(!single.to_string().contains("cache_control"));
}

#[test]
fn picture_with_a_question() {
    let turn = Turn { pictures: &["/9j/".into()], ..Turn::user("What is here?") };
    let request = Messages::text("fixture", 100, "", &[turn]);
    assert_eq!(request["messages"][0]["content"][0], json!({"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":"/9j/"}}));
}
