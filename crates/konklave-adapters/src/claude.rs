//! Claude Code through `claude -p` with line-based JSON in both directions.

use crate::images::Images;
use crate::platform::{program, rule_path, write_private};
use crate::process::{JsonProcess, control};
use crate::{
    Launch, MCP_NAME, MCP_TIMEOUT_S, Out, clip, compacted, compacting, epoch_ms, percent, role_text, used,
};
use anyhow::{Result, bail};
use konklave_core::text::ui_language;
use konklave_core::{
    Access, AgentCommand, AgentEvent, Choice, ImageId, Limit, ModelInfo, PromptLang, Tokens, TurnStatus, human,
    prompt,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedReceiver;

/// Tools that are refused without asking at the "read" access level.
const WRITING_TOOLS: [&str; 3] = ["Write", "Edit", "NotebookEdit"];

/// Tools that run commands. Those can write as well, but nobody can tell from the outside.
const SHELLS: [&str; 2] = ["Bash", "PowerShell"];

/// Tool with which Claude asks the human something.
const QUESTION: &str = "AskUserQuestion";

const NAME: &str = "Claude Code";

/// Request id for the quotas. Their answer arrives among the other lines, nobody waits for it.
const USAGE: &str = "konklave-usage";
/// Id of the question how full the context is.
const CONTEXT: &str = "konklave-context";

pub async fn run(launch: Launch, out: Out, mut commands: UnboundedReceiver<AgentCommand>) -> Result<()> {
    let private = |name: String, content: &str| write_private(&launch.runtime_dir, &name, content);
    let config = private(format!("mcp-{}.json", launch.name), &server_config(&launch)?.to_string())?;
    let role = private(format!("role-{}.md", launch.name), &role_text(&launch))?;
    let process = JsonProcess::spawn(NAME, command(&launch, &config, &role))?;
    let state = State {
        language: launch.language,
        access: launch.access,
        project: launch.cwd.clone(),
        counted: launch.resume.is_none().then(Tokens::default),
        ..State::new(launch.images.clone())
    };
    let asking = WRITING_TOOLS.map(str::to_owned).to_vec();
    let mut session = Session { process, state, out, default_model: None, effort_set: false, asking };
    let result = session.run(launch.choice, launch.resume.is_some(), &mut commands).await;
    session.process.shutdown().await;
    let _ = std::fs::remove_file(config);
    let _ = std::fs::remove_file(role);
    result
}

/// Asks Claude Code for models and effort levels without starting a turn.
pub async fn catalog(cwd: &Path) -> Result<Vec<ModelInfo>> {
    let mut command = Command::new(program("claude"));
    command
        .current_dir(cwd)
        .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
        .arg("--no-session-persistence");
    let mut process = JsonProcess::spawn(NAME, command)?;
    let answer = process.ask("models", json!({"subtype": "initialize"})).await;
    process.shutdown().await;
    let answer = answer?.0.map_err(anyhow::Error::msg)?;
    Ok(models(&answer["models"]))
}

fn models(list: &Value) -> Vec<ModelInfo> {
    let model = |m: &Value| ModelInfo {
        id: str_of(&m["value"]),
        name: versioned(str_of(&m["displayName"]), m["resolvedModel"].as_str().unwrap_or_default()),
        description: str_of(&m["description"]),
        resolves_to: m["resolvedModel"].as_str().map(str::to_owned),
        efforts: m["supportedEffortLevels"].as_array().into_iter().flatten().map(str_of).collect(),
        default_effort: None,
    };
    // "default" is the same as no choice, and the interface offers that itself.
    list.as_array().into_iter().flatten().filter(|m| m["value"] != "default").map(model).collect()
}

/// Newer versions of Claude Code only say "Opus". Which one it is stands in the full name, like `claude-opus-5-6`.
fn versioned(name: String, model: &str) -> String {
    let id = model.strip_prefix("claude-").and_then(|id| id.split('[').next()).unwrap_or_default();
    let (family, rest) = id.split_once('-').unwrap_or_default();
    // A date may follow the version.
    let number = |part: &&str| part.len() <= 2 && part.parse::<u8>().is_ok();
    let version = rest.split('-').take_while(number).collect::<Vec<_>>().join(".");
    match name.split_at_checked(family.len()) {
        Some((start, end))
            if !version.is_empty() && start.eq_ignore_ascii_case(family) && !name.contains(&version) =>
        {
            format!("{start} {version}{end}")
        }
        _ => name,
    }
}

struct Session {
    process: JsonProcess,
    state: State,
    out: Out,
    /// Model from the user's settings, to return to the default.
    default_model: Option<String>,
    /// Konklave has already set an effort level and has to clear it to return to the default.
    effort_set: bool,
    /// Rules for what Claude Code asks about first, as they were last set.
    asking: Vec<String>,
}

impl Session {
    async fn run(
        &mut self,
        choice: Choice,
        resumed: bool,
        commands: &mut UnboundedReceiver<AgentCommand>,
    ) -> Result<()> {
        match self.ask(json!({"subtype": "get_settings"})).await? {
            Ok(settings) => {
                self.default_model = settings["effective"]["model"].as_str().map(str::to_owned);
                if choice == Choice::default() {
                    self.out.send(AgentEvent::Configured(applied(&settings)));
                }
            }
            Err(e) => tracing::warn!("Claude Code does not report its settings: {e}"),
        }
        if choice != Choice::default() {
            self.configure(&choice).await?;
        }
        // Claude only names the session id with the first turn.
        self.out.send(AgentEvent::Ready { session_id: None });
        self.ask_usage().await;
        if resumed {
            // Otherwise it would only be known after the next turn.
            self.process.write(&control(CONTEXT, json!({"subtype": "get_context_usage"}))).await?;
        }
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    None | Some(AgentCommand::Shutdown) => return Ok(()),
                    Some(AgentCommand::Configure(choice)) => self.configure(&choice).await?,
                    Some(AgentCommand::AskLimits) => self.ask_usage().await,
                    Some(command) => {
                        match &command {
                            AgentCommand::StartTurn { write, commands, .. } => {
                                self.guard_shell(*write || *commands).await?;
                            }
                            AgentCommand::Rights { write } => self.guard_shell(*write).await?,
                            _ => {}
                        }
                        if let Some(line) = self.state.command(command) {
                            self.process.write(&line).await?;
                        }
                    }
                },
                line = self.process.read() => match line? {
                    Some(line) => self.handle(&line).await?,
                    None => bail!(self.process.exit_reason().await),
                },
            }
        }
    }

    async fn handle(&mut self, line: &Value) -> Result<()> {
        let (events, answer) = self.state.line(line);
        let finished = events.iter().any(|e| matches!(e, AgentEvent::TurnFinished { .. }));
        events.into_iter().for_each(|e| self.out.send(e));
        if let Some(answer) = answer {
            self.process.write(&answer).await?;
        }
        if finished {
            self.ask_usage().await;
        }
        Ok(())
    }

    /// Asks for the quotas of the account. Uses none of them. By itself, Claude Code only reports them during a
    /// turn, and never the one for a single model.
    async fn ask_usage(&mut self) {
        // `detached`: a slow answer does not hold up the next turn.
        let request = json!({"subtype": "get_usage", "skip_behaviors": true, "detached": true});
        // If the program is gone, the next read explains it better.
        if let Err(e) = self.process.write(&control(USAGE, request)).await {
            tracing::debug!("{e:#}");
        }
    }

    async fn ask(&mut self, request: Value) -> Result<Result<Value, String>> {
        self.state.requests += 1;
        let id = format!("konklave-{}", self.state.requests);
        let (answer, between) = self.process.ask(&id, request).await?;
        for line in between {
            self.handle(&line).await?;
        }
        Ok(answer)
    }

    /// Shell commands that the settings of the user allow run without a question. Without the write permission,
    /// the human has to see them first, because they could change files.
    async fn guard_shell(&mut self, write: bool) -> Result<()> {
        let mut asking = WRITING_TOOLS.map(str::to_owned).to_vec();
        if !write {
            // Every time anew: the human may have allowed more in the meantime.
            match self.ask(json!({"subtype": "get_settings"})).await? {
                Ok(settings) => asking.extend(shell_rules(&settings["effective"]["permissions"]["allow"])),
                Err(_) => asking.extend(SHELLS.map(str::to_owned)),
            }
        }
        if asking == self.asking {
            return Ok(());
        }
        // In its own sandbox, Claude Code would allow commands by itself.
        let sandbox = if write { Value::Null } else { json!({"autoAllowBashIfSandboxed": false}) };
        let settings = json!({"permissions": {"ask": asking}, "sandbox": sandbox});
        match self.ask(json!({"subtype": "apply_flag_settings", "settings": settings})).await? {
            Ok(_) => self.asking = asking,
            Err(reason) => {
                self.out.send(AgentEvent::Notice { text: human!("program.shell_open", reason = reason) });
            }
        }
        Ok(())
    }

    /// Switches model and effort and reads back what really applies.
    async fn configure(&mut self, choice: &Choice) -> Result<()> {
        let model = choice.model.as_ref().or(self.default_model.as_ref());
        let mut problem = self.ask(json!({"subtype": "set_model", "model": model})).await?.err();
        if problem.is_none() && (choice.effort.is_some() || self.effort_set) {
            self.effort_set = choice.effort.is_some();
            let settings = json!({"effortLevel": choice.effort});
            problem = self.ask(json!({"subtype": "apply_flag_settings", "settings": settings})).await?.err();
        }
        let using = match self.ask(json!({"subtype": "get_settings"})).await? {
            Ok(settings) => applied(&settings),
            Err(_) => choice.clone(),
        };
        // Claude Code skips an unknown effort level without an error.
        if problem.is_none() && choice.effort.is_some() && using.effort != choice.effort {
            let effort = choice.effort.as_deref().unwrap_or_default();
            problem = Some(human!("effort.invalid", effort = effort));
        }
        match problem {
            Some(reason) => self.out.send(AgentEvent::ChoiceRejected { reason }),
            None => self.out.send(AgentEvent::Configured(using)),
        }
        Ok(())
    }
}

