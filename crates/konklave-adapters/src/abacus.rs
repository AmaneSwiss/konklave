//! Abacus.AI through `abacusai -p`. The same program also connects custom OpenAI-compatible endpoints.
//!
//! Frames and control requests resemble those of Claude Code, events and approvals are its own.

use crate::FILES_ONLY;
use crate::claude::{below, inside, refusal, server_config, str_of};
use crate::platform::{find, write_private};
use crate::process::{JsonProcess, control};
use crate::{
    Launch, MCP_NAME, MCP_TIMEOUT_S, Out, clip, compacted, compacting, epoch_ms, hide, percent, role_text, used,
};
use anyhow::{Context, Result, bail};
use konklave_core::{
    Access, AgentCommand, AgentEvent, Choice, ImageId, Limit, ModelInfo, Provider, Tokens, TurnStatus, human,
    prompt,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedReceiver;

const NAME: &str = "Abacus-CLI";
pub const PROGRAM: &str = "abacusai";

/// These groups would run on subscriptions of other vendors. Konklave has its own harnesses for them.
const SKIPPED_GROUPS: [&str; 2] = ["claude-code", "codex"];
const WRITING_REQUESTS: [&str; 4] =
    ["write_file", "edit_file", "write_outside_directory", "edit_outside_directory"];
/// The CLI reads the key of a custom endpoint from the environment. Only its own process receives this one.
const KEY_VARIABLE: &str = "KONKLAVE_ENDPOINT_KEY";
/// Replacing anything shorter would mostly hit ordinary words.
const SHORTEST_SECRET: usize = 8;
const WRITING_TOOLS: [&str; 3] = ["Edit", "Write", "Delete"];

pub async fn run(mut launch: Launch, out: Out, mut commands: UnboundedReceiver<AgentCommand>) -> Result<()> {
    launch.mcp_url = format!("{}?{FILES_ONLY}", launch.mcp_url);
    let servers = server_config(&launch)?.to_string();
    let mcp = write_private(&launch.runtime_dir, &format!("mcp-{}.json", launch.name), &servers)?;
    // If the endpoint lists no models, it helps to enter the wanted one for it.
    let declared = launch.choice.model.as_deref().filter(|_| launch.provider.is_some());
    let mut session = match Session::open(&launch, &mcp, None).await? {
        Ok(session) => session,
        Err(reason) if declared.is_some() => {
            Session::open(&launch, &mcp, declared).await?.map_err(|_| anyhow::anyhow!(reason))?
        }
        Err(reason) => bail!(reason),
    };
    let result = session.run(&launch.choice, &out, &mut commands).await;
    session.process.shutdown().await;
    for name in [format!("mcp-{}.json", launch.name), format!("settings-{}.json", launch.name)] {
        let _ = std::fs::remove_file(launch.runtime_dir.join(name));
    }
    result
}

/// Models of Abacus.AI, or those of a custom endpoint.
pub async fn catalog(
    cwd: &Path,
    provider: Option<&Provider>,
    key: Option<&str>,
    runtime_dir: &Path,
) -> Result<Vec<ModelInfo>> {
    // Two queries can run at the same time. Agent names contain no dot.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!("catalog.{}.json", NEXT.fetch_add(1, Ordering::Relaxed));
    let settings = write_private(runtime_dir, &name, &settings(provider, key.is_some(), None).to_string())?;
    let mut command = base_command(cwd)?;
    command.envs(key.map(|key| (KEY_VARIABLE, key)));
    command.arg("--settings").arg(&settings);
    let mut process = JsonProcess::spawn(NAME, command)?;
    let answer = process.ask("models", json!({"subtype": "initialize"})).await;
    process.shutdown().await;
    let _ = std::fs::remove_file(settings);
    let models = answer?.0.map_err(anyhow::Error::msg)?;
    let secrets = [key.map(str::to_owned)];
    models_of(&models, provider).map_err(|e| anyhow::anyhow!(hide(&e, &secrets)))
}

fn models_of(initialized: &Value, provider: Option<&Provider>) -> Result<Vec<ModelInfo>, String> {
    let groups = initialized["models"]["groups"].as_array().cloned().unwrap_or_default();
    let wanted = |g: &&Value| match provider {
        Some(provider) => g["id"] == provider.id.as_str(),
        None => !SKIPPED_GROUPS.iter().any(|id| g["id"] == *id),
    };
    let model = |group: &Value, m: &Value| ModelInfo {
        id: str_of(&m["id"]),
        name: str_of(&m["name"]),
        description: str_of(&group["label"]),
        ..ModelInfo::default()
    };
    let groups: Vec<&Value> = groups.iter().filter(wanted).collect();
    let in_group = |g: &&Value| {
        g["models"].as_array().cloned().unwrap_or_default().iter().map(|m| model(g, m)).collect::<Vec<_>>()
    };
    let models: Vec<ModelInfo> = groups.iter().flat_map(in_group).collect();
    match provider {
        Some(provider) if models.is_empty() => {
            let reason = groups.first().and_then(|g| g["reason"].as_str());
            let reason = reason.map_or_else(|| human!("endpoint.no_list"), str::to_owned);
            Err(explain(&provider.base_url, &reason))
        }
        _ => Ok(models),
    }
}

/// The most common reasons in plain words, everything else as the CLI puts it.
fn explain(url: &str, reason: &str) -> String {
    let has = |words: &[&str]| words.iter().any(|w| reason.contains(w));
    if has(&["ECONNREFUSED", "ENOTFOUND", "Could not reach", "Nothing is answering", "timed out"]) {
        human!("endpoint.silent", url = url)
    } else if has(&["401", "403"]) {
        human!("endpoint.denied", url = url)
    } else {
        human!("endpoint.no_models", url = url, reason = reason)
    }
}

fn base_command(cwd: &Path) -> Result<Command> {
    let program = find(PROGRAM).with_context(|| human!("program.missing", program = PROGRAM))?;
    let mut command = Command::new(program);
    command.current_dir(cwd).args(["-p", "--input-format", "stream-json", "--output-format", "stream-json"]);
    Ok(command)
}

fn settings(provider: Option<&Provider>, has_key: bool, declared: Option<&str>) -> Value {
    let mut settings = json!({
        // Without this rule, an `Edit` allowed in the user's settings would never reach the hub.
        "permissions": {"ask": WRITING_TOOLS},
        "toolTimeoutMs": MCP_TIMEOUT_S * 1000,
    });
    if let Some(provider) = provider {
        let mut config = json!({
            "npm": "@ai-sdk/openai-compatible",
            "format": "openai-compatible",
            "options": {"baseURL": provider.base_url, "name": provider.id},
        });
        let variable = has_key.then_some(KEY_VARIABLE).or(provider.key_env.as_deref());
        if let Some(key) = variable {
            config["apiKeyEnvVar"] = json!(key);
        }
        if let Some(model) = declared {
            config["models"] = json!([model.strip_prefix(&format!("{}/", provider.id)).unwrap_or(model)]);
        }
        settings["providers"] = json!({&provider.id: config});
        // Whoever picks a custom endpoint wants Abacus.AI to know nothing about it.
        settings["localOnly"] = json!(true);
    }
    settings
}

struct Session {
    process: JsonProcess,
    state: State,
    /// Applies as long as the human has not chosen anything.
    default_model: String,
    provider: Option<Provider>,
}

impl Session {
    /// The inner error says why the endpoint names no model.
    async fn open(launch: &Launch, mcp: &Path, declared: Option<&str>) -> Result<Result<Self, String>> {
        let provider = launch.provider.clone();
        let name = format!("settings-{}.json", launch.name);
        let settings = settings(provider.as_ref(), launch.key.is_some(), declared).to_string();
        let settings = write_private(&launch.runtime_dir, &name, &settings)?;
        let mut process = JsonProcess::spawn(NAME, command(launch, mcp, &settings)?)?;
        let (answer, _) = process.ask("start", json!({"subtype": "initialize"})).await?;
        let answer = answer.map_err(anyhow::Error::msg)?;
        let default_model = match &provider {
            None => str_of(&answer["model"]),
            Some(_) => match models_of(&answer, provider.as_ref()) {
                Ok(models) => models[0].id.clone(),
                Err(reason) => {
                    process.shutdown().await;
                    return Ok(Err(reason));
                }
            },
        };
        let state = State {
            launch: launch.clone(),
            write: false,
            commands: false,
            tree: None,
            session: None,
            // After a restart as well: the role text may be in another language by now.
            introduction: true,
            interrupted: false,
            requests: 0,
            text: String::new(),
            tools: HashSet::new(),
            approvals: HashMap::new(),
        };
        Ok(Ok(Session { process, state, default_model, provider }))
    }

    async fn run(
        &mut self,
        choice: &Choice,
        out: &Out,
        commands: &mut UnboundedReceiver<AgentCommand>,
    ) -> Result<()> {
        self.configure(choice, out).await?;
        // The session id only arrives with the first turn.
        out.send(AgentEvent::Ready { session_id: None });
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    None | Some(AgentCommand::Shutdown) => return Ok(()),
                    Some(AgentCommand::Configure(choice)) => self.configure(&choice, out).await?,
                    Some(command) => {
                        if let Some(line) = self.state.command(command) {
                            self.process.write(&line).await?;
                        }
                    }
                },
                line = self.process.read() => match line? {
                    Some(line) => self.handle(&line, out).await?,
                    None => bail!(self.process.exit_reason().await),
                },
            }
        }
    }

    async fn handle(&mut self, line: &Value, out: &Out) -> Result<()> {
        let mut line = line.clone();
        if let Some(key) = &self.state.launch.key {
            mask(&mut line, key);
        }
        let (events, answer) = self.state.line(&line);
        events.into_iter().for_each(|e| out.send(e));
        match answer {
            Some(answer) => self.process.write(&answer).await,
            None => Ok(()),
        }
    }

    async fn configure(&mut self, choice: &Choice, out: &Out) -> Result<()> {
        if choice.effort.is_some() {
            out.send(AgentEvent::ChoiceRejected { reason: human!("effort.abacus") });
            return Ok(());
        }
        let model = match (&choice.model, &self.provider) {
            (None, _) => self.default_model.clone(),
            (Some(model), Some(p)) if !model.starts_with(&format!("{}/", p.id)) => format!("{}/{model}", p.id),
            (Some(model), _) => model.clone(),
        };
        self.state.requests += 1;
        let id = format!("konklave-{}", self.state.requests);
        let (answer, between) = self.process.ask(&id, json!({"subtype": "set_model", "model": model})).await?;
        for line in between {
            self.handle(&line, out).await?;
        }
        out.send(match answer {
            Ok(_) => AgentEvent::Configured(Choice { model: Some(model), effort: None }),
            Err(reason) => AgentEvent::ChoiceRejected { reason },
        });
        Ok(())
    }
}

