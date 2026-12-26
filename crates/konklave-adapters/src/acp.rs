//! Antigravity (`agy acp`) and opencode (`opencode acp`): the Agent Client Protocol, JSON-RPC in lines, one session
//! per agent.
//!
//! The mode without a terminal (`agy -p`) has no way to hand an approval to the human. It quietly refuses instead.
//!
//! Antigravity writes inside of the project without asking, whatever the mode. Only a rule in its settings changes
//! that, and `agy acp` reads settings from disk only. So it gets a folder of its own in place of `~/.gemini`, with
//! such a rule, see `antigravity.rs`. The human's own settings, rules and chats of Antigravity do not apply there: what
//! Konklave starts keeps its chats in that folder.
//!
//! opencode asks for nothing unless its configuration says so. It takes configuration from the environment as well, so
//! its files stay as they are, and its chats are the ones the human sees in opencode too.

use crate::antigravity;
use crate::chats::{Chat, Places, title_of};
use crate::history::{self, History};
use crate::images::Images;
use crate::platform::{private_dir, program, write_private};
use crate::process::JsonProcess;
use crate::{
    Launch, MCP_NAME, Out, asks_to_compact, clip, compacted, compacting, epoch_ms, percent, role_text, used,
};
use anyhow::{Context, Result, anyhow, bail};
use konklave_core::text::ui_language;
use konklave_core::{Access, AgentCommand, AgentEvent, Choice, ImageId, ModelInfo, Tokens, TurnStatus, human};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinSet;
use tokio::time::timeout;

/// The programs that speak this protocol.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Agent {
    #[default]
    Antigravity,
    Opencode,
}

impl Agent {
    pub fn of(harness: &str) -> Option<Self> {
        match harness {
            "antigravity" => Some(Self::Antigravity),
            "opencode" => Some(Self::Opencode),
            _ => None,
        }
    }

    pub fn program(self) -> &'static str {
        match self {
            Self::Antigravity => antigravity::PROGRAM,
            Self::Opencode => "opencode",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Antigravity => antigravity::NAME,
            Self::Opencode => "opencode",
        }
    }
}

const START_TIMEOUT: Duration = Duration::from_secs(60);
/// A model id ends in one of these, for example `gemini-4-carbon-high`.
const EFFORTS: [&str; 6] = ["none", "low", "medium", "high", "xhigh", "max"];

pub async fn run(
    agent: Agent,
    launch: Launch,
    out: Out,
    mut commands: UnboundedReceiver<AgentCommand>,
) -> Result<()> {
    let mut process = match agent {
        Agent::Antigravity => antigravity::serve(&launch.cwd, &home(&launch.copies))?,
        Agent::Opencode => opencode(&launch.cwd, Some(&launch))?,
    };
    let mut early = Vec::new();
    let started = timeout(START_TIMEOUT, start(agent, &mut process, &launch, &mut early)).await;
    let (mut state, events) =
        started.with_context(|| human!("program.start_timeout", program = agent.name()))??;
    events.into_iter().for_each(|e| out.send(e));
    let filled = fill_level(agent, &launch);
    tokio::pin!(filled);
    let mut asking = true;
    let mut early = early.into_iter();
    let result = loop {
        let (events, answers) = match early.next() {
            Some(line) => state.line(&line),
            None => tokio::select! {
                command = commands.recv() => match command {
                    None | Some(AgentCommand::Shutdown) => break Ok(()),
                    Some(command) => state.command(command),
                },
                line = process.read() => match line? {
                    Some(line) => state.line(&line),
                    None => break Err(anyhow!(process.exit_reason().await)),
                },
                percent = &mut filled, if asking => {
                    asking = false;
                    (percent.map(|percent| AgentEvent::ContextUsed { percent }).into_iter().collect(), vec![])
                }
            },
        };
        events.into_iter().for_each(|e| out.send(e));
        for answer in answers {
            process.write(&answer).await?;
        }
    };
    process.shutdown().await;
    result
}

/// Folder that stands in for `~/.gemini`, next to the own copies of the project.
pub(crate) fn home(copies: &Path) -> PathBuf {
    copies.parent().unwrap_or(copies).join(antigravity::OWN)
}

/// With `launch`, opencode knows its role and asks before it writes, runs a command, fetches a page or leaves the
/// project. Tools of MCP servers that the human does not trust ask as well.
fn opencode(cwd: &Path, launch: Option<&Launch>) -> Result<JsonProcess> {
    let mut command = Command::new(program(Agent::Opencode.program()));
    command.arg("acp").current_dir(cwd);
    if let Some(launch) = launch {
        let role =
            write_private(&launch.runtime_dir, &format!("{}.opencode.md", launch.name), &role_text(launch))?;
        let mut permission = json!({"edit": "ask", "bash": "ask", "webfetch": "ask", "external_directory": "ask"});
        for server in launch.servers.iter().filter(|server| !server.trusted) {
            permission[format!("{}_*", server.name)] = json!("ask");
        }
        // Nothing secret in here: the token of the hub travels with the session.
        let config = json!({"permission": permission, "instructions": [role]});
        command.env("OPENCODE_CONFIG_CONTENT", config.to_string());
    }
    JsonProcess::spawn(Agent::Opencode.name(), command)
}

/// Asks for models and effort levels. A session without a message leaves no chat behind.
pub async fn catalog(agent: Agent, cwd: &Path, runtime_dir: &Path) -> Result<Vec<ModelInfo>> {
    let mut process = match agent {
        Agent::Antigravity => antigravity::serve(cwd, &runtime_dir.join("antigravity"))?,
        Agent::Opencode => opencode(cwd, None)?,
    };
    let early = &mut Vec::new();
    hello(&mut process, early).await?;
    let session = request(&mut process, early, 2, "session/new", json!({"cwd": cwd, "mcpServers": []})).await?;
    if agent == Agent::Antigravity {
        let _ = request(&mut process, early, 3, "session/close", json!({"sessionId": session["sessionId"]})).await;
    }
    process.shutdown().await;
    if let (Agent::Opencode, Some(id)) = (agent, session["sessionId"].as_str()) {
        let _ = delete_opencode(cwd, id).await;
    }
    Ok(models(agent, &session).0)
}

/// Removes a chat of opencode. Its ACP server has no method for that (1.19), its command line does.
pub async fn delete_opencode(cwd: &Path, id: &str) -> Result<()> {
    let mut command = Command::new(program(Agent::Opencode.program()));
    command.args(["session", "delete", id]).current_dir(cwd).stdin(Stdio::null());
    let output = command.output().await?;
    if output.status.success() {
        return Ok(());
    }
    bail!("opencode session delete: {}", String::from_utf8_lossy(&output.stderr).trim())
}

