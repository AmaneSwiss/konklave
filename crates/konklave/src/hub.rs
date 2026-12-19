//! The hub loop: takes everything in, asks the core and carries out its effects.
//!
//! A single task owns the room. That means no locks and an unambiguous order.

use crate::autostart::Autostart;
use crate::endpoints::Endpoints;
use crate::imports::{self, Order, Source};
use crate::rooms::{Rooms, typed_folder};
use crate::settings::{Settings, system_language};
use crate::store::{COLUMN, Column, Store, column_id};
use crate::trees::{Refusal, Trees};
use anyhow::Result;
use konklave_adapters::{
    ACCOUNTS, Chat, ChatRef, Commands, HARNESSES, History, Images, Launch, Places, accepts_provider, catalog,
    chats, continues, dialog, launch, remove_chats, sign_in, signed_in,
    templates::{self, Template},
};
use konklave_core::text::{set_ui_language, ui_language};
use konklave_core::{
    About, Access, AgentCommand, AgentEvent, AgentSpec, CallId, Choice, Effect, Entry, FileChange, ImageId, Lang,
    McpServer, Millis, ModelInfo, PromptLang, Provider, RequestId, Room, ToolCall, human, prompt,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::AbortHandle;

/// More characters of a diff would only slow down the interface.
const LONGEST_DIFF: usize = 200_000;

pub type Answer = oneshot::Sender<Result<String, String>>;

/// Longer titles would only get in the way.
const LONGEST_TITLE: usize = 120;

/// Commands from the interface.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiCommand {
    Send {
        agent: String,
        text: String,
        #[serde(default)]
        images: Vec<ImageId>,
        #[serde(default)]
        urgent: bool,
    },
    /// The same message to several models at once. How they see each other is in the settings.
    SendRound {
        agents: Vec<String>,
        text: String,
        #[serde(default)]
        images: Vec<ImageId>,
    },
    /// Holds back a waiting message while the human changes it.
    EditWaiting {
        agent: String,
        id: u64,
    },
    /// Ends that. Without a `text`, the message stays as it was.
    SaveWaiting {
        agent: String,
        id: u64,
        #[serde(default)]
        text: Option<String>,
    },
    RemoveWaiting {
        agent: String,
        id: u64,
    },
    /// Delivers a waiting message into the running turn.
    SendWaiting {
        agent: String,
        id: u64,
    },
    AnswerApproval {
        agent: String,
        id: String,
        allow: bool,
    },
    /// Takes over what a task has changed in its own copy of the project, or drops it.
    SettleChanges {
        id: RequestId,
        accept: bool,
    },
    /// Reads such changes. The result arrives as a `diff` event.
    Diff {
        id: RequestId,
    },
    Stop {
        agent: Option<String>,
    },
    Resume {
        agent: Option<String>,
    },
    AddAgent {
        spec: AgentSpec,
        /// Key for its custom endpoint. Without one, the stored key for this address applies.
        #[serde(default)]
        key: Option<String>,
        /// Another room than this one.
        #[serde(default)]
        room: Option<String>,
        /// An earlier chat that it takes up.
        #[serde(default)]
        source: Option<Source>,
        /// Opens another room without a window, only for tests.
        #[serde(default)]
        hidden: bool,
    },
    RemoveAgent {
        agent: String,
    },
    RestartAgent {
        agent: String,
        /// With an empty context instead of continuing the session.
        #[serde(default)]
        fresh: bool,
    },
    /// Looks for the models of a custom endpoint. The result arrives as a `catalog` event.
    Discover {
        provider: Provider,
        #[serde(default)]
        key: Option<String>,
    },
    /// Removes what was entered for a template, including its keys.
    ResetTemplate {
        template: String,
    },
    /// Looks for all rooms and for the chats of all programs. The results arrive as a `rooms` event and one `chats`
    /// event per program.
    ListChats,
    /// What was said in a chat. Arrives as a `dialog` event.
    ReadChat {
        source: Source,
    },
    /// Removes chats of programs. The remaining ones arrive as `chats` events.
    RemoveChats {
        chats: Vec<ChatRef>,
    },
    /// Removes the dialog with an agent, the agent itself and the chat of its program.
    RemoveColumn {
        room: String,
        agent: String,
    },
    /// Gives a chat another title in Konklave. An empty one brings the original back.
    RenameChat {
        source: Source,
        title: String,
    },
    /// Gives an earlier chat to an agent, as something to read. The end arrives as an `imported` event.
    ImportChat {
        #[serde(default)]
        room: Option<String>,
        agent: String,
        source: Source,
        /// Opens another room without a window, only for tests.
        #[serde(default)]
        hidden: bool,
    },
    /// Opens the room of a folder, or creates it. The result arrives as a `rooms` event.
    OpenRoom {
        path: String,
        /// Programs of the first models, if the room is new.
        #[serde(default)]
        agents: Vec<String>,
        /// Creates the folder if it does not exist.
        #[serde(default)]
        create: bool,
        /// Without a window, only for tests.
        #[serde(default)]
        hidden: bool,
    },
    /// Removes what Konklave keeps of a room. The project stays.
    RemoveRoom {
        path: String,
    },
    /// Creates an MCP server or replaces the one with the same name.
    SetServer {
        server: McpServer,
    },
    RemoveServer {
        server: String,
    },
    SetChoice {
        agent: String,
        #[serde(flatten)]
        choice: Choice,
    },
    SetAccess {
        agent: String,
        access: Access,
    },
    SetPrivate {
        agent: String,
        private: bool,
    },
    /// Deviates from the configured languages for one agent. Without a value it follows them.
    SetLanguages {
        agent: String,
        prompt: Option<PromptLang>,
        reply: Option<Lang>,
    },
    /// Without an agent, everyone may write.
    SetWriter {
        agent: Option<String>,
    },
    SetRelations {
        agent: String,
        co: Vec<String>,
        leads: Vec<String>,
    },
    SetSettings {
        settings: Settings,
    },
    /// Starts this room when the human signs in to the computer, or no longer.
    SetAutostart {
        on: bool,
    },
    /// Ends the program. The web server takes care of it.
    Quit,
    /// Ends the program and starts it anew, with `update` after installing the newest version. The web server
    /// takes care of it.
    Restart {
        #[serde(default)]
        update: bool,
    },
    /// Looks for a newer version. The result arrives with the state, with `notify` also next to the symbol in the
    /// notification area.
    CheckUpdate {
        #[serde(default)]
        notify: bool,
    },
    /// The human has opened a window of this room, or turned to it. A start without a folder opens the last such room.
    InUse,
    /// Asks every open window to move to the middle of its screen.
    CenterWindow,
    /// Asks every open window to close, because a new one takes its place.
    CloseWindows,
    /// Asks all programs whether somebody is signed in. The results arrive as `account` events.
    CheckAccounts,
    /// Starts the sign-in of a program, in the browser of the human.
    SignIn {
        harness: String,
    },
    CancelSignIn {
        harness: String,
    },
}

