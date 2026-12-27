use super::*;
use metldr_sse::Sse;

fn events(tool: bool) -> Vec<Value> {
    let response = json!({"id":"resp_owned","object":"response","model":"resolved-model-2026",
        "store":false,"status":"in_progress"});
    let mut events = vec![json!({"type":"response.created","response":response})];
    let reasoning = json!({"type":"reasoning","id":"rs_owned","summary":[],
        "encrypted_content":"opaque-final-owned"});
    events.push(json!({"type":"response.output_item.added","output_index":0,
        "item":{"type":"reasoning","id":"rs_owned","summary":[],"encrypted_content":"partial"}}));
    events.push(json!({"type":"response.output_item.done","output_index":0,"item":reasoning}));
    let item = if tool {
        let arguments = "{}";
        let item = json!({"type":"function_call","id":"fc_owned","call_id":"call_owned",
            "name":"snapshot_page","arguments":arguments,"status":"completed"});
        let mut initial = item.clone();
        initial["status"] = json!("in_progress");
        initial["arguments"] = json!("");
        events.push(json!({"type":"response.output_item.added","output_index":1,"item":initial}));
        events.push(
            json!({"type":"response.function_call_arguments.delta","output_index":1,
            "item_id":"fc_owned","delta":"{"}),
        );
        events.push(
            json!({"type":"response.function_call_arguments.delta","output_index":1,
            "item_id":"fc_owned","delta":"}"}),
        );
        events.push(
            json!({"type":"response.function_call_arguments.done","output_index":1,
            "item_id":"fc_owned","arguments":arguments}),
        );
        item
    } else {
        let item = json!({"type":"message","id":"msg_owned","role":"assistant",
            "status":"completed","phase":"final_answer",
            "content":[{"type":"output_text","text":"North 🌍 ready","annotations":[]}]});
        let mut initial = item.clone();
        initial["status"] = json!("in_progress");
        initial["content"] = json!([]);
        events.push(json!({"type":"response.output_item.added","output_index":1,"item":initial}));
        for delta in ["North ", "🌍 ready"] {
            events.push(json!({"type":"response.output_text.delta","output_index":1,
                "item_id":"msg_owned","content_index":0,"delta":delta}));
        }
        events.push(json!({"type":"response.output_text.done","output_index":1,
            "item_id":"msg_owned","content_index":0,"text":"North 🌍 ready"}));
        item
    };
    events.push(json!({"type":"response.output_item.done","output_index":1,"item":item}));
    let mut complete = response;
    complete["status"] = json!("completed");
    complete["output"] = json!([reasoning, item]);
    events.push(json!({"type":"response.completed","response":complete}));
    for (at, event) in events.iter_mut().enumerate() {
        event["sequence_number"] = json!(at * 2);
    }
    events
}

fn replay(events: &[Value], chunk_size: usize) -> Result<(Completed, String)> {
    let stream: String = events
        .iter()
        .map(|event| {
            format!(
                "event: {}\r\ndata: {}\r\n\r\n",
                event["type"].as_str().unwrap(),
                event
            )
        })
        .collect();
    let mut sse = Sse::new("Responses");
    let mut state = Responses::default();
    let mut text = String::new();
    for mut chunk in stream.as_bytes().chunks(chunk_size) {
        while let Some((event, data)) = sse.next(&mut chunk)? {
            for event in state.frame(&event, &data)? {
                if let TextEvent::Delta(delta) = event {
                    text.push_str(&delta);
                }
            }
        }
    }
    sse.finish()?;
    Ok((state.complete()?, text))
}

#[test]
fn streams_unicode_and_preserves_finalized_opaque_tool_history() {
    for size in [1, 2, 7, 127, 4096] {
        let (turn, text) = replay(&events(false), size).unwrap();
        assert_eq!(text, "North 🌍 ready");
        assert!(turn.calls.is_empty());
        assert_eq!(turn.output[1]["phase"], "final_answer");
        let (tool, text) = replay(&events(true), size).unwrap();
        assert!(text.is_empty());
        assert_eq!(tool.calls[0].name, "snapshot_page");
        let mut input = tool.output;
        Responses::answer(&mut input, "call_owned", "seen".into());
        assert_eq!(
            input[0]["encrypted_content"],
            "opaque-final-owned"
        );
        assert_eq!(input[1]["id"], "fc_owned");
        assert_eq!(
            input[2],
            json!({"type":"function_call_output","call_id":"call_owned","output":"seen"})
        );
    }
    let mut optional_status = events(true);
    optional_status[7]["item"]
        .as_object_mut()
        .unwrap()
        .remove("status");
    optional_status[8]["response"]["output"][1]
        .as_object_mut()
        .unwrap()
        .remove("status");
    assert!(replay(&optional_status, 7).is_ok());
}

