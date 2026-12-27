//! Simulated harness for tests and demos without quota.
//!
//! It repeats the input word for word. Lines with a slash perform something:
//!
//! ```text
//! /call ask_agent {"agent":"codex","question":"…"}   calls a tool of the hub
//! /approve rm -rf target                             asks the human for approval
//! /say Text                                          answers exactly that
//! /slow 40                                           writes 40 sentences, good for watching
//! /rights                                            says whether it may write
//! /roles                                             says which roles it was given
//! /replace src/a.rs old => new                       changes a file, in its own copy if it has one
//! /image view.png                                    returns an image like an MCP server that takes pictures
//! /compact                                           compacts the context
//! /server 6                                          starts a language server that reads for 6 seconds (Linux)
//! /logout                                            signs out, for all simulated models
//! /limit 120                                         uses up the quota for 120 seconds, the turn fails for it.
//!                                                    Once per session, because a task that goes on is sent again
//! /crash                                             exits
//! ```

use crate::chats::{Chat, ChatRef};
use crate::history::{History, Reader};
use crate::{Launch, Out, compacted, compacting};
use anyhow::{Context, Result, bail};
use konklave_core::text::ui_language;
use konklave_core::{Access, AgentCommand, AgentEvent, Choice, Limit, ModelInfo, Tokens, TurnStatus, human};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::sleep;

/// Lines that the hub wraps around a message.
const FRAME: [&str; 4] = ["[Room: ", "[房间：", "[End", "[结束"];
const PACE: Duration = Duration::from_millis(15);

/// The made-up account.
static SIGNED_IN: AtomicBool = AtomicBool::new(true);

pub fn signed_in() -> bool {
    SIGNED_IN.load(Ordering::Relaxed)
}

pub async fn sign_in(link: impl Fn(String)) -> Result<()> {
    link("https://konklave.invalid/sign-in".into());
    crate::accounts::pause().await;
    SIGNED_IN.store(true, Ordering::Relaxed);
    Ok(())
}

/// Removed chats of the made-up program. They are only remembered until the end.
static REMOVED: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn chats(cwd: &Path) -> Vec<Chat> {
    let removed = REMOVED.lock().unwrap_or_else(|e| e.into_inner());
    let here = cwd.to_string_lossy().into_owned();
    let all = [
        ("sim-a", "Parser", true, &*here),
        ("sim-old", "Review src/main.rs", true, &*here),
        ("sim-foreign", "VS Code", false, &*here),
        ("sim-away", "Ideas for the garden", false, "/somewhere/else"),
    ];
    let chat = |(at, (id, title, own, project)): (u64, (&str, &str, bool, &str))| Chat {
        id: id.into(),
        title: title.into(),
        updated_at: 1_797_000_000_000 - at * 86_400_000,
        own,
        project: project.into(),
        trace_of: None,
    };
    (0..).zip(all).map(chat).filter(|c| !removed.contains(&c.id)).collect()
}

pub fn remove_chats(chats: &[ChatRef]) -> Result<()> {
    let mut removed = REMOVED.lock().unwrap_or_else(|e| e.into_inner());
    removed.extend(chats.iter().map(|chat| chat.id.clone()));
    Ok(())
}

/// Every chat of the made-up program says the same.
pub fn dialog() -> History {
    let mut reader = Reader::default();
    let at = Some(1_796_000_000_000);
    reader.human(at, "What does the parser do with empty lines?");
    reader.tool(at, "t", "Read", "src/parser.rs");
    reader.result("t", true, "if line.is_empty() { continue; }");
    reader.message(at, "It skips them. The check is in `src/parser.rs`.");
    reader.finish()
}