pub enum HubMessage {
    Ui {
        command: UiCommand,
        answer: Answer,
    },
    Tool {
        caller: String,
        call: ToolCall,
        answer: oneshot::Sender<ToolAnswer>,
    },
    /// Subscribes to the display and returns the complete state with it, without a gap in between.
    Subscribe {
        answer: oneshot::Sender<(Value, broadcast::Receiver<Arc<str>>)>,
    },
    Settings {
        answer: oneshot::Sender<Settings>,
    },
    /// A program has named its models, or the reason why not.
    Catalog {
        source: String,
        models: Result<Vec<ModelInfo>, String>,
    },
    /// The chats that a program keeps. `error`: why some could not be removed before.
    Chats {
        harness: String,
        result: Result<Vec<Chat>, String>,
        error: Option<String>,
    },
    Dialog {
        source: Source,
        result: Result<History, String>,
    },
    /// The chat for an order has been read.
    Import {
        order: Order,
        history: Result<History, String>,
    },
    /// Something has changed in other rooms, or why it did not work.
    Rooms {
        error: Option<String>,
    },
    /// Another window may have left orders for this room.
    Orders,
    Account {
        harness: String,
        news: AccountNews,
    },
    /// What a look for a newer version found.
    Update {
        result: Result<crate::update::Check, String>,
        notify: bool,
    },
    /// The copy of the project for a task exists, or why it does not.
    TreeReady {
        id: RequestId,
        tree: Result<PathBuf, String>,
    },
    TreeCollected {
        id: RequestId,
        changes: Result<(Vec<FileChange>, PathBuf), String>,
    },
    Shutdown {
        done: oneshot::Sender<()>,
    },
}

pub enum AccountNews {
    /// Whether somebody is signed in, or why that is unknown.
    Checked(Result<bool, String>),
    /// Page of a running sign-in. The number tells it apart from one that was cancelled.
    Link(u64, String),
    Done(u64, Result<(), String>),
}

/// What the human sees of the account of a program.
#[derive(Clone, Default, Serialize)]
struct Account {
    /// Missing until the program has answered.
    signed_in: Option<bool>,
    /// A sign-in is running.
    busy: bool,
    /// Its page, in case the browser did not open.
    link: Option<String>,
    error: Option<String>,
}

/// Text and images for the caller, or why it did not work.
pub type ToolAnswer = Result<ToolResult, String>;

pub struct ToolResult {
    pub text: String,
    pub images: Vec<ImageId>,
    /// The images may go into the shared folder.
    pub public: bool,
}

/// An agent whose program is exiting.
struct Closing {
    launch: u64,
    /// Leaves the room afterwards instead of restarting.
    leaves: bool,
}

/// Where the model list of an agent comes from.
fn source(spec: &AgentSpec) -> &str {
    spec.provider.as_ref().map_or(&spec.harness, |p| &p.base_url)
}

/// Who is calling through the MCP endpoint, and in which language they read their tools.
#[derive(Clone)]
pub struct Caller {
    pub name: String,
    pub language: PromptLang,
}

/// Token → agent. The MCP endpoint reads, only the hub writes.
pub type Tokens = Arc<RwLock<HashMap<String, Caller>>>;

pub struct Hub {
    room: Room,
    store: Store,
    cwd: PathBuf,
    data_dir: PathBuf,
    autostart: Autostart,
    /// What the menu of the symbol in the notification area has to know.
    tray: watch::Sender<crate::tray::State>,
    /// What the last look for a newer version found.
    update: Value,
    runtime_dir: PathBuf,
    mcp_url: String,
    tokens: Tokens,
    agents: HashMap<String, (u64, Commands)>,
    sessions: HashMap<String, String>,
    /// Counts starts. That is how messages from a replaced harness are recognized.
    launches: u64,
    /// Models per harness or address of a custom endpoint. If one is missing, it has not answered yet.
    catalogs: HashMap<String, Vec<ModelInfo>>,
    accounts: BTreeMap<String, Account>,
    /// Running sign-ins with their number.
    signing_in: HashMap<String, (u64, AbortHandle)>,
    sign_ins: u64,
    servers: Vec<McpServer>,
    endpoints: Endpoints,
    settings: Settings,
    images: Images,
    trees: Trees,
    messages: mpsc::UnboundedSender<HubMessage>,
    events: mpsc::UnboundedSender<(u64, String, AgentEvent)>,
    /// Who called, and where the answer goes.
    calls: HashMap<CallId, (String, oneshot::Sender<ToolAnswer>)>,
    closing: HashMap<String, Closing>,
    /// Who leaves together with their dialog.
    erasing: HashSet<String>,
    rooms: Rooms,
    /// Chats per program, as they were last found.
    chats: BTreeMap<String, Vec<Chat>>,
    next_call: CallId,
    /// Open requests as they were last stored.
    pending: String,
    ui: broadcast::Sender<Arc<str>>,
}

pub struct Setup {
    pub store: Store,
    pub cwd: PathBuf,
    /// For display only.
    pub data_dir: PathBuf,
    pub autostart: Autostart,
    pub tray: watch::Sender<crate::tray::State>,
    pub runtime_dir: PathBuf,
    pub mcp_url: String,
    pub tokens: Tokens,
    pub images: Images,
    pub trees: Trees,
    /// Agents for a new room.
    pub defaults: Vec<AgentSpec>,
}

/// The key from the form, or `None` if the field was left empty.
fn entered_key(key: Option<String>) -> Result<Option<String>, String> {
    let key = key.map(|key| key.trim().to_owned()).filter(|key| !key.is_empty());
    // Anything else could not be sent in a header. The message does not repeat the key.
    if key.as_ref().is_some_and(|key| !key.chars().all(|c| c.is_ascii_graphic())) {
        return Err(human!("key.invalid"));
    }
    Ok(key)
}

/// What was said in a chat. `kept`: the entries, if the chat is from a room.
async fn read(source: &Source, kept: Option<History>, places: &Places) -> Result<History, String> {
    match (source, kept) {
        (_, Some(history)) => Ok(history),
        (Source::Program(chat), None) => dialog(chat, places).await.map_err(|e| format!("{e:#}")),
        (Source::Column { .. }, None) => Err(human!("chat.unknown")),
    }
}

fn now() -> Millis {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as Millis)
}

pub fn random_token() -> Result<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no randomness available: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Starts the loop and returns its input.
pub fn start(setup: Setup) -> Result<mpsc::UnboundedSender<HubMessage>> {
    let (tx, rx) = mpsc::unbounded_channel();
    let (events, events_rx) = mpsc::unbounded_channel();
    let saved = setup.store.agents()?;
    let servers = setup.store.servers()?;
    let settings = setup.store.settings()?;
    let mut room = Room::restore(setup.store.relations()?, setup.store.records()?);
    room.max_wakes = Some(settings.max_wakes);
    room.set_default_languages(settings.prompt_language, settings.reply_language);
    set_ui_language(settings.ui_language());
    let endpoints = Endpoints::new(setup.data_dir.clone());
    let rooms = Rooms::new(setup.data_dir.clone());
    let mut hub = Hub {
        room,
        store: setup.store,
        cwd: setup.cwd,
        data_dir: setup.data_dir,
        autostart: setup.autostart,
        tray: setup.tray,
        update: Value::Null,
        runtime_dir: setup.runtime_dir,
        mcp_url: setup.mcp_url,
        tokens: setup.tokens,
        agents: HashMap::new(),
        sessions: HashMap::new(),
        launches: 0,
        catalogs: HashMap::new(),
        accounts: BTreeMap::new(),
        signing_in: HashMap::new(),
        sign_ins: 0,
        servers,
        endpoints,
        settings,
        images: setup.images,
        trees: setup.trees,
        messages: tx.clone(),
        events,
        calls: HashMap::new(),
        closing: HashMap::new(),
        erasing: HashSet::new(),
        rooms,
        chats: BTreeMap::new(),
        next_call: 0,
        pending: String::new(),
        ui: broadcast::channel(4096).0,
    };
    let specs = if saved.is_empty() { setup.defaults } else { saved.iter().map(|a| a.spec.clone()).collect() };
    hub.sessions.extend(saved.into_iter().filter_map(|a| Some((a.spec.name, a.session_id?))));
    for spec in specs {
        hub.add(spec).map_err(anyhow::Error::msg)?;
    }
    // Sessions from versions that did not remember this yet.
    hub.sessions.iter().for_each(|(agent, id)| hub.remember_chat(agent, id));
    hub.room.restore_writer(hub.store.writer()?);
    hub.room.restore_pending(now(), hub.store.pending()?);
    hub.trees.tidy(&hub.room.trees_in_use());
    HARNESSES.iter().for_each(|harness| hub.discover(harness, None, None));
    hub.take_orders();
    hub.apply();
    tokio::spawn(hub.run(rx, events_rx));
    Ok(tx)
}