/// The rules among `allow` that concern the shell, such as `Bash(npm run *)`.
fn shell_rules(allow: &Value) -> Vec<String> {
    let rules = allow.as_array().into_iter().flatten().filter_map(Value::as_str);
    let shell = |rule: &&str| SHELLS.contains(&rule.split('(').next().unwrap_or_default());
    rules.filter(shell).map(str::to_owned).collect()
}

fn applied(settings: &Value) -> Choice {
    let get = |key: &str| settings["applied"][key].as_str().map(str::to_owned);
    Choice { model: get("model"), effort: get("effort") }
}

fn command(launch: &Launch, config: &Path, role: &Path) -> Command {
    let mut command = Command::new(program("claude"));
    let shared = rule_path(launch.images.shared());
    let copies = rule_path(&launch.copies);
    let trusted = launch.servers.iter().filter(|s| s.trusted).map(|s| format!(",mcp__{}", s.name));
    let trusted = trusted.collect::<String>();
    command
        .current_dir(&launch.cwd)
        .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json"])
        .args(["--verbose", "--include-partial-messages", "--permission-prompt-tool", "stdio"])
        // Read only. With --add-dir, Claude Code would also load skills that another model put there.
        .args(["--allowedTools", &format!("Read({shared}/**),Read({copies}/**),mcp__{MCP_NAME}{trusted}")])
        .arg("--mcp-config")
        .arg(config)
        // As a file: npm installs a batch file on Windows, and those do not take arguments with line breaks.
        .arg("--append-system-prompt-file")
        .arg(role)
        // Always "manual": the hub decides what goes without asking, because that can change with every turn.
        .args(["--permission-mode", "manual"])
        // Without this rule, a `Write` allowed in the user's settings would never reach the hub.
        .args(["--settings", &json!({"permissions": {"ask": WRITING_TOOLS}}).to_string()])
        .env("MCP_TOOL_TIMEOUT", (MCP_TIMEOUT_S * 1000).to_string());
    if let Some(session) = &launch.resume {
        command.args(["--resume", session]);
    } else if launch.fleeting {
        command.arg("--no-session-persistence");
    }
    command
}

