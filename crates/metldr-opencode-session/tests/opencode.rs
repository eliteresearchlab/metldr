use metldr_opencode_session::{Event, OpenCodeSession, Session};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

fn executable() -> Option<PathBuf> {
    std::env::var_os("METLDR_OPENCODE")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .filter(|dir| !dir.ends_with("shims"))
                .map(|dir| dir.join("opencode"))
                .find(|path| path.is_file())
        })
}

fn chunk(delta: Value, finish: Option<&str>) -> String {
    let body = json!({"id":"chatcmpl-1","object":"chat.completion.chunk","created":1,"model":"north",
        "choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
    format!("data: {body}\n\n")
}

/// A loopback chat completions endpoint. A turn whose last message says "hold this" streams one
/// word and then waits until OpenCode drops the request; every other turn ends at once.
fn fixture() -> (u16, Arc<Mutex<Vec<Value>>>, mpsc::Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let (gone, dropped) = mpsc::channel();
    let seen = bodies.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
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
            let request: Value = serde_json::from_slice(&body).unwrap();
            let text = request["messages"].to_string();
            let streaming = request["stream"] == true;
            let reply = |content: &str| {
                if streaming {
                    format!(
                        "{}{}data: [DONE]\n\n",
                        chunk(json!({"role":"assistant","content":content}), None),
                        chunk(json!({}), Some("stop"))
                    )
                } else {
                    json!({"id":"chatcmpl-1","object":"chat.completion","created":1,"model":"north",
                        "choices":[{"index":0,"message":{"role":"assistant","content":content},"finish_reason":"stop"}]})
                    .to_string()
                }
            };
            let kind = if streaming {
                "text/event-stream"
            } else {
                "application/json"
            };
            let head =
                format!("HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\nconnection: close\r\n\r\n");
            if text.contains("You name conversations") {
                let _ = stream.write_all(format!("{head}{}", reply("North")).as_bytes());
                continue;
            }
            let last = request["messages"]
                .as_array()
                .and_then(|m| m.last())
                .map(Value::to_string)
                .unwrap_or_default();
            seen.lock().unwrap().push(request);
            if last.contains("reject this") {
                let _ = stream.write_all(
                    b"HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{\"error\":{\"message\":\"unavailable\"}}",
                );
                continue;
            }
            if last.contains("hold this") {
                let _ = stream.write_all(
                    format!(
                        "{head}{}",
                        chunk(json!({"role":"assistant","content":"Working"}), None)
                    )
                    .as_bytes(),
                );
                let gone = gone.clone();
                std::thread::spawn(move || {
                    if matches!(reader.read(&mut [0]), Ok(0) | Err(_)) {
                        let _ = gone.send(());
                    }
                });
            } else {
                let _ = stream.write_all(format!("{head}{}", reply("Done.")).as_bytes());
            }
        }
    });
    (port, bodies, dropped)
}

/// Runs OpenCode with a disposable config and data directory through a small launcher.
fn launcher(opencode: &Path, port: u16) -> (PathBuf, PathBuf) {
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("opencode-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let config = root.join("opencode.json");
    fs::write(&config, json!({"update":"disable","share":"disabled","snapshots":false,"plugins":[],
        "model":"local/north","small_model":"local/north",
        "provider":{"local":{"npm":"@ai-sdk/openai-compatible","name":"Local",
        "options":{"baseURL":format!("http://127.0.0.1:{port}/v1"),"apiKey":"local-opencode-fixture"},
        "models":{"north":{"name":"North","tool_call":true}}}}}).to_string()).unwrap();
    let script = root.join("opencode");
    let dirs: String = ["CONFIG", "DATA", "STATE"]
        .iter()
        .map(|d| {
            format!(
                "export XDG_{d}_HOME='{}'\n",
                root.join(d.to_lowercase()).display()
            )
        })
        .collect();
    fs::write(&script, format!("#!/bin/sh\n{dirs}export OPENCODE_CONFIG='{}' OPENCODE_DISABLE_AUTOUPDATE=1\nexec '{}' \"$@\"\n",
        config.display(), opencode.display())).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    (script, workspace)
}

async fn settle(session: &mut OpenCodeSession) -> metldr_opencode_session::Result<String> {
    loop {
        if let Event::Finished { stop_reason } =
            tokio::time::timeout(Duration::from_secs(30), session.next_event())
                .await
                .expect("OpenCode stalled")?
        {
            return Ok(stop_reason);
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn opencode_stops_restarts_and_resumes() -> metldr_opencode_session::Result<()> {
    let Some(opencode) = executable() else {
        return Ok(());
    };
    let (port, bodies, dropped) = fixture();
    let (script, workspace) = launcher(&opencode, port);

    let mut session = OpenCodeSession::open(&script, &workspace, Session::New, &[]).await?;
    session.prompt("remember north").await?;
    assert_eq!(settle(&mut session).await?, "end_turn");

    session.prompt("hold this").await?;
    loop {
        if let Event::Update(update) = session.next_event().await?
            && update["content"]["text"] == "Working"
        {
            break;
        }
    }
    session.cancel().await?;
    assert_eq!(settle(&mut session).await?, "cancelled");
    dropped
        .recv_timeout(Duration::from_millis(200))
        .expect("Stop left the model request open");

    let id = session.id().clone();
    session.prompt("reject this").await?;
    assert!(settle(&mut session).await.is_err());
    let exit = session.close().await?;
    assert!(exit.code == Some(0) && exit.drained && !exit.forced);
    let mut session =
        OpenCodeSession::open(&script, &workspace, Session::Resume(id.clone()), &[]).await?;
    assert_eq!(session.id(), &id);
    session.prompt("go on").await?;
    assert_eq!(settle(&mut session).await?, "end_turn");
    session.close().await?;

    fs::remove_dir_all(script.parent().unwrap()).unwrap();
    let last = bodies.lock().unwrap().last().unwrap()["messages"].to_string();
    assert!(
        last.contains("remember north") && last.contains("go on"),
        "{last}"
    );
    Ok(())
}
