use super::{Bounds, Client, Conversation, Reply, Sse, Turn, Wire};
use metldr_browser_tools::{Call, Invocation, Prompt};
use metldr_conversation::TextEvent;
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;

fn feed(parser: &mut Sse, byte: u8) -> Result<Option<(String, String)>, String> {
    parser.next(&mut &[byte][..])
}

#[test]
fn framing_preserves_events_and_rejects_invalid_or_incomplete_input() {
    let mut parser = Sse::new("Messages");
    let wire = "\u{feff}: keepalive\r\nevent: answer\r\ndata: h\u{e9}\r\ndata: world\r\n\r\nevent: ignored\n\ndata:\n\n";
    let events: Vec<_> = wire
        .bytes()
        .filter_map(|byte| feed(&mut parser, byte).transpose())
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        events,
        [
            ("answer".into(), "h\u{e9}\nworld".into()),
            ("".into(), "".into())
        ]
    );
    parser.finish().unwrap();

    let mut parser = Sse::with_bound("Responses", 8);
    for byte in b"data: 12\ndata: 34\n\n" {
        feed(&mut parser, *byte).unwrap();
    }
    parser.finish().unwrap();

    let mut parser = Sse::with_bound("Chat", 4);
    for byte in b"data" {
        feed(&mut parser, *byte).unwrap();
    }
    assert_eq!(
        feed(&mut parser, b':').unwrap_err(),
        "Chat SSE line exceeds bound"
    );

    let mut parser = Sse::with_bound("Google", 8);
    for byte in b"data: 12\ndata: 34\ndata: 56" {
        feed(&mut parser, *byte).unwrap();
    }
    assert_eq!(
        feed(&mut parser, b'\n').unwrap_err(),
        "Google SSE event exceeds bound"
    );

    let mut parser = Sse::new("Messages");
    feed(&mut parser, 0xff).unwrap();
    assert_eq!(
        feed(&mut parser, b'\n').unwrap_err(),
        "Messages SSE is not UTF8"
    );

    for wire in ["data: pending", "data: pending\n", "event: pending\n"] {
        let mut parser = Sse::new("Responses");
        for byte in wire.bytes() {
            feed(&mut parser, byte).unwrap();
        }
        assert_eq!(
            parser.finish().unwrap_err(),
            "Responses SSE ended within an event"
        );
    }
}

#[test]
fn every_chunk_size_yields_the_same_events() {
    let wire = "\u{feff}event: a\r\ndata: one\r\r\ndata: two\n\ndata: three\r\n\r\n".as_bytes();
    for size in 1..=wire.len() {
        let mut parser = Sse::new("Messages");
        let mut events = Vec::new();
        for chunk in wire.chunks(size) {
            let mut rest = chunk;
            while let Some(event) = parser.next(&mut rest).unwrap() {
                events.push(event);
            }
        }
        parser.finish().unwrap();
        let expected = [
            ("a".into(), "one".into()),
            ("".into(), "two".into()),
            ("".into(), "three".into()),
        ];
        assert_eq!(events, expected, "chunk size {size}");
    }
}

#[tokio::test]
async fn a_slow_reply_finishes_and_a_silent_one_ends() {
    use std::{io::{Read, Write}, time::Duration};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let start = || {
            let mut stream = listener.accept().unwrap().0;
            assert!(stream.read(&mut [0; 4096]).unwrap() > 0);
            stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\ndata: piece\n\n").unwrap();
            stream
        };
        let mut slow = start();
        let mut silent = start();
        for _ in 1..4 {
            std::thread::sleep(Duration::from_millis(400));
            slow.write_all(b"data: piece\n\n").unwrap();
        }
        drop(slow);
        silent.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = silent.read(&mut [0]);
    });
    let options = super::http::Options {
        provider: "Test",
        endpoint: &url,
        loopback: true,
        timeout_secs: 1,
        trust_ca_pem: None,
        headers: &[],
        credential: None,
    };
    let http = super::http::Http::new(options).unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let read = async |events: super::http::Events| {
        let mut pieces = 0;
        let each = |_: &str, _: &str| -> Result<(), String> {
            pieces += 1;
            Ok(())
        };
        events.frames(&stop, Sse::new("Test"), 4096, each).await?;
        Ok::<_, String>(pieces)
    };
    let slow = http.events(Vec::new(), 0, &stop).await.unwrap();
    let silent = http.events(Vec::new(), 0, &stop).await.unwrap();
    let (slow, silent) = tokio::join!(read(slow), read(silent));
    assert_eq!(slow, Ok(4));
    assert_eq!(silent, Err("Test endpoint stopped answering".into()));
    server.join().unwrap();
}