/// MCP servers in the format of Claude Code, which the Abacus CLI reads as well.
pub(crate) fn server_config(launch: &Launch) -> Result<Value> {
    let mut servers = serde_json::Map::new();
    for server in &launch.servers {
        server.check(ui_language()).map_err(anyhow::Error::msg)?;
        let config = match &server.url {
            Some(url) => {
                let token = server.token_env.iter().map(|name| ("Authorization", format!("Bearer ${{{name}}}")));
                json!({"type": "http", "url": url, "headers": token.collect::<HashMap<_, _>>()})
            }
            None => {
                let value = |(name, value): (&String, &Option<String>)| {
                    (name.clone(), value.clone().unwrap_or_else(|| format!("${{{name}}}")))
                };
                let env: HashMap<_, _> = server.env.iter().map(value).collect();
                json!({"command": server.command[0], "args": server.command[1..], "env": env})
            }
        };
        servers.insert(server.name.clone(), config);
    }
    servers.insert(
        MCP_NAME.into(),
        json!({
            "type": "http",
            "url": launch.mcp_url,
            "headers": {"Authorization": format!("Bearer {}", launch.mcp_token)},
        }),
    );
    Ok(json!({"mcpServers": servers}))
}

struct State {
    language: PromptLang,
    access: Access,
    project: PathBuf,
    /// May write in the project during this turn.
    write: bool,
    /// Without that right, commands are still free at the level "full".
    commands: bool,
    /// Own copy of the project for this turn. There it may write without asking.
    tree: Option<PathBuf>,
    session: Option<String>,
    interrupted: bool,
    requests: u64,
    /// Size of the context at the last model call.
    context: Option<u64>,
    /// What Claude Code has reported for the session so far. `None`: continued, the earlier sum is unknown.
    counted: Option<Tokens>,
    limit_reached: bool,
    /// Quotas as last reported.
    limits: Vec<Limit>,
    /// Open approvals: id → tool input, which Claude expects back.
    approvals: HashMap<String, Value>,
    /// Entry of the compaction that is running.
    compaction: Option<String>,
    compactions: u64,
    images: Images,
}

impl State {
    fn new(images: Images) -> Self {
        State {
            language: PromptLang::default(),
            access: Access::Ask,
            project: PathBuf::new(),
            write: false,
            commands: false,
            tree: None,
            session: None,
            interrupted: false,
            requests: 0,
            context: None,
            counted: None,
            limit_reached: false,
            limits: Vec::new(),
            approvals: HashMap::new(),
            compaction: None,
            compactions: 0,
            images,
        }
    }

    fn command(&mut self, command: AgentCommand) -> Option<Value> {
        match command {
            AgentCommand::StartTurn { text, images, write, commands, tree } => {
                (self.write, self.commands, self.tree) = (write, commands, tree);
                Some(self.user(&text, &images))
            }
            AgentCommand::Inject { text, images } => Some(self.user(&text, &images)),
            AgentCommand::Rights { write } => {
                (self.write, self.tree) = (write, None);
                None
            }
            AgentCommand::Interrupt => {
                self.interrupted = true;
                self.requests += 1;
                Some(control(&format!("konklave-{}", self.requests), json!({"subtype": "interrupt"})))
            }
            AgentCommand::AnswerApproval { id, allow } => {
                let input = self.approvals.remove(&id)?;
                Some(permission(&id, allow, input, &prompt!(self.language, "approval.denied")))
            }
            // The session handles both of these itself.
            AgentCommand::Configure(_) | AgentCommand::AskLimits | AgentCommand::Shutdown => None,
        }
    }

    fn user(&self, text: &str, images: &[ImageId]) -> Value {
        let block = |id: &ImageId| {
            let (mime, data) = self.images.base64(id).inspect_err(|e| tracing::warn!("{e:#}")).ok()?;
            Some(json!({"type": "image", "source": {"type": "base64", "media_type": mime, "data": data}}))
        };
        let blocks: Vec<Value> = images.iter().filter_map(block).collect();
        // Claude only recognizes commands like `/compact` as plain text.
        let content = match blocks.is_empty() {
            true => json!(text),
            false => json!([&blocks[..], &[json!({"type": "text", "text": text})]].concat()),
        };
        json!({"type": "user", "message": {"role": "user", "content": content}})
    }

    /// What the turn has cost, including sub-agents and the small models on the side.
    fn tokens(&mut self, result: &Value) -> Tokens {
        let sum = |usage: &Value, input: [&str; 2], cached: &str, output: &str| {
            let of = |key: &str| usage[key].as_u64().unwrap_or(0);
            Tokens { input: of(input[0]) + of(input[1]), cached: of(cached), output: of(output) }
        };
        let models = result["modelUsage"].as_object().into_iter().flatten();
        let inputs = ["inputTokens", "cacheCreationInputTokens"];
        let session = models.map(|(_, usage)| sum(usage, inputs, "cacheReadInputTokens", "outputTokens")).sum();
        match self.counted.replace(session) {
            Some(before) => session.since(before),
            // The session total contains earlier runs. The turn alone lacks only the sub-agents.
            None => {
                let inputs = ["input_tokens", "cache_creation_input_tokens"];
                sum(&result["usage"], inputs, "cache_read_input_tokens", "output_tokens")
            }
        }
    }

