//! Bounded, newline-delimited RPC with a single child process.

use serde_json::{Value, json};
use std::{collections::VecDeque, io, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::{Instant, timeout, timeout_at},
};

type Error = Box<dyn std::error::Error + Send + Sync>;
type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Codex,
    OpenCode,
}

impl Protocol {
    fn invalid(self, message: &str) -> Error {
        let kind = match self {
            Self::Codex => io::ErrorKind::Other,
            Self::OpenCode => io::ErrorKind::InvalidData,
        };
        io::Error::new(kind, format!("{self:?} {message}")).into()
    }

    pub fn response(self, value: &Value) -> Result<&Value> {
        if let Some(error) = value.get("error") {
            let code = error["code"]
                .as_i64()
                .filter(|_| error["message"].is_string() && value.get("result").is_none())
                .ok_or_else(|| self.invalid("RPC error is malformed"))?;
            return Err(Box::new(Rejected {
                protocol: self,
                code,
            }));
        }
        value
            .get("result")
            .ok_or_else(|| self.invalid("result missing"))
    }
}

const FRAME_LIMIT: usize = 1024 * 1024;
const QUEUE_LIMIT: usize = 2 * FRAME_LIMIT;
const RPC_TIMEOUT: Duration = Duration::from_secs(15);
const STEER_WRITE_TIMEOUT: Duration = Duration::from_millis(250);

pub fn clean_eof(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::UnexpectedEof)
}

pub struct Rpc {
    child: Child,
    wire: Wire,
    healthy: bool,
}

struct Wire {
    protocol: Protocol,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    frame: Vec<u8>,
    queue: VecDeque<(Value, usize)>,
    queued_bytes: usize,
    sequence: u64,
    pending: Option<PendingResponse>,
}

struct PendingResponse {
    id: u64,
    deadline: Instant,
    received: bool,
}

struct KillOnCancel<'a> {
    child: &'a mut Child,
    healthy: &'a mut bool,
}
impl Drop for KillOnCancel<'_> {
    fn drop(&mut self) {
        if !*self.healthy {
            let _ = self.child.start_kill();
        }
    }
}

pub struct ProcessExit {
    pub code: Option<i32>,
    pub forced: bool,
    pub drained: bool,
}

#[derive(Debug)]
pub struct Rejected {
    protocol: Protocol,
    pub code: i64,
}
impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:?} rejected RPC request with code {}",
            self.protocol, self.code
        )
    }
}
impl std::error::Error for Rejected {}