/// What a command of opencode prints. Through a pipe, opencode loses the end of long answers (1.19), so they go through
/// a file.
async fn ask_opencode(places: &Places, args: &[&str]) -> Result<Value> {
    private_dir(&places.rooms)?;
    let text = output_of_opencode(&places.cwd, &places.rooms, args).await?;
    // Without any chat it prints nothing at all.
    if text.trim_ascii().is_empty() { Ok(Value::Null) } else { Ok(serde_json::from_slice(&text)?) }
}

async fn output_of_opencode(cwd: &Path, dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    static FILES: AtomicU64 = AtomicU64::new(0);
    let name = format!("opencode-{}-{}.json", std::process::id(), FILES.fetch_add(1, Ordering::Relaxed));
    let file = write_private(dir, &name, "")?;
    let work = async {
        let mut command = Command::new(program(Agent::Opencode.program()));
        command.args(args).current_dir(cwd).stdin(Stdio::null()).kill_on_drop(true);
        // Not `output()`, which always replaces the file by a pipe.
        let child = command.stdout(std::fs::File::create(&file)?).stderr(Stdio::piped()).spawn()?;
        let output = child.wait_with_output().await?;
        if !output.status.success() {
            bail!("opencode {}: {}", args[0], String::from_utf8_lossy(&output.stderr).trim());
        }
        Ok(std::fs::read(&file)?)
    };
    let result = work.await;
    let _ = std::fs::remove_file(&file);
    result
}

/// How full the context of a continued session is. Antigravity tells it by itself, opencode only after the next turn.
async fn fill_level(agent: Agent, launch: &Launch) -> Option<u8> {
    let session = launch.resume.as_deref().filter(|_| agent == Agent::Opencode)?;
    let level = fill_level_of_opencode(launch, session).await;
    level.inspect_err(|e| tracing::debug!("opencode does not tell how full the context is: {e:#}")).ok().flatten()
}

async fn fill_level_of_opencode(launch: &Launch, session: &str) -> Result<Option<u8>> {
    if !session.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!("unexpected session id");
    }
    // Aborted answers count nothing.
    let query = format!(
        "SELECT data FROM message WHERE session_id = '{session}' AND json_extract(data, '$.role') = 'assistant' \
         AND json_extract(data, '$.tokens.input') + json_extract(data, '$.tokens.cache.read') > 0 \
         ORDER BY time_created DESC LIMIT 1"
    );
    let (cwd, dir) = (&launch.cwd, &launch.runtime_dir);
    let rows = output_of_opencode(cwd, dir, &["db", &query, "--format", "json"]).await?;
    let rows: Value = serde_json::from_slice(&rows)?;
    let last: Value = serde_json::from_str(rows[0]["data"].as_str().context("no answer yet")?)?;
    let provider = last["providerID"].as_str().unwrap_or_default();
    let models = output_of_opencode(cwd, dir, &["models", provider, "--verbose"]).await?;
    Ok(filled(&last, &String::from_utf8_lossy(&models)))
}

/// `models` is a list of names, each followed by its details as JSON.
fn filled(last: &Value, models: &str) -> Option<u8> {
    // The numbers of a summary are those of the conversation before it.
    if last["summary"] == true {
        return None;
    }
    let name = format!("{}/{}\n", last["providerID"].as_str()?, last["modelID"].as_str()?);
    let at = models.match_indices(&name).map(|(at, _)| at).find(|at| *at == 0 || models[..*at].ends_with('\n'))?;
    let details =
        serde_json::Deserializer::from_str(&models[at + name.len()..]).into_iter::<Value>().next()?.ok()?;
    let used = last["tokens"]["input"].as_u64()? + last["tokens"]["cache"]["read"].as_u64().unwrap_or(0);
    percent(Some(used), details["limit"]["context"].as_u64())
}

/// Chats of all projects. The ACP server would only name the newest hundred, and `session list` only those of the
/// project in which it runs. Those of sub-agents belong to another chat and go with it.
pub async fn chats_of_opencode(places: &Places) -> Result<Vec<Chat>> {
    let query = "SELECT id, title, time_updated AS updated, directory FROM session WHERE parent_id IS NULL";
    let all = ask_opencode(places, &["db", query, "--format", "json"]).await?;
    let chat = |session: &Value| Chat {
        id: string(&session["id"]),
        title: title_of(session["title"].as_str().unwrap_or_default()),
        updated_at: session["updated"].as_u64().unwrap_or(0),
        own: false,
        project: string(&session["directory"]),
    };
    Ok(all.as_array().into_iter().flatten().map(chat).collect())
}

pub async fn dialog_of_opencode(places: &Places, id: &str) -> Result<History> {
    Ok(history::opencode(&ask_opencode(places, &["export", id]).await?))
}

/// Chats of Antigravity: those of the human in `~/.gemini`, and those that Konklave began, in the folders of the rooms.
pub async fn chats(places: &Places) -> Result<Vec<Chat>> {
    let mut asked = JoinSet::new();
    for (folder, own) in antigravity::folders(&places.rooms) {
        let cwd = places.cwd.clone();
        asked.spawn(async move { chats_in(&cwd, &folder, own).await });
    }
    let mut found = Vec::new();
    while let Some(chats) = asked.join_next().await {
        found.extend(chats??);
    }
    Ok(found)
}

async fn chats_in(cwd: &Path, folder: &Path, own: bool) -> Result<Vec<Chat>> {
    let mut process = if own { antigravity::serve(cwd, folder)? } else { antigravity::serve_human(cwd)? };
    let early = &mut Vec::new();
    hello(&mut process, early).await?;
    let result = request(&mut process, early, 2, "session/list", json!({})).await;
    process.shutdown().await;
    let chat = |session: &Value| Chat {
        id: string(&session["sessionId"]),
        title: title_of(session["title"].as_str().unwrap_or_default()),
        updated_at: session["updatedAt"].as_str().and_then(epoch_ms).unwrap_or(0),
        own,
        project: string(&session["cwd"]),
    };
    let chats = result?["sessions"].as_array().into_iter().flatten().map(chat).collect::<Vec<_>>();
    // Its index may still name what was removed.
    Ok(chats.into_iter().filter(|chat| antigravity::holds(folder, &chat.id)).collect())
}