    /// Opens the entry for a compaction, unless there already is one.
    fn compacting(&mut self) -> Option<AgentEvent> {
        if self.compaction.is_some() {
            return None;
        }
        self.compactions += 1;
        let id = format!("compact-{}", self.compactions);
        let event = compacting(&id);
        self.compaction = Some(id);
        Some(event)
    }

    /// Translates a line into events and, if needed, an immediate answer.
    fn line(&mut self, line: &Value) -> (Vec<AgentEvent>, Option<Value>) {
        // Lines from sub-agents do not belong in the dialog.
        if line["parent_tool_use_id"].is_string() {
            return (vec![], None);
        }
        let mut events = Vec::new();
        match line["type"].as_str().unwrap_or_default() {
            "system" if line["subtype"] == "init" => {
                self.interrupted = false;
                let session = line["session_id"].as_str().map(str::to_owned);
                if session != self.session {
                    self.session.clone_from(&session);
                    events.push(AgentEvent::Ready { session_id: session });
                }
                events.push(AgentEvent::TurnStarted);
            }
            "system" if line["subtype"] == "status" && line["status"] == "compacting" => {
                events.extend(self.compacting());
            }
            "system" if line["subtype"] == "status" && line["compact_result"] == "failed" => {
                let why = line["compact_error"].as_str().unwrap_or_default();
                events.extend(self.compaction.take().map(|id| compacted(&id, false, why)));
            }
            "system" if line["subtype"] == "compact_boundary" => {
                events.extend(self.compacting());
                let tokens = |key: &str| line["compact_metadata"][key].as_u64();
                let (before, after) = (tokens("pre_tokens"), tokens("post_tokens"));
                self.context = after.or(self.context);
                let text = before.zip(after).map(|(before, after)| format!("{before} → {after} tokens"));
                let text = text.unwrap_or_default();
                events.extend(self.compaction.take().map(|id| compacted(&id, true, &text)));
            }
            "stream_event" => {
                let delta = &line["event"]["delta"];
                if delta["type"] == "text_delta"
                    && let Some(text) = delta["text"].as_str()
                {
                    events.push(AgentEvent::TextDelta { text: text.to_owned() });
                }
            }
            "rate_limit_event" => {
                let info = &line["rate_limit_info"];
                self.limit_reached = info["status"] == "rejected";
                let mut limits = windows(&info["unifiedWindows"]);
                if !limits.is_empty() {
                    // The quotas of single models are missing here, so the known ones stay.
                    limits.extend(self.limits.drain(..).filter(|l| l.model.is_some()));
                    self.limits.clone_from(&limits);
                    events.push(AgentEvent::Limits(limits));
                }
            }
            "control_response" if line["response"]["request_id"] == USAGE => {
                // Empty with an API key, or if the program could not reach the account. An old one refuses.
                let limits = usage(&line["response"]["response"]["rate_limits"]);
                if !limits.is_empty() {
                    self.limits.clone_from(&limits);
                    events.push(AgentEvent::Limits(limits));
                }
            }
            "control_response" if line["response"]["request_id"] == CONTEXT => {
                let usage = &line["response"]["response"];
                let percent = percent(usage["totalTokens"].as_u64(), usage["maxTokens"].as_u64());
                events.extend(percent.map(|percent| AgentEvent::ContextUsed { percent }));
            }
            "assistant" => {
                let usage = &line["message"]["usage"];
                let parts =
                    ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens"];
                let size = parts.iter().filter_map(|key| usage[key].as_u64()).sum();
                // Messages of the program itself, for example about a compaction, count nothing.
                self.context = Some(size).filter(|size| *size > 0).or(self.context);
                for block in line["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("text") => events.push(AgentEvent::Message { text: str_of(&block["text"]) }),
                        Some("tool_use") => events.push(AgentEvent::ToolStarted {
                            id: str_of(&block["id"]),
                            name: str_of(&block["name"]),
                            detail: describe(&block["input"]),
                        }),
                        _ => {}
                    }
                }
            }
            "user" => {
                for block in line["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_result" {
                        events.push(AgentEvent::ToolFinished {
                            id: str_of(&block["tool_use_id"]),
                            ok: block["is_error"] != true,
                            output: text_of(&block["content"]),
                            images: self.images.collect(&block["content"]),
                        });
                    }
                }
            }
            "control_request" if line["request"]["subtype"] == "can_use_tool" => {
                let id = str_of(&line["request_id"]);
                let tool = str_of(&line["request"]["tool_name"]);
                let input = line["request"]["input"].clone();
                if WRITING_TOOLS.contains(&tool.as_str()) {
                    let file = file_of(&input);
                    let tree = self.tree.as_deref();
                    let free = |dir: &Path| self.access != Access::Read && inside(dir, file);
                    if free(self.images.shared()) || tree.is_some_and(free) {
                        return (events, Some(permission(&id, true, input, "")));
                    }
                    if !self.write && !below(tree, self.access, file) {
                        let why = refusal(self.language, tree);
                        return (events, Some(permission(&id, false, input, &why)));
                    }
                    if self.access.unattended() && inside(&self.project, file_of(&input)) {
                        return (events, Some(permission(&id, true, input, "")));
                    }
                }
                if tool == QUESTION {
                    // Its own dialog would reach nobody. Decisions have a place of their own in the room.
                    let why = prompt!(self.language, "question.use_decision");
                    return (events, Some(permission(&id, false, input, &why)));
                }
                // Without the write permission, commands still go to the human: they could change the project while
                // somebody else is writing. Not so for a helper whose lead holds it.
                if self.access == Access::Full && (self.write || self.commands) {
                    return (events, Some(permission(&id, true, input, "")));
                }
                events.push(AgentEvent::ApprovalRequested {
                    id: id.clone(),
                    title: tool,
                    detail: describe(&input),
                });
                self.approvals.insert(id, input);
            }
            "control_cancel_request" => {
                let id = str_of(&line["request_id"]);
                if self.approvals.remove(&id).is_some() {
                    events.push(AgentEvent::ApprovalExpired { id });
                }
            }
            "result" => {
                self.approvals.clear();
                events.extend(self.compaction.take().map(|id| compacted(&id, false, "")));
                let failed = line["is_error"] == true || line["subtype"] != "success";
                let (status, error) = if std::mem::take(&mut self.interrupted) {
                    (TurnStatus::Interrupted, None)
                } else if failed {
                    let text = line["result"].as_str().filter(|t| !t.is_empty());
                    let text = text.or(line["subtype"].as_str());
                    let text = text.map_or_else(|| human!("program.unknown_error"), str::to_owned);
                    (TurnStatus::Failed, Some(clip(&text, 500)))
                } else {
                    (TurnStatus::Completed, None)
                };
                // Sub-agents use other models, the largest window is the relevant one.
                let windows = line["modelUsage"].as_object().into_iter().flatten();
                let window = windows.filter_map(|(_, usage)| usage["contextWindow"].as_u64()).max();
                events.extend(percent(self.context, window).map(|percent| AgentEvent::ContextUsed { percent }));
                events.extend(used(self.tokens(line)));
                if status == TurnStatus::Failed && std::mem::take(&mut self.limit_reached) {
                    events.push(AgentEvent::LimitReached);
                }
                events.push(AgentEvent::TurnFinished { status, error });
            }
            _ => {}
        }
        (events, None)
    }
}