fn command(launch: &Launch, mcp: &Path, settings: &PathBuf) -> Result<Command> {
    let mut command = base_command(&launch.cwd)?;
    command.envs(launch.key.as_ref().map(|key| (KEY_VARIABLE, key)));
    let trusted = launch.servers.iter().filter(|s| s.trusted).map(|s| format!(",mcp__{}", s.name));
    command
        .arg("--include-partial-messages")
        // "supervise": the hub decides what goes without asking, because that can change with every turn.
        .args(["--permission-mode", "supervise"])
        .args(["--allowed-tools", &format!("mcp__{MCP_NAME}{}", trusted.collect::<String>())])
        .arg("--mcp-config")
        .arg(mcp)
        .arg("--settings")
        .arg(settings);
    if let Some(session) = &launch.resume {
        command.args(["--resume", session]);
    }
    Ok(command)
}

/// A model can print the environment of its program. The key must not get into the history that way.
fn mask(value: &mut Value, key: &str) {
    match value {
        Value::String(text) if key.len() >= SHORTEST_SECRET && text.contains(key) => {
            *text = text.replace(key, "***");
        }
        Value::Array(all) => all.iter_mut().for_each(|value| mask(value, key)),
        Value::Object(all) => all.values_mut().for_each(|value| mask(value, key)),
        _ => {}
    }
}