async fn hello(process: &mut JsonProcess, early: &mut Vec<Value>) -> Result<()> {
    let params = json!({
        "protocolVersion": 1,
        // Antigravity reads, writes and runs commands itself, and asks before it does.
        "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
        "clientInfo": {"name": "konklave", "title": "Konklave", "version": env!("CARGO_PKG_VERSION")},
    });
    request(process, early, 1, "initialize", params).await.map(drop)
}

/// Request during startup, before the main loop runs. Notifications in between go to `early`.
async fn request(
    process: &mut JsonProcess,
    early: &mut Vec<Value>,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value> {
    process.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await?;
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

/// Opens the session, or continues an earlier one.
async fn start(
    agent: Agent,
    process: &mut JsonProcess,
    launch: &Launch,
    early: &mut Vec<Value>,
) -> Result<(State, Vec<AgentEvent>)> {
    hello(process, early).await?;
    let role = role_text(launch);
    let mut params = json!({
        "cwd": launch.cwd,
        "mcpServers": servers(launch)?,
        "additionalDirectories": [launch.copies, launch.images.shared()],
        "_meta": {"systemPrompt": {"append": role}, "antigravity": {"systemPrompt": {"append": role}}},
    });
    let result = match &launch.resume {
        Some(session) => {
            params["sessionId"] = json!(session);
            let result = request(process, early, 2, "session/load", params).await;
            // The whole history is repeated first. The human has it already.
            early.retain(is_usage);
            // Do not silently start over: the human would see a history that Antigravity no longer knows.
            result.with_context(|| human!("program.resume_failed"))?
        }
        None => request(process, early, 2, "session/new", params).await?,
    };
    let session = launch.resume.clone().or_else(|| result["sessionId"].as_str().map(str::to_owned));
    let session = session.with_context(|| human!("program.no_thread", program = agent.name()))?;
    let (models, using) = models(agent, &result);
    let mut state = State {
        agent,
        session: session.clone(),
        read_only: launch.access == Access::Read,
        unattended: launch.access.unattended(),
        full: launch.access == Access::Full,
        project: launch.cwd.clone(),
        copies: launch.copies.clone(),
        shared: launch.images.shared().to_owned(),
        images: Some(launch.images.clone()),
        trusted: launch.servers.iter().filter(|s| s.trusted).map(|s| s.name.clone()).collect(),
        models,
        using,
        next_id: 10,
        ..State::default()
    };
    state.trusted.push(MCP_NAME.to_owned());
    if agent == Agent::Antigravity {
        // Konklave decides on every request itself. Another mode would let Antigravity approve its own edits.
        let mode = json!({"sessionId": session, "modeId": "default"});
        if let Err(e) = request(process, early, 3, "session/set_mode", mode).await {
            tracing::warn!("Antigravity does not accept the mode: {e:#}");
        }
    }
    let mut first = AgentEvent::Configured(state.using.clone());
    if launch.choice != Choice::default() {
        first = match state.model_id(&launch.choice) {
            Ok((id, choice)) => {
                let (method, set) = set_model(agent, &session, &id);
                match request(process, early, 4, method, set).await {
                    Ok(_) => {
                        state.using = choice;
                        AgentEvent::Configured(state.using.clone())
                    }
                    Err(e) => AgentEvent::ChoiceRejected { reason: format!("{e:#}") },
                }
            }
            // An invalid choice should not prevent the start. The default applies then.
            Err(reason) => AgentEvent::ChoiceRejected { reason },
        };
    }
    Ok((state, vec![first, AgentEvent::Ready { session_id: Some(session) }]))
}

/// Antigravity names every combination of model and effort as a model of its own. Returns them grouped, and what
/// the session uses.
fn models(agent: Agent, session: &Value) -> (Vec<ModelInfo>, Choice) {
    if agent == Agent::Opencode {
        return listed(session);
    }
    let mut found: Vec<ModelInfo> = Vec::new();
    for model in session["models"]["availableModels"].as_array().into_iter().flatten() {
        let (id, effort) = split(model["modelId"].as_str().unwrap_or_default());
        if id.is_empty() {
            continue;
        }
        let at = found.iter().position(|m| m.id == id).unwrap_or_else(|| {
            // The description is the name without the effort.
            let name = [&model["description"], &model["name"]].into_iter().find_map(|n| n.as_str());
            found.push(ModelInfo {
                id: id.to_owned(),
                name: name.filter(|n| !n.is_empty()).unwrap_or(id).to_owned(),
                description: String::new(),
                resolves_to: None,
                efforts: Vec::new(),
                default_effort: None,
            });
            found.len() - 1
        });
        found[at].efforts.extend(effort.map(str::to_owned));
    }
    for model in &mut found {
        model.efforts.sort_by_key(|effort| EFFORTS.iter().position(|e| e == effort));
        let medium = model.efforts.iter().find(|e| *e == "medium").or(model.efforts.first());
        model.default_effort = medium.cloned();
    }
    let (model, effort) = split(session["models"]["currentModelId"].as_str().unwrap_or_default());
    let model = Some(model.to_owned()).filter(|m| !m.is_empty());
    (found, Choice { model, effort: effort.map(str::to_owned) })
}

/// opencode offers its models as an option of the session. Which effort levels a model has, it tells only once the
/// model is chosen, so Konklave leaves them at what opencode picks.
fn listed(session: &Value) -> (Vec<ModelInfo>, Choice) {
    let mut options = session["configOptions"].as_array().into_iter().flatten();
    let Some(option) = options.find(|option| option["id"] == "model") else {
        return Default::default();
    };
    let model = |model: &Value| ModelInfo {
        id: string(&model["value"]),
        name: string(&model["name"]),
        description: String::new(),
        resolves_to: None,
        efforts: Vec::new(),
        default_effort: None,
    };
    let found = option["options"].as_array().into_iter().flatten().map(model).collect();
    (found, Choice { model: option["currentValue"].as_str().map(str::to_owned), effort: None })
}

fn set_model(agent: Agent, session: &str, id: &str) -> (&'static str, Value) {
    match agent {
        Agent::Antigravity => ("session/set_model", json!({"sessionId": session, "modelId": id})),
        Agent::Opencode => {
            ("session/set_config_option", json!({"sessionId": session, "configId": "model", "value": id}))
        }
    }
}

fn split(id: &str) -> (&str, Option<&str>) {
    match id.rsplit_once('-') {
        Some((model, effort)) if EFFORTS.contains(&effort) => (model, Some(effort)),
        _ => (id, None),
    }
}

/// MCP servers travel with the session, through the input of the program. Nothing is written into its settings,
/// and no token reaches a command line.
fn servers(launch: &Launch) -> Result<Value> {
    let header = |token: &str| json!({"name": "Authorization", "value": format!("Bearer {token}")});
    let own =
        json!({"type": "http", "name": MCP_NAME, "url": launch.mcp_url, "headers": [header(&launch.mcp_token)]});
    let mut servers = vec![own];
    for server in &launch.servers {
        server.check(ui_language()).map_err(anyhow::Error::msg)?;
        servers.push(match &server.url {
            Some(url) => {
                let token = server.token_env.as_ref().and_then(|name| std::env::var(name).ok());
                let headers: Vec<Value> = token.iter().map(|token| header(token)).collect();
                json!({"type": "http", "name": server.name, "url": url, "headers": headers})
            }
            None => {
                let value = |(name, value): (&String, &Option<String>)| {
                    let value = value.clone().or_else(|| std::env::var(name).ok())?;
                    Some(json!({"name": name, "value": value}))
                };
                let env: Vec<Value> = server.env.iter().filter_map(value).collect();
                json!({"name": server.name, "command": server.command[0], "args": server.command[1..], "env": env})
            }
        });
    }
    Ok(json!(servers))
}

#[derive(Default)]
struct State {
    agent: Agent,
    session: String,
    /// The human gave this agent no right to write at all.
    read_only: bool,
    /// With the right to write, files in the project change without asking.
    unattended: bool,
    /// With the right to write, nothing goes to the human.
    full: bool,
    project: PathBuf,
    /// Folder that holds the own copies of the project.
    copies: PathBuf,
    /// Folder for files that the models hand to each other.
    shared: PathBuf,
    images: Option<Images>,
    /// MCP servers whose tools run without asking.
    trusted: Vec<String>,
    models: Vec<ModelInfo>,
    using: Choice,
    /// The agent may write in the project.
    write: bool,
    /// Without that right, everything but changing files is still free at the level "full".
    commands: bool,
    /// Own copy of the project for the current turn. Then it writes there instead.
    tree: Option<PathBuf>,
    next_id: u64,
    /// Request that carries the running turn.
    turn: Option<u64>,
    /// The human stopped the running turn.
    stopping: bool,
    /// Choices that Antigravity has not confirmed yet.
    choices: HashMap<u64, Choice>,
    /// Text since the last tool call.
    text: String,
    /// Names of tools that are announced and not started yet.
    names: HashMap<String, String>,
    /// Tool calls that have started and not ended.
    open: HashSet<String>,
    /// Entry of the compaction that is running.
    compaction: Option<String>,
    /// Approvals the human has not answered: the request and what Antigravity offers as answers.
    approvals: HashMap<String, (Value, Value)>,
}

type Output = (Vec<AgentEvent>, Vec<Value>);

impl State {
    fn call(&mut self, method: &str, params: Value) -> (u64, Value) {
        self.next_id += 1;
        (self.next_id, json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params}))
    }

    /// The id Antigravity knows a choice by, and the choice with everything filled in.
    fn model_id(&self, choice: &Choice) -> Result<(String, Choice), String> {
        let model = choice.model.clone().or_else(|| self.using.model.clone()).unwrap_or_default();
        let Some(info) = self.models.iter().find(|m| m.is(&model)) else {
            return Err(human!("model.unknown", program = self.agent.name(), model = model));
        };
        let same = choice.model.is_none() || choice.model == self.using.model;
        let kept = self.using.effort.clone().filter(|effort| same && info.efforts.contains(effort));
        let effort = choice.effort.clone().or(kept).or_else(|| info.default_effort.clone());
        match effort {
            Some(effort) if !info.efforts.contains(&effort) => {
                Err(human!("effort.unknown", model = info.name, effort = effort, known = info.efforts.join(", ")))
            }
            Some(effort) => Ok((format!("{model}-{effort}"), Choice { model: Some(model), effort: Some(effort) })),
            None => Ok((model.clone(), Choice { model: Some(model), effort: None })),
        }
    }

    fn command(&mut self, command: AgentCommand) -> Output {
        match command {
            AgentCommand::StartTurn { text, images, write, commands, tree } => {
                (self.write, self.commands, self.tree) = (write, commands, tree);
                let params = json!({"sessionId": self.session, "prompt": self.input(&text, &images)});
                let (id, call) = self.call("session/prompt", params);
                self.turn = Some(id);
                let mut events = vec![AgentEvent::TurnStarted];
                // The protocol has no message for it, so it lasts as long as the turn.
                self.compaction = asks_to_compact(&text).then(|| format!("compact-{id}"));
                events.extend(self.compaction.as_deref().map(compacting));
                (events, vec![call])
            }
            // The protocol takes a message only between two turns.
            AgentCommand::Inject { text, .. } => (vec![AgentEvent::InjectRejected { text }], vec![]),
            AgentCommand::Configure(choice) => match self.model_id(&choice) {
                Ok((id, choice)) => {
                    let (method, params) = set_model(self.agent, &self.session, &id);
                    let (request, call) = self.call(method, params);
                    self.choices.insert(request, choice);
                    (vec![], vec![call])
                }
                Err(reason) => (vec![AgentEvent::ChoiceRejected { reason }], vec![]),
            },
            AgentCommand::Rights { write } => {
                self.write = write;
                (vec![], vec![])
            }
            AgentCommand::Interrupt if self.turn.is_some() => {
                self.stopping = true;
                // The end of the turn reports them as expired.
                let (_, mut answers) = self.expire(false);
                let params = json!({"sessionId": self.session});
                answers.push(json!({"jsonrpc": "2.0", "method": "session/cancel", "params": params}));
                (vec![], answers)
            }
            AgentCommand::AnswerApproval { id, allow } => match self.approvals.remove(&id) {
                // Stopped in the meantime: Antigravity has its answer already.
                Some((request, options)) if !request.is_null() => {
                    (vec![], vec![verdict(&request, &options, allow)])
                }
                _ => (vec![], vec![]),
            },
            AgentCommand::AskLimits | AgentCommand::Interrupt | AgentCommand::Shutdown => (vec![], vec![]),
        }
    }

    fn input(&self, text: &str, images: &[ImageId]) -> Value {
        let image = |id: &ImageId| {
            let (mime, data) = self.images.as_ref()?.base64(id).ok()?;
            Some(json!({"type": "image", "mimeType": mime, "data": data}))
        };
        json!(images.iter().filter_map(image).chain([json!({"type": "text", "text": text})]).collect::<Vec<_>>())
    }

    /// Open approvals are void: the turn is over, or the human stops it. With `forget`, the human learns of it.
    fn expire(&mut self, forget: bool) -> Output {
        let cancelled = |request: &Value| json!({"jsonrpc": "2.0", "id": request, "result": {"outcome": {"outcome": "cancelled"}}});
        let answers = self.approvals.values().filter(|(request, _)| !request.is_null());
        let answers = answers.map(|(request, _)| cancelled(request)).collect();
        if !forget {
            // Answered, but still on the screen of the human.
            self.approvals.values_mut().for_each(|(request, _)| *request = Value::Null);
            return (vec![], answers);
        }
        let open = std::mem::take(&mut self.approvals);
        (open.into_keys().map(|id| AgentEvent::ApprovalExpired { id }).collect(), answers)
    }

    fn line(&mut self, line: &Value) -> Output {
        let (id, params) = (&line["id"], &line["params"]);
        match line["method"].as_str() {
            None => self.answered(id.as_u64(), line),
            // Outside of a turn there is only the history, which a continued session repeats, and how full it is.
            Some("session/update")
                if params["sessionId"] == self.session.as_str() && (self.turn.is_some() || is_usage(line)) =>
            {
                (self.update(&params["update"]), vec![])
            }
            Some("session/request_permission") if !id.is_null() => self.permission(id, params),
            // Reading files and running terminals for Antigravity is not offered.
            Some(_) if !id.is_null() => {
                let error = json!({"code": -32601, "message": "Method not found"});
                (vec![], vec![json!({"jsonrpc": "2.0", "id": id, "error": error})])
            }
            Some(_) => (vec![], vec![]),
        }
    }

    /// Antigravity answers one of our requests.
    fn answered(&mut self, id: Option<u64>, line: &Value) -> Output {
        let error = line.get("error").map(|e| e["message"].as_str().unwrap_or("?").to_owned());
        let Some(id) = id else { return (vec![], vec![]) };
        if let Some(choice) = self.choices.remove(&id) {
            let event = match error {
                Some(reason) => AgentEvent::ChoiceRejected { reason },
                None => {
                    self.using = choice;
                    AgentEvent::Configured(self.using.clone())
                }
            };
            return (vec![event], vec![]);
        }
        if self.turn != Some(id) {
            return (vec![], vec![]);
        }
        self.turn = None;
        let stopped = std::mem::take(&mut self.stopping);
        let mut events = self.flush();
        let unfinished = |id| AgentEvent::ToolFinished { id, ok: false, output: String::new(), images: vec![] };
        events.extend(self.open.drain().map(unfinished));
        let (expired, answers) = self.expire(true);
        events.extend(expired);
        let result = &line["result"];
        events.extend(used(tokens(self.agent, result)));
        let (status, error) = match (error, result["stopReason"].as_str()) {
            (Some(error), _) => (TurnStatus::Failed, Some(clip(&error, 600))),
            // opencode ends the turn this way as well when a tool was refused.
            (None, Some("cancelled")) if stopped => (TurnStatus::Interrupted, None),
            (None, Some("refusal")) => {
                (TurnStatus::Failed, Some(human!("program.refused", program = self.agent.name())))
            }
            (None, _) => (TurnStatus::Completed, None),
        };
        let done = status == TurnStatus::Completed;
        events.extend(self.compaction.take().map(|id| compacted(&id, done, "")));
        events.push(AgentEvent::TurnFinished { status, error });
        (events, answers)
    }

    fn flush(&mut self) -> Vec<AgentEvent> {
        let text = std::mem::take(&mut self.text);
        if text.trim().is_empty() { vec![] } else { vec![AgentEvent::Message { text }] }
    }

    fn update(&mut self, update: &Value) -> Vec<AgentEvent> {
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "agent_message_chunk" => {
                let Some(text) = update["content"]["text"].as_str().filter(|text| !text.is_empty()) else {
                    return vec![];
                };
                self.text.push_str(text);
                vec![AgentEvent::TextDelta { text: text.to_owned() }]
            }
            "tool_call" | "tool_call_update" => self.tool(update, false),
            "usage_update" => {
                let percent = percent(update["used"].as_u64(), update["size"].as_u64());
                percent.map(|percent| AgentEvent::ContextUsed { percent }).into_iter().collect()
            }
            _ => vec![],
        }
    }

    /// `asked`: the call comes with a request for permission, so it is complete.
    fn tool(&mut self, call: &Value, asked: bool) -> Vec<AgentEvent> {
        let id = string(&call["toolCallId"]);
        let mut events = Vec::new();
        // opencode announces a tool before it knows what the tool is to do.
        let known = asked || call["status"] != "pending";
        if let (false, Some(name)) = (known, call["name"].as_str()) {
            self.names.insert(id.clone(), name.to_owned());
        }
        if !id.is_empty() && known && self.open.insert(id.clone()) {
            events.extend(self.flush());
            let name = self.names.remove(&id).unwrap_or_else(|| tool_name(call));
            events.push(AgentEvent::ToolStarted { id: id.clone(), name, detail: detail(call) });
        }
        let status = call["status"].as_str().unwrap_or_default();
        if ["completed", "failed"].contains(&status) && self.open.remove(&id) {
            let blocks: Vec<&Value> =
                call["content"].as_array().into_iter().flatten().map(|block| &block["content"]).collect();
            let texts: Vec<&str> = blocks.iter().filter_map(|block| block["text"].as_str()).collect();
            let output = match &call["rawOutput"] {
                _ if !texts.is_empty() => texts.join("\n"),
                Value::Null => String::new(),
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let images = self.images.as_ref().map(|images| images.collect(&json!(blocks))).unwrap_or_default();
            let (ok, output) = (status == "completed", clip(&output, 4000));
            events.push(AgentEvent::ToolFinished { id, ok, output, images });
        }
        events
    }

    /// Antigravity asks before a tool runs. Konklave answers what its own rules settle, the human the rest.
    fn permission(&mut self, request: &Value, params: &Value) -> Output {
        let (call, options) = (&params["toolCall"], &params["options"]);
        if self.turn.is_none() {
            let cancelled = json!({"outcome": {"outcome": "cancelled"}});
            return (vec![], vec![json!({"jsonrpc": "2.0", "id": request, "result": cancelled})]);
        }
        let paths = paths(call);
        let all = |inside: &dyn Fn(&Path) -> bool| !paths.is_empty() && paths.iter().all(|p| inside(Path::new(p)));
        let server = server_of(call);
        let helps = self.full && self.commands && !self.write;
        let allow = match call["kind"].as_str().unwrap_or("other") {
            _ if server.is_some() => server.filter(|server| self.trusted.contains(server)).map(|_| true),
            "think" => Some(true),
            "read" | "search" => all(&|path| self.readable(path)).then_some(true),
            "edit" | "delete" | "move" if self.read_only => Some(false),
            "edit" | "delete" | "move" => {
                let allowed = all(&|path| self.writable(path));
                (allowed || helps).then_some(allowed)
            }
            "execute" | "fetch" => None,
            _ => None,
        };
        if let Some(allow) = allow.or((helps || self.full && self.write).then_some(true)) {
            return (vec![], vec![verdict(request, options, allow)]);
        }
        let mut events = self.tool(call, true);
        let id = match call["toolCallId"].as_str() {
            Some(id) if !self.approvals.contains_key(id) => id.to_owned(),
            _ => request.to_string(),
        };
        self.approvals.insert(id.clone(), (request.clone(), options.clone()));
        events.push(AgentEvent::ApprovalRequested { id, title: tool_name(call), detail: detail(call) });
        (events, vec![])
    }

    fn readable(&self, path: &Path) -> bool {
        [&self.project, &self.copies, &self.shared].into_iter().any(|folder| inside(path, folder))
    }

    /// Where the agent may write without asking. With a copy of its own, that is there and not in the project.
    fn writable(&self, path: &Path) -> bool {
        let work = match &self.tree {
            Some(tree) => inside(path, tree),
            None => self.write && self.unattended && inside(path, &self.project),
        };
        work || inside(path, &self.shared)
    }
}