#[test]
fn a_key_goes_only_to_https_or_this_machine() {
    use super::http::{Credential, Http, Options};
    let accepts = |endpoint: &str, loopback, key: &str| {
        let made = Http::new(Options {
            provider: "Test",
            endpoint,
            loopback,
            timeout_secs: 1,
            trust_ca_pem: None,
            headers: &[],
            credential: Some(Credential::Bearer(key)),
        });
        made.is_ok()
    };
    let long = format!("https://example.com/{}", "a".repeat(1024));
    for (endpoint, anywhere, here) in [
        ("https://example.com/v1", true, true),
        ("http://localhost:11434/v1", false, true),
        ("http://[::1]:8080/v1", false, true),
        ("http://127.0.0.1.example.com/", false, false),
        ("http://example.com/", false, false),
        ("ftp://localhost/", false, false),
        ("https://user@example.com/", false, false),
        ("https://user:pass@example.com/", false, false),
        ("https://example.com/?key=1", false, false),
        ("https://example.com/#part", false, false),
        ("https://example.com:0/", false, false),
        ("example.com", false, false),
        (long.as_str(), false, false),
    ] {
        assert_eq!(accepts(endpoint, false, "key"), anywhere, "{endpoint}");
        assert_eq!(accepts(endpoint, true, "key"), here, "{endpoint} on this machine");
    }
    for key in ["", "two words", "line\nbreak"] {
        assert!(!accepts("https://example.com/", false, key), "{key:?}");
    }
}

/// A protocol that never reaches its service; its answers are the bare text.
struct Plain;

impl Wire for Plain {
    const NAME: &'static str = "Plain";
    const HISTORY: &'static str = "history";
    type Events = Option<TextEvent>;

    fn browse(_: &str, context: String) -> Value {
        json!({"history":[context]})
    }
    fn text(_: &str, _: u32, _: &str, _: &[Turn<'_>]) -> Value {
        Value::Null
    }
    fn answer(history: &mut Vec<Value>, id: &str, output: String) {
        history.push(json!([id, output]));
    }
    fn new(_: Bounds) -> Self {
        Self
    }
    fn frame(&mut self, _: &str, _: &str) -> super::Result<Option<TextEvent>> {
        Ok(None)
    }
    fn finish(self) -> super::Result<Reply> {
        Err("no response".into())
    }
}

fn queued() -> Conversation<Plain> {
    let client = Client::new("https://example.test/", "model", Some("key"), None, None).unwrap();
    let mut conversation = client.start(Prompt {
        instruction: "Inspect the page.",
        title: "Page",
        url: "https://example.test/",
        text: "Data",
    });
    let call = |id: &str| Invocation { id: id.into(), call: Call::Snapshot { args: json!({}) } };
    conversation.queue([call("first"), call("second")]);
    conversation
}

#[tokio::test]
async fn calls_that_arrive_together_run_one_by_one_and_a_failure_closes_the_conversation() {
    let stop = AtomicBool::new(false);
    let mut conversation = queued();
    for (left, id) in [(2, "first"), (1, "second")] {
        assert!(!conversation.needs_request());
        let call = conversation.next(&stop, left, |_| Ok(())).await.unwrap().unwrap();
        assert_eq!(call.id, id);
        conversation.submit_tool_result(&json!(id)).unwrap();
        assert!(conversation.request()["history"].as_array().unwrap().contains(&json!([id, format!("\"{id}\"")])));
    }
    assert!(conversation.needs_request());
    assert!(conversation.submit_tool_result(&json!("extra")).is_err());
    let closed = conversation.next(&stop, 1, |_| Ok(())).await.unwrap_err();
    assert_eq!(closed.to_string(), "Plain conversation is closed");

    // A missing result, too few calls left and Stop each end it.
    let mut missing = queued();
    missing.next(&stop, 2, |_| Ok(())).await.unwrap();
    let mut short = queued();
    let mut stopped = queued();
    let mut mixed = queued();
    mixed.queue([
        Invocation {
            id: "batch".into(),
            call: Call::Steps(vec![
                Call::Snapshot { args: json!({}) },
                Call::Snapshot { args: json!({}) },
            ]),
        },
        Invocation { id: "single".into(), call: Call::Status },
    ]);
    assert!(missing.next(&stop, 1, |_| Ok(())).await.is_err());
    assert!(short.next(&stop, 1, |_| Ok(())).await.is_err());
    assert!(stopped.next(&AtomicBool::new(true), 2, |_| Ok(())).await.is_err());
    assert_eq!(
        mixed.next(&stop, 2, |_| Ok(())).await.unwrap_err().to_string(),
        "browser task step limit reached"
    );
    for mut ended in [missing, short, stopped, mixed] {
        assert!(ended.next(&stop, 2, |_| Ok(())).await.is_err());
        assert!(ended.submit_tool_result(&json!(0)).is_err());
    }
}