/// Role text framed as a message from the hub.
fn introduction(launch: &Launch) -> String {
    prompt!(launch.language, "frame.introduction", text = role_text(launch))
}

struct State {
    launch: Launch,
    /// May write in the project during this turn.
    write: bool,
    /// Without that right, commands are still free at the level "full".
    commands: bool,
    /// Own copy of the project for this turn. There it may write without asking.
    tree: Option<PathBuf>,
    session: Option<String>,
    /// The role text still has to go in front of the next input. There is no separate option for it.
    introduction: bool,
    interrupted: bool,
    requests: u64,
    /// Text since the last tool. The CLI only reports fragments.
    text: String,
    tools: HashSet<String>,
    approvals: HashMap<String, ()>,
}

impl State {
    fn command(&mut self, command: AgentCommand) -> Option<Value> {
        match command {
            AgentCommand::StartTurn { mut text, images, write, commands, tree } => {
                (self.write, self.commands, self.tree) = (write, commands, tree);
                if !text.starts_with('/') && std::mem::take(&mut self.introduction) {
                    text = format!("{}\n\n{text}", introduction(&self.launch));
                }
                Some(self.user(&text, &images))
            }
            AgentCommand::Inject { text, images } => {
                let mut message = self.user(&text, &images);
                message["delivery"] = json!("steer");
                Some(message)
            }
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
                self.approvals.remove(&id)?;
                let refusal = (!allow).then(|| prompt!(self.launch.language, "approval.denied"));
                Some(decision(&id, refusal.as_deref()))
            }
            // The session handles both of these itself.
            AgentCommand::Configure(_) | AgentCommand::AskLimits | AgentCommand::Shutdown => None,
        }
    }

    fn user(&self, text: &str, images: &[ImageId]) -> Value {
        let mut message = json!({"type": "user", "message": {"role": "user", "content": text}});
        let path = |id: &ImageId| Some(json!({"kind": "path", "filePath": self.launch.images.path(id)?}));
        let attachments: Vec<Value> = images.iter().filter_map(path).collect();
        // With custom endpoints, even an attached file only arrives as Base64 text. See `role_text`.
        if !attachments.is_empty() && self.launch.provider.is_none() {
            message["attachments"] = json!(attachments);
        }
        message
    }

    /// Translates a line into events and, if needed, an immediate answer.
    fn line(&mut self, line: &Value) -> (Vec<AgentEvent>, Option<Value>) {
        // Lines from sub-agents do not belong in the dialog.
        if line["subtask_id"].is_string() && line["type"] == "event" {
            return (vec![], None);
        }
        match line["type"].as_str().unwrap_or_default() {
            "event" => {
                let events = self.event(&line["event"], &line["session_id"]);
                let hint = events.iter().find_map(|e| self.files_of(e));
                (events, hint)
            }
            "control_request" if line["request"]["subtype"] == "can_use_tool" => {
                self.permission(str_of(&line["request_id"]), &line["request"]["request"])
            }
            "system" if line["subtype"] == "permission_cleared" => {
                let id = str_of(&line["request_id"]);
                let expired = self.approvals.remove(&id).map(|()| AgentEvent::ApprovalExpired { id });
                (expired.into_iter().collect(), None)
            }
            "system" if line["subtype"] == "usage_changed" && self.launch.provider.is_none() => {
                (vec![AgentEvent::Limits(limits(&line["usage"]["meters"]))], None)
            }
            "result" => {
                self.approvals.clear();
                self.tools.clear();
                let mut events: Vec<_> = self.flush().into_iter().collect();
                let failed = line["is_error"] == true || line["subtype"] != "success";
                let (status, error) = if std::mem::take(&mut self.interrupted) {
                    (TurnStatus::Interrupted, None)
                } else if failed {
                    (TurnStatus::Failed, Some(clip(&failure(line), 500)))
                } else {
                    (TurnStatus::Completed, None)
                };
                let usage = |key: &str| line["token_usage"][key].as_u64().unwrap_or(0);
                let cached = usage("cacheReadTokens");
                let input = usage("inputTokens").saturating_sub(cached);
                events.extend(used(Tokens { input, cached, output: usage("outputTokens") }));
                // A compaction that the human asks for comes without an event of its own.
                if status == TurnStatus::Completed && line["slash_command"]["id"] == "compact" {
                    events.extend(self.compacted(line["result"].as_str().unwrap_or_default()));
                }
                events.push(AgentEvent::TurnFinished { status, error });
                (events, None)
            }
            _ => (vec![], None),
        }
    }

    fn event(&mut self, event: &Value, session: &Value) -> Vec<AgentEvent> {
        match event["type"].as_str().unwrap_or_default() {
            "user_turn_started" => {
                self.interrupted = false;
                self.text.clear();
                let session = session.as_str().map(str::to_owned);
                let mut events = Vec::new();
                if session != self.session {
                    self.session.clone_from(&session);
                    events.push(AgentEvent::Ready { session_id: session });
                }
                events.push(AgentEvent::TurnStarted);
                events
            }
            "text_delta" => {
                let text = str_of(&event["content"]);
                self.text.push_str(&text);
                vec![AgentEvent::TextDelta { text }]
            }
            "tool_call" => {
                let call = &event["toolCall"];
                let id = str_of(&call["id"]);
                if !self.tools.insert(id.clone()) {
                    return vec![];
                }
                let mut events: Vec<_> = self.flush().into_iter().collect();
                events.push(AgentEvent::ToolStarted {
                    id,
                    name: str_of(&call["name"]),
                    detail: describe(call["args"].get("arguments").unwrap_or(&call["args"])),
                });
                events
            }
            "tool_result" => {
                let result = &event["result"];
                let output = result["output"].as_str().or(result["error"].as_str()).unwrap_or_default();
                // Results from MCP servers arrive as JSON inside the text.
                let mcp = result["data"]["content"].as_str().filter(|_| result["data"]["type"] == "mcp");
                let mcp: Option<Value> = mcp.and_then(|text| serde_json::from_str(text).ok());
                let blocks = mcp.as_ref().and_then(|v| v["content"].as_array());
                let text = blocks.map(|all| all.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>());
                vec![AgentEvent::ToolFinished {
                    id: str_of(&event["toolCall"]["id"]),
                    ok: result["error"].as_str().is_none_or(str::is_empty) && result["data"]["isError"] != true,
                    output: text.map_or_else(|| output.to_owned(), |text| text.join("\n")),
                    images: mcp.map(|v| self.launch.images.collect(&v["content"])).unwrap_or_default(),
                }]
            }
            "prompt_size" => {
                let percent = percent(event["promptTokens"].as_u64(), event["contextWindow"].as_u64());
                percent.map(|percent| AgentEvent::ContextUsed { percent }).into_iter().collect()
            }
            // The router picks the model itself for every turn.
            "model_routed" => {
                let model = event["llmName"].as_str().map(str::to_owned);
                vec![AgentEvent::Using(Choice { model, effort: None })]
            }
            "notification" if event["severity"] == "error" || event["severity"] == "warning" => {
                vec![AgentEvent::Notice { text: str_of(&event["message"]) }]
            }
            "compaction" => self.compacted(""),
            _ => vec![],
        }
    }

    /// The CLI passes images from MCP servers on as text only. That is why the model also gets them as a file.
    fn files_of(&self, event: &AgentEvent) -> Option<Value> {
        let AgentEvent::ToolFinished { images, .. } = event else { return None };
        if images.is_empty() || self.launch.provider.is_some() {
            return None;
        }
        let mut message = self.user(&prompt!(self.launch.language, "frame.pictures"), images);
        message["delivery"] = json!("steer");
        Some(message)
    }

    /// The role text was part of the conversation, so it has to come again.
    fn compacted(&mut self, output: &str) -> Vec<AgentEvent> {
        self.introduction = true;
        self.requests += 1;
        let id = format!("compact-{}", self.requests);
        vec![compacting(&id), compacted(&id, true, output)]
    }

    fn flush(&mut self) -> Option<AgentEvent> {
        let mut text = std::mem::take(&mut self.text).trim().to_owned();
        if let Some(key) = self.launch.key.as_ref().filter(|key| key.len() >= SHORTEST_SECRET) {
            text = text.replace(key.as_str(), "***");
        }
        (!text.is_empty()).then_some(AgentEvent::Message { text })
    }

    fn permission(&mut self, id: String, request: &Value) -> (Vec<AgentEvent>, Option<Value>) {
        let kind = str_of(&request["type"]);
        if kind == "ask_user_question" {
            let why = prompt!(self.launch.language, "question.use_decision");
            return (vec![], Some(decision(&id, Some(&why))));
        }
        let tool = &request["tool"];
        let path = request["filePath"].as_str();
        if WRITING_REQUESTS.contains(&kind.as_str()) || tool["name"] == "delete" {
            let target = request["resolvedPath"].as_str();
            let tree = self.tree.as_deref();
            let target = target.or(path);
            let free = |dir: &Path| self.launch.access != Access::Read && inside(dir, target);
            if free(self.launch.images.shared()) || tree.is_some_and(free) {
                return (vec![], Some(decision(&id, None)));
            }
            if !self.write && !below(tree, self.launch.access, target) {
                let why = refusal(self.launch.language, tree);
                return (vec![], Some(decision(&id, Some(&why))));
            }
            let ordinary =
                matches!(kind.as_str(), "write_file" | "edit_file") && request["protectedPath"].is_null();
            // The CLI names the path the way the model wrote it. It resolves it from the start folder.
            let absolute = path.filter(|p| !p.starts_with('~')).map(|p| self.launch.cwd.join(p));
            let project = inside(&self.launch.cwd, absolute.as_ref().and_then(|p| p.to_str()));
            if self.launch.access.unattended() && ordinary && project {
                return (vec![], Some(decision(&id, None)));
            }
        }
        if self.launch.access == Access::Full && (self.write || self.commands) {
            return (vec![], Some(decision(&id, None)));
        }
        let mut detail = request["command"].as_str().map_or_else(|| describe(&tool["args"]), str::to_owned);
        let extra =
            |key: &str| request[key].as_str().filter(|v| Some(*v) != path && Path::new(v) != self.launch.cwd);
        let lines = [
            extra("cwd").map(|v| human!("label.folder", value = v)),
            extra("resolvedPath").map(|v| human!("label.real_path", value = v)),
            extra("protectedPath").map(|v| human!("label.protected", value = v)),
        ];
        detail.extend(lines.into_iter().flatten().map(|line| format!("\n{line}")));
        self.approvals.insert(id.clone(), ());
        (vec![AgentEvent::ApprovalRequested { id, title: str_of(&request["displayName"]), detail }], None)
    }
}

