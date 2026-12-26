//! Child process with line-based JSON on input and output.

use anyhow::{Context, Result, bail};
use konklave_core::human;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::{Instant, timeout, timeout_at};

const GRACE: Duration = Duration::from_secs(5);
/// A control request may take this long. During startup the programs still load plugins and MCP servers.
const ASK_TIMEOUT: Duration = Duration::from_secs(30);

/// Control request in the line protocol of Claude Code, which the Abacus CLI speaks as well.
pub fn control(id: &str, request: Value) -> Value {
    json!({"type": "control_request", "request_id": id, "request": request})
}

/// Sessions from which Konklave itself was started should not leak through.
pub fn without_session(command: &mut Command) {
    for (key, _) in std::env::vars() {
        if key == "CLAUDECODE" || key.starts_with("CLAUDE_CODE_") {
            command.env_remove(key);
        }
    }
}

pub struct JsonProcess {
    /// Name for messages.
    program: &'static str,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Lines<BufReader<ChildStdout>>,
    /// Last lines of the error output, for understandable messages.
    stderr: Arc<Mutex<VecDeque<String>>>,
}

impl JsonProcess {
    pub fn spawn(name: &'static str, mut command: Command) -> Result<Self> {
        let program = command.as_std().get_program().to_string_lossy().into_owned();
        without_session(&mut command);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| human!("program.not_started", program = program))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().context("no output")?;
        let errors = child.stderr.take().context("no error output")?;
        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        let sink = stderr.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(errors).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(%program, "{line}");
                if let Ok(mut sink) = sink.lock() {
                    sink.push_back(line);
                    if sink.len() > 8 {
                        sink.pop_front();
                    }
                }
            }
        });
        Ok(JsonProcess { program: name, child, stdin, stdout: BufReader::new(stdout).lines(), stderr })
    }

    pub async fn write(&mut self, value: &Value) -> Result<()> {
        let stdin = self.stdin.as_mut().context("input is closed")?;
        stdin
            .write_all(format!("{value}\n").as_bytes())
            .await
            .context("the harness no longer accepts anything")?;
        stdin.flush().await?;
        Ok(())
    }

    /// Next JSON line. `None` once the process has closed its output.
    ///
    /// May be cancelled in `select!` without losing lines.
    pub async fn read(&mut self) -> Result<Option<Value>> {
        while let Some(line) = self.stdout.next_line().await? {
            match serde_json::from_str(&line) {
                Ok(value) => return Ok(Some(value)),
                Err(_) if line.trim().is_empty() => {}
                // The content does not belong in the ordinary log. It could contain a secret.
                Err(_) => {
                    tracing::warn!("Skipped a line without JSON");
                    tracing::debug!("{}", super::clip(&line, 200));
                }
            }
        }
        Ok(None)
    }

    /// Sends a control request. Returns the verdict of the program and all lines that came before it.
    pub async fn ask(&mut self, id: &str, request: Value) -> Result<(Result<Value, String>, Vec<Value>)> {
        self.write(&control(id, request)).await?;
        let deadline = Instant::now() + ASK_TIMEOUT;
        let mut between = Vec::new();
        loop {
            let Ok(line) = timeout_at(deadline, self.read()).await else {
                return Ok((Err(human!("program.silent")), between));
            };
            let Some(line) = line? else { bail!(self.exit_reason().await) };
            let response = &line["response"];
            if line["type"] != "control_response" || response["request_id"] != id {
                between.push(line);
                continue;
            }
            let error = || {
                let error = &response["error"];
                let text = error["message"].as_str().or(error.as_str());
                text.map_or_else(|| human!("program.unknown_error"), str::to_owned)
            };
            let ok = response["subtype"] == "success";
            return Ok((if ok { Ok(response["response"].clone()) } else { Err(error()) }, between));
        }
    }

    /// Waits for the exit and explains it.
    pub async fn exit_reason(&mut self) -> String {
        let reason = self.exit_status().await;
        human!("program.exited", program = self.program, reason = reason)
    }

    async fn exit_status(&mut self) -> String {
        let status = match timeout(GRACE, self.child.wait()).await {
            Ok(Ok(status)) => status.to_string(),
            _ => human!("program.closed_output"),
        };
        let lines = self.stderr.lock().map(|l| l.iter().cloned().collect::<Vec<_>>()).unwrap_or_default();
        if lines.is_empty() { status } else { format!("{status}: {}", lines.join("\n")) }
    }

    /// Closes the input, then SIGTERM, finally SIGKILL. Windows does not have the middle step.
    pub async fn shutdown(mut self) {
        drop(self.stdin.take());
        if timeout(GRACE, self.child.wait()).await.is_ok() {
            return;
        }
        if let Some(pid) = self.child.id().filter(|_| cfg!(unix)) {
            let _ = Command::new("kill").arg(pid.to_string()).status().await;
        }
        if timeout(GRACE, self.child.wait()).await.is_err() {
            let _ = self.child.kill().await;
        }
    }
}