pub async fn run(launch: Launch, out: Out, mut commands: UnboundedReceiver<AgentCommand>) -> Result<()> {
    out.send(choose(&launch.choice));
    let limit = |minutes, model, used_percent| Limit { minutes, model, used_percent, resets_at: None };
    out.send(AgentEvent::Limits(vec![limit(300, None, 31), limit(10_080, Some("Sim".to_owned()), 52)]));
    out.send(AgentEvent::Ready { session_id: Some(format!("sim-{}", launch.name)) });
    let mut next: Option<(String, bool, bool, Option<PathBuf>)> = None;
    let mut limit_spent = false;
    loop {
        let (text, write, commands_free, tree) = match next.take() {
            Some(turn) => turn,
            None => match commands.recv().await {
                None | Some(AgentCommand::Shutdown) => return Ok(()),
                Some(AgentCommand::StartTurn { text, write, commands, tree, .. }) => (text, write, commands, tree),
                Some(AgentCommand::Inject { text, .. }) => (text, false, false, None),
                Some(AgentCommand::Configure(choice)) => {
                    out.send(choose(&choice));
                    continue;
                }
                Some(_) => continue,
            },
        };
        out.send(AgentEvent::TurnStarted);
        let inbox = VecDeque::new();
        let mut turn = Turn {
            launch: &launch,
            out: &out,
            write,
            commands: commands_free,
            tree,
            inbox,
            calls: 0,
            limited: None,
            limit_spent,
        };
        // The agent keeps listening during the turn, like a real harness.
        let mut answers = Vec::new();
        let stopped = {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let work = turn.work(text, &mut rx);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    result = &mut work => break result.map(|()| false),
                    command = commands.recv() => match command {
                        None | Some(AgentCommand::Shutdown) => return Ok(()),
                        Some(AgentCommand::Interrupt) => break Ok(true),
                        Some(AgentCommand::Inject { text, .. }) => answers.push(text),
                        Some(AgentCommand::AnswerApproval { allow, .. }) => { let _ = tx.send(allow); }
                        Some(AgentCommand::StartTurn { text, write, commands, tree, .. }) => {
                            next = Some((text, write, commands, tree));
                        }
                        Some(AgentCommand::Configure(choice)) => out.send(choose(&choice)),
                        Some(AgentCommand::Rights { .. } | AgentCommand::AskLimits) => {}
                    },
                }
            }
        }?;
        for text in answers.drain(..) {
            out.send(AgentEvent::Message { text: human!("sim.addendum", text = text) });
        }
        limit_spent |= turn.limited.is_some();
        let limited = turn.limited.filter(|_| !stopped);
        let status = match (stopped, limited) {
            (true, _) => TurnStatus::Interrupted,
            (false, Some(_)) => TurnStatus::Failed,
            (false, None) => TurnStatus::Completed,
        };
        out.send(AgentEvent::TokensUsed(Tokens { input: 1_000, cached: 9_000, output: 50 }));
        let error = limited.map(|seconds| {
            let resets_at = Some(epoch_millis().saturating_add(seconds.saturating_mul(1000)));
            out.send(AgentEvent::Limits(vec![Limit { minutes: 300, model: None, used_percent: 100, resets_at }]));
            // Like the real programs: the used-up quota first, then the turn that failed for it.
            out.send(AgentEvent::LimitReached);
            human!("sim.limit", seconds = seconds)
        });
        out.send(AgentEvent::TurnFinished { status, error });
    }
}

/// Two made-up models: one with effort levels, one without.
pub fn catalog() -> Vec<ModelInfo> {
    let model = |id: &str, name: &str, efforts: &[&str]| ModelInfo {
        id: id.into(),
        name: name.into(),
        description: human!("sim.model"),
        efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
        default_effort: efforts.get(1).map(|e| (*e).to_owned()),
        resolves_to: None,
    };
    vec![model("sim-thinker", "Thinker", &["low", "medium", "high"]), model("sim-quick", "Quick", &[])]
}