/// `None` allows. A refusal needs a reason, otherwise the CLI ends the turn.
fn decision(id: &str, refusal: Option<&str>) -> Value {
    let decision = match refusal {
        None => json!("accept"),
        Some(why) => json!({"type": "reject_with_message", "message": why}),
    };
    json!({"type": "control_response",
           "response": {"subtype": "success", "request_id": id, "response": {"decision": decision}}})
}

fn failure(result: &Value) -> String {
    let errors = result["errors"].as_array().into_iter().flatten();
    let errors: Vec<_> = errors.map(|e| e.as_str().map_or_else(|| e.to_string(), str::to_owned)).collect();
    let text = result["result"].as_str().filter(|t| !t.trim().is_empty()).map(str::to_owned);
    if errors.is_empty() { text.unwrap_or_else(|| str_of(&result["subtype"])) } else { errors.join("\n") }
}

/// The essence of a call. Not shortened for approvals.
pub(crate) fn describe(args: &Value) -> String {
    let get = |key: &str| args[key].as_str();
    match (
        get("command"),
        get("path"),
        get("content"),
        get("old_str").or(get("old_string")),
        get("new_str").or(get("new_string")),
    ) {
        (Some(command), ..) => command.to_owned(),
        (_, Some(path), Some(content), ..) => format!("{path}\n\n{content}"),
        (_, Some(path), _, Some(old), Some(new)) => {
            format!("{path}\n\n- {}\n+ {}", old.replace('\n', "\n- "), new.replace('\n', "\n+ "))
        }
        (_, Some(path), ..) if args.as_object().is_some_and(|a| a.len() == 1) => path.to_owned(),
        _ if args.as_object().is_none_or(|a| a.is_empty()) => String::new(),
        _ => args.to_string(),
    }
}

