//! The private socket connected apps reach the browser through: one call per connection.

use super::Call;
use crate::{Result, browser_mcp::REQUEST_MAX, flow::Event};
use serde::Deserialize;
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{FileTypeExt, PermissionsExt},
    path::PathBuf,
    sync::mpsc::SyncSender,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{mpsc, oneshot},
    task::JoinSet,
    time::timeout,
};

const CONNECTION_MAX: usize = 8;
const DEADLINE: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    app: String,
    key: String,
    message: Value,
}

pub(super) struct Listener {
    path: PathBuf,
    /// Dropped to end the listening thread.
    _stop: oneshot::Sender<()>,
}

impl Listener {
    pub(super) fn open(path: PathBuf, tx: SyncSender<Event>) -> Result<Self> {
        if path.as_os_str().len() > 100 {
            return Err("The home folder's name is too long for a local socket.".into());
        }
        // Only this profile's companion uses the name, and only one runs: a file here is a leftover.
        if fs::symlink_metadata(&path).is_ok_and(|found| found.file_type().is_socket()) {
            fs::remove_file(&path)?;
        }
        let socket = std::os::unix::net::UnixListener::bind(&path)?;
        let (stop, stopped) = oneshot::channel();
        let listener = Self { path, _stop: stop };
        fs::set_permissions(&listener.path, fs::Permissions::from_mode(0o600))?;
        socket.set_nonblocking(true)?;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        std::thread::Builder::new().name("metldr-apps".into()).spawn(move || {
            runtime.block_on(async {
                tokio::select! {
                    _ = stopped => {}
                    _ = listen(socket, tx) => {}
                }
            });
        })?;
        Ok(listener)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

async fn listen(socket: std::os::unix::net::UnixListener, tx: SyncSender<Event>) -> Result<()> {
    let socket = UnixListener::from_std(socket)?;
    let mut visits = JoinSet::new();
    loop {
        tokio::select! {
            accepted = socket.accept(), if visits.len() < CONNECTION_MAX => match accepted {
                Ok((stream, _)) => {
                    let tx = tx.clone();
                    visits.spawn(async move {
                        let _ = visit(stream, tx).await;
                    });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            },
            Some(_) = visits.join_next() => {}
        }
    }
}

async fn visit(mut stream: UnixStream, tx: SyncSender<Event>) -> Result<()> {
    if stream.peer_cred()?.uid() != rustix::process::geteuid().as_raw() {
        return Err("the caller belongs to another user".into());
    }
    let (read, mut write) = stream.split();
    // The call itself may take all of REQUEST_MAX; the name and key come on top.
    let mut read = BufReader::new(read.take(REQUEST_MAX as u64 + 256));
    let mut line = Vec::new();
    timeout(DEADLINE, read.read_until(b'\n', &mut line)).await??;
    let hello: Hello = serde_json::from_slice(&line)?;
    if hello.message["method"] != "tools/call" || hello.message["id"].is_null() {
        return Err("only tool calls need the browser".into());
    }
    let (updates, mut progress) = mpsc::channel(1);
    let (reply, mut answer) = oneshot::channel();
    let Hello { app, key, message } = hello;
    tx.try_send(Event::AppCall(Call { app, key, message, updates, reply, busy: None }))
        .map_err(|_| "the companion is busy")?;
    loop {
        let (line, last) = tokio::select! {
            biased;
            answer = &mut answer => (answer?, true),
            Some(update) = progress.recv() => (update, false),
            // The app gave up: dropping the answer cancels the call.
            _ = read.read_u8() => return Ok(()),
        };
        timeout(DEADLINE, write.write_all(format!("{line}\n").as_bytes())).await??;
        if last {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod checks {
    use super::*;
    use std::io::{BufRead, Write};

    #[test]
    fn a_call_goes_in_with_its_key_and_its_answer_comes_back() {
        let folder = std::env::temp_dir().join(format!("metldr-apps-{}", std::process::id()));
        crate::native::private_folder(&folder).unwrap();
        let path = folder.join("a.sock");
        let (tx, rx) = std::sync::mpsc::sync_channel(4);
        let listener = Listener::open(path.clone(), tx).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let connect = || std::os::unix::net::UnixStream::connect(&path).unwrap();
        let answer = |mut stream: std::os::unix::net::UnixStream, line: &str| {
            stream.write_all(format!("{line}\n").as_bytes()).unwrap();
            let mut answer = String::new();
            std::io::BufReader::new(stream).read_line(&mut answer).unwrap();
            answer
        };
        assert_eq!(answer(connect(), "{\"app\":\"cursor\"}"), "", "a call without a key gets nothing");
        assert_eq!(
            answer(connect(), r#"{"app":"cursor","key":"k","message":{"id":1,"method":"initialize"}}"#),
            ""
        );
        assert!(rx.try_recv().is_err(), "neither reached the browser");
        let owner = std::thread::spawn(move || {
            let Ok(Event::AppCall(call)) = rx.recv() else { panic!("no call") };
            assert_eq!((call.app.as_str(), call.key.as_str()), ("cursor", "k"));
            call.reply.send("{\"id\":1}".into()).unwrap();
        });
        let call = r#"{"app":"cursor","key":"k","message":{"id":1,"method":"tools/call"}}"#;
        assert_eq!(answer(connect(), call), "{\"id\":1}\n");
        owner.join().unwrap();
        drop(listener);
        assert!(!path.exists());
        fs::remove_dir_all(folder).unwrap();
    }
}