/// A message about how full the context is. Antigravity also sends it when a session continues.
fn is_usage(line: &Value) -> bool {
    line["params"]["update"]["sessionUpdate"] == "usage_update"
}

/// The answer to a request for permission. Only for this one call: the next one asks again.
fn verdict(request: &Value, options: &Value, allow: bool) -> Value {
    let (exact, kind) = if allow { ("allow_once", "allow") } else { ("reject_once", "reject") };
    let options = || options.as_array().into_iter().flatten();
    let kind_of = |option: &&Value| option["kind"].as_str().unwrap_or_default().to_owned();
    let option =
        options().find(|o| kind_of(o) == exact).or_else(|| options().find(|o| kind_of(o).starts_with(kind)));
    let outcome = match option {
        Some(option) => json!({"outcome": "selected", "optionId": option["optionId"]}),
        // Nothing fits. Without an answer the tool does not run.
        None => json!({"outcome": "cancelled"}),
    };
    json!({"jsonrpc": "2.0", "id": request, "result": {"outcome": outcome}})
}

/// Name of the MCP server behind a tool call. Antigravity calls all of them through its tool `call_mcp_tool`.
fn server_of(call: &Value) -> Option<String> {
    call["rawInput"]["ServerName"].as_str().map(str::to_owned)
}