fn limits(meters: &Value) -> Vec<Limit> {
    let limit = |m: &Value| {
        let used = m["used"].as_f64()? / m["limit"].as_f64().filter(|l| *l > 0.0)?;
        Some(Limit {
            minutes: 43_200,
            model: None,
            used_percent: (used.clamp(0.0, 1.0) * 100.0) as u8,
            resets_at: m["resets_at"].as_str().and_then(epoch_ms),
        })
    };
    meters.as_array().into_iter().flatten().filter(|m| m["scope"] == "account").filter_map(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Images;
    use konklave_core::{Lang, McpServer, PromptLang};

    fn launch() -> Launch {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap();
        let dir = root.join("target/tests/abacus");
        Launch {
            name: "kimi".into(),
            harness: "abacus".into(),
            choice: Choice::default(),
            access: Access::Ask,
            cwd: std::env::current_dir().unwrap(),
            copies: dir.join("worktrees"),
            mcp_url: "http://127.0.0.1:1/mcp".into(),
            mcp_token: "secret".into(),
            runtime_dir: dir.clone(),
            fleeting: false,
            resume: None,
            provider: None,
            key: None,
            servers: vec![],
            roles: Some("You review.".into()),
            language: PromptLang::En,
            images: Images::open(dir.clone(), dir.join("shared")).unwrap(),
        }
    }

    fn state() -> State {
        State {
            launch: launch(),
            write: false,
            commands: false,
            tree: None,
            session: None,
            introduction: true,
            interrupted: false,
            requests: 0,
            text: String::new(),
            tools: HashSet::new(),
            approvals: HashMap::new(),
        }
    }

    fn feed(state: &mut State, event: Value) -> Vec<AgentEvent> {
        state.line(&json!({"type": "event", "event": event, "session_id": "s1"})).0
    }

    #[test]
    fn after_a_compaction_the_role_comes_again() {
        let mut s = state();
        s.introduction = false;
        assert_eq!(feed(&mut s, json!({"type": "compaction"}))[1], compacted("compact-1", true, ""));
        assert!(std::mem::take(&mut s.introduction));
        // Asked for by the human, there is only a result.
        let text = "Compacted the conversation: 12000 → 2 tokens of history";
        let mut result = json!({"type": "result", "subtype": "success", "is_error": false, "result": text,
                                "slash_command": {"id": "compact"}});
        let shown = [compacting("compact-2"), compacted("compact-2", true, text)];
        assert_eq!(s.line(&result).0[..2], shown);
        assert!(std::mem::take(&mut s.introduction));
        result["is_error"] = json!(true);
        assert_eq!(s.line(&result).0.len(), 1, "nothing to compact, the turn says why");
        assert!(!s.introduction);
    }

    #[test]
    fn a_turn_becomes_messages_and_tools() {
        let mut s = state();
        let started = feed(&mut s, json!({"type": "user_turn_started"}));
        assert_eq!(started, [AgentEvent::Ready { session_id: Some("s1".into()) }, AgentEvent::TurnStarted]);
        feed(&mut s, json!({"type": "text_delta", "content": "I am "}));
        feed(&mut s, json!({"type": "text_delta", "content": "reading.\n"}));
        let call = json!({"type": "tool_call", "toolCall": {"id": "1", "name": "read", "args": {"path": "a.rs"}}});
        let events = feed(&mut s, call.clone());
        assert_eq!(events[0], AgentEvent::Message { text: "I am reading.".into() });
        assert_eq!(
            events[1],
            AgentEvent::ToolStarted { id: "1".into(), name: "read".into(), detail: "a.rs".into() }
        );
        assert_eq!(feed(&mut s, call), [], "the progress of a tool is no new call");
        let failed =
            json!({"type": "tool_result", "toolCall": {"id": "1"}, "result": {"output": "", "error": "missing"}});
        assert!(matches!(&feed(&mut s, failed)[0], AgentEvent::ToolFinished { ok: false, .. }));
        feed(&mut s, json!({"type": "text_delta", "content": "Done"}));
        let (events, _) = s.line(&json!({"type": "result", "subtype": "success", "is_error": false}));
        let done = AgentEvent::TurnFinished { status: TurnStatus::Completed, error: None };
        assert_eq!(events, [AgentEvent::Message { text: "Done".into() }, done]);
    }

    #[test]
    fn the_role_is_explained_once_and_never_before_a_command() {
        let mut s = state();
        let mut start = |text: &str| {
            let command = AgentCommand::StartTurn {
                text: text.into(),
                images: vec![],
                write: true,
                commands: false,
                tree: None,
            };
            str_of(&s.command(command).unwrap()["message"]["content"])
        };
        assert_eq!(start("/compact"), "/compact");
        assert!(start("go").contains("“kimi”"));
        assert_eq!(start("continue"), "continue");
    }

    fn ask(request: Value) -> Value {
        json!({"type": "control_request", "request_id": "perm-1", "request": {"subtype": "can_use_tool", "request": request}})
    }

    #[test]
    fn writing_follows_the_write_right() {
        let mut s = state();
        let file = std::env::current_dir().unwrap().join("new.txt");
        let write = |extra: Value| {
            let mut request = json!({"type": "write_file", "displayName": "Write", "filePath": file,
                                     "tool": {"name": "write", "args": {"path": file, "content": "x"}}});
            request.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            ask(request)
        };
        let (events, answer) = s.line(&write(json!({})));
        assert!(events.is_empty());
        assert_eq!(answer.unwrap()["response"]["response"]["decision"]["type"], "reject_with_message");
        s.write = true;
        assert!(matches!(&s.line(&write(json!({}))).0[0], AgentEvent::ApprovalRequested { .. }));
        let answer = s.command(AgentCommand::AnswerApproval { id: "perm-1".into(), allow: true }).unwrap();
        assert_eq!(answer["response"]["response"]["decision"], "accept");
        s.launch.access = Access::Auto;
        assert_eq!(s.line(&write(json!({}))).1.unwrap()["response"]["response"]["decision"], "accept");
        let shared = s.launch.images.shared().join("draft.svg");
        let share = |path: &Path| write(json!({"type": "write_outside_directory", "resolvedPath": path}));
        s.write = false;
        assert_eq!(s.line(&share(&shared)).1.unwrap()["response"]["response"]["decision"], "accept");
        assert_ne!(s.line(&share(Path::new("/tmp/x"))).1.unwrap()["response"]["response"]["decision"], "accept");
        s.write = true;
        s.launch.cwd = std::env::temp_dir();
        assert!(s.line(&write(json!({"filePath": "new.txt"}))).1.is_some(), "relative to the starting folder");
        assert!(s.line(&write(json!({"filePath": "../new.txt"}))).1.is_none());
        assert!(s.line(&write(json!({"filePath": "~/new.txt"}))).1.is_none());
        let (events, answer) = s.line(&write(json!({"protectedPath": ".git/hooks/x"})));
        assert!(answer.is_none(), "only the human ever approves protected files");
        assert!(
            matches!(&events[0], AgentEvent::ApprovalRequested { detail, .. } if detail.contains("Protected file"))
        );
        s.launch.access = Access::Full;
        let command = ask(json!({"type": "execute_command", "command": "touch x"}));
        assert_eq!(s.line(&command).1.unwrap()["response"]["response"]["decision"], "accept");
        s.write = false;
        assert!(s.line(&command).1.is_none(), "without the right to write, the human decides");
        s.commands = true;
        assert_eq!(s.line(&command).1.unwrap()["response"]["response"]["decision"], "accept", "a helper");
        assert_ne!(s.line(&write(json!({}))).1.unwrap()["response"]["response"]["decision"], "accept");
    }

    #[test]
    fn its_own_questions_are_sent_to_the_place_for_decisions() {
        let (events, answer) = state().line(&ask(json!({"type": "ask_user_question", "questions": []})));
        assert!(events.is_empty());
        assert!(answer.unwrap().to_string().contains("request_decision"));
    }

    #[test]
    fn the_catalog_leaves_out_borrowed_subscriptions() {
        let group = |id: &str, models: Value| json!({"id": id, "label": id, "models": models});
        let answer = json!({"models": {"groups": [
            group("abacus", json!([{"id": "KIMI_K3", "name": "Kimi K3"}])),
            group("codex", json!([{"id": "codex/x", "name": "x"}])),
            group("claude-code", json!([{"id": "claude-code/y", "name": "y"}])),
            {"id": "strata", "label": "strata", "models": [], "reason": "no connection"}]}});
        let names = |models: Vec<ModelInfo>| models.into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(names(models_of(&answer, None).unwrap()), ["KIMI_K3"]);
        let strata = Provider { id: "strata".into(), base_url: "http://x/v1".into(), key_env: None };
        assert!(models_of(&answer, Some(&strata)).unwrap_err().contains("no connection"));
    }

    #[test]
    fn settings_name_the_key_but_never_contain_it() {
        let provider = Provider { id: "p".into(), base_url: "http://x/v1".into(), key_env: Some("P_KEY".into()) };
        let settings = settings(Some(&provider), false, Some("p/large"));
        assert_eq!(settings["providers"]["p"]["apiKeyEnvVar"], "P_KEY");
        let entered = super::settings(Some(&provider), true, None);
        assert_eq!(entered["providers"]["p"]["apiKeyEnvVar"], KEY_VARIABLE, "an entered key takes precedence");
        assert_eq!(settings["providers"]["p"]["models"], json!(["large"]));
        assert_eq!(settings["localOnly"], true);
        let env = [("API_KEY".to_owned(), None), ("MODE".to_owned(), Some("a".to_owned()))].into();
        let blender = McpServer {
            name: "blender".into(),
            command: vec!["uvx".into(), "x".into()],
            env,
            ..Default::default()
        };
        let config = server_config(&Launch { servers: vec![blender], ..launch() }).unwrap();
        assert_eq!(
            config["mcpServers"]["blender"],
            json!({"command": "uvx", "args": ["x"],
                                                           "env": {"API_KEY": "${API_KEY}", "MODE": "a"}})
        );
    }

    #[test]
    fn a_model_that_cannot_see_is_told_to_ask_instead_of_getting_files() {
        let mut cloud = state();
        let id = cloud.launch.images.add(&[0x89, b'P', b'N', b'G', 1], Lang::En).unwrap();
        let event =
            AgentEvent::ToolFinished { id: "t".into(), ok: true, output: String::new(), images: vec![id.clone()] };
        assert!(cloud.user("Look", std::slice::from_ref(&id))["attachments"][0]["filePath"].is_string());
        assert!(cloud.files_of(&event).is_some());
        assert!(!role_text(&cloud.launch).contains("ask_agent"));
        cloud.launch.provider = Some(Provider { id: "p".into(), base_url: "http://x/v1".into(), key_env: None });
        assert!(cloud.user("Look", &[id])["attachments"].is_null());
        assert!(cloud.files_of(&event).is_none());
        assert!(role_text(&cloud.launch).contains("ask_agent"));
        assert!(role_text(&cloud.launch).ends_with("\nYou review."));
    }

    #[test]
    fn a_key_never_reaches_the_history() {
        let mut line = json!({"event": {"result": {"output": "A=1\nKEY=sk-12345678\n", "n": [1, "sk-12345678"]}}});
        mask(&mut line, "sk-12345678");
        assert_eq!(line, json!({"event": {"result": {"output": "A=1\nKEY=***\n", "n": [1, "***"]}}}));
        let mut s = state();
        s.launch.key = Some("sk-12345678".into());
        s.text = "It is sk-12345678.".into();
        assert_eq!(s.flush(), Some(AgentEvent::Message { text: "It is ***.".into() }));
    }

    #[test]
    fn quota_is_read_from_the_monthly_credits() {
        let meters = json!([{"scope": "account", "used": 45035.2, "limit": 45383.2, "resets_at": "2027-01-11T23:55:40+00:00"}]);
        let month = Limit { minutes: 43_200, model: None, used_percent: 99, resets_at: Some(1_799_711_740_000) };
        assert_eq!(limits(&meters), [month]);
        assert_eq!(epoch_ms("1970-01-01T00:00:01Z"), Some(1000));
        assert_eq!(epoch_ms("2024-02-29T00:00:00Z"), Some(1_709_164_800_000));
    }
}