impl Rpc {
    pub fn spawn(protocol: Protocol, command: &mut Command) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| protocol.invalid("stdin closed"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| protocol.invalid("stdout missing"))?;
        Ok(Self {
            child,
            wire: Wire {
                protocol,
                stdin,
                stdout: BufReader::new(stdout),
                frame: Vec::new(),
                queue: VecDeque::new(),
                queued_bytes: 0,
                sequence: 0,
                pending: None,
            },
            healthy: true,
        })
    }

    fn require_healthy(&self) -> Result<()> {
        if self.healthy {
            Ok(())
        } else {
            Err(self.wire.protocol.invalid("connection cannot be reused"))
        }
    }

    // Cancellation drops the guard while armed. Only a well-formed rejection is recoverable.
    async fn guarded<T>(
        &mut self,
        limit: Duration,
        expired: &'static str,
        exchange: impl AsyncFnOnce(&mut Wire) -> Result<T>,
    ) -> Result<T> {
        self.require_healthy()?;
        self.healthy = false;
        let guard = KillOnCancel {
            child: &mut self.child,
            healthy: &mut self.healthy,
        };
        let result = timeout(limit, exchange(&mut self.wire))
            .await
            .unwrap_or_else(|_| Err(self.wire.protocol.invalid(expired)));
        *guard.healthy = result
            .as_ref()
            .map_or_else(|e| e.is::<Rejected>(), |_| true);
        result
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.guarded(RPC_TIMEOUT, "RPC deadline expired", async |w| {
            w.call(method, params).await
        })
        .await
    }

    pub async fn begin(&mut self, method: &str, params: Value) -> Result<u64> {
        self.guarded(RPC_TIMEOUT, "RPC deadline expired", async |w| {
            w.begin(method, params).await
        })
        .await
    }

    pub async fn send(&mut self, value: Value) -> Result<()> {
        let expired = match self.wire.protocol {
            Protocol::Codex => "write deadline expired",
            Protocol::OpenCode => "RPC deadline expired",
        };
        self.guarded(RPC_TIMEOUT, expired, async |w| w.write(value).await)
            .await
    }

    pub async fn begin_steer(&mut self, params: Value) -> Result<u64> {
        self.require_healthy()?;
        if self.wire.pending.is_some() {
            return Err(self.wire.protocol.invalid("steering response is pending"));
        }
        let id = self.wire.request_id()?;
        self.wire.pending = Some(PendingResponse {
            id,
            deadline: Instant::now() + RPC_TIMEOUT,
            received: false,
        });

        self.guarded(
            STEER_WRITE_TIMEOUT,
            "steering write deadline expired",
            async |w| {
                w.write(json!({"id":id,"method":"turn/steer","params":params}))
                    .await
            },
        )
        .await?;
        Ok(id)
    }

    pub fn finish_steer(&mut self, id: u64) -> Result<()> {
        let pending = &mut self.wire.pending;
        if !pending.as_ref().is_some_and(|p| p.id == id && p.received) {
            return Err(Protocol::Codex.invalid("steering response identity mismatch"));
        }
        *pending = None;
        Ok(())
    }

    pub async fn next(&mut self) -> Result<Value> {
        self.require_healthy()?;
        if let Some((value, size)) = self.wire.queue.pop_front() {
            self.wire.queued_bytes -= size;
            return Ok(value);
        }
        match self.wire.next().await {
            Ok((value, _)) => Ok(value),
            Err(error) if self.wire.protocol == Protocol::Codex && clean_eof(error.as_ref()) => {
                Err(error)
            }
            Err(error) => {
                self.abort();
                Err(error)
            }
        }
    }

    pub fn abort(&mut self) {
        self.healthy = false;
        let _ = self.child.start_kill();
    }

    pub async fn close(mut self) -> Result<ProcessExit> {
        drop(self.wire.stdin);
        // Drain while waiting so a full stdout pipe cannot prevent graceful exit.
        let mut sink = tokio::io::sink();
        let drain = tokio::io::copy(&mut self.wire.stdout, &mut sink);
        let (status, drain) = tokio::join!(
            timeout(Duration::from_secs(10), self.child.wait()),
            timeout(Duration::from_secs(10), drain)
        );
        let (status, forced) = match status {
            Ok(status) => (status?, false),
            Err(_) => {
                self.child.start_kill()?;
                (self.child.wait().await?, true)
            }
        };
        Ok(ProcessExit {
            code: status.code(),
            forced,
            drained: matches!(drain, Ok(Ok(_))),
        })
    }
}

impl Wire {
    fn request_id(&mut self) -> Result<u64> {
        self.sequence = self.sequence.checked_add(1).ok_or_else(|| {
            self.protocol.invalid(match self.protocol {
                Protocol::Codex => "request identities exhausted",
                Protocol::OpenCode => "RPC request ID exhausted",
            })
        })?;
        Ok(self.sequence)
    }

    fn accept_pending(&mut self, value: &Value) -> Result<()> {
        let pending = self
            .pending
            .as_mut()
            .filter(|p| !p.received && value["id"].as_u64() == Some(p.id))
            .ok_or_else(|| self.protocol.invalid("response identity mismatch"))?;
        match self.protocol.response(value) {
            Ok(_) => (),
            Err(error) if error.is::<Rejected>() => (),
            Err(error) => return Err(error),
        }
        pending.received = true;
        Ok(())
    }

    async fn read_with_deadline(&mut self) -> Result<(Value, usize)> {
        if let Some(pending) = self.pending.as_ref().filter(|p| !p.received) {
            timeout_at(pending.deadline, self.read())
                .await
                .map_err(|_| self.protocol.invalid("steering response deadline expired"))?
        } else {
            self.read().await
        }
    }

    async fn next(&mut self) -> Result<(Value, usize)> {
        let (value, size) = self.read_with_deadline().await?;
        if self.protocol == Protocol::Codex && value.get("method").is_none() {
            self.accept_pending(&value)?;
        }
        Ok((value, size))
    }