#[test]
fn rejects_partial_calls_identity_changes_and_false_completion() {
    let valid = events(true);
    for at in 0..valid.len() {
        assert!(replay(&valid[..at], 1).is_err());
    }
    for mutation in 0..8 {
        let mut bad = valid.clone();
        let last = bad.len() - 1;
        match mutation {
            0 => bad[4]["item_id"] = json!("other"),
            1 => bad[6]["arguments"] = json!("{\"extra\":true}"),
            2 => bad[7]["item"]["call_id"] = json!("different"),
            3 => bad[last]["response"]["status"] = json!("incomplete"),
            4 => bad[last]["response"]["id"] = json!("other"),
            5 => bad[last]["response"]["output"][0]["encrypted_content"] = json!("contradiction"),
            6 => bad[last]["sequence_number"] = json!(0),
            _ => bad[last]["type"] = json!("response.failed"),
        }
        assert!(replay(&bad, 7).is_err(), "mutation {mutation}");
    }
    let mut after = valid.clone();
    after.push(json!({"type":"response.in_progress","sequence_number":999}));
    assert!(replay(&after, 4096).is_err());
    let mut sse = Sse::new("Responses");
    sse.next(&mut &b"data: {}"[..]).unwrap();
    assert!(sse.finish().is_err());
}

#[test]
fn interleaved_parts_follow_output_order() {
    let original = events(false);
    let mut interleaved = original[..4].to_vec();
    for (part, delta) in [(0, "A"), (1, "X"), (0, "B"), (1, "Y")] {
        interleaved.push(json!({"type":"response.output_text.delta","output_index":1,
            "item_id":"msg_owned","content_index":part,"delta":delta}));
    }
    for (part, text) in [(1, "XY"), (0, "AB")] {
        interleaved.push(json!({"type":"response.output_text.done","output_index":1,
            "item_id":"msg_owned","content_index":part,"text":text}));
    }
    let mut done = original[7].clone();
    done["item"]["content"] = json!([
        {"type":"output_text","text":"AB","annotations":[]},
        {"type":"output_text","text":"XY","annotations":[]}]);
    let mut terminal = original[8].clone();
    terminal["response"]["output"][1] = done["item"].clone();
    interleaved.extend([done, terminal]);
    for (at, event) in interleaved.iter_mut().enumerate() {
        event["sequence_number"] = json!(at);
    }
    assert_eq!(replay(&interleaved, 1).unwrap().1, "ABXY");
}

#[test]
fn emits_completed_messages_before_an_interrupted_current_message() {
    let mut state = Responses::default();
    let mut sequence = 0;
    let mut send = |state: &mut Responses, event: Value| {
        let mut event = event;
        event["sequence_number"] = json!(sequence);
        sequence += 1;
        state
            .frame(event["type"].as_str().unwrap(), &event.to_string())
            .unwrap()
    };
    let message = |id: &str, text: &str, index| {
        let item = json!({"type":"message","id":id,"role":"assistant",
            "status":"completed","content":[{"type":"output_text","text":text,"annotations":[]}]});
        let mut initial = item.clone();
        initial["status"] = json!("in_progress");
        initial["content"] = json!([]);
        (index, item, initial)
    };
    let _ = send(
        &mut state,
        json!({"type":"response.created","response":{"id":"resp_owned",
            "object":"response","model":"resolved-model-2026","store":false,"status":"in_progress"}}),
    );
    let (at0, item0, initial0) = message("msg_0", "Earlier", 0);
    let (at1, item1, initial1) = message("msg_1", " completed", 1);
    assert!(
        send(
            &mut state,
            json!({"type":"response.output_item.added","output_index":at0,"item":initial0}),
        )
        .is_empty()
    );
    assert_eq!(
        send(
            &mut state,
            json!({"type":"response.output_text.delta","output_index":at0,
            "item_id":"msg_0","content_index":0,"delta":"Earlier"}),
        ),
        [TextEvent::Delta("Earlier".into())]
    );
    assert!(
        send(
            &mut state,
            json!({"type":"response.output_text.done","output_index":at0,
            "item_id":"msg_0","content_index":0,"text":"Earlier"}),
        )
        .is_empty()
    );
    assert!(
        send(
            &mut state,
            json!({"type":"response.output_item.added","output_index":at1,"item":initial1}),
        )
        .is_empty()
    );
    assert!(
        send(
            &mut state,
            json!({"type":"response.output_text.delta","output_index":at1,
            "item_id":"msg_1","content_index":0,"delta":" completed"}),
        )
        .is_empty()
    );
    assert!(
        send(
            &mut state,
            json!({"type":"response.output_text.done","output_index":at1,
            "item_id":"msg_1","content_index":0,"text":" completed"}),
        )
        .is_empty()
    );
    assert!(
        send(
            &mut state,
            json!({"type":"response.output_item.done","output_index":at1,"item":item1}),
        )
        .is_empty()
    );
    let emitted = send(
        &mut state,
        json!({"type":"response.output_item.done","output_index":at0,"item":item0}),
    );
    assert_eq!(
        emitted,
        [
            TextEvent::Final("Earlier".into()),
            TextEvent::Delta(" completed".into()),
            TextEvent::Final(" completed".into())
        ]
    );

    let (_, _, initial2) = message("msg_2", "partial", 2);
    assert!(
        send(
            &mut state,
            json!({"type":"response.output_item.added","output_index":2,"item":initial2}),
        )
        .is_empty()
    );
    assert_eq!(
        send(
            &mut state,
            json!({"type":"response.output_text.delta","output_index":2,
                "item_id":"msg_2","content_index":0,"delta":"partial"}),
        ),
        [TextEvent::Delta("partial".into())]
    );
}

