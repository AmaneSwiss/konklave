//! Codex through `codex app-server`: JSON-RPC in lines, one thread per agent.

use crate::chats::{Chat, ChatRef, title_of};
use crate::history::{History, Reader};
use crate::images::Images;
use crate::platform::program;
use crate::process::JsonProcess;
use crate::{COMPACT, Launch, MCP_NAME, MCP_TIMEOUT_S, Out, asks_to_compact, clip, percent, role_text, used};
use anyhow::{Context, Result, anyhow, bail};
use konklave_core::text::ui_language;
use konklave_core::{
    Access, AgentCommand, AgentEvent, Choice, ImageId, Limit, ModelInfo, Tokens, TurnStatus, human,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

const NAME: &str = "Codex";
const START_TIMEOUT: Duration = Duration::from_secs(60);

pub async fn run(launch: Launch, out: Out, mut commands: UnboundedReceiver<AgentCommand>) -> Result<()> {
    let mut process = open(&launch.cwd)?;
    let mut early = Vec::new();
    let started = timeout(START_TIMEOUT, start(&mut process, &launch, &mut early)).await;
    let (mut state, events) = started.with_context(|| human!("program.start_timeout", program = NAME))??;
    events.into_iter().for_each(|e| out.send(e));
    let mut early = early.into_iter();
    let result = loop {
        let line = match early.next() {
            Some(line) => Some(line),
            None => tokio::select! {
                command = commands.recv() => match command {
                    None | Some(AgentCommand::Shutdown) => break Ok(()),
                    Some(AgentCommand::Configure(choice)) => {
                        out.send(state.configure(&choice));
                        continue;
                    }
                    Some(command) => {
                        if let Some(line) = state.command(command) {
                            process.write(&line).await?;
                        }
                        continue;
                    }
                },
                line = process.read() => line?,
            },
        };
        let Some(line) = line else {
            break Err(anyhow!(process.exit_reason().await));
        };
        let (events, answers) = state.line(&line);
        events.into_iter().for_each(|e| out.send(e));
        for answer in answers {
            process.write(&answer).await?;
        }
    };
    process.shutdown().await;
    result
}

fn open(cwd: &Path) -> Result<JsonProcess> {
    let mut command = Command::new(program("codex"));
    command.arg("app-server").current_dir(cwd);
    JsonProcess::spawn(NAME, command)
}

/// Asks Codex for models and effort levels without opening a thread.
pub async fn catalog(cwd: &Path) -> Result<Vec<ModelInfo>> {
    let mut process = open(cwd)?;
    let mut early = Vec::new();
    hello(&mut process, &mut early).await?;
    let models = models(&mut process, &mut early).await?;
    process.shutdown().await;
    Ok(models.into_iter().filter(|m| !m.hidden).map(|m| m.info).collect())
}

/// All but the threads of sub-agents, which belong to another chat. Unasked, Codex leaves out those of `codex exec`.
const SOURCES: [&str; 5] = ["cli", "vscode", "exec", "appServer", "unknown"];

/// Chats of all projects, also the archived ones.
pub async fn chats(cwd: &Path) -> Result<Vec<Chat>> {
    let mut process = open(cwd)?;
    let early = &mut Vec::new();
    hello(&mut process, early).await?;
    let mut found = Vec::new();
    let (mut cursor, mut archived) = (Value::Null, false);
    for page in 0..100 {
        // Without `modelProviders`, chats with another provider would be missing.
        let params = json!({"limit": 100, "modelProviders": [], "sourceKinds": SOURCES, "archived": archived,
                            "cursor": cursor});
        let result = request(&mut process, early, 10 + page, "thread/list", params).await?;
        found.extend(result["data"].as_array().into_iter().flatten().map(chat));
        cursor = result["nextCursor"].clone();
        if cursor.is_null() && std::mem::replace(&mut archived, true) {
            break;
        }
    }
    process.shutdown().await;
    Ok(found)
}

/// Codex also removes the threads of the sub-agents that a chat has started.
pub async fn remove_chats(cwd: &Path, chats: &[ChatRef]) -> Result<()> {
    let mut process = open(cwd)?;
    let early = &mut Vec::new();
    hello(&mut process, early).await?;
    let mut result = Ok(());
    for (id, chat) in (10..).zip(chats) {
        let removed = request(&mut process, early, id, "thread/delete", json!({"threadId": chat.id})).await;
        result = result.and(removed.map(drop));
    }
    process.shutdown().await;
    result
}

pub async fn dialog(cwd: &Path, id: &str) -> Result<History> {
    let mut process = open(cwd)?;
    let early = &mut Vec::new();
    hello(&mut process, early).await?;
    let params = json!({"threadId": id, "includeTurns": true});
    let result = request(&mut process, early, 10, "thread/read", params).await;
    process.shutdown().await;
    Ok(history(&result?["thread"]))
}

fn history(thread: &Value) -> History {
    let mut reader = Reader::default();
    for turn in thread["turns"].as_array().into_iter().flatten() {
        let begun = turn["startedAt"].as_u64().map(|seconds| seconds * 1000);
        for item in turn["items"].as_array().into_iter().flatten() {
            let at = item["startedAtMs"].as_u64().or(begun);
            match item["type"].as_str().unwrap_or_default() {
                "userMessage" => {
                    let parts = item["content"].as_array().into_iter().flatten();
                    let texts: Vec<_> = parts.filter_map(|part| part["text"].as_str()).collect();
                    reader.human(at, &texts.join("\n"));
                }
                "agentMessage" => reader.message(at, &string(&item["text"])),
                _ => {
                    if let Some((name, detail)) = tool(item) {
                        let id = string(&item["id"]);
                        reader.tool(at, &id, &name, &detail);
                        // Some tools have no status. They are done once they are in the history.
                        let worked = item["status"].as_str().is_none_or(|status| status == "completed");
                        reader.result(&id, worked, &output(item));
                    }
                }
            }
        }
    }
    reader.finish()
}

fn chat(thread: &Value) -> Chat {
    let text = |key: &str| thread[key].as_str().filter(|t| !t.is_empty());
    Chat {
        id: string(&thread["id"]),
        title: text("name").map_or_else(|| title_of(text("preview").unwrap_or_default()), str::to_owned),
        updated_at: thread["updatedAt"].as_u64().unwrap_or(0) * 1000,
        own: thread["originator"] == "konklave",
        project: string(&thread["cwd"]),
        trace_of: None,
    }
}

async fn hello(process: &mut JsonProcess, early: &mut Vec<Value>) -> Result<()> {
    let client = json!({"name": "konklave", "title": "Konklave", "version": env!("CARGO_PKG_VERSION")});
    request(process, early, 1, "initialize", json!({"clientInfo": client})).await?;
    process.write(&json!({"method": "initialized"})).await
}

struct Model {
    info: ModelInfo,
    hidden: bool,
    default: bool,
}

async fn models(process: &mut JsonProcess, early: &mut Vec<Value>) -> Result<Vec<Model>> {
    let mut found = Vec::new();
    let mut cursor = Value::Null;
    // The limit protects against a server that keeps paging forever.
    for page in 0..20 {
        let params = json!({"includeHidden": true, "cursor": cursor});
        let result = request(process, early, 10 + page, "model/list", params).await?;
        found.extend(result["data"].as_array().into_iter().flatten().map(model));
        cursor = result["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    Ok(found)
}

fn model(m: &Value) -> Model {
    let effort = |e: &Value| string(&e["reasoningEffort"]);
    Model {
        info: ModelInfo {
            id: string(&m["model"]),
            name: string(&m["displayName"]),
            description: string(&m["description"]),
            resolves_to: None,
            efforts: m["supportedReasoningEfforts"].as_array().into_iter().flatten().map(effort).collect(),
            default_effort: m["defaultReasoningEffort"].as_str().map(str::to_owned),
        },
        hidden: m["hidden"] == true,
        default: m["isDefault"] == true,
    }
}

/// Registers the client and opens the thread.
async fn start(
    process: &mut JsonProcess,
    launch: &Launch,
    early: &mut Vec<Value>,
) -> Result<(State, Vec<AgentEvent>)> {
    hello(process, early).await?;
    let mut state = State {
        project: launch.cwd.to_string_lossy().into_owned(),
        images: Some(launch.images.clone()),
        ..State::default()
    };
    match models(process, early).await {
        Ok(models) => state.models = models,
        Err(e) => tracing::warn!("Codex does not report its models: {e:#}"),
    }
    match request(process, early, 4, "config/read", json!({"cwd": launch.cwd})).await {
        Ok(result) => {
            let config = &result["config"];
            let get = |key: &str| config[key].as_str().map(str::to_owned);
            state.defaults = Choice { model: get("model"), effort: get("model_reasoning_effort") };
            state.other_provider = config["model_provider"].as_str().is_some_and(|p| p != "openai");
        }
        Err(e) => tracing::warn!("Codex does not report its settings: {e:#}"),
    }
    // An invalid choice should not prevent the start. The default applies then.
    state.configure(&Choice::default());
    let mut first = state.configure(&launch.choice);
    if matches!(first, AgentEvent::ChoiceRejected { .. }) {
        state.configure(&Choice::default());
    }

    let (sandbox, approval) = match launch.access {
        Access::Read => ("read-only", "never"),
        Access::Ask => ("workspace-write", "on-request"),
        // The sandbox stays: inside it, Codex never asks anyway.
        Access::Auto | Access::Full => ("workspace-write", "never"),
    };
    let mut params = json!({
        "cwd": launch.cwd,
        "sandbox": sandbox,
        "approvalPolicy": approval,
        // Otherwise Codex may, depending on the account, let a sub-agent of its own decide on approvals.
        "approvalsReviewer": "user",
        "developerInstructions": role_text(launch),
        "config": {"mcp_servers": servers(launch)?},
    });
    if let Some(model) = &state.using.model {
        params["model"] = json!(model);
    }
    if let Some(effort) = &state.using.effort {
        params["config"]["model_reasoning_effort"] = json!(effort);
    }
    let method = match &launch.resume {
        Some(thread) => {
            params["threadId"] = json!(thread);
            "thread/resume"
        }
        None => {
            params["ephemeral"] = json!(launch.fleeting);
            "thread/start"
        }
    };
    let result = request(process, early, 5, method, params).await;
    let result = match &launch.resume {
        // Do not silently start over: the human would see a history that Codex no longer knows.
        Some(_) => result.with_context(|| human!("program.resume_failed"))?,
        None => result?,
    };
    if result["approvalsReviewer"].as_str().is_some_and(|r| r != "user") {
        bail!(human!("program.no_approvals"));
    }
    state.thread =
        result["thread"]["id"].as_str().with_context(|| human!("program.no_thread", program = NAME))?.to_owned();
    state.sandbox = result["sandbox"].clone();
    if let Some(roots) = state.sandbox["writableRoots"].as_array_mut() {
        roots.push(json!(launch.images.shared()));
    }
    if matches!(first, AgentEvent::Configured(_)) {
        let get = |key: &str| result[key].as_str().map(str::to_owned);
        first = AgentEvent::Configured(Choice { model: get("model"), effort: get("reasoningEffort") });
    }
    let mut events = vec![first, AgentEvent::Ready { session_id: Some(state.thread.clone()) }];
    if let Ok(result) = request(process, early, 6, "account/rateLimits/read", json!({})).await {
        events.push(AgentEvent::Limits(limits(&result["rateLimits"])));
    }
    Ok((state, events))
}

/// Request during startup, before the main loop runs. Notifications in between go to `early`.
async fn request(
    process: &mut JsonProcess,
    early: &mut Vec<Value>,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value> {
    process.write(&json!({"id": id, "method": method, "params": params})).await?;
    while let Some(line) = process.read().await? {
        if line["id"] == id && line["method"].is_null() {
            if let Some(error) = line.get("error") {
                bail!("{method}: {}", error["message"].as_str().unwrap_or("?"));
            }
            return Ok(line["result"].clone());
        }
        early.push(line);
    }
    bail!(process.exit_reason().await)
}

fn servers(launch: &Launch) -> Result<Value> {
    let mut servers = serde_json::Map::new();
    for server in &launch.servers {
        server.check(ui_language()).map_err(anyhow::Error::msg)?;
        let mut config = match &server.url {
            Some(url) => json!({"url": url, "bearer_token_env_var": server.token_env}),
            None => {
                let (here, inherited): (Vec<_>, Vec<_>) =
                    server.env.iter().partition(|(_, value)| value.is_some());
                json!({
                    "command": server.command[0],
                    "args": server.command[1..],
                    "env": here.into_iter().collect::<HashMap<_, _>>(),
                    "env_vars": inherited.into_iter().map(|(name, _)| name).collect::<Vec<_>>(),
                })
            }
        };
        if let Some(map) = config.as_object_mut() {
            map.retain(|_, value| !value.is_null());
        }
        config["default_tools_approval_mode"] = json!(if server.trusted { "approve" } else { "prompt" });
        servers.insert(server.name.clone(), config);
    }
    servers.insert(
        MCP_NAME.into(),
        json!({
            "url": launch.mcp_url,
            "http_headers": {"Authorization": format!("Bearer {}", launch.mcp_token)},
            "tool_timeout_sec": MCP_TIMEOUT_S,
            "default_tools_approval_mode": "approve",
        }),
    );
    Ok(json!(servers))
}

#[derive(Default)]
struct State {
    thread: String,
    project: String,
    images: Option<Images>,
    /// Sandbox of the thread, as Codex resolves it including the user configuration.
    sandbox: Value,
    models: Vec<Model>,
    /// Model and effort from the user's configuration.
    defaults: Choice,
    /// With other providers the model list is not authoritative.
    other_provider: bool,
    /// What Konklave asks for with every turn.
    using: Choice,
    /// Applied before `using`. Only matters while `unproven` is set.
    confirmed: Choice,
    /// The model is in no catalog. Only a turn will show whether it exists.
    unproven: bool,
    /// The current turn uses `using`. A compaction still runs with the model before it.
    uses_choice: bool,
    /// Codex rerouted the turn to another model. That applies to this turn only.
    rerouted: bool,
    retry_noted: bool,
    /// What Codex has reported for the thread so far.
    counted: Option<Tokens>,
    turn: Option<String>,
    next_id: u64,
    /// Injected messages that Codex has not confirmed yet.
    injected: HashMap<u64, String>,
    /// Messages injected before Codex named the id of the turn.
    early_calls: Vec<(String, Vec<ImageId>)>,
    /// `turn/start` request whose answer is still pending.
    starting: Option<u64>,
    /// The human stopped the agent before Codex named the id of the turn.
    interrupt_pending: bool,
    /// Question about the quotas whose answer is still pending.
    asking_limits: Option<u64>,
    /// Approvals: our id → id, method and parameters of the request.
    approvals: HashMap<String, (Value, String, Value)>,
    /// File changes, so that the approval can show what it is about.
    changes: HashMap<String, String>,
}

impl State {
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        // Keeps clear of the ids used during startup.
        json!({"id": 100 + self.next_id, "method": method, "params": params})
    }

    /// Checks a choice. Codex itself accepts any name and only fails during the turn.
    fn configure(&mut self, choice: &Choice) -> AgentEvent {
        let standard = || self.models.iter().find(|m| m.default).map(|m| m.info.id.clone());
        let model = choice.model.clone().or_else(|| self.defaults.model.clone()).or_else(standard);
        let info = self.models.iter().map(|m| &m.info).find(|i| model.as_deref().is_some_and(|m| i.is(m)));
        let known = info.is_some() || self.models.is_empty() || self.other_provider;
        if let (Some(model), false) = (&choice.model, known) {
            return AgentEvent::ChoiceRejected { reason: human!("model.unknown", program = NAME, model = model) };
        }
        let fits = |effort: &String| info.is_none_or(|i| i.efforts.contains(effort));
        if let (Some(effort), Some(info)) = (choice.effort.as_ref().filter(|e| !fits(e)), info) {
            let reason =
                human!("effort.unknown", model = info.name, effort = effort, known = info.efforts.join(", "));
            return AgentEvent::ChoiceRejected { reason };
        }
        // The effort from the configuration only applies if the chosen model understands it.
        let default = || self.defaults.effort.clone().filter(fits);
        let effort = choice.effort.clone().or_else(default).or_else(|| info?.default_effort.clone());
        let unproven = choice.model.is_some() && info.is_none();
        if !self.unproven {
            self.confirmed.clone_from(&self.using);
        }
        self.unproven = unproven;
        self.using = Choice { model, effort };
        AgentEvent::Configured(self.using.clone())
    }

    /// If the turn failed because of the model, the previous choice applies again.
    fn disproved(&mut self, error: Option<&str>, code: &Value) -> Option<AgentEvent> {
        let blames_model = match code.as_str() {
            Some("modelNotFound") => true,
            // Other providers give the reason only in the text.
            Some("badRequest" | "other") => error.is_some_and(|e| e.to_lowercase().contains("model")),
            None if code.is_null() => error.is_some_and(|e| e.to_lowercase().contains("model")),
            _ => false,
        };
        if !self.unproven || !blames_model {
            return None;
        }
        let reason = error.map_or_else(|| human!("model.gone"), |error| clip(error, 300));
        self.unproven = false;
        self.using.clone_from(&self.confirmed);
        Some(AgentEvent::ChoiceRejected { reason })
    }

    fn command(&mut self, command: AgentCommand) -> Option<Value> {
        match command {
            AgentCommand::StartTurn { text, .. } if asks_to_compact(&text) => {
                let call = self.call("thread/compact/start", json!({"threadId": self.thread}));
                (self.starting, self.uses_choice) = (call["id"].as_u64(), false);
                Some(call)
            }
            // At the level "full", Codex never asks anyway.
            AgentCommand::StartTurn { text, images, write, tree, .. } => {
                let input = self.input(&text, &images);
                // The setting also applies to later turns, that is why every turn states it.
                let may_write = self.sandbox["writableRoots"].is_array();
                let sandbox = match &tree {
                    Some(tree) if may_write => {
                        let mut sandbox = self.sandbox.clone();
                        sandbox["writableRoots"] = json!([tree, self.images.as_ref().map(Images::shared)]);
                        sandbox
                    }
                    None if write => self.sandbox.clone(),
                    _ => json!({"type": "readOnly", "networkAccess": false}),
                };
                let folder = tree.map_or_else(|| self.project.clone(), |tree| tree.display().to_string());
                let params = json!({"threadId": self.thread, "input": input, "sandboxPolicy": sandbox,
                                    "cwd": folder,
                                    "approvalsReviewer": "user",
                                    "model": self.using.model, "effort": self.using.effort});
                let call = self.call("turn/start", params);
                (self.starting, self.uses_choice) = (call["id"].as_u64(), true);
                Some(call)
            }
            AgentCommand::Inject { text, images } if self.turn.is_none() && self.starting.is_some() => {
                self.early_calls.push((text, images));
                None
            }
            AgentCommand::Inject { text, images } => self.steer(text, &images),
            AgentCommand::Interrupt => {
                self.interrupt_pending = self.turn.is_none() && self.starting.is_some();
                self.interrupt()
            }
            AgentCommand::AnswerApproval { id, allow } => {
                let (request, method, params) = self.approvals.remove(&id)?;
                Some(json!({"id": request, "result": decision(&method, &params, allow)}))
            }
            AgentCommand::AskLimits => {
                let call = self.call("account/rateLimits/read", json!({}));
                self.asking_limits = call["id"].as_u64();
                Some(call)
            }
            // The loop handles both of these itself.
            AgentCommand::Configure(_) | AgentCommand::Rights { .. } | AgentCommand::Shutdown => None,
        }
    }

    fn input(&self, text: &str, images: &[ImageId]) -> Value {
        let path = |id: &ImageId| self.images.as_ref()?.path(id);
        let images = images.iter().filter_map(path).map(|path| json!({"type": "localImage", "path": path}));
        json!(images.chain([json!({"type": "text", "text": text})]).collect::<Vec<_>>())
    }

    fn steer(&mut self, text: String, images: &[ImageId]) -> Option<Value> {
        let input = self.input(&text, images);
        // Without an active turn Codex refuses, and the message goes back into the queue.
        let turn = self.turn.clone().unwrap_or_default();
        let params = json!({"threadId": self.thread, "expectedTurnId": turn, "input": input});
        let call = self.call("turn/steer", params);
        self.injected.insert(call["id"].as_u64()?, text);
        Some(call)
    }

    fn interrupt(&mut self) -> Option<Value> {
        let turn = self.turn.clone()?;
        Some(self.call("turn/interrupt", json!({"threadId": self.thread, "turnId": turn})))
    }

    fn line(&mut self, line: &Value) -> (Vec<AgentEvent>, Vec<Value>) {
        let (events, answer) = self.dispatch(line);
        let mut answers: Vec<Value> = answer.into_iter().collect();
        if self.turn.is_some() {
            if std::mem::take(&mut self.interrupt_pending) {
                answers.extend(self.interrupt());
            }
            for (text, images) in std::mem::take(&mut self.early_calls) {
                answers.extend(self.steer(text, &images));
            }
        }
        (events, answers)
    }

    fn dispatch(&mut self, line: &Value) -> (Vec<AgentEvent>, Option<Value>) {
        let params = &line["params"];
        match (line["method"].as_str(), line.get("id")) {
            (None, Some(id)) => (self.response(id.as_u64().unwrap_or_default(), line), None),
            (Some(method), Some(id)) => self.server_request(id, method, params),
            (Some(method), None) => (self.notification(method, params), None),
            (None, None) => (vec![], None),
        }
    }

    fn response(&mut self, id: u64, line: &Value) -> Vec<AgentEvent> {
        let error = line.get("error").map(|e| clip(e["message"].as_str().unwrap_or("Error"), 500));
        let rejected = self.injected.remove(&id).filter(|_| error.is_some());
        if let Some(text) = rejected {
            return vec![AgentEvent::InjectRejected { text }];
        }
        if self.asking_limits.take_if(|asked| *asked == id).is_some() {
            let limits = limits(&line["result"]["rateLimits"]);
            // Empty if Codex could not reach the account.
            return if limits.is_empty() { vec![] } else { vec![AgentEvent::Limits(limits)] };
        }
        if self.starting == Some(id) {
            self.starting = None;
            if error.is_some() {
                // Otherwise the wish to stop would hit the next turn.
                self.interrupt_pending = false;
                let used = std::mem::take(&mut self.uses_choice);
                let disproved = used.then(|| self.disproved(error.as_deref(), &Value::Null)).flatten();
                let mut events: Vec<_> = disproved.into_iter().collect();
                events.push(AgentEvent::TurnFinished { status: TurnStatus::Failed, error });
                let late = std::mem::take(&mut self.early_calls);
                events.extend(late.into_iter().map(|(text, _)| AgentEvent::InjectRejected { text }));
                return events;
            }
            // A compaction only names its turn with `turn/started`.
            if let Some(turn) = line["result"]["turn"]["id"].as_str() {
                self.turn = Some(turn.to_owned());
            }
        } else if let Some(error) = error {
            tracing::warn!("Codex refuses a request: {error}");
        }
        vec![]
    }

    fn server_request(&mut self, id: &Value, method: &str, params: &Value) -> (Vec<AgentEvent>, Option<Value>) {
        let mut lines = Vec::new();
        let title = match method {
            "item/commandExecution/requestApproval" => {
                lines.extend(params["command"].as_str().map(str::to_owned));
                let network = &params["networkApprovalContext"];
                if let Some(host) = network["host"].as_str() {
                    lines.push(human!("codex.network", host = host, protocol = string(&network["protocol"])));
                }
                if let Some(cwd) = params["cwd"].as_str().filter(|c| *c != self.project) {
                    lines.push(human!("label.folder", value = cwd));
                }
                "Command"
            }
            "item/fileChange/requestApproval" => {
                lines.extend(self.changes.get(&string(&params["itemId"])).cloned());
                "FileChange"
            }
            "item/permissions/requestApproval" => {
                lines.push(format!("{}\n{}", params["permissions"], human!("codex.until_turn_end")));
                "Permissions"
            }
            "mcpServer/elicitation/request" => {
                let question = format!("{}: {}", string(&params["serverName"]), string(&params["message"]));
                let required = &params["requestedSchema"]["required"];
                if required.as_array().is_some_and(|r| !r.is_empty()) {
                    // Konklave cannot fill in such forms yet.
                    let text = human!("codex.form_declined", question = question);
                    let decline = json!({"id": id, "result": {"action": "decline"}});
                    return (vec![AgentEvent::Notice { text }], Some(decline));
                }
                lines.push(question);
                lines.extend(params["url"].as_str().map(|u| human!("label.address", value = u)));
                "McpServer"
            }
            "item/tool/requestUserInput" => {
                // The question appears in the chat, the human answers it there with their next message.
                let text = questions(&params["questions"]);
                return (vec![AgentEvent::Message { text }], Some(json!({"id": id, "result": {"answers": {}}})));
            }
            _ => {
                let error = json!({"code": -32601, "message": "Not supported by Konklave"});
                return (vec![], Some(json!({"id": id, "error": error})));
            }
        };
        lines.extend(params["reason"].as_str().filter(|r| !r.is_empty()).map(|r| format!("\n{r}")));
        let detail = lines.join("\n");
        if self.turn.is_none() && self.starting.is_none() {
            let text = human!("codex.without_turn", title = title, detail = detail);
            return (
                vec![AgentEvent::Notice { text }],
                Some(json!({"id": id, "result": decision(method, params, false)})),
            );
        }
        let key = id.to_string();
        self.approvals.insert(key.clone(), (id.clone(), method.to_owned(), params.clone()));
        (vec![AgentEvent::ApprovalRequested { id: key, title: title.into(), detail }], None)
    }

    fn notification(&mut self, method: &str, params: &Value) -> Vec<AgentEvent> {
        // Sub-agents of Codex run in threads of their own and do not belong in the dialog. Their approvals
        // do, so their completion has to arrive as well.
        let foreign = params["threadId"].as_str().is_some_and(|t| t != self.thread);
        if foreign && method != "serverRequest/resolved" {
            return vec![];
        }
        let item = &params["item"];
        match method {
            "turn/started" => {
                self.turn = params["turn"]["id"].as_str().map(str::to_owned);
                self.retry_noted = false;
                vec![AgentEvent::TurnStarted]
            }
            "thread/settings/updated" => {
                let settings = &params["threadSettings"];
                let get = |key: &str| settings[key].as_str().map(str::to_owned);
                vec![AgentEvent::Using(Choice { model: get("model"), effort: get("effort") })]
            }
            "model/rerouted" => {
                self.rerouted = true;
                let (from, to) = (string(&params["fromModel"]), string(&params["toModel"]));
                let text = human!("codex.rerouted", from = from, to = to);
                let using = Choice { model: Some(to), effort: self.using.effort.clone() };
                vec![AgentEvent::Using(using), AgentEvent::Notice { text }]
            }
            "thread/tokenUsage/updated" => {
                let usage = &params["tokenUsage"];
                let context = usage["last"]["totalTokens"].as_u64();
                let percent = percent(context, usage["modelContextWindow"].as_u64());
                let mut events: Vec<_> =
                    percent.map(|percent| AgentEvent::ContextUsed { percent }).into_iter().collect();
                let (total, last) = (tokens(&usage["total"]), tokens(&usage["last"]));
                let before = self.counted.replace(total);
                // After continuing a thread, Codex repeats its old numbers before the first turn.
                if self.turn.is_some() {
                    events.extend(used(before.map_or(last, |before| total.since(before))));
                }
                events
            }
            "account/rateLimits/updated" => vec![AgentEvent::Limits(limits(&params["rateLimits"]))],
            "error" if params["willRetry"] == true && !self.retry_noted => {
                self.retry_noted = true;
                let reason = params["error"]["message"].as_str();
                let reason = reason.map_or_else(|| human!("codex.trouble"), |text| clip(text, 300));
                vec![AgentEvent::Notice { text: human!("codex.retry", reason = reason) }]
            }
            "warning" => vec![AgentEvent::Notice { text: clip(&string(&params["message"]), 500) }],
            "item/fileChange/patchUpdated" => {
                self.changes.insert(string(&params["itemId"]), changes(params));
                vec![]
            }
            "item/agentMessage/delta" => {
                vec![AgentEvent::TextDelta { text: params["delta"].as_str().unwrap_or_default().to_owned() }]
            }
            "item/started" => {
                if item["type"] == "fileChange" {
                    self.changes.insert(string(&item["id"]), changes(item));
                }
                let Some((name, detail)) = tool(item) else { return vec![] };
                vec![AgentEvent::ToolStarted { id: string(&item["id"]), name, detail }]
            }
            "item/completed" if item["type"] == "agentMessage" => {
                vec![AgentEvent::Message { text: string(&item["text"]) }]
            }
            "item/completed" => {
                if tool(item).is_none() {
                    return vec![];
                }
                self.changes.remove(item["id"].as_str().unwrap_or_default());
                let ok = !matches!(item["status"].as_str(), Some("failed" | "declined"));
                let images = self.images.as_ref().map(|images| {
                    let mut found = images.collect(&item["result"]["content"]);
                    let viewed = item["path"].as_str().filter(|_| item["type"] == "imageView");
                    found.extend(
                        viewed.and_then(|path| images.import(Path::new(&self.project), path, ui_language()).ok()),
                    );
                    found
                });
                vec![AgentEvent::ToolFinished {
                    id: string(&item["id"]),
                    ok,
                    output: output(item),
                    images: images.unwrap_or_default(),
                }]
            }
            "serverRequest/resolved" => {
                let id = params["requestId"].to_string();
                // After our own answer the entry is already gone.
                self.approvals.remove(&id).map(|_| AgentEvent::ApprovalExpired { id }).into_iter().collect()
            }
            "turn/completed" => {
                self.turn = None;
                self.interrupt_pending = false;
                self.approvals.clear();
                self.changes.clear();
                let turn = &params["turn"];
                let status = match turn["status"].as_str() {
                    Some("completed") => TurnStatus::Completed,
                    Some("interrupted") => TurnStatus::Interrupted,
                    _ => TurnStatus::Failed,
                };
                let error = turn["error"]["message"].as_str().map(|m| clip(m, 500));
                let exhausted = turn["error"]["codexErrorInfo"].as_str().is_some_and(|e| LIMITS.contains(&e));
                // Everything before the end of the turn, so that the queue does not move on too early.
                let mut events = Vec::new();
                if exhausted {
                    events.push(AgentEvent::LimitReached);
                }
                let rerouted = std::mem::take(&mut self.rerouted);
                match status {
                    // After a reroute, even an error says nothing about the chosen model.
                    _ if !std::mem::take(&mut self.uses_choice) || rerouted => {}
                    TurnStatus::Failed => {
                        events.extend(self.disproved(error.as_deref(), &turn["error"]["codexErrorInfo"]));
                    }
                    TurnStatus::Completed => self.unproven = false,
                    TurnStatus::Interrupted => {}
                }
                if rerouted {
                    events.push(AgentEvent::Using(self.using.clone()));
                }
                events.push(AgentEvent::TurnFinished { status, error });
                events
            }
            _ => vec![],
        }
    }
}

/// Errors after which every further turn would fail as well.
const LIMITS: [&str; 5] = [
    "usageLimitExceeded",
    "sessionBudgetExceeded",
    "apiKeySpendLimitExceeded",
    "projectSpendLimitExceeded",
    "organizationSpendLimitExceeded",
];

fn limits(limits: &Value) -> Vec<Limit> {
    let window = |key: &str| {
        let window = limits.get(key)?;
        Some(Limit {
            minutes: window["windowDurationMins"].as_u64()?,
            model: None,
            used_percent: u8::try_from(window["usedPercent"].as_u64()?.min(100)).ok()?,
            resets_at: window["resetsAt"].as_u64().map(|s| s * 1000),
        })
    };
    ["primary", "secondary"].into_iter().filter_map(window).collect()
}

fn tokens(usage: &Value) -> Tokens {
    let of = |key: &str| usage[key].as_u64().unwrap_or(0);
    let cached = of("cachedInputTokens");
    Tokens { input: of("inputTokens").saturating_sub(cached), cached, output: of("outputTokens") }
}

fn questions(questions: &Value) -> String {
    let question = |q: &Value| {
        let options = q["options"].as_array().into_iter().flatten();
        let options = options.map(|o| format!("\n- **{}**: {}", string(&o["label"]), string(&o["description"])));
        format!("**{}** {}{}", string(&q["header"]), string(&q["question"]), options.collect::<String>())
    };
    let all: Vec<_> = questions.as_array().into_iter().flatten().map(question).collect();
    format!("{}\n\n{}", all.join("\n\n"), human!("codex.answer_next"))
}

/// Answer to an approval. Always applies to this single case only.
fn decision(method: &str, params: &Value, allow: bool) -> Value {
    match method {
        "mcpServer/elicitation/request" if allow => json!({"action": "accept", "content": {}}),
        "mcpServer/elicitation/request" => json!({"action": "decline"}),
        "item/permissions/requestApproval" if allow => {
            json!({"permissions": params["permissions"], "scope": "turn"})
        }
        "item/permissions/requestApproval" => json!({"permissions": {}, "scope": "turn"}),
        _ => json!({"decision": if allow { "accept" } else { "decline" }}),
    }
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// Name and short description if the entry is a tool. The interface translates the names.
fn tool(item: &Value) -> Option<(String, String)> {
    match item["type"].as_str()? {
        "commandExecution" => Some(("Command".into(), string(&item["command"]))),
        "fileChange" => Some(("FileChange".into(), changes(item))),
        "mcpToolCall" => {
            let name = format!("{}.{}", string(&item["server"]), string(&item["tool"]));
            Some((name, item["arguments"].to_string()))
        }
        "webSearch" => Some(("WebSearch".into(), string(&item["query"]))),
        "imageView" => Some(("ViewImage".into(), string(&item["path"]))),
        "contextCompaction" => Some((COMPACT.into(), String::new())),
        _ => None,
    }
}

fn changes(item: &Value) -> String {
    let each = item["changes"].as_array().into_iter().flatten();
    each.map(|c| format!("{}\n{}", string(&c["path"]), string(&c["diff"]))).collect::<Vec<_>>().join("\n")
}

fn output(item: &Value) -> String {
    if let Some(text) = item["aggregatedOutput"].as_str() {
        return text.to_owned();
    }
    if let Some(error) = item["error"]["message"].as_str() {
        return error.to_owned();
    }
    let blocks = item["result"]["content"].as_array().into_iter().flatten();
    blocks.filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State { thread: "t".into(), ..State::default() }
    }

    fn notify(state: &mut State, method: &str, mut params: Value) -> Vec<AgentEvent> {
        params["threadId"] = json!("t");
        state.line(&json!({"method": method, "params": params})).0
    }

    #[test]
    fn a_turn_becomes_events() {
        let mut s = state();
        assert_eq!(notify(&mut s, "turn/started", json!({"turn": {"id": "u1"}})), [AgentEvent::TurnStarted]);
        let events = notify(&mut s, "item/agentMessage/delta", json!({"delta": "Hel"}));
        assert_eq!(events, [AgentEvent::TextDelta { text: "Hel".into() }]);
        let item = json!({"type": "commandExecution", "id": "c", "command": "ls", "status": "failed",
                          "aggregatedOutput": "nothing"});
        let events = notify(&mut s, "item/started", json!({"item": item}));
        assert!(matches!(&events[0], AgentEvent::ToolStarted { detail, .. } if detail == "ls"));
        let events = notify(&mut s, "item/completed", json!({"item": item}));
        assert_eq!(
            events,
            [AgentEvent::ToolFinished { id: "c".into(), ok: false, output: "nothing".into(), images: vec![] }]
        );
        let events = notify(&mut s, "turn/completed", json!({"turn": {"id": "u1", "status": "interrupted"}}));
        assert_eq!(events, [AgentEvent::TurnFinished { status: TurnStatus::Interrupted, error: None }]);
        assert_eq!(s.command(AgentCommand::Interrupt), None, "without a turn there is nothing to stop");
    }

    #[test]
    fn stopping_before_the_turn_has_an_id_still_stops_it() {
        let mut s = state();
        let start = s
            .command(AgentCommand::StartTurn {
                text: "go".into(),
                images: vec![],
                write: true,
                commands: false,
                tree: None,
            })
            .unwrap();
        assert_eq!(s.command(AgentCommand::Interrupt), None);
        let (_, answer) = s.line(&json!({"id": start["id"], "result": {"turn": {"id": "u9"}}}));
        assert_eq!(
            (answer[0]["method"].as_str(), answer[0]["params"]["turnId"].as_str()),
            (Some("turn/interrupt"), Some("u9"))
        );
        assert!(s.line(&json!({"method": "x", "params": {}})).1.is_empty(), "only once");
    }

    #[test]
    fn a_refused_turn_leaves_nothing_behind_for_the_next() {
        let mut s = state();
        let start = |s: &mut State| {
            s.command(AgentCommand::StartTurn {
                text: "go".into(),
                images: vec![],
                write: true,
                commands: false,
                tree: None,
            })
            .unwrap()
        };
        let first = start(&mut s);
        s.command(AgentCommand::Interrupt);
        assert_eq!(
            s.command(AgentCommand::Inject { text: "one more thing".into(), images: vec![] }),
            None,
            "waits for the id"
        );
        let (events, _) = s.line(&json!({"id": first["id"], "error": {"message": "no"}}));
        assert_eq!(events[1], AgentEvent::InjectRejected { text: "one more thing".into() });
        let second = start(&mut s);
        let (_, answers) = s.line(&json!({"id": second["id"], "result": {"turn": {"id": "u2"}}}));
        assert!(answers.is_empty(), "{answers:?}");
    }

    #[test]
    fn an_early_call_is_sent_once_the_turn_has_an_id() {
        let mut s = state();
        let start = s
            .command(AgentCommand::StartTurn {
                text: "go".into(),
                images: vec![],
                write: true,
                commands: false,
                tree: None,
            })
            .unwrap();
        s.command(AgentCommand::Inject { text: "wait".into(), images: vec![] });
        let (_, answers) = s.line(&json!({"id": start["id"], "result": {"turn": {"id": "u1"}}}));
        assert_eq!(answers[0]["params"]["expectedTurnId"], "u1");
    }

    fn with_models() -> State {
        let m = |id: &str, default: bool, efforts: &[&str]| {
            let efforts: Vec<_> = efforts.iter().map(|e| json!({"reasoningEffort": e})).collect();
            model(&json!({"model": id, "displayName": id, "isDefault": default,
                          "defaultReasoningEffort": "medium", "supportedReasoningEfforts": efforts}))
        };
        let models = vec![m("large", true, &["low", "medium", "ultra"]), m("small", false, &["low", "medium"])];
        State { models, ..state() }
    }

    #[test]
    fn a_choice_is_checked_against_the_catalog_and_sent_with_every_turn() {
        let choice = |model: Option<&str>, effort: Option<&str>| Choice {
            model: model.map(str::to_owned),
            effort: effort.map(str::to_owned),
        };
        let mut s = with_models();
        s.defaults = choice(Some("large"), Some("ultra"));
        assert_eq!(s.configure(&choice(None, None)), AgentEvent::Configured(choice(Some("large"), Some("ultra"))));
        let small = choice(Some("small"), Some("medium"));
        assert_eq!(
            s.configure(&choice(Some("small"), None)),
            AgentEvent::Configured(small.clone()),
            "there is no ultra there"
        );
        for wrong in [choice(Some("nonexistent"), None), choice(Some("small"), Some("ultra"))] {
            assert!(matches!(s.configure(&wrong), AgentEvent::ChoiceRejected { .. }));
        }
        assert_eq!(s.using, small, "a refused choice changes nothing");
        let turn = s
            .command(AgentCommand::StartTurn {
                text: "x".into(),
                images: vec![],
                write: false,
                commands: false,
                tree: None,
            })
            .unwrap();
        assert_eq!((&turn["params"]["model"], &turn["params"]["effort"]), (&json!("small"), &json!("medium")));
        assert_eq!(turn["params"]["approvalsReviewer"], "user");
    }

    #[test]
    fn a_reroute_is_shown_for_one_turn() {
        let mut s = with_models();
        s.configure(&Choice::default());
        let events = notify(&mut s, "model/rerouted", json!({"fromModel": "large", "toModel": "small"}));
        assert!(matches!(&events[0], AgentEvent::Using(c) if c.model.as_deref() == Some("small")));
        let events = notify(&mut s, "turn/completed", json!({"turn": {"id": "u", "status": "completed"}}));
        assert!(matches!(&events[0], AgentEvent::Using(c) if c.model.as_deref() == Some("large")));
    }

    #[test]
    fn a_model_nobody_can_check_is_withdrawn_when_its_turn_fails() {
        let odd = |name: &str| Choice { model: Some(name.into()), effort: None };
        let start = |s: &mut State, text: &str| {
            s.command(AgentCommand::StartTurn {
                text: text.into(),
                images: vec![],
                write: false,
                commands: false,
                tree: None,
            })
            .unwrap();
        };
        let end = |s: &mut State, status: &str, message: &str, code: Value| {
            let error = json!({"message": message, "codexErrorInfo": code});
            notify(s, "turn/completed", json!({"turn": {"id": "u", "status": status, "error": error}}))
        };
        let withdrawn = |events: &[AgentEvent]| matches!(events[0], AgentEvent::ChoiceRejected { .. });
        let mut s = State { other_provider: true, ..with_models() };
        s.configure(&Choice::default());
        assert!(matches!(s.configure(&odd("odd")), AgentEvent::Configured(_)));

        for (text, status, message, code) in [
            ("x", "failed", "stream disconnected", json!(null)),
            ("x", "failed", "the model is busy", json!("serverOverloaded")),
            ("x", "interrupted", "", json!(null)),
            ("/compact", "completed", "", json!(null)),
            ("/compact", "failed", "", json!("modelNotFound")),
        ] {
            start(&mut s, text);
            assert!(
                !withdrawn(&end(&mut s, status, message, code)),
                "{text} {status} says nothing about the model"
            );
        }
        start(&mut s, "x");
        notify(&mut s, "model/rerouted", json!({"fromModel": "odd", "toModel": "small"}));
        let events = end(&mut s, "failed", "does not exist", json!("modelNotFound"));
        assert!(!withdrawn(&events), "the error concerns the target of the reroute");
        start(&mut s, "x");
        assert!(withdrawn(&end(&mut s, "failed", "does not exist", json!("modelNotFound"))));
        assert_eq!(s.using.model.as_deref(), Some("large"));

        s.configure(&odd("real"));
        start(&mut s, "x");
        end(&mut s, "completed", "", json!(null));
        start(&mut s, "x");
        assert!(!withdrawn(&end(&mut s, "failed", "model gone", json!(null))), "has already proven itself");
        s.configure(&odd("wrong"));
        start(&mut s, "x");
        assert!(withdrawn(&end(&mut s, "failed", "The model 'wrong' does not exist", json!("badRequest"))));
        assert_eq!(s.using.model.as_deref(), Some("real"));
    }

    #[test]
    fn an_exhausted_quota_is_reported_before_the_turn_ends() {
        let error = json!({"message": "Limit", "codexErrorInfo": "usageLimitExceeded"});
        let turn = json!({"turn": {"id": "u", "status": "failed", "error": error}});
        let events = notify(&mut state(), "turn/completed", turn);
        assert!(matches!(events[..], [AgentEvent::LimitReached, AgentEvent::TurnFinished { .. }]));
        let usage = json!({"rateLimits": {"primary": {"usedPercent": 69, "windowDurationMins": 10080,
                           "resetsAt": 5}, "secondary": null}});
        let week = Limit { minutes: 10080, model: None, used_percent: 69, resets_at: Some(5000) };
        let events = notify(&mut state(), "account/rateLimits/updated", usage.clone());
        assert_eq!(events, [AgentEvent::Limits(vec![week.clone()])]);

        // Asked for while the quota is used up. Without an answer from the account, nothing changes.
        let mut s = state();
        let mut ask = |result: Value| {
            let call = s.command(AgentCommand::AskLimits).unwrap();
            assert_eq!(call["method"], "account/rateLimits/read");
            s.line(&json!({"id": call["id"], "result": result})).0
        };
        assert_eq!(ask(usage), [AgentEvent::Limits(vec![week])]);
        assert_eq!(ask(json!({})), []);
    }

    #[test]
    fn a_continued_thread_does_not_count_its_past_again() {
        let mut s = state();
        let report = |s: &mut State, total: u64, last: u64| {
            let of = |n: u64| json!({"inputTokens": n, "cachedInputTokens": n / 2, "outputTokens": 1});
            let usage = json!({"tokenUsage": {"total": of(total), "last": of(last)}});
            notify(s, "thread/tokenUsage/updated", usage)
        };
        assert_eq!(report(&mut s, 100, 40), []);
        s.turn = Some("u".into());
        let tokens = Tokens { input: 10, cached: 10, output: 0 };
        assert_eq!(report(&mut s, 120, 20), [AgentEvent::TokensUsed(tokens)]);
        assert_eq!(report(&mut s, 120, 20), [], "repeated");
        let mut fresh = State { turn: Some("u".into()), ..state() };
        let tokens = Tokens { input: 10, cached: 10, output: 1 };
        assert_eq!(report(&mut fresh, 20, 20), [AgentEvent::TokensUsed(tokens)]);
    }

    #[test]
    fn questions_reach_the_chat() {
        let ask = json!({"id": 3, "method": "item/tool/requestUserInput", "params": {"questions": [
            {"id": "q", "header": "Format", "question": "Which one?", "options": [
                {"label": "CSV", "description": "simple"}]}]}});
        let (events, answers) = state().line(&ask);
        assert!(matches!(&events[0], AgentEvent::Message { text } if text.contains("**CSV**: simple")));
        assert_eq!(answers[0]["result"]["answers"], json!({}));
    }

    #[test]
    fn approvals_name_host_and_folder_and_need_a_turn() {
        let mut s = State { project: "/project".into(), turn: Some("u".into()), ..state() };
        let ask = json!({"id": 4, "method": "item/commandExecution/requestApproval", "params": {
            "threadId": "sub-agent", "command": "curl x", "cwd": "/elsewhere",
            "networkApprovalContext": {"host": "example.org", "protocol": "https"}}});
        let (events, _) = s.line(&ask);
        let AgentEvent::ApprovalRequested { detail, .. } = &events[0] else { panic!("{events:?}") };
        assert_eq!(detail, "curl x\nNetwork: example.org (https)\nFolder: /elsewhere");
        let done =
            json!({"method": "serverRequest/resolved", "params": {"threadId": "sub-agent", "requestId": 4}});
        assert_eq!(s.line(&done).0, [AgentEvent::ApprovalExpired { id: "4".into() }]);
        s.turn = None;
        let (events, answers) = s.line(&ask);
        assert!(matches!(&events[0], AgentEvent::Notice { .. }));
        assert_eq!(answers[0]["result"]["decision"], "decline");
    }

    #[test]
    fn a_late_message_returns_to_the_queue() {
        let mut s = state();
        let call = s.command(AgentCommand::Inject { text: "Stop".into(), images: vec![] }).unwrap();
        let (events, _) = s.line(&json!({"id": call["id"], "error": {"message": "no active turn"}}));
        assert_eq!(events, [AgentEvent::InjectRejected { text: "Stop".into() }]);
    }

    #[test]
    fn file_approvals_show_the_change_and_answer_once() {
        let mut s = State { turn: Some("u".into()), ..state() };
        let item = json!({"type": "fileChange", "id": "f", "changes": [{"path": "a.rs", "diff": "+new"}]});
        notify(&mut s, "item/started", json!({"item": item}));
        let ask = json!({"id": 7, "method": "item/fileChange/requestApproval",
                         "params": {"threadId": "t", "itemId": "f", "reason": null}});
        let (events, answer) = s.line(&ask);
        assert!(answer.is_empty());
        assert!(matches!(&events[0], AgentEvent::ApprovalRequested { detail, .. } if detail == "a.rs\n+new"));
        let answer = s.command(AgentCommand::AnswerApproval { id: "7".into(), allow: false }).unwrap();
        assert_eq!(answer, json!({"id": 7, "result": {"decision": "decline"}}));
        assert_eq!(notify(&mut s, "serverRequest/resolved", json!({"requestId": 7})), []);
    }

    #[test]
    fn a_kept_thread_becomes_a_dialog() {
        let thread = json!({"turns": [{"startedAt": 3, "items": [
            {"type": "userMessage", "content": [{"type": "text", "text": "Go"}, {"type": "localImage", "path": "x"}]},
            {"type": "reasoning", "summary": []},
            {"type": "commandExecution", "id": "c", "command": "ls", "status": "failed", "aggregatedOutput": "no",
             "startedAtMs": 3500},
            {"type": "agentMessage", "text": "Done"}]}]});
        let told: Vec<_> = history(&thread)
            .into_iter()
            .map(|(at, entry)| {
                let value = serde_json::to_value(entry).unwrap();
                (at, value["text"].as_str().or(value["output"].as_str()).unwrap().to_owned(), value["ok"].clone())
            })
            .collect();
        let expected = [(3000, "Go", Value::Null), (3500, "no", json!(false)), (3000, "Done", Value::Null)];
        assert_eq!(told, expected.map(|(at, text, ok)| (at, text.to_owned(), ok)));
    }

    #[test]
    fn other_threads_are_ignored() {
        let line = json!({"method": "item/agentMessage/delta", "params": {"threadId": "x", "delta": "internal"}});
        assert_eq!(state().line(&line).0, []);
    }

    #[test]
    fn unknown_requests_are_refused_not_ignored() {
        let (events, answer) = state().line(&json!({"id": 9, "method": "new/unknown", "params": {}}));
        assert!(events.is_empty());
        assert_eq!(answer[0]["error"]["code"], -32601);
    }
}