const WEEK: u64 = 10_080;
const WINDOWS: [(&str, u64); 2] = [("five_hour", 300), ("seven_day", WEEK)];

/// Quotas as `rate_limit_event` reports them: shares up to 1, times in seconds.
fn windows(windows: &Value) -> Vec<Limit> {
    let window = |(key, minutes): (&str, u64)| {
        let window = windows.get(key)?;
        Some(Limit {
            minutes,
            model: None,
            used_percent: (window["utilization"].as_f64()?.clamp(0.0, 1.0) * 100.0).round() as u8,
            resets_at: window["resetsAt"].as_u64().map(|s| s * 1000),
        })
    };
    WINDOWS.into_iter().filter_map(window).collect()
}

/// Quotas as `get_usage` reports them: percentages, times as text, in addition the weekly ones of single models.
fn usage(limits: &Value) -> Vec<Limit> {
    let limit = |minutes: u64, model: Option<String>, window: &Value| {
        Some(Limit {
            minutes,
            model,
            used_percent: window["utilization"].as_f64()?.clamp(0.0, 100.0).round() as u8,
            resets_at: window["resets_at"].as_str().and_then(epoch_ms),
        })
    };
    let account = WINDOWS.into_iter().filter_map(|(key, minutes)| limit(minutes, None, &limits[key]));
    let models = limits["model_scoped"].as_array().into_iter().flatten();
    account.chain(models.filter_map(|m| limit(WEEK, Some(str_of(&m["display_name"])), m))).collect()
}

fn file_of(input: &Value) -> Option<&str> {
    input["file_path"].as_str().or(input["notebook_path"].as_str())
}

/// May this file be changed without asking? Links and ".." count with their real target.
///
/// Hidden files such as `.git/hooks` or `.claude/settings.json` start programs. Those always need the
/// approval of the human.
pub(crate) fn inside(project: &Path, path: Option<&str>) -> bool {
    within(project, path, false)
}

fn within(project: &Path, path: Option<&str>, with_hidden: bool) -> bool {
    let Some(path) = path.map(Path::new).filter(|p| p.is_absolute()) else { return false };
    let hidden = |c: Component| !with_hidden && c.as_os_str().to_string_lossy().starts_with('.');
    if path.strip_prefix(project).is_ok_and(|rest| rest.components().any(hidden)) {
        return false;
    }
    if path.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    let Ok(project) = project.canonicalize() else { return false };
    // New files do not exist yet, so the nearest existing folder above counts.
    let existing = path.ancestors().find(|p| p.symlink_metadata().is_ok());
    let real = existing.and_then(|p| p.canonicalize().ok());
    real.is_some_and(|p| p.strip_prefix(&project).is_ok_and(|rest| !rest.components().any(hidden)))
}

/// Files of the own copy, also hidden ones. About those the access level or the human decides.
pub(crate) fn below(tree: Option<&Path>, access: Access, file: Option<&str>) -> bool {
    access != Access::Read && tree.is_some_and(|tree| within(tree, file, true))
}

/// Why a model may not write to this place.
pub(crate) fn refusal(language: PromptLang, tree: Option<&Path>) -> String {
    match tree {
        Some(tree) => prompt!(language, "tree.outside", path = tree.display()),
        None => prompt!(language, "write.refused"),
    }
}

fn permission(id: &str, allow: bool, input: Value, why: &str) -> Value {
    let answer = if allow {
        json!({"behavior": "allow", "updatedInput": input})
    } else {
        json!({"behavior": "deny", "message": why})
    };
    json!({"type": "control_response",
           "response": {"subtype": "success", "request_id": id, "response": answer}})
}

