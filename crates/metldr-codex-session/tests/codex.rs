use metldr_codex_session::{CodexSession, Event, Interrupt, Thread, TurnMode, TurnStatus};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

fn executable() -> Option<PathBuf> {
    std::env::var_os("METLDR_CODEX")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .filter(|dir| !dir.ends_with("shims"))
                .map(|dir| dir.join("codex"))
                .find(|path| path.is_file())
        })
}

fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect()
}

/// A loopback Responses endpoint. A turn whose last input says "hold this" streams one word and
/// then waits until Codex drops the request; every other turn answers at once.
fn fixture() -> (u16, Arc<Mutex<Vec<Value>>>, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let dropped = Arc::new(AtomicBool::new(false));
    let (seen, gone) = (bodies.clone(), dropped.clone());
    std::thread::spawn(move || {
        for (n, stream) in listener.incoming().enumerate() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut len = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
                if let Some(v) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            if !line.starts_with("POST /v1/responses ") {
                let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n");
                continue;
            }
            let request: Value = serde_json::from_slice(&body).unwrap();
            let last = request["input"]
                .as_array()
                .and_then(|i| i.last())
                .map(Value::to_string)
                .unwrap_or_default();
            seen.lock().unwrap().push(request);
            let (id, item) = (format!("resp_{n}"), format!("msg_{n}"));
            let response = |status: &str, output: Value| json!({"id":id,"object":"response","created_at":1,"status":status,"model":"north","output":output});
            let added = json!({"type":"response.output_item.added","output_index":0,
                "item":{"id":item,"type":"message","role":"assistant","status":"in_progress","content":[]}});
            let delta = |text: &str| json!({"type":"response.output_text.delta","item_id":item,"output_index":0,"content_index":0,"delta":text});
            let head =
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            let created =
                json!({"type":"response.created","response":response("in_progress", json!([]))});
            if last.contains("hold this") {
                let _ = stream.write_all(
                    format!("{head}{}", sse(&[created, added, delta("Working")])).as_bytes(),
                );
                let gone = gone.clone();
                std::thread::spawn(move || {
                    let _ = reader.read(&mut [0; 1]);
                    gone.store(true, Ordering::SeqCst);
                });
            } else {
                let done = json!({"id":item,"type":"message","role":"assistant","status":"completed",
                    "content":[{"type":"output_text","text":"Done.","annotations":[]}]});
                let events = [
                    created,
                    added,
                    delta("Done."),
                    json!({"type":"response.output_item.done","output_index":0,"item":done}),
                    json!({"type":"response.completed","response":response("completed", json!([done]))}),
                ];
                let _ = stream.write_all(format!("{head}{}", sse(&events)).as_bytes());
            }
        }
    });
    (port, bodies, dropped)
}

/// Runs Codex with a disposable home that points it at the fixture.
fn launcher(codex: &Path, port: u16) -> (PathBuf, PathBuf) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("codex-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (home, workspace) = (root.join("home"), root.join("workspace"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    fs::write(home.join("config.toml"), format!("model = \"north\"\nmodel_provider = \"local\"\napproval_policy = \"never\"\nsandbox_mode = \"read-only\"\n\n[model_providers.local]\nname = \"Local\"\nbase_url = \"http://127.0.0.1:{port}/v1/\"\nwire_api = \"responses\"\nrequires_openai_auth = false\nrequest_max_retries = 0\nstream_max_retries = 0\nsupports_websockets = false\n")).unwrap();
    let script = root.join("codex");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nexport CODEX_HOME='{}'\nexec '{}' \"$@\"\n",
            home.display(),
            codex.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    (script, workspace)
}

async fn settle(session: &mut CodexSession) -> TurnStatus {
    loop {
        if let Event::Finished { status, .. } =
            tokio::time::timeout(Duration::from_secs(30), session.next_event())
                .await
                .expect("Codex stalled")
                .unwrap()
        {
            return status;
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn codex_stops_restarts_and_resumes() {
    let Some(codex) = executable() else { return };
    let (port, bodies, dropped) = fixture();
    let (script, workspace) = launcher(&codex, port);

    let mut session = CodexSession::open(&script, &workspace, Thread::New { tools: Vec::new() })
        .await
        .unwrap();
    session
        .prompt("remember north", TurnMode::Configured)
        .await
        .unwrap();
    assert_eq!(settle(&mut session).await, TurnStatus::Completed);

    session
        .prompt("hold this", TurnMode::Configured)
        .await
        .unwrap();
    loop {
        if let Event::TextDelta { text, .. } = session.next_event().await.unwrap()
            && text == "Working"
        {
            break;
        }
    }
    assert_eq!(session.interrupt().await.unwrap(), Interrupt::Acknowledged);
    assert_eq!(settle(&mut session).await, TurnStatus::Interrupted);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        dropped.load(Ordering::SeqCst),
        "Stop left the model request open"
    );

    let id = session.info().id.clone();
    session.close().await.unwrap();
    let mut session = CodexSession::open(&script, &workspace, Thread::Resume(id.clone()))
        .await
        .unwrap();
    assert_eq!(session.info().id, id);
    session.prompt("go on", TurnMode::Configured).await.unwrap();
    assert_eq!(settle(&mut session).await, TurnStatus::Completed);
    session.close().await.unwrap();

    fs::remove_dir_all(script.parent().unwrap()).unwrap();
    let last = bodies.lock().unwrap().last().unwrap()["input"].to_string();
    assert!(
        last.contains("remember north") && last.contains("go on"),
        "{last}"
    );
}