#[test]
fn accepts_only_the_source_table_presentation_shape() {
    let args = json!({"surfaceId":"surface_1","catalogId":"copilotkit://open-generative-ui-tables",
        "components":[{"id":"root","component":"Table","title":"Quarterly sales",
            "columns":["Quarter","Sales"],"rows":[["Q1","$100"],["Q2","$250"]],
            "source":"User-provided data"}]});
    let presentation = presentation::decode("render_a2ui", &args).unwrap();
    assert_eq!(presentation.surface_id, "surface_1");
    let PresentationContent::Table(table) = presentation.content else {
        panic!("expected a table")
    };
    assert_eq!(table.title(), "Quarterly sales");
    assert_eq!(table.rows()[1], ["Q2", "$250"]);
    assert!(presentation::decode("snapshot_page", &args).is_err());

    for (key, value) in [
        ("catalogId", json!("other")),
        ("surfaceId", json!("")),
        ("surfaceId", json!("x\n")),
        ("surfaceId", json!("😀".repeat(129))),
    ] {
        let mut invalid = args.clone();
        invalid[key] = value;
        assert!(presentation::decode("render_a2ui", &invalid).is_err());
    }
    let mut wrong_component = args.clone();
    wrong_component["components"][0]["id"] = json!("other");
    assert!(presentation::decode("render_a2ui", &wrong_component).is_err());
    let mut bad_rows = args;
    bad_rows["components"][0]["rows"][0] = json!(["short"]);
    assert!(presentation::decode("render_a2ui", &bad_rows).is_err());
}

#[test]
fn chart_tools_decode_strict_props_and_keep_root_identity() {
    let args = json!({"title":"Revenue","description":"By quarter",
        "data":[{"label":"Q1","value":12.5},{"label":"Q2","value":-2}]});
    for (name, kind) in [
        ("barChart", metldr_conversation::ChartKind::Bar),
        ("pieChart", metldr_conversation::ChartKind::Pie),
    ] {
        let mut accepted = args.clone();
        if kind == metldr_conversation::ChartKind::Pie {
            accepted["data"][1]["value"] = json!(2);
        }
        let presentation = presentation::decode(name, &accepted).unwrap();
        assert_eq!(presentation.surface_id, "root");
        let PresentationContent::Chart(chart) = presentation.content else {
            panic!("expected chart")
        };
        assert_eq!(chart.kind(), kind);
        assert_eq!(chart.title(), "Revenue");
        assert_eq!(chart.data().len(), 2);
    }
    assert!(presentation::decode("pieChart", &args).is_err());
    let mut extra = args.clone();
    extra["provenance"] = json!("model claimed");
    assert!(presentation::decode("barChart", &extra).is_err());
    let mut long_label = args;
    long_label["data"][0]["label"] = json!("😀".repeat(101));
    assert!(presentation::decode("barChart", &long_label).is_err());
}

#[test]
fn presentation_fragmentation_has_a_separate_bounded_event_budget() {
    let created = &events(true)[0];
    for (limit, accepted) in [(4_096, false), (65_536, true)] {
        let mut state = presenting(limit);
        state
            .frame("response.created", &created.to_string())
            .unwrap();
        let mut result = Ok(Vec::new());
        for sequence in 1..=5_000 {
            result = state.frame(
                "response.in_progress",
                &json!({"type":"response.in_progress","sequence_number":sequence}).to_string(),
            );
            if result.is_err() {
                break;
            }
        }
        assert_eq!(result.is_ok(), accepted);
    }
}