fn choose(choice: &Choice) -> AgentEvent {
    let models = catalog();
    let id = choice.model.as_deref().unwrap_or("sim-thinker");
    // Freely invented names are allowed, so that real rooms can be imitated.
    let info = models.into_iter().find(|m| m.is(id)).unwrap_or_default();
    if id == "unknown" {
        return AgentEvent::ChoiceRejected { reason: human!("sim.unknown", model = id) };
    }
    let effort = choice.effort.clone().or(info.default_effort);
    AgentEvent::Configured(Choice { model: Some(id.to_owned()), effort })
}

struct Turn<'a> {
    launch: &'a Launch,
    out: &'a Out,
    write: bool,
    /// Without that right, commands are still free at the level "full".
    commands: bool,
    tree: Option<PathBuf>,
    inbox: VecDeque<String>,
    calls: u64,
    /// The quota ran out in this turn, for that many seconds.
    limited: Option<u64>,
    /// It ran out in an earlier turn already. A task that goes on is sent again, and it must not run out again.
    limit_spent: bool,
}

impl Turn<'_> {
    async fn work(&mut self, text: String, approvals: &mut UnboundedReceiver<bool>) -> Result<()> {
        self.inbox.extend(text.lines().map(str::to_owned));
        let mut plain = Vec::new();
        let mut acted = false;
        while let Some(line) = self.inbox.pop_front() {
            // What Konklave itself says, up to the closing line. That one is skipped below.
            if line.starts_with("[Konklave]") {
                while self.inbox.front().is_some_and(|l| !FRAME.iter().any(|f| l.starts_with(f))) {
                    self.inbox.pop_front();
                }
                continue;
            }
            // "[Task from claude] /approve …" is the same command, only with a sender in front.
            let order =
                line.split_once("] ").filter(|(from, text)| from.starts_with('[') && text.starts_with('/'));
            let order = order.map_or(line.as_str(), |(_, text)| text);
            let (verb, rest) = order.split_once(' ').unwrap_or((order, ""));
            acted |= verb.starts_with('/');
            match verb {
                "/call" => {
                    let (tool, args) = rest.split_once(' ').unwrap_or((rest, "{}"));
                    let answer = self.call(tool, args).await?;
                    self.say(&answer).await;
                }
                "/approve" if self.launch.access == Access::Full && (self.write || self.commands) => {
                    self.say(&human!("sim.allowed")).await;
                }
                "/approve" => {
                    self.calls += 1;
                    let id = format!("a{}", self.calls);
                    self.out.send(AgentEvent::ApprovalRequested {
                        id,
                        title: "Command".into(),
                        detail: rest.to_owned(),
                    });
                    let allowed = approvals.recv().await.unwrap_or(false);
                    let text = if allowed { human!("sim.allowed") } else { human!("sim.denied") };
                    self.say(&text).await;
                }
                "/image" => {
                    self.calls += 1;
                    let id = format!("c{}", self.calls);
                    let (name, detail) = ("blender.get_viewport_screenshot".into(), rest.to_owned());
                    self.out.send(AgentEvent::ToolStarted { id: id.clone(), name, detail });
                    let images = vec![self.launch.images.import(&self.launch.cwd, rest, ui_language())?];
                    self.out.send(AgentEvent::ToolFinished { id, ok: true, output: String::new(), images });
                    self.say(&human!("sim.view")).await;
                }
                "/compact" => {
                    self.calls += 1;
                    let id = format!("c{}", self.calls);
                    self.out.send(compacting(&id));
                    sleep(PACE).await;
                    self.out.send(AgentEvent::ContextUsed { percent: 4 });
                    self.out.send(compacted(&id, true, "48000 → 4000 tokens"));
                }
                "/say" => self.say(rest).await,
                "/server" => {
                    let seconds: u64 = rest.parse().unwrap_or(6);
                    // Works for that long, then rests and ends by itself, like a real one that has read the workspace.
                    let script = format!(
                        "exec -a rust-analyzer bash -c 'end=$((SECONDS+{seconds})); while [ $SECONDS -lt $end ]; do :; done; sleep 20'"
                    );
                    tokio::process::Command::new("bash")
                        .args(["-c", &script])
                        .stdin(std::process::Stdio::null())
                        .spawn()?;
                    self.say(&human!("sim.server", seconds = seconds)).await;
                }
                "/replace" => {
                    let (file, change) = rest.split_once(' ').context("file missing")?;
                    let (old, new) = change.split_once(" => ").context("=> missing")?;
                    let folder = self.tree.as_ref().or(self.write.then_some(&self.launch.cwd));
                    let text = match folder.map(|f| f.join(file)) {
                        Some(path) => {
                            let text = std::fs::read_to_string(&path)?.replacen(old, new, 1);
                            std::fs::write(&path, text)?;
                            human!("sim.written", path = path.display())
                        }
                        None => human!("sim.reads"),
                    };
                    self.say(&text).await;
                }
                "/rights" => {
                    let text = if self.write { human!("sim.writes") } else { human!("sim.reads") };
                    self.say(&text).await;
                }
                "/roles" => self.say(self.launch.roles.as_deref().unwrap_or("-")).await,
                "/slow" => {
                    let lines: Vec<_> =
                        (1..=rest.parse().unwrap_or(20)).map(|n| human!("sim.sentence", n = n)).collect();
                    self.say(&lines.join("\n")).await;
                }
                "/logout" => SIGNED_IN.store(false, Ordering::Relaxed),
                "/limit" if !self.limit_spent => {
                    // Nothing after it is done any more, as with a real program whose quota runs out.
                    self.limited = Some(rest.trim().parse().unwrap_or(60));
                    self.inbox.clear();
                }
                "/limit" => {}
                "/crash" => bail!(human!("sim.crash")),
                _ if FRAME.iter().any(|f| line.starts_with(f)) || line.trim().is_empty() => {}
                _ => plain.push(line),
            }
        }
        if !acted {
            self.say(&human!("sim.echo", text = plain.join("\n"))).await;
        }
        Ok(())
    }

    async fn say(&self, text: &str) {
        for piece in text.split_inclusive([' ', '\n']) {
            self.out.send(AgentEvent::TextDelta { text: piece.to_owned() });
            sleep(PACE).await;
        }
        self.out.send(AgentEvent::Message { text: text.to_owned() });
    }

    /// Calls a tool through the same MCP endpoint as the real harnesses.
    async fn call(&mut self, tool: &str, args: &str) -> Result<String> {
        self.calls += 1;
        let id = format!("c{}", self.calls);
        self.out.send(AgentEvent::ToolStarted { id: id.clone(), name: tool.into(), detail: args.into() });
        let arguments: Value = serde_json::from_str(args).context("arguments are not JSON")?;
        let body = json!({"jsonrpc": "2.0", "id": self.calls, "method": "tools/call",
                          "params": {"name": tool, "arguments": arguments}});
        let answer = post(&self.launch.mcp_url, &self.launch.mcp_token, &body).await?;
        let text = answer["result"]["content"][0]["text"].as_str().unwrap_or_default().to_owned();
        let ok = answer["result"]["isError"] == false;
        let images = self.launch.images.collect(&answer["result"]["content"]);
        self.out.send(AgentEvent::ToolFinished { id, ok, output: text.clone(), images });
        Ok(text)
    }
}

fn epoch_millis() -> u64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

/// Smallest HTTP client that is good enough for our own hub.
async fn post(url: &str, token: &str, body: &Value) -> Result<Value> {
    let rest = url.strip_prefix("http://").context("only http")?;
    let (host, path) = rest.split_once('/').context("path missing")?;
    let body = body.to_string();
    let head = format!(
        "POST /{path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut stream = TcpStream::connect(host).await?;
    stream.write_all((head + &body).as_bytes()).await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    let (_, json) = answer.split_once("\r\n\r\n").context("incomplete answer")?;
    Ok(serde_json::from_str(json)?)
}