fn paths(call: &Value) -> Vec<&str> {
    call["locations"].as_array().into_iter().flatten().filter_map(|place| place["path"].as_str()).collect()
}

fn tool_name(call: &Value) -> String {
    let name = [&call["rawInput"]["ToolName"], &call["name"], &call["title"], &call["kind"]]
        .into_iter()
        .find_map(|n| n.as_str().filter(|n| !n.is_empty()));
    clip(name.unwrap_or("?"), 120)
}

/// What a tool is about to do. JSON keeps arguments with spaces or line breaks apart.
fn detail(call: &Value) -> String {
    let input = &call["rawInput"];
    let input = match if input["ToolName"].is_string() { &input["Arguments"] } else { input } {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let text = if input.is_empty() { paths(call).join("\n") } else { input };
    clip(&text, 2000)
}

fn tokens(agent: Agent, result: &Value) -> Tokens {
    let usage = [&result["usage"], &result["_meta"]["usage"], &result["_meta"]["antigravity"]["usage"]];
    let usage = usage.into_iter().find(|usage| usage.is_object()).unwrap_or(&Value::Null);
    let count = |names: [&str; 2]| names.iter().find_map(|name| usage[name].as_u64()).unwrap_or(0);
    Tokens {
        input: count(["inputTokens", "input_tokens"]),
        cached: count(["cachedReadTokens", "cache_read_tokens"]),
        // Antigravity counts thinking as output, opencode next to it.
        output: count(["outputTokens", "output_tokens"])
            + if agent == Agent::Opencode { count(["thoughtTokens", "thought_tokens"]) } else { 0 },
    }
}

/// Whether `path` lies in `folder`, going by the names alone. A path with `..` lies nowhere.
fn inside(path: &Path, folder: &Path) -> bool {
    let parts = |path: &Path| {
        let name = |part: Component| {
            let text = part.as_os_str().to_string_lossy().into_owned();
            // Windows does not tell upper from lower case, and Antigravity may write the drive either way.
            if cfg!(windows) { text.to_lowercase() } else { text }
        };
        path.components().filter(|part| *part != Component::CurDir).map(name).collect::<Vec<_>>()
    };
    let plain = path.is_absolute() && !path.components().any(|part| part == Component::ParentDir);
    let (path, folder) = (parts(path), parts(folder));
    plain && !folder.is_empty() && path.starts_with(&folder)
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(rest: &str) -> PathBuf {
        PathBuf::from(if cfg!(windows) { format!(r"C:\{rest}") } else { format!("/{rest}") })
    }

    fn state() -> State {
        let model = |id: &str, family: &str| json!({"modelId": id, "name": id, "description": family});
        let session = json!({"models": {"currentModelId": "gemini-4-carbon-medium", "availableModels": [
            model("gemini-4-carbon-high", "Gemini 4 Carbon"),
            model("gemini-4-carbon-medium", "Gemini 4 Carbon"),
            model("gemini-4-carbon-low", "Gemini 4 Carbon"),
            model("gpt-6-luna-none", "GPT-6 Luna"),
            model("gemini-pro-orchestrator", "Gemini 4 Neon")]}});
        let (models, using) = models(Agent::Antigravity, &session);
        State {
            session: "s".into(),
            project: root("project"),
            copies: root("copies"),
            shared: root("shared"),
            trusted: vec![MCP_NAME.into()],
            models,
            using,
            next_id: 10,
            ..State::default()
        }
    }

    fn choice(model: Option<&str>, effort: Option<&str>) -> Choice {
        Choice { model: model.map(str::to_owned), effort: effort.map(str::to_owned) }
    }

    fn turn(s: &mut State, write: bool) -> u64 {
        let start =
            AgentCommand::StartTurn { text: "go".into(), images: vec![], write, commands: false, tree: None };
        let (events, calls) = s.command(start);
        assert_eq!(events, [AgentEvent::TurnStarted]);
        assert_eq!(calls[0]["params"]["prompt"], json!([{"type": "text", "text": "go"}]));
        calls[0]["id"].as_u64().unwrap()
    }

    fn update(update: Value) -> Value {
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s", "update": update}})
    }

    fn ask(s: &mut State, id: u64, kind: &str, path: Option<&Path>) -> Output {
        let options = json!([{"optionId": "yes", "kind": "allow_once"}, {"optionId": "always", "kind": "allow_always"},
                             {"optionId": "no", "kind": "reject_once"}]);
        let locations: Vec<Value> = path.iter().map(|path| json!({"path": path})).collect();
        let call = json!({"toolCallId": format!("w{id}"), "title": "Tool", "kind": kind,
                          "locations": locations, "rawInput": {"command": "rm -rf x"}});
        let params = json!({"sessionId": "s", "toolCall": call, "options": options});
        s.line(&json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": params}))
    }

    fn chosen(output: &Output) -> Option<&str> {
        output.1.first()?["result"]["outcome"]["optionId"].as_str()
    }

    #[test]
    fn every_effort_of_a_model_becomes_one_entry() {
        let s = state();
        let carbon = &s.models[0];
        assert_eq!((carbon.id.as_str(), carbon.name.as_str()), ("gemini-4-carbon", "Gemini 4 Carbon"));
        assert_eq!(carbon.efforts, ["low", "medium", "high"]);
        assert_eq!(carbon.default_effort.as_deref(), Some("medium"));
        assert_eq!(s.models[2].id, "gemini-pro-orchestrator", "no effort in the name");
        assert!(s.models[2].efforts.is_empty());
        assert_eq!(s.using, choice(Some("gemini-4-carbon"), Some("medium")));
    }

    #[test]
    fn a_choice_names_model_and_effort_together() {
        let mut s = state();
        assert_eq!(s.model_id(&choice(None, Some("high"))).unwrap().0, "gemini-4-carbon-high");
        assert_eq!(s.model_id(&choice(Some("gpt-6-luna"), None)).unwrap().0, "gpt-6-luna-none");
        let whole = s.model_id(&choice(Some("gemini-pro-orchestrator"), None)).unwrap();
        assert_eq!(whole.0, "gemini-pro-orchestrator");
        assert!(s.model_id(&choice(Some("nonexistent"), None)).is_err());
        assert!(s.model_id(&choice(None, Some("max"))).is_err());

        let (events, calls) = s.command(AgentCommand::Configure(choice(None, Some("low"))));
        assert!(events.is_empty());
        assert_eq!(calls[0]["params"], json!({"sessionId": "s", "modelId": "gemini-4-carbon-low"}));
        let (events, _) = s.line(&json!({"jsonrpc": "2.0", "id": calls[0]["id"], "result": {}}));
        assert_eq!(events, [AgentEvent::Configured(choice(Some("gemini-4-carbon"), Some("low")))]);
        let (_, calls) = s.command(AgentCommand::Configure(choice(Some("gpt-6-luna"), None)));
        let refused = json!({"jsonrpc": "2.0", "id": calls[0]["id"], "error": {"code": -32602, "message": "no"}});
        assert_eq!(s.line(&refused).0, [AgentEvent::ChoiceRejected { reason: "no".into() }]);
        assert_eq!(s.using.effort.as_deref(), Some("low"), "what applied before still applies");
    }

    #[test]
    fn a_continued_session_tells_how_full_it_is() {
        let mut s = state();
        let usage = update(json!({"sessionUpdate": "usage_update", "used": 50, "size": 200}));
        assert_eq!(s.line(&usage).0, [AgentEvent::ContextUsed { percent: 25 }], "without a turn as well");

        let models =
            "x/qwen-large\n{\n  \"limit\": {\"context\": 10}\n}\nx/qwen\n{\n  \"limit\": {\"context\": 1000}\n}\n";
        let mut last =
            json!({"providerID": "x", "modelID": "qwen", "tokens": {"input": 100, "cache": {"read": 300}}});
        assert_eq!(filled(&last, models), Some(40));
        assert_eq!(filled(&last, "y/other\n{}\n"), None);
        last["summary"] = json!(true);
        assert_eq!(filled(&last, models), None);
    }

    #[test]
    fn a_compaction_lasts_as_long_as_its_turn() {
        let mut s = state();
        for (answer, ok) in [(json!({"stopReason": "end_turn"}), true), (json!({"stopReason": "refusal"}), false)]
        {
            let start = AgentCommand::StartTurn {
                text: "/compact".into(),
                images: vec![],
                write: false,
                commands: false,
                tree: None,
            };
            let (events, calls) = s.command(start);
            let id = format!("compact-{}", calls[0]["id"]);
            assert_eq!(events, [AgentEvent::TurnStarted, compacting(&id)]);
            let (events, _) = s.line(&json!({"jsonrpc": "2.0", "id": calls[0]["id"], "result": answer}));
            assert_eq!(events[0], compacted(&id, ok, ""));
        }
        turn(&mut s, true);
        assert!(s.compaction.is_none(), "any other turn has no such entry");
    }

    #[test]
    fn a_turn_carries_text_and_tools_to_its_end() {
        let mut s = state();
        let id = turn(&mut s, true);
        let chunk = |text: &str| {
            update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}))
        };
        assert_eq!(s.line(&chunk("I am ")).0, [AgentEvent::TextDelta { text: "I am ".into() }]);
        s.line(&chunk("looking."));
        let foreign = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "other",
                             "update": {"sessionUpdate": "agent_message_chunk", "content": {"text": "foreign"}}}});
        assert!(s.line(&foreign).0.is_empty());
        let started = update(json!({"sessionUpdate": "tool_call", "toolCallId": "w1", "title": "ls",
                                    "kind": "execute", "status": "in_progress", "rawInput": {"command": "ls"}}));
        let detail = r#"{"command":"ls"}"#.to_owned();
        assert_eq!(
            s.line(&started).0,
            [
                AgentEvent::Message { text: "I am looking.".into() },
                AgentEvent::ToolStarted { id: "w1".into(), name: "ls".into(), detail },
            ]
        );
        let done = update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "w1", "status": "completed",
                                 "content": [{"type": "content", "content": {"type": "text", "text": "a.txt"}}]}));
        let finished =
            AgentEvent::ToolFinished { id: "w1".into(), ok: true, output: "a.txt".into(), images: vec![] };
        assert_eq!(s.line(&done).0, [finished]);
        let fill = update(json!({"sessionUpdate": "usage_update", "used": 50, "size": 200}));
        assert_eq!(s.line(&fill).0, [AgentEvent::ContextUsed { percent: 25 }]);
        s.line(&chunk("Done."));
        let usage = json!({"inputTokens": 7, "outputTokens": 3, "thoughtTokens": 2, "cachedReadTokens": 5});
        let end = json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn", "usage": usage}});
        assert_eq!(
            s.line(&end).0,
            [
                AgentEvent::Message { text: "Done.".into() },
                AgentEvent::TokensUsed(Tokens { input: 7, cached: 5, output: 3 }),
                AgentEvent::TurnFinished { status: TurnStatus::Completed, error: None },
            ]
        );
        let (events, calls) = s.command(AgentCommand::Inject { text: "one more thing".into(), images: vec![] });
        assert_eq!(events, [AgentEvent::InjectRejected { text: "one more thing".into() }]);
        assert!(calls.is_empty());
    }

    #[test]
    fn writing_follows_the_right_to_write() {
        let mut s = state();
        let (project, outside) = (root("project").join("a.txt"), root("elsewhere").join("a.txt"));
        turn(&mut s, false);
        assert_eq!(chosen(&ask(&mut s, 1, "read", Some(&project))), Some("yes"));
        assert_eq!(chosen(&ask(&mut s, 2, "edit", Some(&root("shared").join("b.txt")))), Some("yes"));
        let (events, answers) = ask(&mut s, 3, "edit", Some(&project));
        assert!(answers.is_empty(), "without the right to write, the human decides");
        assert!(matches!(&events[1], AgentEvent::ApprovalRequested { id, detail, .. }
                         if id == "w3" && detail == r#"{"command":"rm -rf x"}"#));
        let (_, answers) = s.command(AgentCommand::AnswerApproval { id: "w3".into(), allow: false });
        assert_eq!(answers[0]["result"]["outcome"], json!({"outcome": "selected", "optionId": "no"}));

        s.command(AgentCommand::Rights { write: true });
        for (id, kind) in [(16, "edit"), (17, "delete"), (18, "move")] {
            let (events, answers) = ask(&mut s, id, kind, Some(&project));
            assert!(
                answers.is_empty() && events.len() == 2,
                "{kind}: at this level, the human decides every change"
            );
        }
        assert_eq!(chosen(&ask(&mut s, 19, "edit", Some(&root("shared").join("b.txt")))), Some("yes"));
        s.unattended = true;
        assert_eq!(chosen(&ask(&mut s, 4, "edit", Some(&project))), Some("yes"));
        assert!(chosen(&ask(&mut s, 5, "edit", Some(&outside))).is_none(), "outside it asks");
        assert!(chosen(&ask(&mut s, 6, "edit", Some(&root("project").join("..").join("x")))).is_none());
        assert!(chosen(&ask(&mut s, 7, "read", Some(&outside))).is_none());
        assert!(chosen(&ask(&mut s, 8, "execute", Some(&project))).is_none(), "commands always ask");
        assert!(chosen(&ask(&mut s, 9, "edit", None)).is_none(), "without a path, nothing is safe");

        s.full = true;
        assert_eq!(chosen(&ask(&mut s, 13, "execute", Some(&project))), Some("yes"));
        assert_eq!(chosen(&ask(&mut s, 14, "edit", Some(&outside))), Some("yes"));
        s.write = false;
        assert!(chosen(&ask(&mut s, 15, "execute", Some(&project))).is_none(), "somebody else may be writing");
        s.commands = true;
        assert_eq!(chosen(&ask(&mut s, 20, "execute", Some(&project))), Some("yes"), "a helper, like its lead");
        assert_eq!(chosen(&ask(&mut s, 21, "edit", Some(&project))), Some("no"), "but it changes no files there");
        (s.full, s.unattended, s.write, s.commands) = (false, false, true, false);

        let tree = root("copies").join("7");
        s.tree = Some(tree.clone());
        assert_eq!(chosen(&ask(&mut s, 10, "edit", Some(&tree.join("a.txt")))), Some("yes"));
        assert!(
            chosen(&ask(&mut s, 11, "edit", Some(&project))).is_none(),
            "with its own copy, not in the project"
        );
        s.read_only = true;
        assert_eq!(chosen(&ask(&mut s, 12, "edit", Some(&tree.join("a.txt")))), Some("no"));
    }

    #[test]
    fn stopping_voids_open_approvals() {
        let mut s = state();
        let id = turn(&mut s, true);
        ask(&mut s, 1, "execute", None);
        let (events, answers) = s.command(AgentCommand::Interrupt);
        assert!(events.is_empty());
        assert_eq!(
            answers[0],
            json!({"jsonrpc": "2.0", "id": 1, "result": {"outcome": {"outcome": "cancelled"}}})
        );
        assert_eq!(answers[1]["method"], "session/cancel");
        let end = json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "cancelled"}});
        let (events, answers) = s.line(&end);
        assert!(answers.is_empty(), "already answered");
        assert!(events.contains(&AgentEvent::ApprovalExpired { id: "w1".into() }));
        assert_eq!(
            events.last(),
            Some(&AgentEvent::TurnFinished { status: TurnStatus::Interrupted, error: None })
        );
        let (events, answers) = ask(&mut s, 2, "execute", None);
        assert!(events.is_empty(), "between two turns nobody asks the human");
        assert_eq!(answers[0]["result"]["outcome"]["outcome"], "cancelled");
    }

    #[test]
    fn a_tool_of_a_trusted_server_runs_without_asking() {
        let mut s = state();
        turn(&mut s, false);
        let call = |server: &str| {
            let tool = json!({"toolCallId": "w", "title": "ask_agent", "kind": "other",
                              "rawInput": {"ServerName": server, "ToolName": "ask_agent"}});
            let params = json!({"toolCall": tool, "options": [{"optionId": "yes", "kind": "allow_once"}]});
            json!({"jsonrpc": "2.0", "id": 1, "method": "session/request_permission", "params": params})
        };
        assert_eq!(chosen(&s.line(&call(MCP_NAME))), Some("yes"));
        assert!(s.line(&call("foreign")).1.is_empty());
    }
}