#[test]
fn generated_progress_preserves_closed_values_and_requires_terminal_agreement() {
    let partial = r#"{"surfaceId":"surface","initialHeight":null,"css":"p{color:red}","html":["<p>North 🌍</p>"],"jsFunctions":"function ready(){"#;
    let full = format!(r#"{partial}}}","jsExpressions":["ready()"]}}"#);
    let mut frames = events(true);
    frames[3]["item"]["name"] = json!("generateSandboxedUi");
    frames[4]["delta"] = json!(partial);
    frames[5]["delta"] = json!(&full[partial.len()..]);
    frames[6]["arguments"] = json!(full);
    frames[7]["item"]["name"] = json!("generateSandboxedUi");
    frames[7]["item"]["arguments"] = json!(full);
    frames[8]["response"]["output"][1] = frames[7]["item"].clone();

    for size in [1, 7, 4096] {
        let wire: String = frames
            .iter()
            .map(|event| {
                format!(
                    "event: {}\ndata: {}\n\n",
                    event["type"].as_str().unwrap(),
                    event
                )
            })
            .collect();
        let mut decoder = Sse::with_bound("Responses", 1_048_576);
        let mut state = presenting(65_536);
        let mut progress = Vec::new();
        for mut chunk in wire.as_bytes().chunks(size) {
            while let Some((event, data)) = decoder.next(&mut chunk).unwrap() {
                assert!(state.frame(&event, &data).unwrap().is_empty());
                if let Some(update) = state.presentation_progress().unwrap() {
                    assert_eq!(update.call_id, "call_owned");
                    assert_eq!(update.surface_id, "surface");
                    progress.push(update.content);
                }
            }
        }
        decoder.finish().unwrap();
        assert_eq!(progress.len(), 2);
        let first = serde_json::to_value(progress[0].view()).unwrap();
        assert_eq!(first["html"], json!(["<p>North 🌍</p>"]));
        assert!(first.get("jsFunctions").is_none());
        assert!(progress[1].extends(&progress[0]));
        assert_eq!(
            serde_json::to_value(progress[1].view()).unwrap()["generating"],
            true
        );
        let mut turn = state.complete().unwrap();
        let final_source = turn.calls.remove(0).generated.unwrap();
        assert_eq!(
            serde_json::to_value(final_source.view()).unwrap()["generating"],
            false
        );
    }

    for mismatch in [false, true] {
        let mut state = presenting(65_536);
        for frame in &frames[..8] {
            state.frame("", &frame.to_string()).unwrap();
            state.presentation_progress().unwrap();
        }
        if mismatch {
            let mut terminal = frames[8].clone();
            terminal["response"]["output"][1]["arguments"] = json!("{}");
            assert!(state.frame("", &terminal.to_string()).is_err());
        }
        assert!(state.complete().is_err());
    }
}

#[test]
fn a_browser_request_never_claims_strict_for_optional_fields_and_keeps_nothing_at_the_service() {
    let request = Responses::browse("configured-alias", "page".into());
    assert_eq!(request["store"], false);
    assert_eq!(request["parallel_tool_calls"], false);
    assert_eq!(request["include"], json!(["reasoning.encrypted_content"]));
    let tools = request["tools"].as_array().unwrap();
    assert_eq!(tools.len(), definitions().len());
    for tool in tools {
        // The service refuses a strict tool with a property that is not required.
        assert_eq!(tool["strict"], false);
        assert_eq!(tool["parameters"]["additionalProperties"], false);
    }
}

#[test]
fn a_reply_that_reaches_its_token_limit_is_kept_but_a_browser_step_is_not() {
    let mut events = events(false);
    // The text and its item never finish: the limit arrived first.
    let mut last = events.pop().unwrap();
    events.truncate(events.len() - 2);
    last["type"] = json!("response.incomplete");
    last["response"]["status"] = json!("incomplete");
    last["response"]["incomplete_details"] = json!({"reason":"max_output_tokens"});
    events.push(last);
    let run = |bounds| {
        let mut state = Responses::new(bounds);
        for event in &events {
            state.frame("", &event.to_string())?;
        }
        state.finish()
    };
    assert!(run(Bounds::REPLY).unwrap().cut);
    assert_eq!(run(Bounds::STEP).err().unwrap().to_string(), STEP_TOO_LONG);
}

#[test]
fn a_repeated_page_is_marked_for_the_models_that_need_it() {
    let page = Turn { shared: 4, ..Turn::user("page question") };
    for (model, parts) in [("gpt-5.6-sol", 2), ("gpt-6-luna", 2), ("gpt-5.5", 1), ("o3", 1)] {
        let request = Responses::text(model, 2048, "Be brief.", &[page]);
        assert_eq!(request["input"][0]["content"].as_array().unwrap().len(), parts, "{model}");
    }
}

fn presenting(events: usize) -> Responses {
    Responses::presentation(Bounds { events, ..presentation::BOUNDS })
}

#[test]
fn picture_with_a_question() {
    let turn = Turn { pictures: &["/9j/".into()], ..Turn::user("What is here?") };
    let request = Responses::text("fixture", 100, "", &[turn]);
    assert_eq!(request["input"][0]["content"][1], json!({"type":"input_image","image_url":"data:image/jpeg;base64,/9j/"}));
}