    fn enqueue(&mut self, value: Value, size: usize) -> Result<()> {
        if self.queued_bytes + size > QUEUE_LIMIT || self.queue.len() >= 256 {
            return Err(self.protocol.invalid("event queue exceeds limit"));
        }
        self.queued_bytes += size;
        self.queue.push_back((value, size));
        Ok(())
    }

    async fn write(&mut self, mut value: Value) -> Result<()> {
        if self.protocol == Protocol::OpenCode {
            let envelope = value
                .as_object_mut()
                .ok_or_else(|| self.protocol.invalid("message must be a JSON-RPC object"))?;
            if envelope
                .get("jsonrpc")
                .is_some_and(|version| version.as_str() != Some("2.0"))
            {
                return Err(self.protocol.invalid("message must use JSON-RPC 2.0"));
            }
            envelope.insert("jsonrpc".into(), Value::String("2.0".into()));
        }
        let mut bytes = serde_json::to_vec(&value)?;
        if bytes.len() > FRAME_LIMIT {
            return Err(self.protocol.invalid("command exceeds frame limit"));
        }
        bytes.push(b'\n');
        self.stdin.write_all(&bytes).await?;
        Ok(())
    }

    async fn read(&mut self) -> Result<(Value, usize)> {
        // The buffer survives cancelled reads, so Stop can interrupt a pending event wait.
        loop {
            let bytes = self.stdout.fill_buf().await?;
            if bytes.is_empty() {
                return Err(match self.protocol {
                    Protocol::Codex if self.frame.is_empty() => {
                        io::Error::new(io::ErrorKind::UnexpectedEof, "Codex stdout closed").into()
                    }
                    Protocol::Codex => self.protocol.invalid("stdout closed during a frame"),
                    Protocol::OpenCode => self.protocol.invalid("stdout closed"),
                });
            }
            let end = memchr::memchr(b'\n', bytes).map(|i| i + 1);
            let count = end.unwrap_or(bytes.len());
            if self.frame.len() + count > FRAME_LIMIT {
                return Err(self.protocol.invalid("output exceeds frame limit"));
            }
            self.frame.extend_from_slice(&bytes[..count]);
            self.stdout.consume(count);
            if end.is_some() {
                let count = self.frame.len();
                let parsed = serde_json::from_slice(&self.frame);
                self.frame.clear();
                let value = parsed?;
                if self.protocol == Protocol::OpenCode {
                    validate_envelope(&value)?;
                }
                return Ok((value, count));
            }
        }
    }

    async fn begin(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.request_id()?;
        self.write(json!({"id":id,"method":method,"params":params}))
            .await?;
        Ok(id)
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.begin(method, params).await?;
        loop {
            let (mut value, size) = self.read_with_deadline().await?;
            if value.get("method").is_none() {
                if value["id"].as_u64() == Some(id) {
                    self.protocol.response(&value)?;
                    return Ok(value["result"].take());
                }
                self.accept_pending(&value)?;
            }
            self.enqueue(value, size)?;
        }
    }
}

fn validate_envelope(value: &Value) -> Result<()> {
    if value["jsonrpc"] != "2.0" {
        return Err(Protocol::OpenCode.invalid("frame is not a JSON-RPC 2.0 envelope"));
    }
    let valid_id = |id: &Value| id.is_string() || id.is_number() || id.is_null();
    if let Some(method) = value.get("method") {
        if !method.is_string()
            || value.get("result").is_some()
            || value.get("error").is_some()
            || value
                .get("params")
                .is_some_and(|params| !(params.is_object() || params.is_array()))
            || value.get("id").is_some_and(|id| !valid_id(id))
        {
            return Err(Protocol::OpenCode.invalid("request envelope is malformed"));
        }
        return Ok(());
    }
    if !value.get("id").is_some_and(valid_id)
        || value.get("result").is_some() == value.get("error").is_some()
    {
        return Err(Protocol::OpenCode.invalid("response envelope is malformed"));
    }
    if let Some(error) = value.get("error")
        && (!error.is_object()
            || !error.get("code").is_some_and(Value::is_i64)
            || !error.get("message").is_some_and(Value::is_string))
    {
        return Err(Protocol::OpenCode.invalid("RPC error is malformed"));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod checks;
