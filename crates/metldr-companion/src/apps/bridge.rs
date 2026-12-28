//! `metldr-companion mcp --app <app>`: the MCP server a connected desktop app starts. It answers
//! the handshake and the list of tools itself and carries each tool call to the browser.

use super::{Receipt, config::Format, label};
use crate::{
    Result,
    browser_mcp::{REQUEST_MAX, answer_without_tab, tool_error},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, Read, Write},
    path::Path,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::mpsc,
    task::{AbortHandle, JoinSet},
};

pub(crate) fn run(app: &str) -> Result<()> {
    Format::of(app).ok_or("unknown app")?;
    let root = crate::native::apps_root().ok_or("metldr is not installed for this user")?;
    let (lines, mut input) = mpsc::channel(8);
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        loop {
            let mut line = Vec::new();
            match stdin.by_ref().take(REQUEST_MAX as u64 + 1).read_until(b'\n', &mut line) {
                Ok(1..) if line.ends_with(b"\n") => {}
                // The app closed its end, or sent more than any call needs.
                _ => return,
            }
            if lines.blocking_send(line).is_err() {
                return;
            }
        }
    });
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let (output, mut answers) = mpsc::channel::<String>(8);
        let mut calls = JoinSet::new();
        let mut running: HashMap<String, AbortHandle> = HashMap::new();
        loop {
            tokio::select! {
                line = input.recv() => {
                    // Leaving drops the calls that still run, which cancels them.
                    let Some(line) = line else { return Ok(()) };
                    if line.trim_ascii().is_empty() {
                        continue;
                    }
                    let Ok(message) = serde_json::from_slice::<Value>(&line) else {
                        write(r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"invalid JSON"}}"#)?;
                        continue;
                    };
                    let id = message["id"].clone();
                    if id.is_null() {
                        if message["method"] == "notifications/cancelled"
                            && let Some(call) = running.remove(&message["params"]["requestId"].to_string())
                        {
                            call.abort();
                        }
                    } else if message["method"] == "tools/call" {
                        let (root, app, output) = (root.clone(), app.to_owned(), output.clone());
                        running.retain(|_, call| !call.is_finished());
                        running.insert(id.to_string(), calls.spawn(async move {
                            let answer = match carry(&root, &app, message, &output).await {
                                Ok(mut answer) => {
                                    answer["id"] = id;
                                    answer.to_string()
                                }
                                Err(error) => tool_error(id, error.to_string()),
                            };
                            let _ = output.send(answer).await;
                        }));
                    } else if let Some(answer) = answer_without_tab(message).await {
                        write(&answer)?;
                    }
                }
                Some(answer) = answers.recv() => write(&answer)?,
                Some(_) = calls.join_next() => {}
            }
        }
    })
}

fn write(line: &str) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{line}")?;
    Ok(stdout.flush()?)
}

/// One call to the browser and back; its progress goes to `output` on the way.
async fn carry(root: &Path, app: &str, message: Value, output: &mpsc::Sender<String>) -> Result<Value> {
    let name = label(app);
    let unconnected = || format!("{name} is not connected to metldr. Connect it under Desktop apps in metldr's settings.");
    let receipt = Receipt::load(root, app)?.ok_or_else(unconnected)?;
    // A call without a key is refused too, and tells the browser to end a loan that is left.
    let mut stream = UnixStream::connect(receipt.socket(root)).await.map_err(|_| if receipt.key.is_empty() {
        unconnected()
    } else {
        "metldr is not running. Ask the user to open their browser and the metldr side panel, then call this tool again.".into()
    })?;
    let call = json!({"app":app,"key":receipt.key,"message":message}).to_string();
    let (read, mut write) = stream.split();
    let gone = "The tab is no longer lent. Ask the user before you go on.";
    write.write_all(format!("{call}\n").as_bytes()).await.map_err(|_| gone)?;
    let mut lines = BufReader::new(read).lines();
    while let Some(line) = lines.next_line().await.map_err(|_| gone)? {
        let answer: Value = serde_json::from_str(&line)?;
        if !answer["id"].is_null() {
            return Ok(answer);
        }
        output.send(line).await?;
    }
    Err(gone.into())
}
