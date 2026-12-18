//! ACP v1 stdio transport. One owned, bounded request at a time.
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use super::AcpProvider;
use crate::HarnessError;

const FRAME_LIMIT: usize = 1024 * 1024;
const WRITE_LIMIT: Duration = Duration::from_secs(5);
const SETUP_LIMIT: Duration = Duration::from_secs(25);
const SETUP_FRAMES: usize = 4096;

pub(super) fn fail(message: &str) -> HarnessError {
    HarnessError::Failed(format!("External agent: {message}"))
}

pub(super) struct Wire {
    // The child remains unreaped here until Drop; the owned Unix process group
    // is stopped as well as the direct child (the adapter may start a CLI).
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    partial: Vec<u8>,
    next_id: u64,
    last_write: Instant,
}

impl Wire {
    pub(super) fn spawn(
        exe: &Path,
        provider: AcpProvider,
        cwd: &Path,
    ) -> Result<Self, HarnessError> {
        use std::process::Stdio;
        #[cfg(not(unix))]
        {
            let _ = (exe, provider, cwd);
            return Err(fail(
                "local ACP process lifecycle is not supported on this platform",
            ));
        }
        #[cfg(unix)]
        {
            let mut cmd = Command::new(exe);
            cmd.args(provider.args())
                .current_dir(cwd)
                .process_group(0)
                .kill_on_drop(true)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                // Vendor diagnostics may include secrets; consume without storing.
                .stderr(Stdio::null())
                .env_clear();
            // The vendor owns its local login/config. Do not transmit Keel
            // credentials or inherit ambient injection/proxy/secret variables.
            for key in ["HOME", "USER", "LOGNAME", "TMPDIR", "LANG", "LC_CTYPE"] {
                if let Some(value) = std::env::var_os(key) {
                    cmd.env(key, value);
                }
            }
            // Use the vendors' documented no-updater controls for this child.
            match provider {
                AcpProvider::Factory => {
                    cmd.env("DROID_DISABLE_AUTO_UPDATE", "true")
                        .env("FACTORY_DROID_AUTO_UPDATE_ENABLED", "false");
                }
                AcpProvider::Antigravity => {
                    cmd.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
                }
                AcpProvider::Claude => {
                    cmd.env("DISABLE_AUTOUPDATER", "1");
                }
            }
            if let Some(parent) = exe.parent() {
                let paths = [
                    parent,
                    Path::new("/opt/homebrew/bin"),
                    Path::new("/usr/local/bin"),
                    Path::new("/usr/bin"),
                    Path::new("/bin"),
                ];
                if let Ok(path) = std::env::join_paths(paths) {
                    cmd.env("PATH", path);
                }
            }
            let mut child = cmd
                .spawn()
                .map_err(|_| fail("could not start the local executable"))?;
            let input = child
                .stdin
                .take()
                .ok_or_else(|| fail("missing stdin pipe"))?;
            let output = child
                .stdout
                .take()
                .ok_or_else(|| fail("missing stdout pipe"))?;
            Ok(Self {
                child,
                input,
                output: BufReader::new(output),
                partial: Vec::new(),
                next_id: 0,
                last_write: Instant::now(),
            })
        }
    }

    pub(super) async fn send(&mut self, frame: Value) -> Result<(), HarnessError> {
        let mut bytes =
            serde_json::to_vec(&frame).map_err(|_| fail("could not encode a request"))?;
        // Allow ten base64-encoded composer images without widening inbound frames.
        let limit = if frame["method"] == "session/prompt" {
            FRAME_LIMIT
                + keel_proto::MAX_ATTACHMENTS_PER_MESSAGE
                    * (keel_proto::MAX_ATTACHMENT_VISION_BYTES as usize).div_ceil(3)
                    * 4
        } else {
            FRAME_LIMIT
        };
        if bytes.len() >= limit {
            return Err(fail("ACP request is too large"));
        }
        bytes.push(b'\n');
        self.last_write = Instant::now();
        tokio::time::timeout(WRITE_LIMIT, self.input.write_all(&bytes))
            .await
            .map_err(|_| fail("agent did not read its input"))?
            .map_err(|_| fail("connection closed while submitting a request"))
    }

    pub(super) fn last_write(&self) -> Instant {
        self.last_write
    }

    pub(super) async fn request(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<u64, HarnessError> {
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| fail("request limit reached"))?;
        let id = self.next_id;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        Ok(id)
    }

    pub(super) async fn notify(&mut self, method: &str, params: Value) -> Result<(), HarnessError> {
        self.send(json!({"jsonrpc":"2.0","method":method,"params":params}))
            .await
    }