impl Hub {
    async fn run(
        mut self,
        mut messages: mpsc::UnboundedReceiver<HubMessage>,
        mut events: mpsc::UnboundedReceiver<(u64, String, AgentEvent)>,
    ) {
        let mut ticks = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                message = messages.recv() => match message {
                    None => break,
                    Some(HubMessage::Shutdown { done }) => {
                        self.shutdown(&mut events).await;
                        let _ = done.send(());
                        break;
                    }
                    Some(message) => self.message(message),
                },
                Some((launch, name, event)) = events.recv() => {
                    if self.closing.get(&name).is_some_and(|c| c.launch == launch) {
                        if matches!(event, AgentEvent::Exited { .. }) {
                            self.closed(&name);
                        }
                    } else if self.agents.get(&name).is_some_and(|(current, _)| *current == launch) {
                        // An expired sign-in shows up as an ordinary error.
                        if matches!(
                            event,
                            AgentEvent::Exited { error: Some(_) } | AgentEvent::TurnFinished { error: Some(_), .. }
                        ) {
                            self.check_account_of(&name);
                        }
                        self.room.agent_event(now(), &name, event);
                    }
                }
                _ = ticks.tick() => self.room.tick(now()),
            }
            self.apply();
        }
    }

    fn message(&mut self, message: HubMessage) {
        match message {
            HubMessage::Ui { command, answer } => {
                let result = self.ui_command(command).map(|()| String::new());
                // Whoever has the answer may rely on the consequences having been reported already.
                self.apply();
                let _ = answer.send(result);
            }
            HubMessage::Tool { caller, call: ToolCall::ProposeMcpServer(server), answer }
                if self.servers.iter().any(|s| s.name == server.name) =>
            {
                let lang = self.room.prompt_language(&caller);
                let _ = answer.send(Err(prompt!(lang, "server.exists", menu = human!("action.server"))));
            }
            HubMessage::Tool { caller, call, answer } => {
                self.next_call += 1;
                self.calls.insert(self.next_call, (caller.clone(), answer));
                self.room.tool_call(now(), &caller, self.next_call, call);
            }
            HubMessage::Subscribe { answer } => {
                let _ = answer.send((self.snapshot(), self.ui.subscribe()));
            }
            HubMessage::Settings { answer } => drop(answer.send(self.settings.clone())),
            HubMessage::Catalog { source, models } => {
                let (models, error) = match models {
                    Ok(models) => (models, None),
                    Err(e) => {
                        tracing::warn!("{source} does not report its models: {e}");
                        (Vec::new(), Some(e))
                    }
                };
                self.publish(json!({"type": "catalog", "source": source, "models": models, "error": error}));
                if error.is_none() {
                    self.catalogs.insert(source, models);
                }
            }
            HubMessage::Chats { harness, result, error } => {
                let error = match result {
                    Ok(chats) => {
                        self.chats.insert(harness.clone(), chats);
                        error
                    }
                    Err(e) => error.or(Some(e)),
                };
                self.publish_chats_of(&harness, error);
                self.publish_rooms(None);
            }
            HubMessage::Dialog { source, result } => {
                let (history, error) = result.map_or_else(|e| (Vec::new(), Some(e)), |history| (history, None));
                let (entries, older) = imports::newest(history);
                let entries: Vec<_> =
                    entries.iter().map(|(at, entry)| json!({"at": at, "entry": entry})).collect();
                self.publish(json!({"type": "dialog", "source": source, "entries": entries, "older": older,
                                    "error": error}));
            }
            HubMessage::Import { order, history } => {
                let result = history.and_then(|history| self.import(order, history));
                let (agent, error) = result.map_or_else(|e| (None, Some(e)), |agent| (Some(agent), None));
                if let Some(error) = &error {
                    tracing::warn!("Chat not imported: {error}");
                }
                self.publish(json!({"type": "imported", "agent": agent, "error": error}));
                self.publish_rooms(None);
                self.publish_chats();
            }
            HubMessage::Rooms { error } => {
                self.publish_rooms(error);
                self.publish_chats();
            }
            HubMessage::Orders => self.take_orders(),
            HubMessage::Account { harness, news } => self.account_news(&harness, news),
            HubMessage::Update { result, notify } => {
                use crate::update::Check;
                let (status, tag, text) = match result {
                    Ok(Check::Current) => {
                        ("current", None, human!("update.current", version = crate::update::version()))
                    }
                    Ok(Check::Newer(tag)) => {
                        let text = human!("update.newer", tag = tag);
                        ("newer", Some(tag), text)
                    }
                    Ok(Check::Unnumbered(tag)) => ("unnumbered", None, human!("update.unnumbered", tag = tag)),
                    Err(error) => ("failed", None, human!("update.check_failed", error = error)),
                };
                if notify {
                    crate::tray::notify(&text);
                }
                let install = tag.as_ref().map(|tag| human!("tray.install", tag = tag));
                self.tray.send_modify(|state| state.install = install);
                self.update = json!({"status": status, "tag": tag, "text": text});
                self.publish(json!({"type": "state", "state": self.state()}));
            }
            HubMessage::TreeReady { id, tree } => self.room.tree_ready(now(), id, tree),
            HubMessage::TreeCollected { id, changes } => self.room.tree_collected(now(), id, changes),
            HubMessage::Shutdown { .. } => {}
        }
    }

    /// Everything the interface needs to draw itself.
    fn snapshot(&self) -> Value {
        json!({"type": "snapshot", "state": self.state(), "records": self.room.records(),
               "catalogs": self.catalogs, "accounts": self.accounts, "templates": self.templates(),
               "server_templates": templates::servers(), "shared": self.images.shared(),
               "data_dir": self.data_dir, "version": crate::update::version()})
    }

    /// Templates with what the human entered for them.
    fn templates(&self) -> Vec<Template> {
        let mut entered = self.endpoints.all();
        let mut all = templates::providers();
        for template in &mut all {
            if let Some(endpoint) = template.base_url.as_ref().and_then(|_| entered.remove(template.id)) {
                template.has_key = endpoint.has_key();
                template.saved = endpoint.differs_from(template.base_url.as_deref().unwrap_or_default());
                template.base_url = Some(endpoint.address);
            }
        }
        all
    }

    /// Stores address and key for the next time. Agents that use the endpoint already get the new key too.
    fn remember_endpoint(&mut self, provider: &Provider, key: Option<&str>) -> Result<(), String> {
        let (id, address) = (&provider.id, &provider.base_url);
        let changed = key.is_some() && self.endpoints.key(id, address).as_deref() != key;
        let saved = self.endpoints.remember(id, address, key);
        saved.map_err(|e| human!("endpoint.not_saved", error = format!("{e:#}")))?;
        self.publish(json!({"type": "templates", "templates": self.templates()}));
        if changed {
            let uses = |s: &AgentSpec| s.provider.as_ref().is_some_and(|p| (&p.id, &p.base_url) == (id, address));
            self.room.specs().iter().filter(|s| uses(s)).for_each(|s| self.room.reload(&s.name));
        }
        Ok(())
    }

    fn ui_command(&mut self, command: UiCommand) -> Result<(), String> {
        match command {
            UiCommand::Send { agent, text, images, urgent } => {
                if let Some(missing) = images.iter().find(|id| self.images.path(id).is_none()) {
                    return Err(human!("image.missing", id = missing));
                }
                self.room.human_input(now(), &agent, &text, images, urgent)
            }
            UiCommand::SendRound { agents, text, images } => {
                if let Some(missing) = images.iter().find(|id| self.images.path(id).is_none()) {
                    return Err(human!("image.missing", id = missing));
                }
                let (blind, replies) = (self.settings.round_blind, self.settings.round_replies);
                self.room.human_round(now(), &agents, &text, images, blind, replies)
            }
            UiCommand::EditWaiting { agent, id } => self.room.edit_waiting(&agent, id),
            UiCommand::SaveWaiting { agent, id, text } => self.room.save_waiting(now(), &agent, id, text),
            UiCommand::RemoveWaiting { agent, id } => self.room.remove_waiting(now(), &agent, id),
            UiCommand::SendWaiting { agent, id } => self.room.send_waiting(now(), &agent, id),
            UiCommand::AnswerApproval { agent, id, allow } => self.room.answer_approval(now(), &agent, &id, allow),
            UiCommand::SettleChanges { id, accept } => {
                self.room.may_settle(id, accept, None)?;
                self.settle(id, accept).map_err(|refusal| match refusal {
                    Refusal::Conflict(files) => human!("changes.conflict", files = files.join(", ")),
                    Refusal::Other(e) => human!("changes.failed", reason = format!("{e:#}")),
                })
            }
            UiCommand::Diff { id } => {
                let bytes = std::fs::read(self.trees.patch(id)).map_err(|_| human!("changes.no_diff"))?;
                let text: String = String::from_utf8_lossy(&bytes).chars().take(LONGEST_DIFF).collect();
                self.publish(json!({"type": "diff", "id": id, "text": text, "path": self.trees.patch(id),
                                    "cut": text.len() < bytes.len()}));
                Ok(())
            }
            UiCommand::Stop { agent } => {
                match agent {
                    Some(agent) => self.room.stop_agent(now(), &agent),
                    None => self.room.stop_all(now()),
                }
                Ok(())
            }
            UiCommand::Resume { agent } => {
                self.room.resume(now(), agent.as_deref());
                Ok(())
            }
            UiCommand::AddAgent { spec, key, room, source, hidden } => {
                let key = entered_key(key)?;
                if let Some(provider) = spec.provider.clone().filter(|_| accepts_provider(&spec.harness)) {
                    provider.check(ui_language())?;
                    self.remember_endpoint(&provider, key.as_deref())?;
                }
                self.order(room, Order::Add { spec, source }, !hidden)
            }
            UiCommand::ImportChat { room, agent, source, hidden } => {
                self.order(room, Order::Import { agent, source }, !hidden)
            }
            UiCommand::ListChats => {
                self.publish_rooms(None);
                let simulated = self.room.specs().iter().any(|s| s.harness == "sim");
                HARNESSES
                    .iter()
                    .filter(|h| **h != "sim" || simulated)
                    .for_each(|h| self.find_chats(h, Vec::new()));
                Ok(())
            }
            UiCommand::ReadChat { source } => {
                let (tx, places) = (self.messages.clone(), self.places());
                let kept = self.kept(&source)?;
                tokio::spawn(async move {
                    let result = read(&source, kept, &places).await;
                    let _ = tx.send(HubMessage::Dialog { source, result });
                });
                Ok(())
            }
            UiCommand::RemoveChats { chats } => {
                for chat in &chats {
                    if let Some((room, agent)) = self.user_of(&chat.harness, &chat.id)? {
                        let name = if self.is_own(&room) { agent } else { format!("{agent} ({room})") };
                        return Err(human!("chat.in_use", name = name));
                    }
                }
                let mut programs: BTreeMap<String, Vec<ChatRef>> = BTreeMap::new();
                chats.into_iter().for_each(|c| programs.entry(c.harness.clone()).or_default().push(c));
                programs.into_iter().for_each(|(harness, chats)| self.find_chats(&harness, chats));
                Ok(())
            }
            UiCommand::RemoveColumn { room, agent } => self.remove_column(&room, &agent),
            UiCommand::RenameChat { source, title } => {
                let title: String = title.trim().chars().take(LONGEST_TITLE).collect();
                let saved = match &source {
                    Source::Program(chat) => self.store.save_title(&chat.harness, &chat.id, &title),
                    Source::Column { room, agent } => {
                        self.store.save_title(COLUMN, &column_id(room, agent), &title)
                    }
                };
                saved.map_err(|e| format!("{e:#}"))?;
                self.publish_rooms(None);
                self.publish_chats();
                Ok(())
            }
            UiCommand::OpenRoom { path, agents, create, hidden } => {
                let folder = typed_folder(&path).map_err(|e| e.to_string())?;
                if create && let Err(e) = std::fs::create_dir_all(&folder) {
                    return Err(human!("room.not_created", path = folder.display(), reason = e));
                }
                if !folder.is_dir() {
                    return Err(human!("start.no_project", path = folder.display()));
                }
                if let Some(unknown) = agents.iter().find(|a| !HARNESSES.contains(&a.as_str())) {
                    return Err(human!("harness.unknown", name = unknown, known = HARNESSES.join(", ")));
                }
                self.open_room(folder, agents, !hidden);
                Ok(())
            }
            UiCommand::RemoveRoom { path } => {
                if self.is_own(&path) {
                    return Err(human!("room.current"));
                }
                if !self.store.rooms().map_err(|e| format!("{e:#}"))?.iter().any(|room| room.path == path) {
                    return Err(human!("room.unknown"));
                }
                let (tx, rooms) = (self.messages.clone(), self.rooms.clone());
                tokio::spawn(async move {
                    let error = rooms.remove(Path::new(&path)).await.err().map(|e| format!("{e:#}"));
                    let _ = tx.send(HubMessage::Rooms { error });
                });
                Ok(())
            }
            UiCommand::RemoveAgent { agent } => {
                self.close(&agent, true);
                Ok(())
            }
            UiCommand::RestartAgent { agent, fresh } => {
                if fresh {
                    self.sessions.remove(&agent);
                    if let Err(e) = self.store.save_session(&agent, None) {
                        tracing::error!("Session not deleted: {e:#}");
                    }
                    self.room.forgotten(now(), &agent);
                }
                self.restart(&agent)
            }
            UiCommand::SetChoice { agent, choice } => {
                let specs = self.room.specs();
                let spec =
                    specs.iter().find(|s| s.name == agent).ok_or_else(|| human!("agent.unknown", name = agent))?;
                self.check_choice(source(spec), &choice)?;
                self.room.choose(now(), &agent, choice)?;
                self.save_agents();
                Ok(())
            }
            UiCommand::Discover { provider, key } => {
                provider.check(ui_language())?;
                let key = entered_key(key)?;
                self.discover("abacus", Some(provider), key);
                Ok(())
            }
            UiCommand::ResetTemplate { template } => {
                let removed = self.endpoints.forget(&template);
                removed.map_err(|e| human!("endpoint.not_saved", error = format!("{e:#}")))?;
                self.publish(json!({"type": "templates", "templates": self.templates()}));
                Ok(())
            }
            UiCommand::SetServer { server } => self.set_server(server),
            UiCommand::RemoveServer { server } => {
                let at =
                    self.servers.iter().position(|s| s.name == server).ok_or_else(|| human!("server.unknown"))?;
                let old = self.servers.remove(at);
                self.servers_changed(|agent| old.serves(agent));
                Ok(())
            }
            UiCommand::SetAccess { agent, access } => {
                self.room.set_access(&agent, access);
                self.save_agents();
                self.restart(&agent)
            }
            UiCommand::SetPrivate { agent, private } => {
                self.room.set_private(&agent, private);
                self.save_agents();
                Ok(())
            }
            UiCommand::SetLanguages { agent, prompt, reply } => {
                self.room.set_languages(&agent, prompt, reply)?;
                self.save_agents();
                Ok(())
            }
            UiCommand::SetWriter { agent } => {
                self.room.set_writer(agent.as_deref())?;
                self.save_writer();
                Ok(())
            }
            UiCommand::SetRelations { agent, co, leads } => {
                self.room.set_relations(&agent, &co, &leads)?;
                self.save_relations();
                Ok(())
            }
            UiCommand::SetSettings { settings } => {
                settings.check()?;
                self.store
                    .save_settings(&settings)
                    .map_err(|e| human!("settings.not_saved", error = format!("{e:#}")))?;
                self.room.max_wakes = Some(settings.max_wakes);
                self.room.set_default_languages(settings.prompt_language, settings.reply_language);
                self.settings = settings;
                if ui_language() == self.settings.ui_language() {
                    self.publish(json!({"type": "state", "state": self.state()}));
                } else {
                    // Templates and model names contain texts too.
                    set_ui_language(self.settings.ui_language());
                    self.publish(self.snapshot());
                    self.discover("sim", None, None);
                }
                Ok(())
            }
            UiCommand::SetAutostart { on } => {
                let set = self.autostart.set(on);
                set.map_err(|e| human!("autostart.failed", reason = format!("{e:#}")))?;
                self.tray.send_modify(|state| state.autostart = on);
                self.publish(json!({"type": "state", "state": self.state()}));
                Ok(())
            }
            UiCommand::Quit | UiCommand::Restart { .. } => Ok(()),
            UiCommand::CheckUpdate { notify } => {
                self.update = json!({"status": "checking", "text": human!("update.checking")});
                self.publish(json!({"type": "state", "state": self.state()}));
                let tx = self.messages.clone();
                // Asks GitHub through curl, which may take its time.
                tokio::task::spawn_blocking(move || {
                    let result = crate::update::check().map_err(|e| format!("{e:#}"));
                    let _ = tx.send(HubMessage::Update { result, notify });
                });
                Ok(())
            }
            UiCommand::InUse => self.store.save_used(now()).map_err(|e| format!("{e:#}")),
            UiCommand::CenterWindow => {
                self.publish(json!({"type": "center"}));
                Ok(())
            }
            UiCommand::CloseWindows => {
                self.publish(json!({"type": "close"}));
                Ok(())
            }
            UiCommand::CheckAccounts => {
                ACCOUNTS.iter().for_each(|harness| self.check_account(harness));
                Ok(())
            }
            UiCommand::SignIn { harness } => self.sign_in(harness),
            UiCommand::CancelSignIn { harness } => {
                if let Some((_, task)) = self.signing_in.remove(&harness) {
                    task.abort();
                    self.show_account(&harness, |account| (account.busy, account.link) = (false, None));
                }
                Ok(())
            }
        }
    }

    /// Asks in the background whether somebody is signed in to the program.
    fn check_account(&self, harness: &str) {
        let (tx, harness) = (self.messages.clone(), harness.to_owned());
        tokio::spawn(async move {
            let news = AccountNews::Checked(signed_in(&harness).await.map_err(|e| format!("{e:#}")));
            let _ = tx.send(HubMessage::Account { harness, news });
        });
    }

    fn check_account_of(&self, agent: &str) {
        let spec = self.room.specs().into_iter().find(|s| s.name == agent);
        if let Some(spec) = spec.filter(|s| ACCOUNTS.contains(&s.harness.as_str())) {
            self.check_account(&spec.harness);
        }
    }

    fn sign_in(&mut self, harness: String) -> Result<(), String> {
        if !ACCOUNTS.contains(&harness.as_str()) {
            return Err(human!("harness.unknown", name = harness, known = ACCOUNTS.join(", ")));
        }
        if self.signing_in.contains_key(&harness) {
            return Ok(());
        }
        self.sign_ins += 1;
        let (id, tx, name) = (self.sign_ins, self.messages.clone(), harness.clone());
        let data_dir = self.data_dir.clone();
        let task = tokio::spawn(async move {
            let sender = harness.clone();
            let report = move |news| drop(tx.send(HubMessage::Account { harness: sender.clone(), news }));
            let link = report.clone();
            let done = sign_in(&harness, &data_dir, move |url| link(AccountNews::Link(id, url))).await;
            report(AccountNews::Done(id, done.map_err(|e| format!("{e:#}"))));
        });
        self.signing_in.insert(name.clone(), (id, task.abort_handle()));
        self.show_account(&name, |account| (account.busy, account.error) = (true, None));
        Ok(())
    }

    fn account_news(&mut self, harness: &str, news: AccountNews) {
        let current = self.signing_in.get(harness).map(|(id, _)| *id);
        match news {
            AccountNews::Checked(answer) => self.show_account(harness, |account| match answer {
                Ok(signed_in) => (account.signed_in, account.error) = (Some(signed_in), None),
                Err(e) => (account.signed_in, account.error) = (None, Some(e)),
            }),
            AccountNews::Link(id, url) if current == Some(id) => {
                self.show_account(harness, |account| account.link = Some(url));
            }
            AccountNews::Done(id, result) if current == Some(id) => {
                self.signing_in.remove(harness);
                let done = result.is_ok();
                self.show_account(harness, |account| {
                    (account.busy, account.link, account.error) = (false, None, result.err());
                });
                if done {
                    self.check_account(harness);
                    self.discover(harness, None, None);
                    // The programs read their sign-in only at startup.
                    let specs = self.room.specs();
                    specs.iter().filter(|s| s.harness == harness).for_each(|s| self.room.reload(&s.name));
                }
            }
            AccountNews::Link(..) | AccountNews::Done(..) => {}
        }
    }

    fn show_account(&mut self, harness: &str, change: impl FnOnce(&mut Account)) {
        let account = self.accounts.entry(harness.to_owned()).or_default();
        change(account);
        let account = account.clone();
        self.publish(json!({"type": "account", "harness": harness, "account": account}));
    }

    fn add(&mut self, spec: AgentSpec) -> Result<(), String> {
        if !HARNESSES.contains(&spec.harness.as_str()) {
            return Err(human!("harness.unknown", name = spec.harness, known = HARNESSES.join(", ")));
        }
        if let Some(provider) = &spec.provider {
            if !accepts_provider(&spec.harness) {
                return Err(human!("harness.no_endpoint", name = spec.harness));
            }
            provider.check(ui_language())?;
            if !self.catalogs.contains_key(&provider.base_url) {
                self.discover(&spec.harness, Some(provider.clone()), None);
            }
        }
        self.check_choice(source(&spec), &spec.choice)?;
        let harness = spec.harness.clone();
        let name = spec.name.clone();
        self.room.add_agent(now(), spec)?;
        // The room has given the agent a free color.
        let spec =
            self.room.specs().into_iter().find(|s| s.name == name).ok_or_else(|| human!("agent.not_created"))?;
        if ACCOUNTS.contains(&harness.as_str()) && !self.accounts.contains_key(&harness) {
            self.check_account(&harness);
        }
        self.launch(spec)
    }

    /// Room and name of the agent that continues this chat.
    fn user_of(&self, harness: &str, chat: &str) -> Result<Option<(String, String)>, String> {
        let rooms = self.store.rooms().map_err(|e| format!("{e:#}"))?;
        let found = rooms.into_iter().find_map(|room| {
            let uses =
                |c: &&Column| c.harness.as_deref() == Some(harness) && c.session_id.as_deref() == Some(chat);
            let agent = room.columns.iter().find(uses)?.agent.clone();
            Some((room.path, agent))
        });
        Ok(found)
    }

    fn places(&self) -> Places {
        Places { cwd: self.cwd.clone(), rooms: self.rooms.folders() }
    }

    fn is_own(&self, room: &str) -> bool {
        Path::new(room) == self.cwd
    }

    /// Looks for the chats of a program, after removing some.
    fn find_chats(&self, harness: &str, remove: Vec<ChatRef>) {
        let (tx, places, harness) = (self.messages.clone(), self.places(), harness.to_owned());
        tokio::spawn(async move {
            let removed = if remove.is_empty() { Ok(()) } else { remove_chats(&harness, &places, remove).await };
            let result = chats(&harness, &places).await.map_err(|e| format!("{e:#}"));
            let error = removed.err().map(|e| format!("{e:#}"));
            let _ = tx.send(HubMessage::Chats { harness, result, error });
        });
    }

    fn publish_rooms(&self, error: Option<String>) {
        let (rooms, error) = match self.store.rooms() {
            Ok(rooms) => (rooms, error),
            Err(e) => (Vec::new(), error.or(Some(format!("{e:#}")))),
        };
        let rooms: Vec<_> = rooms
            .into_iter()
            .map(|room| {
                let current = self.is_own(&room.path);
                let runs = current || self.rooms.runs(Path::new(&room.path));
                let exists = Path::new(&room.path).is_dir();
                json!({"path": room.path, "columns": room.columns, "current": current, "runs": runs,
                       "exists": exists})
            })
            .collect();
        self.publish(json!({"type": "rooms", "rooms": rooms, "error": error}));
    }

    /// The chats found last, with what Konklave knows about them by now.
    fn publish_chats(&self) {
        self.chats.keys().for_each(|harness| self.publish_chats_of(harness, None));
    }

    fn publish_chats_of(&self, harness: &str, error: Option<String>) {
        let titles = self.store.titles(harness).unwrap_or_default();
        let own = self.store.own_chats(harness).unwrap_or_default();
        let mut users = HashMap::new();
        for room in self.store.rooms().unwrap_or_default() {
            for column in room.columns.into_iter().filter(|c| c.harness.as_deref() == Some(harness)) {
                if let Some(id) = column.session_id {
                    users.insert(id, json!({"room": room.path, "agent": column.agent}));
                }
            }
        }
        let chat = |chat: &Chat| {
            json!({"harness": harness, "id": chat.id, "project": chat.project, "updated_at": chat.updated_at,
                   "title": titles.get(&chat.id).unwrap_or(&chat.title), "own": chat.own || own.contains(&chat.id),
                   "used_by": users.get(&chat.id)})
        };
        let chats: Vec<_> = self.chats.get(harness).into_iter().flatten().map(chat).collect();
        self.publish(json!({"type": "chats", "harness": harness, "chats": chats, "error": error}));
    }

    /// Starts a Konklave for the room, or asks the one that runs it for its window.
    fn open_room(&self, room: PathBuf, agents: Vec<String>, window: bool) {
        let (tx, rooms) = (self.messages.clone(), self.rooms.clone());
        tokio::spawn(async move {
            let error = rooms.open(&room, &agents, window).await.err().map(|e| format!("{e:#}"));
            let _ = tx.send(HubMessage::Rooms { error });
        });
    }

    /// Carries something out in this room, or leaves it for another one and opens that.
    fn order(&mut self, room: Option<String>, order: Order, window: bool) -> Result<(), String> {
        let Some(room) = room.filter(|room| !self.is_own(room)) else { return self.perform(order) };
        if !self.store.rooms().map_err(|e| format!("{e:#}"))?.iter().any(|known| known.path == room) {
            return Err(human!("room.unknown"));
        }
        let saved = serde_json::to_string(&order).map_err(anyhow::Error::from);
        saved.and_then(|text| self.store.save_order(&room, &text)).map_err(|e| format!("{e:#}"))?;
        // Its window is the place where the human sees what became of it.
        self.open_room(room.into(), Vec::new(), window);
        Ok(())
    }

    /// What the windows of other rooms have left for this one.
    fn take_orders(&mut self) {
        for text in self.store.take_orders().unwrap_or_default() {
            let order = serde_json::from_str(&text).map_err(|e| e.to_string());
            if let Err(e) = order.and_then(|order| self.perform(order)) {
                tracing::error!("Order from another room not carried out: {e}");
                self.publish(json!({"type": "imported", "agent": null, "error": e}));
            }
        }
    }

    fn perform(&mut self, order: Order) -> Result<(), String> {
        let source = match &order {
            Order::Add { source: Some(source), .. } | Order::Import { source, .. } => source.clone(),
            Order::Add { spec, source: None } => {
                self.add(spec.clone())?;
                self.save_agents();
                return Ok(());
            }
        };
        let (tx, places, kept) = (self.messages.clone(), self.places(), self.kept(&source)?);
        tokio::spawn(async move {
            let history = read(&source, kept, &places).await;
            let _ = tx.send(HubMessage::Import { order, history });
        });
        Ok(())
    }

    /// The entries of a dialog in a room. `None` for a chat that a program keeps.
    fn kept(&self, source: &Source) -> Result<Option<History>, String> {
        let Source::Column { room, agent } = source else { return Ok(None) };
        let records = self.store.records_in(room).map_err(|e| format!("{e:#}"))?;
        let of_agent = records.into_iter().filter(|r| r.agent == *agent);
        Ok(Some(of_agent.map(|r| (r.at, r.entry)).collect()))
    }

    /// The title and program of a chat, as the human knows them.
    fn title_of(&self, source: &Source) -> (String, String) {
        match source {
            Source::Program(chat) => {
                let given = self.store.titles(&chat.harness).unwrap_or_default().remove(&chat.id);
                let found = || self.chats.get(&chat.harness)?.iter().find(|c| c.id == chat.id);
                let title = given.or_else(|| Some(found()?.title.clone())).unwrap_or_default();
                (title, chat.harness.clone())
            }
            Source::Column { room, agent } => {
                let given = self.store.titles(COLUMN).unwrap_or_default().remove(&column_id(room, agent));
                let folder = Path::new(room).file_name().unwrap_or_default().to_string_lossy().into_owned();
                (given.unwrap_or_else(|| agent.clone()), folder)
            }
        }
    }

    /// Gives an earlier chat to an agent. A new agent of the same program in the same folder continues it. Everybody
    /// else gets it as a file to read.
    fn import(&mut self, order: Order, history: History) -> Result<String, String> {
        let (title, program) = self.title_of(match &order {
            Order::Add { source: Some(source), .. } | Order::Import { source, .. } => source,
            Order::Add { .. } => return Err(human!("chat.unknown")),
        });
        let (name, source, new) = match order {
            Order::Import { agent, source } => (agent, source, false),
            Order::Add { spec, source } => {
                let name = spec.name.clone();
                // Otherwise a running agent of the same name would get the session.
                if self.room.names().contains(&name) {
                    return Err(human!("agent.exists", name = name));
                }
                let source = source.ok_or_else(|| human!("chat.unknown"))?;
                let session = match &source {
                    Source::Program(chat) if continues(chat, &spec.harness, &self.cwd, self.trees.dir()) => {
                        // Two agents with the same session would overwrite each other.
                        self.user_of(&chat.harness, &chat.id)?.is_none().then(|| chat.id.clone())
                    }
                    _ => None,
                };
                if let Some(id) = &session {
                    self.sessions.insert(name.clone(), id.clone());
                }
                if let Err(e) = self.add(spec) {
                    self.sessions.remove(&name);
                    return Err(e);
                }
                self.save_agents();
                if let Some(id) = session {
                    self.store.save_session(&name, Some(&id)).map_err(|e| format!("{e:#}"))?;
                    self.room.import(now(), &name, imports::newest(history).0, None)?;
                    return Ok(name);
                }
                (name, source, true)
            }
        };
        let id = match &source {
            Source::Program(chat) => chat.id.clone(),
            Source::Column { room, .. } => crate::room_folder(Path::new(room)),
        };
        let lang = self.room.prompt_language(&name);
        let file = imports::hand_over(self.images.shared(), lang, &title, &id, &history);
        let file = file.map_err(|e| format!("{e:#}"))?;
        // Into a running dialog goes only the hint. Otherwise two conversations would be mixed up in one column.
        let mut entries = if new { imports::newest(history).0 } else { Vec::new() };
        let at = entries.last().map_or_else(now, |(at, _)| *at);
        entries.push((at, Entry::Note { text: human!("chat.imported", title = title, program = program) }));
        self.room.import(now(), &name, entries, Some(&file.to_string_lossy()))?;
        Ok(name)
    }

    fn remove_column(&mut self, room: &str, agent: &str) -> Result<(), String> {
        let rooms = self.store.rooms().map_err(|e| format!("{e:#}"))?;
        let known = rooms.into_iter().find(|known| known.path == room).ok_or_else(|| human!("room.unknown"))?;
        let column = known.columns.into_iter().find(|c| c.agent == agent).ok_or_else(|| human!("chat.unknown"))?;
        if !self.is_own(room) {
            self.rooms.remove_column(Path::new(room), agent).map_err(|e| format!("{e:#}"))?;
            self.remove_session(column.harness, column.session_id, room.into());
            self.publish_rooms(None);
        } else if self.room.names().iter().any(|name| name == agent) {
            // It goes on once its program is gone.
            self.erasing.insert(agent.to_owned());
            self.close(agent, true);
        } else {
            self.erase(agent);
        }
        Ok(())
    }

    /// Forgets the dialog of somebody who has left this room.
    fn erase(&mut self, agent: &str) {
        self.room.erase(agent);
        if let Err(e) = self.store.remove_records(agent) {
            tracing::error!("Dialog not removed: {e:#}");
        }
        self.publish(self.snapshot());
        self.publish_rooms(None);
    }

    /// Removes the chat of somebody who is gone, unless somebody else works with it.
    fn remove_session(&self, harness: Option<String>, session: Option<String>, project: PathBuf) {
        let Some((harness, id)) = harness.zip(session) else { return };
        if self.user_of(&harness, &id).is_ok_and(|user| user.is_none()) {
            let project = project.to_string_lossy().into_owned();
            self.find_chats(&harness.clone(), vec![ChatRef { harness, id, project }]);
        }
    }

    /// Asks for models in the background. Without a `key`, the stored one applies.
    fn discover(&self, harness: &str, provider: Option<Provider>, key: Option<String>) {
        let key = key.or_else(|| self.key_of(provider.as_ref()));
        let source = provider.as_ref().map_or(harness, |p| &p.base_url).to_owned();
        let (tx, cwd, dir) = (self.messages.clone(), self.cwd.clone(), self.runtime_dir.clone());
        let harness = harness.to_owned();
        tokio::spawn(async move {
            let models = catalog(&harness, &cwd, provider.as_ref(), key.as_deref(), &dir).await;
            let models = models.map_err(|e| format!("{e:#}"));
            let _ = tx.send(HubMessage::Catalog { source, models });
        });
    }

    fn key_of(&self, provider: Option<&Provider>) -> Option<String> {
        provider.and_then(|p| self.endpoints.key(&p.id, &p.base_url))
    }

    fn set_server(&mut self, server: McpServer) -> Result<(), String> {
        server.check(ui_language())?;
        let old = self.servers.iter().position(|s| s.name == server.name);
        let old = old.map(|at| std::mem::replace(&mut self.servers[at], server.clone()));
        if old.is_none() {
            self.servers.push(server.clone());
        }
        self.servers_changed(|agent| server.serves(agent) || old.as_ref().is_some_and(|s| s.serves(agent)));
        Ok(())
    }

    /// The programs read their MCP servers only at startup.
    fn servers_changed(&mut self, concerns: impl Fn(&str) -> bool) {
        if let Err(e) = self.store.save_servers(&self.servers) {
            tracing::error!("MCP servers not saved: {e:#}");
        }
        self.room.names().iter().filter(|name| concerns(name)).for_each(|name| self.room.reload(name));
    }

    /// Refuses what the model certainly cannot do. The harness itself judges unknown models.
    fn check_choice(&self, source: &str, choice: &Choice) -> Result<(), String> {
        let Some((model, effort)) = choice.model.as_ref().zip(choice.effort.as_ref()) else { return Ok(()) };
        let info = self.catalogs.get(source).and_then(|all| all.iter().find(|m| m.is(model)));
        match info {
            Some(info) if info.efforts.is_empty() => Err(human!("effort.fixed", model = info.name)),
            Some(info) if !info.efforts.contains(effort) => {
                Err(human!("effort.unknown", model = info.name, effort = effort, known = info.efforts.join(", ")))
            }
            _ => Ok(()),
        }
    }

    fn launch(&mut self, spec: AgentSpec) -> Result<(), String> {
        let token = random_token().map_err(|e| e.to_string())?;
        let language = self.room.prompt_language(&spec.name);
        if let Ok(mut tokens) = self.tokens.write() {
            tokens.retain(|_, caller| caller.name != spec.name);
            tokens.insert(token.clone(), Caller { name: spec.name.clone(), language });
        }
        self.launches += 1;
        let id = self.launches;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let commands = launch(
            Launch {
                name: spec.name.clone(),
                harness: spec.harness,
                choice: spec.choice,
                access: spec.access,
                cwd: self.cwd.clone(),
                copies: self.trees.dir().to_owned(),
                mcp_url: self.mcp_url.clone(),
                mcp_token: token,
                runtime_dir: self.runtime_dir.clone(),
                resume: self.sessions.get(&spec.name).cloned(),
                key: self.key_of(spec.provider.as_ref()),
                provider: spec.provider,
                servers: self.servers.iter().filter(|s| s.serves(&spec.name)).cloned().collect(),
                language,
                images: self.images.clone(),
            },
            tx,
        );
        self.agents.insert(spec.name, (id, commands));
        let events = self.events.clone();
        tokio::spawn(async move {
            while let Some((name, event)) = rx.recv().await {
                let _ = events.send((id, name, event));
            }
        });
        Ok(())
    }

    /// Restarts the harness and continues its session. Work in progress is aborted.
    fn restart(&mut self, name: &str) -> Result<(), String> {
        if self.closing.get(name).is_some_and(|c| c.leaves) {
            return Err(human!("agent.leaving", name = name));
        }
        if !self.room.names().iter().any(|n| n == name) {
            return Err(human!("agent.unknown", name = name));
        }
        self.close(name, false);
        Ok(())
    }

    /// Ends the program of an agent. Things only continue once it is gone: until then it could still change
    /// files, and nobody else receives the write permission.
    fn close(&mut self, name: &str, leaves: bool) {
        if let Some(closing) = self.closing.get_mut(name) {
            closing.leaves = leaves;
            self.room.closing(name, leaves);
            return;
        }
        if let Ok(mut tokens) = self.tokens.write() {
            tokens.retain(|_, caller| caller.name != name);
        }
        let running = self.agents.remove(name);
        let running = running.filter(|(_, commands)| commands.send(AgentCommand::Shutdown).is_ok());
        let launch = running.as_ref().map_or(0, |(launch, _)| *launch);
        self.closing.insert(name.to_owned(), Closing { launch, leaves });
        match running {
            Some(_) => self.room.closing(name, leaves),
            None => self.closed(name),
        }
    }

    fn closed(&mut self, name: &str) {
        let Some(Closing { leaves, .. }) = self.closing.remove(name) else { return };
        if leaves {
            let harness = self.room.specs().into_iter().find(|s| s.name == name).map(|s| s.harness);
            self.room.remove_agent(now(), name);
            let session = self.sessions.remove(name);
            self.save_agents();
            self.save_relations();
            self.save_writer();
            if self.erasing.remove(name) {
                self.erase(name);
                self.remove_session(harness, session, self.cwd.clone());
            }
        } else if let Some(Err(e)) = self.room.restarted(now(), name).map(|spec| self.launch(spec)) {
            tracing::error!("{name} not restarted: {e}");
        }
    }

    /// Decides on the changes of a task. Nobody can start writing in the meantime, because everyone waits for the
    /// hub.
    fn settle(&mut self, id: RequestId, accept: bool) -> Result<(), Refusal> {
        if accept {
            self.trees.apply(id)?;
        }
        self.room.settled(now(), id, accept);
        Ok(())
    }

    /// Like [`Self::settle`], for the model that called the tool.
    fn settle_for(&mut self, call: CallId, id: RequestId, accept: bool) {
        // Whoever no longer waits for the answer has no write permission either.
        let Some(caller) = self.calls.get(&call).map(|(caller, _)| caller.clone()) else { return };
        let lang = self.room.prompt_language(&caller);
        let result = if self.room.may_settle(id, accept, Some(&caller)).is_err() {
            Err(prompt!(lang, "changes.settled", id = id))
        } else {
            self.settle(id, accept).map(|()| accept).map_err(|refusal| match refusal {
                Refusal::Conflict(files) => prompt!(lang, "changes.conflict", files = files.join(", ")),
                Refusal::Other(e) => format!("{e:#}"),
            })
        };
        self.room.settle_answer(now(), call, &caller, result);
    }

    /// Works on a copy in the background. Large projects take a moment.
    fn with_trees(&self, work: impl FnOnce(Trees) -> Option<HubMessage> + Send + 'static) {
        let (tx, trees) = (self.messages.clone(), self.trees.clone());
        tokio::task::spawn_blocking(move || {
            if let Some(message) = work(trees) {
                let _ = tx.send(message);
            }
        });
    }

    /// Carries out what the core has decided.
    fn apply(&mut self) {
        self.apply_effects();
        for name in self.room.to_reload() {
            if let Err(e) = self.restart(&name) {
                tracing::error!("{name} not restarted: {e}");
            }
            self.apply_effects();
        }
    }

    fn apply_effects(&mut self) {
        let mut state_changed = false;
        loop {
            let effects = self.room.take_effects();
            if effects.is_empty() {
                break;
            }
            self.carry_out(effects, &mut state_changed);
        }
        if state_changed {
            self.publish(json!({"type": "state", "state": self.state()}));
        }
    }

    fn carry_out(&mut self, effects: Vec<Effect>, state_changed: &mut bool) {
        if effects.iter().any(|e| !matches!(e, Effect::Delta { .. })) {
            // Before anything goes out. After a crash, no message may be delivered a second time.
            self.save_pending();
        }
        for effect in effects {
            match effect {
                Effect::Command { agent, command } => {
                    if let Some((_, commands)) = self.agents.get(&agent) {
                        let _ = commands.send(command);
                    }
                }
                Effect::Reply { call, text, images, public, is_error } => {
                    if let Some((_, answer)) = self.calls.remove(&call) {
                        let result = ToolResult { text, images, public };
                        let _ = answer.send(if is_error { Err(result.text) } else { Ok(result) });
                    }
                }
                Effect::AddServer(server) => {
                    let users: Vec<_> = self.room.names().into_iter().filter(|n| server.serves(n)).collect();
                    // Two proposals with the same name may have been open at once. Nothing is ever replaced.
                    if self.servers.iter().any(|s| s.name == server.name) {
                        tracing::warn!("The proposed MCP server “{}” already exists", server.name);
                        continue;
                    }
                    let ready = server.name.clone();
                    match self.set_server(server) {
                        Ok(()) => {
                            users.iter().for_each(|name| self.room.tell(now(), name, About::ServerReady, &ready))
                        }
                        Err(e) => tracing::error!("Proposed server not set up: {e}"),
                    }
                }
                Effect::PrepareTree(id) => self.with_trees(move |trees| {
                    let tree = trees.create(id).map_err(|e| format!("{e:#}"));
                    Some(HubMessage::TreeReady { id, tree })
                }),
                Effect::CollectTree(id) => self.with_trees(move |trees| {
                    let changes = trees.collect(id).map(|files| (files, trees.patch(id)));
                    Some(HubMessage::TreeCollected { id, changes: changes.map_err(|e| format!("{e:#}")) })
                }),
                Effect::DropTree(id) => self.with_trees(move |trees| {
                    if let Err(e) = trees.remove(id) {
                        tracing::warn!("Copy {id} not removed: {e:#}");
                    }
                    None
                }),
                Effect::Settle { call, id, accept } => self.settle_for(call, id, accept),
                Effect::Record(record) => {
                    if let Err(e) = self.store.save_record(&record) {
                        tracing::error!("History not saved: {e:#}");
                    }
                    self.publish(json!({"type": "record", "record": record}));
                }
                Effect::Delta { agent, text } => {
                    self.publish(json!({"type": "delta", "agent": agent, "text": text}));
                }
                Effect::StateChanged => *state_changed = true,
                Effect::SpecsChanged => self.save_agents(),
                Effect::SessionChanged { agent, session_id } => {
                    if let Err(e) = self.store.save_session(&agent, Some(&session_id)) {
                        tracing::error!("Session not saved: {e:#}");
                    }
                    self.remember_chat(&agent, &session_id);
                    self.sessions.insert(agent, session_id);
                }
            }
        }
    }

    fn state(&self) -> Value {
        json!({
            "project": self.cwd,
            "halted": self.room.halted(),
            "writer": self.room.writer(),
            "lent_to": self.room.lent_to(),
            "exhausted": self.room.exhausted_chains(),
            "agents": self.room.views(),
            "rounds": self.room.rounds(),
            "relations": self.room.relations,
            "servers": self.servers,
            "settings": self.settings,
            "autostart": self.autostart.on(),
            "update": self.update,
            "language": ui_language(),
            "system_language": system_language(),
        })
    }

    fn publish(&self, message: Value) {
        let _ = self.ui.send(message.to_string().into());
    }

    fn save_agents(&self) {
        if let Err(e) = self.store.save_agents(&self.room.specs()) {
            tracing::error!("Agents not saved: {e:#}");
        }
    }

    fn remember_chat(&self, agent: &str, id: &str) {
        let Some(spec) = self.room.specs().into_iter().find(|s| s.name == agent) else { return };
        if let Err(e) = self.store.save_chat(&spec.harness, id) {
            tracing::error!("Chat not noted: {e:#}");
        }
    }

    fn save_pending(&mut self) {
        let result = serde_json::to_string(&self.room.pending()).map_err(anyhow::Error::from).and_then(|text| {
            if text != self.pending {
                self.store.save_pending(&text)?;
                self.pending = text;
            }
            Ok(())
        });
        if let Err(e) = result {
            tracing::error!("Open requests not saved: {e:#}");
        }
    }

    fn save_writer(&self) {
        if let Err(e) = self.store.save_writer(self.room.writer()) {
            tracing::error!("Right to write not saved: {e:#}");
        }
    }

    fn save_relations(&self) {
        if let Err(e) = self.store.save_relations(&self.room.relations) {
            tracing::error!("Relations not saved: {e:#}");
        }
    }

    /// Ends all harnesses and waits for them to sign off.
    async fn shutdown(&mut self, events: &mut mpsc::UnboundedReceiver<(u64, String, AgentEvent)>) {
        let mut open = self.agents.len() + self.closing.len();
        self.agents.values().for_each(|(_, c)| drop(c.send(AgentCommand::Shutdown)));
        let deadline = tokio::time::sleep(Duration::from_secs(12));
        tokio::pin!(deadline);
        while open > 0 {
            tokio::select! {
                _ = &mut deadline => break,
                event = events.recv() => match event {
                    Some((_, _, AgentEvent::Exited { .. })) => open -= 1,
                    Some(_) => {}
                    None => break,
                },
            }
        }
    }
}