pub(crate) fn str_of(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// Result of a tool: text or a list of blocks.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// The essence of a call, otherwise the whole input. Not shortened for approvals.
pub(crate) fn describe(input: &Value) -> String {
    let Some(map) = input.as_object() else { return String::new() };
    let only = |key: &str| map.get(key).and_then(Value::as_str).map(str::to_owned);
    if let Some(command) = only("command") {
        return command;
    }
    if map.len() == 1
        && let Some(text) = map.values().next().and_then(Value::as_str)
    {
        return text.to_owned();
    }
    if let (Some(path), Some(content)) = (only("file_path"), only("content")) {
        return format!("{path}\n\n{content}");
    }
    if let (Some(path), Some(old), Some(new)) = (only("file_path"), only("old_string"), only("new_string")) {
        return format!("{path}\n\n- {}\n+ {}", old.replace('\n', "\n- "), new.replace('\n', "\n+ "));
    }
    if map.is_empty() { String::new() } else { input.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap();
        let dir = root.join("target/tests/claude");
        State::new(Images::open(dir.clone(), dir.join("shared")).unwrap())
    }

    fn feed(state: &mut State, line: Value) -> Vec<AgentEvent> {
        state.line(&line).0
    }

    #[test]
    fn a_turn_becomes_events() {
        let mut state = state();
        let init = json!({"type": "system", "subtype": "init", "session_id": "s1", "model": "claude-x"});
        assert_eq!(
            feed(&mut state, init.clone()),
            [AgentEvent::Ready { session_id: Some("s1".into()) }, AgentEvent::TurnStarted]
        );
        assert_eq!(feed(&mut state, init), [AgentEvent::TurnStarted], "init comes with every turn");
        let delta = json!({"type": "stream_event", "event": {"type": "content_block_delta",
                           "delta": {"type": "text_delta", "text": "Hel"}}});
        assert_eq!(feed(&mut state, delta), [AgentEvent::TextDelta { text: "Hel".into() }]);
        let thinking = json!({"type": "stream_event", "event": {"delta": {"type": "thinking_delta",
                              "thinking": "secret"}}});
        assert_eq!(feed(&mut state, thinking), []);
        let tool = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls", "description": "x"}}]}});
        assert_eq!(
            feed(&mut state, tool),
            [AgentEvent::ToolStarted { id: "t1".into(), name: "Bash".into(), detail: "ls".into() }]
        );
        let done = json!({"type": "result", "subtype": "success", "is_error": false, "result": "Hello"});
        assert_eq!(
            feed(&mut state, done),
            [AgentEvent::TurnFinished { status: TurnStatus::Completed, error: None }]
        );
    }

    #[test]
    fn quota_and_context_are_reported() {
        let mut state = state();
        let event = json!({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected",
            "unifiedWindows": {"five_hour": {"utilization": 0.31, "resetsAt": 7}}}});
        let five = Limit { minutes: 300, model: None, used_percent: 31, resets_at: Some(7000) };
        assert_eq!(feed(&mut state, event), [AgentEvent::Limits(vec![five])]);
        feed(
            &mut state,
            json!({"type": "assistant", "message": {"content": [], "usage": {
            "input_tokens": 10, "cache_read_input_tokens": 80, "output_tokens": 10}}}),
        );
        let done = json!({"type": "result", "subtype": "success", "is_error": true, "result": "Limit",
                          "modelUsage": {"m": {"contextWindow": 1000}}});
        let events = feed(&mut state, done);
        assert_eq!(events[..2], [AgentEvent::ContextUsed { percent: 10 }, AgentEvent::LimitReached]);
    }

    #[test]
    fn the_quota_of_a_single_model_survives_the_events_of_a_turn() {
        let mut state = state();
        let answer = |limits| {
            json!({"type": "control_response", "response": {"subtype": "success", "request_id": USAGE,
                   "response": {"rate_limits_available": true, "rate_limits": limits}}})
        };
        let limit = |minutes, model: Option<&str>, used_percent| Limit {
            minutes,
            model: model.map(str::to_owned),
            used_percent,
            resets_at: Some(1000),
        };
        let window = |percent: f64| json!({"utilization": percent, "resets_at": "1970-01-01T00:00:01.5+00:00"});
        let mut fable = window(75.5);
        fable["display_name"] = json!("Fable");
        let all = json!({"five_hour": window(0.0), "seven_day": window(38.0), "seven_day_opus": null,
                         "model_scoped": [fable]});
        let week = limit(10_080, None, 38);
        let fable = limit(10_080, Some("Fable"), 76);
        assert_eq!(
            feed(&mut state, answer(all)),
            [AgentEvent::Limits(vec![limit(300, None, 0), week.clone(), fable.clone()])]
        );
        let event = |windows| json!({"type": "rate_limit_event", "rate_limit_info": {"unifiedWindows": windows}});
        let during = event(json!({"five_hour": {"utilization": 0.02, "resetsAt": 1},
                                  "seven_day": {"utilization": 0.38, "resetsAt": 1}}));
        assert_eq!(feed(&mut state, during), [AgentEvent::Limits(vec![limit(300, None, 2), week, fable])]);
        assert_eq!(feed(&mut state, event(Value::Null)), [], "without numbers, the known ones stay");
        assert_eq!(feed(&mut state, answer(Value::Null)), [], "there are no quotas with an API key");
    }

    #[test]
    fn a_continued_session_does_not_count_its_past_again() {
        let result = |total: u64, turn: u64| {
            json!({"type": "result", "subtype": "success",
                   "usage": {"input_tokens": 1, "cache_creation_input_tokens": turn, "output_tokens": 2},
                   "modelUsage": {"a": {"inputTokens": total, "cacheReadInputTokens": 5, "outputTokens": 7},
                                  "b": {"outputTokens": 1}}})
        };
        let used = |s: &mut State, line| {
            let events = feed(s, line);
            events.into_iter().find_map(|e| if let AgentEvent::TokensUsed(t) = e { Some(t) } else { None })
        };
        let mut fresh = state();
        fresh.counted = Some(Tokens::default());
        assert_eq!(used(&mut fresh, result(100, 9)), Some(Tokens { input: 100, cached: 5, output: 8 }));
        assert_eq!(used(&mut fresh, result(130, 9)), Some(Tokens { input: 30, cached: 0, output: 0 }));
        let mut continued = state();
        assert_eq!(used(&mut continued, result(100, 9)), Some(Tokens { input: 10, cached: 0, output: 2 }));
        assert_eq!(used(&mut continued, result(130, 9)), Some(Tokens { input: 30, cached: 0, output: 0 }));
    }

    #[test]
    fn the_catalog_keeps_what_the_choice_needs() {
        let list = json!([
            {"value": "default", "displayName": "Default"},
            {"value": "opus", "resolvedModel": "claude-opus-x", "displayName": "Opus X", "description": "d",
             "supportedEffortLevels": ["low", "max"]},
            {"value": "old", "displayName": "Old", "description": ""}]);
        let found = models(&list);
        assert_eq!(
            found.iter().map(|m| (m.id.as_str(), m.efforts.len())).collect::<Vec<_>>(),
            [("opus", 2), ("old", 0)]
        );
        assert!(found[0].is("claude-opus-x"));
    }

    #[test]
    fn a_model_is_shown_with_its_version() {
        for (name, model, shown) in [
            ("Opus", "claude-opus-5-6", "Opus 5.6"),
            ("Opus (1M context)", "claude-opus-5-6[1m]", "Opus 5.6 (1M context)"),
            ("Haiku", "claude-haiku-4-5-20251001", "Haiku 4.5"),
            ("Sonnet", "claude-sonnet-6", "Sonnet 6"),
            ("Opus 5.6", "claude-opus-5-6", "Opus 5.6"),
            ("Sonnet", "claude-3-5-sonnet-20241022", "Sonnet"),
            ("My model", "claude-opus-5-6", "My model"),
            ("Old", "", "Old"),
        ] {
            assert_eq!(versioned(name.into(), model), shown);
        }
    }

    #[test]
    fn a_compaction_is_shown_with_its_outcome() {
        let mut s = state();
        let status = |more: Value| {
            let mut line = json!({"type": "system", "subtype": "status", "status": null});
            line.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            line
        };
        let begins = status(json!({"status": "compacting"}));
        assert_eq!(feed(&mut s, begins.clone()), [compacting("compact-1")]);
        assert_eq!(feed(&mut s, status(json!({"compact_result": "success"}))), []);
        let boundary = json!({"type": "system", "subtype": "compact_boundary",
                              "compact_metadata": {"trigger": "auto", "pre_tokens": 90_000, "post_tokens": 10_000}});
        assert_eq!(feed(&mut s, boundary), [compacted("compact-1", true, "90000 → 10000 tokens")]);
        let synthetic = json!({"type": "assistant", "message": {"usage": {"input_tokens": 0, "output_tokens": 0},
                               "content": []}});
        feed(&mut s, synthetic);
        let done = json!({"type": "result", "subtype": "success", "is_error": false,
                          "modelUsage": {"m": {"contextWindow": 100_000}}});
        assert_eq!(feed(&mut s, done.clone())[0], AgentEvent::ContextUsed { percent: 10 }, "fresh right away");

        feed(&mut s, begins.clone());
        let failed = status(json!({"compact_result": "failed", "compact_error": "Not enough messages."}));
        assert_eq!(feed(&mut s, failed), [compacted("compact-2", false, "Not enough messages.")]);
        feed(&mut s, begins);
        assert_eq!(feed(&mut s, done)[0], compacted("compact-3", false, ""), "none stays open after a turn");
    }

    #[test]
    fn a_continued_session_tells_how_full_it_is() {
        let answer = |response: Value| json!({"type": "control_response", "response": response});
        let usage = json!({"totalTokens": 38_447, "maxTokens": 400_000});
        let known = answer(json!({"subtype": "success", "request_id": CONTEXT, "response": usage}));
        assert_eq!(feed(&mut state(), known), [AgentEvent::ContextUsed { percent: 9 }]);
        let refused = answer(json!({"subtype": "error", "request_id": CONTEXT, "error": "Unknown"}));
        assert_eq!(feed(&mut state(), refused), []);
    }

    #[test]
    fn an_interrupt_is_not_an_error() {
        let mut state = state();
        assert_eq!(state.command(AgentCommand::Interrupt).unwrap()["request"]["subtype"], "interrupt");
        let done = json!({"type": "result", "subtype": "error_during_execution", "is_error": true});
        assert_eq!(
            feed(&mut state, done.clone()),
            [AgentEvent::TurnFinished { status: TurnStatus::Interrupted, error: None }]
        );
        let events = feed(&mut state, done);
        assert!(matches!(&events[0], AgentEvent::TurnFinished { status: TurnStatus::Failed, .. }));
    }

    #[test]
    fn approvals_return_the_original_input() {
        let mut state = State { write: true, ..state() };
        let ask = json!({"type": "control_request", "request_id": "r1", "request": {
            "subtype": "can_use_tool", "tool_name": "Write",
            "input": {"file_path": "/a", "content": "new"}}});
        let events = feed(&mut state, ask.clone());
        assert!(matches!(&events[0], AgentEvent::ApprovalRequested { detail, .. } if detail == "/a\n\nnew"));
        let answer = state.command(AgentCommand::AnswerApproval { id: "r1".into(), allow: true }).unwrap();
        assert_eq!(answer["response"]["response"]["updatedInput"]["content"], "new");

        state.write = false;
        let (events, answer) = state.line(&ask);
        assert!(events.is_empty());
        assert_eq!(answer.unwrap()["response"]["response"]["behavior"], "deny");

        let mut share = ask.clone();
        share["request"]["input"]["file_path"] = json!(state.images.shared().join("draft.svg"));
        assert_eq!(state.line(&share).1.unwrap()["response"]["response"]["behavior"], "allow");
        state.access = Access::Read;
        assert_eq!(state.line(&share).1.unwrap()["response"]["response"]["behavior"], "deny");
    }

    #[test]
    fn full_access_never_asks_while_holding_the_write_permission() {
        let mut state = State { write: true, access: Access::Full, ..state() };
        let ask = |state: &mut State, tool: &str, input: Value| {
            let (events, answer) = state.line(&json!({"type": "control_request", "request_id": "r1", "request": {
                "subtype": "can_use_tool", "tool_name": tool, "input": input}}));
            assert_eq!(events.len(), usize::from(answer.is_none()));
            answer.map(|a| a["response"]["response"]["behavior"].clone())
        };
        let outside = || json!({"file_path": "/elsewhere/.hidden", "content": "x"});
        let command = || json!({"command": "cargo test"});
        assert_eq!(ask(&mut state, "Bash", command()).unwrap(), "allow");
        assert_eq!(ask(&mut state, "Write", outside()).unwrap(), "allow");
        assert_eq!(ask(&mut state, QUESTION, json!({"questions": []})).unwrap(), "deny", "there is a tool for it");

        state.command(AgentCommand::Rights { write: false });
        assert!(ask(&mut state, "Bash", command()).is_none(), "somebody else may be writing");
        assert_eq!(ask(&mut state, "Write", outside()).unwrap(), "deny");

        (state.write, state.access) = (true, Access::Auto);
        assert!(ask(&mut state, "Bash", command()).is_none());
    }

    #[test]
    fn an_own_copy_is_free_and_the_project_stays_closed() {
        let mut state = state();
        let tree = state.images.shared().with_file_name("tree");
        std::fs::create_dir_all(&tree).unwrap();
        let start = AgentCommand::StartTurn {
            text: "go".into(),
            images: vec![],
            write: false,
            commands: false,
            tree: Some(tree.clone()),
        };
        state.command(start);
        let write = |state: &mut State, file: PathBuf| {
            let (events, answer) = state.line(&json!({"type": "control_request", "request_id": "r1", "request": {
                "subtype": "can_use_tool", "tool_name": "Write", "input": {"file_path": file, "content": "x"}}}));
            assert_eq!(events.len(), usize::from(answer.is_none()));
            answer.map(|a| a["response"]["response"].clone())
        };
        assert_eq!(write(&mut state, tree.join("new.rs")).unwrap()["behavior"], "allow");
        let refused = write(&mut state, "/project/new.rs".into()).unwrap();
        assert!(refused["behavior"] == "deny" && refused["message"].as_str().unwrap().contains("tree"));
        assert!(write(&mut state, tree.join(".github/x.yml")).is_none(), "the human decides");
        state.access = Access::Read;
        assert_eq!(write(&mut state, tree.join("new.rs")).unwrap()["behavior"], "deny");
        state.access = Access::Ask;
        state.command(AgentCommand::Rights { write: false });
        assert_eq!(write(&mut state, tree.join("new.rs")).unwrap()["behavior"], "deny");
    }

    #[test]
    fn commands_of_a_helper_follow_its_lead_and_files_its_copy() {
        let mut state = State { access: Access::Full, ..state() };
        let tree = state.images.shared().with_file_name("helper-tree");
        std::fs::create_dir_all(&tree).unwrap();
        let start = |commands, tree| AgentCommand::StartTurn {
            text: "go".into(),
            images: vec![],
            write: false,
            commands,
            tree,
        };
        let ask = |state: &mut State, tool: &str, input: Value| {
            let (_, answer) = state.line(&json!({"type": "control_request", "request_id": "r1", "request": {
                "subtype": "can_use_tool", "tool_name": tool, "input": input}}));
            answer.map(|a| a["response"]["response"]["behavior"].clone())
        };
        let command = || json!({"command": "cargo test"});
        let file = |path: PathBuf| json!({"file_path": path, "content": "x"});
        state.command(start(true, Some(tree.clone())));
        assert_eq!(ask(&mut state, "Bash", command()).unwrap(), "allow");
        assert_eq!(ask(&mut state, "Write", file(tree.join("a.rs"))).unwrap(), "allow");
        assert_eq!(ask(&mut state, "Write", file(tree.join(".github/x.yml"))).unwrap(), "allow");
        assert_eq!(ask(&mut state, "Write", file("/project/a.rs".into())).unwrap(), "deny");
        assert_eq!(ask(&mut state, "Write", file(tree.join("../a.rs"))).unwrap(), "deny", "not a way out");
        for access in [Access::Read, Access::Ask, Access::Auto] {
            state.access = access;
            assert!(ask(&mut state, "Bash", command()).is_none(), "{access:?} asks, as with the lead");
        }
        state.access = Access::Full;
        state.command(start(true, None));
        assert_eq!(ask(&mut state, "Bash", command()).unwrap(), "allow");
        assert_eq!(ask(&mut state, "Write", file("/project/a.rs".into())).unwrap(), "deny");
        state.command(start(false, None));
        assert!(ask(&mut state, "Bash", command()).is_none(), "the lead may not write either");
    }

    #[test]
    fn only_shell_rules_are_turned_into_questions() {
        let allow = json!(["Bash(touch:*)", "Read", "Bash", "BashOutput", "PowerShell(rm *)", "mcp__x"]);
        assert_eq!(shell_rules(&allow), ["Bash(touch:*)", "Bash", "PowerShell(rm *)"]);
        assert!(shell_rules(&Value::Null).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn unattended_writing_ends_at_the_project() {
        let base = std::env::temp_dir().join(format!("konklave-inside-{}", std::process::id()));
        let project = base.join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::os::unix::fs::symlink(&base, project.join("out")).unwrap();
        std::os::unix::fs::symlink(base.join("missing"), project.join("dangling")).unwrap();
        let at = |path: PathBuf| inside(&project, path.to_str());
        assert!(at(project.join("src/new/deep.rs")));
        assert!(!at(base.join("outside.rs")));
        assert!(!at(project.join("../outside.rs")));
        assert!(!at(project.join("out/outside.rs")), "link to the outside");
        assert!(!at(project.join("dangling")), "link to nowhere");
        assert!(!at("src/relative.rs".into()));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn subagent_lines_are_ignored() {
        let line = json!({"type": "assistant", "parent_tool_use_id": "t1",
                          "message": {"content": [{"type": "text", "text": "internal"}]}});
        assert_eq!(feed(&mut state(), line), []);
    }
}