    // A partial line survives a cancelled select branch; no unbounded read_until.
    pub(super) async fn next(&mut self) -> Result<Value, HarnessError> {
        loop {
            let chunk = self
                .output
                .fill_buf()
                .await
                .map_err(|_| fail("could not read ACP stdout"))?;
            if chunk.is_empty() {
                if self.partial.is_empty() {
                    return Err(fail("agent disconnected before an authoritative response"));
                }
                return Err(fail("agent closed a truncated ACP frame"));
            }
            let newline = chunk.iter().position(|b| *b == b'\n');
            let end = newline.unwrap_or(chunk.len());
            if self.partial.len().saturating_add(end) >= FRAME_LIMIT {
                return Err(fail("ACP frame exceeded its size limit"));
            }
            self.partial.extend_from_slice(&chunk[..end]);
            self.output.consume(end + usize::from(newline.is_some()));
            if newline.is_some() {
                let result = serde_json::from_slice::<Value>(&self.partial);
                self.partial.clear();
                let frame = result.map_err(|_| fail("invalid ACP JSON on stdout"))?;
                if frame.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
                    || frame.get("method").is_some_and(|m| !m.is_string())
                {
                    return Err(fail("invalid ACP JSON-RPC frame"));
                }
                return Ok(frame);
            }
        }
    }

    pub(super) async fn reply(&mut self, id: &Value, result: Value) -> Result<(), HarnessError> {
        self.send(json!({"jsonrpc":"2.0","id":id,"result":result}))
            .await
    }

    pub(super) async fn deny(&mut self, method: &str, id: &Value) -> Result<(), HarnessError> {
        if method == "session/request_permission" {
            return self
                .reply(id, json!({"outcome":{"outcome":"cancelled"}}))
                .await;
        }
        self.send(json!({"jsonrpc":"2.0","id":id,"error":{
            "code":-32601,"message":"Keel does not provide that ACP callback"
        }}))
        .await
    }

    pub(super) async fn setup(
        &mut self,
        method: &str,
        params: Value,
        replay_session: Option<&str>,
    ) -> Result<Value, HarnessError> {
        let id = self.request(method, params).await?;
        tokio::time::timeout(SETUP_LIMIT, async {
            for _ in 0..SETUP_FRAMES {
                let frame = self.next().await?;
                if let Some(inbound) = frame.get("method").and_then(Value::as_str) {
                    if let Some(id) = inbound_id(&frame)? {
                        self.deny(inbound, id).await?;
                    } else if inbound == "session/update"
                        && (replay_session.is_none()
                            || frame.pointer("/params/sessionId").and_then(Value::as_str)
                                != replay_session)
                    {
                        return Err(fail("agent sent an update for an unexpected session"));
                    }
                    // Legacy load replay is intentionally not republished into Keel.
                    continue;
                }
                return response(&frame, id, method);
            }
            Err(fail("too many ACP messages before setup completed"))
        })
        .await
        .map_err(|_| fail("ACP setup timed out"))?
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self
            .child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .filter(|pid| *pid > 1)
        {
            // SAFETY: process_group(0) made this unreaped, owned child the
            // group leader; the negative PID cannot denote our own group.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        let _ = self.child.start_kill();
    }
}

pub(super) fn inbound_id(frame: &Value) -> Result<Option<&Value>, HarnessError> {
    match frame.get("id") {
        None => Ok(None),
        Some(id)
            if id.as_u64().is_some()
                || id.as_i64().is_some()
                || id.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 256) =>
        {
            Ok(Some(id))
        }
        Some(_) => Err(fail("invalid agent request ID")),
    }
}

pub(super) fn response(frame: &Value, id: u64, stage: &str) -> Result<Value, HarnessError> {
    if frame.get("id").and_then(Value::as_u64) != Some(id) {
        return Err(fail("mismatched ACP response ID"));
    }
    match (frame.get("result"), frame.get("error")) {
        (Some(result), None) if result.is_object() => Ok(result.clone()),
        (None, Some(error)) => match error.get("code").and_then(Value::as_i64) {
            Some(-32000) => Err(fail("sign in using the vendor's own application or CLI")),
            Some(-32601) => Err(fail(&format!("installed agent did not support {stage}"))),
            Some(code) => Err(fail(&format!("{stage} failed (ACP error {code})"))),
            None => Err(fail("invalid ACP error response")),
        },
        _ => Err(fail("invalid ACP response")),
    }
}
