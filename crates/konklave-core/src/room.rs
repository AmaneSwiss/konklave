//! The room as a state machine: inputs in, effects out.
//!
//! Every decision that can go wrong is made here: who may address whom, when an agent is woken, when a chain
//! stops. The core carries out nothing itself and reads no clock.

mod changes;
mod pending;
mod waiting;

use crate::model::*;
use crate::relations::{Relation, Relations};
use crate::text::{Lang, PromptLang};
use crate::tools::{LAST_IMAGE, ToolCall, Trigger};
use crate::{human, prompt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;

pub use pending::Pending;
pub use waiting::WaitingView;

/// This deep may an impulse be passed on from model to model.
pub const MAX_DEPTH: u32 = 8;
/// This many turns may models trigger per input of the human, unless they set something else.
pub const MAX_WAKES: u32 = 30;
const MAX_WAIT_S: u64 = 600;
const DEFAULT_READ_LIMIT: usize = 30;
const TOOL_OUTPUT_LIMIT: usize = 4_000;
const EXCERPT_LIMIT: usize = 600;
/// Of an answer that goes to the other members of a round. The rest is in the dialog.
const ROUND_ANSWER_LIMIT: usize = 6_000;
/// How often the members of a round may reply to each other.
pub const MAX_REPLIES: u8 = 3;

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Command {
        agent: String,
        command: AgentCommand,
    },
    /// Answer to an MCP call.
    Reply {
        call: CallId,
        text: String,
        images: Vec<ImageId>,
        /// The images may go into the shared folder.
        public: bool,
        is_error: bool,
    },
    /// The human approved the proposal of a model.
    AddServer(McpServer),
    /// Create an own copy of the project for a task. Then follows [`Room::tree_ready`].
    PrepareTree(RequestId),
    /// Find out what changed in the copy. Then follows [`Room::tree_collected`].
    CollectTree(RequestId),
    /// Nobody needs the copy any more.
    DropTree(RequestId),
    /// A model takes over the changes of a copy, or drops them.
    Settle {
        call: CallId,
        id: RequestId,
        accept: bool,
    },
    /// New or changed entry. The same `seq` replaces the old one.
    Record(Record),
    /// Text of a running turn, for display only.
    Delta {
        agent: String,
        text: String,
    },
    /// The status of an agent or of the room has changed.
    StateChanged,
    /// The settings of an agent have changed without the human doing anything.
    SpecsChanged,
    /// Harness id for continuing after a restart.
    SessionChanged {
        agent: String,
        session_id: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Starting,
    Idle,
    Working,
    WaitingApproval,
    WaitingAgent,
    Paused,
    Down,
}

/// Description of an agent, as the human created it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSpec {
    pub name: String,
    pub harness: String,
    /// What the human chose. What is really running is in [`AgentView::active`].
    #[serde(flatten)]
    pub choice: Choice,
    pub access: Access,
    /// Others only see the status, not the dialog.
    #[serde(default)]
    pub private: bool,
    /// Custom endpoint instead of the provider the harness normally uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    /// Language of the control prompts to this agent. `None`: as in the whole room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_language: Option<PromptLang>,
    /// Language in which it answers other models. `None`: as in the whole room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_language: Option<Lang>,
    /// Slot in the color palette. Stays the same even when other agents leave.
    #[serde(default)]
    pub color: usize,
}

impl AgentSpec {
    pub fn new(name: &str, harness: &str) -> Self {
        AgentSpec {
            name: name.into(),
            harness: harness.into(),
            choice: Choice::default(),
            access: Access::Ask,
            private: false,
            provider: None,
            prompt_language: None,
            reply_language: None,
            color: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AgentView {
    #[serde(flatten)]
    pub spec: AgentSpec,
    /// Model and effort that the harness actually uses.
    pub active: Choice,
    /// What the harness promised for the choice. If `active` differs, the provider has rerouted.
    pub configured: Choice,
    /// The new choice only applies after the current turn.
    pub choice_pending: bool,
    pub status: Status,
    pub live: String,
    pub queued: usize,
    /// What of that comes from the human and can still be changed.
    pub waiting: Vec<WaitingView>,
    pub waiting_for: Option<String>,
    pub context_percent: Option<u8>,
    pub limits: Vec<Limit>,
    /// Everything the agent has used in this room.
    pub tokens: Tokens,
    pub error: Option<String>,
    /// Writes in the current turn, or may do so in the next one.
    pub may_write: bool,
    /// Relation to the others: name → what the other one is to me.
    pub relations: BTreeMap<String, Relation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Delivery {
    from: Sender,
    purpose: Purpose,
    text: String,
    about: Option<About>,
    images: Vec<ImageId>,
    chain: u64,
    depth: u32,
    request: Option<RequestId>,
    /// Already in the history, because the injection came too late.
    recorded: Option<Seq>,
    /// Tells messages in the queue apart. 0: was not in one yet.
    #[serde(default)]
    id: u64,
    /// The human is changing it right now.
    #[serde(default)]
    editing: bool,
    /// The human sent it to several models at once.
    #[serde(default)]
    round: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Turn {
    chain: u64,
    depth: u32,
    request: Option<RequestId>,
    write: bool,
    #[serde(skip)]
    answer: String,
    #[serde(default)]
    tokens: Tokens,
    /// Entries for tools and approvals that are still open: id → seq.
    #[serde(skip)]
    open: HashMap<String, Seq>,
    #[serde(skip)]
    approvals: HashSet<String>,
    #[serde(default)]
    round: Option<u64>,
}

/// One message of the human to several models at once, and their replies to each other afterwards.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Round {
    members: Vec<String>,
    /// The members only read each other once all of them have answered.
    blind: bool,
    /// Which round this is, and how many there are at most.
    no: u8,
    of: u8,
    /// Entries after this one belong to the round.
    since: Seq,
    chain: u64,
    answers: BTreeMap<String, String>,
}

/// A round that is not over yet, for the window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RoundView {
    pub no: u8,
    pub of: u8,
    pub blind: bool,
    /// Who has not answered yet.
    pub waiting: Vec<String>,
}

#[derive(Debug)]
struct Agent {
    spec: AgentSpec,
    active: Choice,
    configured: Choice,
    /// Last choice the harness accepted, and the one before it. Some refusals only come during the turn.
    accepted: Choice,
    accepted_before: Choice,
    /// With the harness, its answer is pending.
    applying: Option<Choice>,
    /// Waits for the end of the turn or of the pending request.
    choice_pending: bool,
    context_percent: Option<u8>,
    limits: Vec<Limit>,
    /// Everything it has used in this room.
    tokens: Tokens,
    /// Id that can only be continued after the first turn.
    new_session: Option<String>,
    /// Injected messages the harness can still refuse: turn, text as sent to the harness, and message.
    injected: Vec<(u64, String, Delivery)>,
    ready: bool,
    error: Option<String>,
    down: bool,
    paused: bool,
    /// Is about to restart and gets nothing delivered until then.
    reloading: bool,
    /// Its program is exiting. Until it is gone, its turn including the write permission counts as open.
    closing: bool,
    /// Does not come back afterwards.
    leaving: bool,
    queue: VecDeque<Delivery>,
    turn: Option<Turn>,
    turn_no: u64,
    /// Write permission the harness was last told about.
    told_write: bool,
    /// The last answer went to a model, in the language set for that.
    answered_model: bool,
    live: String,
    seen: HashMap<String, Seq>,
    /// Position before a restart. The continued session already knows anything older.
    seen_before: Seq,
    last_brief: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum RequestState {
    #[default]
    Queued,
    Running,
    Done,
    Failed,
}

/// What one model wants from another.
struct Order {
    purpose: Purpose,
    text: String,
    images: Vec<ImageId>,
    write: bool,
    isolated: bool,
}

/// What a model wants and only the human can allow.
enum Proposal {
    Server(McpServer),
    Changes(RequestId),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Request {
    from: String,
    to: String,
    purpose: Purpose,
    text: String,
    /// Lends the write permission to the recipient until the result is there.
    write: bool,
    /// Works in its own copy of the project instead.
    #[serde(default)]
    isolated: bool,
    /// The copy, as soon as it exists.
    #[serde(default)]
    tree: Option<PathBuf>,
    /// How the work ended, while its changes are still being collected: whether it worked, and the answer.
    #[serde(default)]
    outcome: Option<(bool, String)>,
    cancelled: bool,
    chain: u64,
    /// Depth of the one asking. Results return to this level.
    depth: u32,
    #[serde(skip)]
    state: RequestState,
    #[serde(skip)]
    answer: String,
    /// Open MCP calls that wait for the result, with a deadline.
    #[serde(skip)]
    waiters: Vec<(CallId, Millis)>,
}

impl Request {
    fn is_open(&self) -> bool {
        matches!(self.state, RequestState::Queued | RequestState::Running)
    }
}

#[derive(Debug)]
struct Watch {
    call: CallId,
    watcher: String,
    target: String,
    contains: Option<String>,
    until: Millis,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Subscription {
    by: String,
    target: String,
    event: Trigger,
    contains: Option<String>,
    repeat: bool,
    chain: u64,
    depth: u32,
    /// For `text_contains`: already triggered in this turn.
    fired_in: Option<u64>,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
struct Chain {
    wakes: u32,
    halted: bool,
}

#[derive(Default)]
pub struct Room {
    agents: BTreeMap<String, Agent>,
    order: Vec<String>,
    pub relations: Relations,
    records: Vec<Record>,
    next_seq: Seq,
    next_request: RequestId,
    next_chain: u64,
    chains: HashMap<u64, Chain>,
    requests: BTreeMap<RequestId, Request>,
    watches: Vec<Watch>,
    subscriptions: Vec<Subscription>,
    /// Proposals of the models: id of the approval → call and what it is about.
    proposals: HashMap<String, (CallId, Proposal)>,
    halted: bool,
    /// Wake-ups per input of the human. `None`: [`MAX_WAKES`].
    pub max_wakes: Option<u32>,
    /// What applies to all agents without a setting of their own.
    prompt_language: PromptLang,
    reply_language: Lang,
    /// Who may write in the project. `None`: everyone, according to their own access level.
    writer: Option<String>,
    /// Who last had a turn with write permission.
    last_writer: Option<String>,
    rounds: BTreeMap<u64, Round>,
    next_round: u64,
    next_delivery: u64,
    now: Millis,
    effects: Vec<Effect>,
}

impl Room {
    /// Restores a room from stored entries.
    pub fn restore(relations: Relations, records: Vec<Record>) -> Self {
        Room { next_seq: records.last().map_or(0, |r| r.seq), relations, records, ..Default::default() }
    }

    /// Returns and clears the accumulated effects.
    pub fn take_effects(&mut self) -> Vec<Effect> {
        // Revoke first, then grant.
        self.tell_rights(false);
        self.tell_rights(true);
        std::mem::take(&mut self.effects)
    }

    pub fn records(&self) -> &[Record] {
        &self.records
    }

    pub fn halted(&self) -> bool {
        self.halted
    }

    /// Chains that stopped at the wake budget.
    pub fn exhausted_chains(&self) -> usize {
        self.chains.values().filter(|c| c.halted).count()
    }

    pub fn names(&self) -> Vec<String> {
        self.order.clone()
    }

    pub fn specs(&self) -> Vec<AgentSpec> {
        self.order.iter().filter_map(|n| self.agents.get(n)).map(|a| a.spec.clone()).collect()
    }

    pub fn views(&self) -> Vec<AgentView> {
        let view = |name: &String| {
            let agent = self.agents.get(name)?;
            Some(AgentView {
                spec: agent.spec.clone(),
                active: agent.active.clone(),
                configured: agent.configured.clone(),
                choice_pending: agent.choice_pending || agent.applying.is_some(),
                status: self.status(name),
                live: agent.live.clone(),
                queued: agent.queue.len(),
                waiting: agent.waiting(),
                waiting_for: self.waits_for(name),
                context_percent: agent.context_percent,
                limits: agent.limits.clone(),
                tokens: agent.tokens,
                error: agent.error.clone(),
                may_write: match &agent.turn {
                    Some(turn) => turn.write,
                    None => self.lent_to() == Some(name) || self.may_write(name, None),
                },
                relations: self
                    .order
                    .iter()
                    .filter_map(|o| Some((o.clone(), self.relations.between(name, o)?)))
                    .collect(),
            })
        };
        self.order.iter().filter_map(view).collect()
    }

    fn status(&self, name: &str) -> Status {
        let Some(agent) = self.agents.get(name) else { return Status::Down };
        if agent.down {
            Status::Down
        } else if let Some(turn) = &agent.turn {
            if !turn.approvals.is_empty() {
                Status::WaitingApproval
            } else if self.waits_for(name).is_some() {
                Status::WaitingAgent
            } else {
                Status::Working
            }
        } else if self.halted || agent.paused {
            Status::Paused
        } else if !agent.ready || agent.closing {
            Status::Starting
        } else {
            Status::Idle
        }
    }

    // ---- Inputs of the human ---------------------------------------------------------------------

    pub fn add_agent(&mut self, now: Millis, mut spec: AgentSpec) -> Result<(), String> {
        self.now = now;
        let valid = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        if spec.name.is_empty() || spec.name.len() > 24 || !spec.name.chars().all(valid) {
            return Err(human!("agent.bad_name"));
        }
        if ["alle", "all", "hub"].contains(&spec.name.as_str()) {
            return Err(human!("agent.reserved", name = spec.name));
        }
        if self.agents.contains_key(&spec.name) {
            return Err(human!("agent.exists", name = spec.name));
        }
        let taken: HashSet<usize> = self.agents.values().map(|a| a.spec.color).collect();
        if taken.contains(&spec.color) {
            spec.color = (0..).find(|c| !taken.contains(c)).unwrap_or_default();
        }
        let turn_no = self.records.iter().filter(|r| r.agent == spec.name).map(|r| r.turn).max().unwrap_or(0);
        let used = self.records.iter().filter(|r| r.agent == spec.name).filter_map(|r| match &r.entry {
            Entry::TurnEnded { tokens, .. } => Some(*tokens),
            _ => None,
        });
        let tokens = used.sum();
        let seen_before = self.newest(&spec.name);
        self.order.push(spec.name.clone());
        self.agents.insert(
            spec.name.clone(),
            Agent {
                spec,
                active: Choice::default(),
                configured: Choice::default(),
                accepted: Choice::default(),
                accepted_before: Choice::default(),
                applying: None,
                choice_pending: false,
                context_percent: None,
                limits: Vec::new(),
                tokens,
                new_session: None,
                injected: Vec::new(),
                ready: false,
                error: None,
                down: false,
                paused: false,
                reloading: false,
                closing: false,
                leaving: false,
                queue: VecDeque::new(),
                turn: None,
                turn_no,
                told_write: false,
                answered_model: false,
                live: String::new(),
                seen: HashMap::new(),
                seen_before,
                last_brief: String::new(),
            },
        );
        self.effects.push(Effect::StateChanged);
        Ok(())
    }

    pub fn remove_agent(&mut self, now: Millis, name: &str) {
        self.now = now;
        if !self.agents.contains_key(name) {
            return;
        }
        self.command(name, AgentCommand::Shutdown);
        self.close_turn(name, TurnStatus::Interrupted, Some(human!("turn.removed")));
        self.fail_requests_to(name, |lang| prompt!(lang, "request.removed", name = name));
        self.agents.remove(name);
        self.order.retain(|n| n != name);
        self.relations.remove(name);
        self.subscriptions.retain(|s| s.by != name && s.target != name);
        if self.writer.as_deref() == Some(name) {
            // Not to everyone: the permission should never widen unnoticed.
            let next = self.specs().into_iter().find(|s| s.access != Access::Read);
            self.writer = next.map(|s| s.name).or(self.writer.take());
        }
        self.effects.push(Effect::StateChanged);
        self.pump();
    }

    /// The harness is restarted with the settings as of now. Waiting messages are kept.
    pub fn restarted(&mut self, now: Millis, name: &str) -> Option<AgentSpec> {
        self.now = now;
        self.close_turn(name, TurnStatus::Interrupted, Some(human!("turn.restarted")));
        self.effects.push(Effect::StateChanged);
        self.agents.get_mut(name).map(|agent| {
            (agent.ready, agent.down, agent.error) = (false, false, None);
            (agent.new_session, agent.context_percent) = (None, None);
            agent.injected.clear();
            (agent.reloading, agent.told_write) = (false, false);
            (agent.active, agent.configured) = (Choice::default(), Choice::default());
            (agent.applying, agent.choice_pending) = (None, false);
            agent.closing = false;
            agent.last_brief.clear();
            agent.spec.clone()
        })
    }

    /// Marks the agent for a restart. Until then it starts no new turn.
    pub fn reload(&mut self, name: &str) {
        if let Some(agent) = self.agents.get_mut(name) {
            agent.reloading = true;
            self.effects.push(Effect::StateChanged);
        }
    }

    /// The program of the agent should exit. Then follows [`restarted`](Self::restarted), or
    /// [`remove_agent`](Self::remove_agent) if the agent leaves the room.
    pub fn closing(&mut self, name: &str, leaving: bool) {
        if let Some(agent) = self.agents.get_mut(name) {
            (agent.closing, agent.leaving) = (true, leaving);
            self.effects.push(Effect::StateChanged);
        }
    }

    /// Who is marked and no longer working.
    pub fn to_reload(&self) -> Vec<String> {
        let ready = |(n, a): (&String, &Agent)| (a.reloading && !a.closing && a.turn.is_none()).then(|| n.clone());
        self.agents.iter().filter_map(ready).collect()
    }

    /// Sets the languages in which all agents without a setting of their own are addressed and answer.
    pub fn set_default_languages(&mut self, prompts: PromptLang, replies: Lang) {
        self.reply_language = replies;
        if std::mem::replace(&mut self.prompt_language, prompts) != prompts {
            let inherits = |a: &&Agent| a.spec.prompt_language.is_none();
            let names: Vec<_> = self.agents.values().filter(inherits).map(|a| a.spec.name.clone()).collect();
            names.iter().for_each(|name| self.reload(name));
        }
    }

    /// Deviates from the languages of the room for one agent. `None` follows them again.
    pub fn set_languages(
        &mut self,
        name: &str,
        prompts: Option<PromptLang>,
        replies: Option<Lang>,
    ) -> Result<(), String> {
        let before = self.prompt_language(name);
        let agent = self.agents.get_mut(name).ok_or_else(|| human!("agent.unknown", name = name))?;
        (agent.spec.prompt_language, agent.spec.reply_language) = (prompts, replies);
        // A harness reads role text and tools only at startup.
        if self.prompt_language(name) != before {
            self.reload(name);
        }
        self.effects.push(Effect::StateChanged);
        Ok(())
    }

    /// Language in which this agent is addressed.
    pub fn prompt_language(&self, name: &str) -> PromptLang {
        self.agents.get(name).and_then(|a| a.spec.prompt_language).unwrap_or(self.prompt_language)
    }

    /// Language in which this agent answers other models.
    fn reply_language(&self, name: &str) -> Lang {
        self.agents.get(name).and_then(|a| a.spec.reply_language).unwrap_or(self.reply_language)
    }

    /// Message from the hub that wakes the agent as soon as it is ready.
    pub fn tell(&mut self, now: Millis, to: &str, about: About, text: &str) {
        self.now = now;
        let (chain, depth) = self.position(to);
        let delivery = Delivery {
            from: Sender::Hub,
            purpose: Purpose::Event,
            text: text.to_owned(),
            about: Some(about),
            images: Vec::new(),
            chain,
            depth,
            request: None,
            recorded: None,
            id: 0,
            editing: false,
            round: None,
        };
        self.enqueue(to, delivery, false);
    }

    /// Chooses model and effort. Applies at once, or after the current turn.
    pub fn choose(&mut self, now: Millis, name: &str, choice: Choice) -> Result<(), String> {
        self.now = now;
        let agent = self.agents.get_mut(name).ok_or_else(|| human!("agent.unknown", name = name))?;
        if agent.spec.choice != choice {
            agent.spec.choice = choice;
            agent.choice_pending = true;
            self.apply_choice(name);
        }
        self.effects.push(Effect::StateChanged);
        Ok(())
    }

    fn apply_choice(&mut self, name: &str) {
        let Some(agent) = self.agents.get_mut(name) else { return };
        // Only one request at a time. Otherwise the answer to the first would count for the second.
        let free = agent.applying.is_none() && agent.ready && agent.turn.is_none() && !agent.closing;
        if agent.choice_pending && free {
            agent.choice_pending = false;
            agent.applying = Some(agent.spec.choice.clone());
            let command = AgentCommand::Configure(agent.spec.choice.clone());
            self.command(name, command);
        }
    }

    pub fn set_relations(&mut self, agent: &str, co: &[String], leads: &[String]) -> Result<(), String> {
        self.relations.set(agent, co, leads, &self.order)?;
        self.effects.push(Effect::StateChanged);
        Ok(())
    }

    pub fn writer(&self) -> Option<&str> {
        self.writer.as_deref()
    }

    /// Hands over the write permission, or gives it to everyone with `None`.
    ///
    /// Whoever is working with write permission has to finish first. Otherwise two would write at once.
    pub fn set_writer(&mut self, writer: Option<&str>) -> Result<(), String> {
        if let Some(name) = writer {
            let agent = self.agents.get(name).ok_or_else(|| human!("agent.unknown", name = name))?;
            if agent.spec.access == Access::Read {
                return Err(human!("writer.read_only", name = name));
            }
            let writing = |(n, a): (&String, &Agent)| {
                (n != name && a.turn.as_ref().is_some_and(|t| t.write)).then(|| n.clone())
            };
            if let Some(busy) = self.agents.iter().find_map(writing) {
                return Err(human!("writer.busy", name = busy));
            }
        }
        self.writer = writer.map(str::to_owned);
        // The human has decided anew. Waiting tasks run without a borrowed permission.
        self.requests.values_mut().filter(|r| r.state == RequestState::Queued).for_each(|r| r.write = false);
        self.effects.push(Effect::StateChanged);
        Ok(())
    }

    /// Sets the stored write permission unchecked. If the named agent may not write, nobody writes.
    pub fn restore_writer(&mut self, writer: Option<String>) {
        self.writer = writer;
    }

    /// The session of the harness starts from scratch.
    pub fn forgotten(&mut self, now: Millis, name: &str) {
        self.now = now;
        if let Some(agent) = self.agents.get_mut(name) {
            agent.seen.clear();
            agent.seen_before = 0;
            let text = human!("session.fresh", name = name);
            self.record(name, Entry::Note { text });
        }
    }

    /// To whom the write permission is lent for a task, even if that task is still waiting.
    pub fn lent_to(&self) -> Option<&str> {
        self.requests.values().find(|r| r.write && r.is_open()).map(|r| r.to.as_str())
    }

    /// Write permission for a turn that starts now.
    fn may_write(&self, name: &str, request: Option<RequestId>) -> bool {
        if request.and_then(|id| self.requests.get(&id)).is_some_and(|r| r.isolated) {
            return false;
        }
        let lent = || request.and_then(|id| self.requests.get(&id)).is_some_and(|r| r.write);
        let own = || self.writer.as_deref() == Some(name) && self.lent_to().is_none();
        self.agents.get(name).is_some_and(|a| a.spec.access != Access::Read)
            && (self.writer.is_none() || lent() || own())
    }

    /// Tells idle agents that they may write now or, with `granting: false`, that they no longer may.
    fn tell_rights(&mut self, granting: bool) {
        for name in self.order.clone() {
            let write = self.may_write(&name, None) && !self.another_writes(&name);
            let Some(agent) = self.agents.get_mut(&name) else { continue };
            let resting = agent.ready && !agent.down && !agent.closing && agent.turn.is_none();
            if resting && write == granting && agent.told_write != write {
                agent.told_write = write;
                self.command(&name, AgentCommand::Rights { write });
            }
        }
    }

    /// Changes the access level. The harness only knows it after a restart.
    pub fn set_access(&mut self, name: &str, access: Access) {
        if let Some(agent) = self.agents.get_mut(name) {
            agent.spec.access = access;
            self.effects.push(Effect::StateChanged);
        }
    }

    /// Is someone else working with the write permission that only one may have?
    fn another_writes(&self, name: &str) -> bool {
        let writes = |(n, a): (&String, &Agent)| n != name && a.turn.as_ref().is_some_and(|t| t.write);
        self.writer.is_some() && self.agents.iter().any(writes)
    }

    pub fn set_private(&mut self, agent: &str, private: bool) {
        if let Some(a) = self.agents.get_mut(agent) {
            a.spec.private = private;
            self.effects.push(Effect::StateChanged);
        }
    }

    /// Puts an earlier chat into the dialog of an agent, with the times at which it was said. With `file`, its program
    /// does not know the chat and is asked to read it there.
    ///
    /// Only the human does this, so it starts a chain of its own.
    pub fn import(
        &mut self,
        now: Millis,
        to: &str,
        entries: Vec<(Millis, Entry)>,
        file: Option<&str>,
    ) -> Result<(), String> {
        if !self.agents.contains_key(to) {
            return Err(human!("agent.unknown", name = to));
        }
        for (at, entry) in entries {
            if let Some(entry) = entry.taken_out() {
                self.now = at;
                self.record(to, entry);
            }
        }
        self.now = now;
        if let Some(file) = file {
            let chain = self.new_chain();
            let delivery = Delivery {
                from: Sender::Hub,
                purpose: Purpose::Event,
                text: file.to_owned(),
                about: Some(About::Chat),
                images: Vec::new(),
                chain,
                depth: 0,
                request: None,
                recorded: None,
                id: 0,
                editing: false,
                round: None,
            };
            self.enqueue(to, delivery, false);
            self.pump();
        }
        self.effects.push(Effect::StateChanged);
        Ok(())
    }

    /// Forgets the dialog of somebody who has left the room.
    pub fn erase(&mut self, name: &str) {
        if !self.agents.contains_key(name) {
            self.records.retain(|r| r.agent != name);
        }
    }

    /// Input of the human. Starts a new chain and lifts a pause of this agent.
    pub fn human_input(
        &mut self,
        now: Millis,
        to: &str,
        text: &str,
        images: Vec<ImageId>,
        urgent: bool,
    ) -> Result<(), String> {
        self.now = now;
        if text.trim().is_empty() && images.is_empty() {
            return Err(human!("input.empty"));
        }
        self.reachable(to)?;
        let chain = self.new_chain();
        self.deliver_human(to, text, images, chain, None, urgent);
        self.pump();
        Ok(())
    }

    /// Input of the human to several models at once. With `blind`, they only read each other once all of them
    /// have answered. Afterwards they reply to each other up to `replies` times.
    pub fn human_round(
        &mut self,
        now: Millis,
        to: &[String],
        text: &str,
        images: Vec<ImageId>,
        blind: bool,
        replies: u8,
    ) -> Result<(), String> {
        self.now = now;
        let mut members: Vec<String> = Vec::new();
        for name in to {
            if !members.contains(name) {
                members.push(name.clone());
            }
        }
        if text.trim().is_empty() && images.is_empty() {
            return Err(human!("input.empty"));
        }
        if members.is_empty() {
            return Err(human!("round.nobody"));
        }
        for name in &members {
            self.reachable(name)?;
        }
        if let [only] = members.as_slice() {
            return self.human_input(now, only, text, images, false);
        }
        let chain = self.new_chain();
        self.next_round += 1;
        let round = Round {
            members: members.clone(),
            blind,
            no: 1,
            of: 1 + replies.min(MAX_REPLIES),
            since: self.next_seq,
            chain,
            answers: BTreeMap::new(),
        };
        self.rounds.insert(self.next_round, round);
        for name in &members {
            self.deliver_human(name, text, images.clone(), chain, Some(self.next_round), false);
        }
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(())
    }

    /// Rounds that are not over yet.
    pub fn rounds(&self) -> Vec<RoundView> {
        let view = |(id, round): (&u64, &Round)| RoundView {
            no: round.no,
            of: round.of,
            blind: round.blind,
            waiting: round.members.iter().filter(|name| self.in_round(*id, name)).cloned().collect(),
        };
        self.rounds.iter().map(view).collect()
    }

    fn reachable(&self, to: &str) -> Result<(), String> {
        let agent = self.agents.get(to).ok_or_else(|| human!("agent.unknown", name = to))?;
        if agent.down {
            return Err(human!("agent.down", name = to));
        }
        if agent.leaving {
            return Err(human!("agent.leaving", name = to));
        }
        Ok(())
    }

    fn new_chain(&mut self) -> u64 {
        self.next_chain += 1;
        self.chains.insert(self.next_chain, Chain::default());
        self.next_chain
    }

    /// Lifts a pause of the agent, because the human wants something from it.
    fn deliver_human(
        &mut self,
        to: &str,
        text: &str,
        images: Vec<ImageId>,
        chain: u64,
        round: Option<u64>,
        urgent: bool,
    ) {
        if let Some(agent) = self.agents.get_mut(to) {
            agent.paused = false;
        }
        let delivery = Delivery {
            from: Sender::Human,
            purpose: Purpose::Message,
            text: text.to_owned(),
            about: None,
            images,
            chain,
            depth: 0,
            request: None,
            recorded: None,
            id: 0,
            editing: false,
            round,
        };
        self.enqueue(to, delivery, urgent);
    }

    /// Whether `name` still owes its answer in this round.
    fn in_round(&self, id: u64, name: &str) -> bool {
        self.agents.get(name).is_some_and(|agent| {
            agent.turn.as_ref().is_some_and(|turn| turn.round == Some(id))
                || agent.queue.iter().any(|delivery| delivery.round == Some(id))
        })
    }

    /// The entry after which `caller` may not read `other` yet, because both still answer the same question.
    fn hidden_since(&self, caller: &str, other: &str) -> Option<Seq> {
        let both = |round: &&Round| [caller, other].iter().all(|name| round.members.iter().any(|m| m == name));
        self.rounds.values().filter(|round| round.blind).filter(both).map(|round| round.since).min()
    }

    /// Ends the rounds in which everybody has answered, and lets the members reply to each other.
    fn advance_rounds(&mut self) {
        let over = |(id, round): (&u64, &Round)| !round.members.iter().any(|name| self.in_round(*id, name));
        let over: Vec<u64> = self.rounds.iter().filter(|round| over(*round)).map(|(id, _)| *id).collect();
        for id in over {
            let Some(round) = self.rounds.remove(&id) else { continue };
            self.effects.push(Effect::StateChanged);
            let able = |name: &&String| {
                round.answers.contains_key(*name) && self.agents.get(*name).is_some_and(|a| !a.down && !a.leaving)
            };
            let members: Vec<String> = round.members.iter().filter(able).cloned().collect();
            if round.no >= round.of || members.len() < 2 {
                continue;
            }
            self.next_round += 1;
            for name in &members {
                let others = members.iter().filter(|other| *other != name);
                let answer = |other: &String| {
                    let text = round.answers.get(other).map(String::as_str).unwrap_or_default();
                    format!("{other}:\n{}", shorten(text, ROUND_ANSWER_LIMIT))
                };
                let delivery = Delivery {
                    from: Sender::Hub,
                    purpose: Purpose::Event,
                    text: others.map(answer).collect::<Vec<_>>().join("\n\n"),
                    about: Some(About::Others { round: round.no + 1, of: round.of }),
                    images: Vec::new(),
                    chain: round.chain,
                    depth: 1,
                    request: None,
                    recorded: None,
                    id: 0,
                    editing: false,
                    round: Some(self.next_round),
                };
                self.enqueue(name, delivery, false);
            }
            let next =
                Round { members, no: round.no + 1, since: self.next_seq, answers: BTreeMap::new(), ..round };
            self.rounds.insert(self.next_round, next);
        }
    }

    pub fn answer_approval(&mut self, now: Millis, name: &str, id: &str, allow: bool) -> Result<(), String> {
        self.now = now;
        if self.agents.get(name).is_some_and(|a| a.closing) {
            return Err(human!("approval.closing", name = name));
        }
        let open = self
            .agents
            .get_mut(name)
            .and_then(|a| a.turn.as_mut())
            .and_then(|t| t.approvals.remove(id).then(|| t.open.remove(&format!("approval:{id}"))).flatten());
        let seq = open.ok_or_else(|| human!("approval.closed"))?;
        self.update(seq, |e| {
            if let Entry::Approval { allowed, .. } = e {
                *allowed = Some(allow);
            }
        });
        let lang = self.prompt_language(name);
        match self.proposals.remove(id) {
            Some((call, Proposal::Server(server))) if allow => {
                self.effects.push(Effect::AddServer(server));
                self.reply(call, prompt!(lang, "approval.server_granted"));
            }
            Some((call, Proposal::Server(_))) => self.reply(call, prompt!(lang, "approval.server_denied")),
            Some((call, Proposal::Changes(id))) if allow => {
                self.effects.push(Effect::Settle { call, id, accept: true });
            }
            Some((call, Proposal::Changes(_))) => self.reply(call, prompt!(lang, "approval.denied")),
            None => self.command(name, AgentCommand::AnswerApproval { id: id.to_owned(), allow }),
        }
        self.effects.push(Effect::StateChanged);
        Ok(())
    }

    /// Stops an agent. Waiting messages stay queued until the human continues.
    pub fn stop_agent(&mut self, now: Millis, name: &str) {
        self.now = now;
        if let Some(agent) = self.agents.get_mut(name) {
            agent.paused = true;
            if agent.turn.is_some() {
                self.command(name, AgentCommand::Interrupt);
            }
            self.effects.push(Effect::StateChanged);
        }
    }

    pub fn stop_all(&mut self, now: Millis) {
        self.now = now;
        self.halted = true;
        for name in self.order.clone() {
            if self.agents.get(&name).is_some_and(|a| a.turn.is_some()) {
                self.command(&name, AgentCommand::Interrupt);
            }
        }
        self.effects.push(Effect::StateChanged);
    }

    /// Continues after "stop" and gives exhausted chains a new budget.
    pub fn resume(&mut self, now: Millis, name: Option<&str>) {
        self.now = now;
        if let Some(agent) = name.and_then(|n| self.agents.get_mut(n)) {
            agent.paused = false;
        } else if name.is_none() {
            self.halted = false;
            self.agents.values_mut().for_each(|a| a.paused = false);
            self.chains.values_mut().filter(|c| c.halted).for_each(|c| *c = Chain::default());
        }
        self.effects.push(Effect::StateChanged);
        self.pump();
    }

    // ---- Events of the harnesses -----------------------------------------------------------------

    pub fn agent_event(&mut self, now: Millis, name: &str, event: AgentEvent) {
        self.now = now;
        if !self.agents.contains_key(name) {
            return;
        }
        match event {
            AgentEvent::Ready { session_id } => {
                if let Some(agent) = self.agents.get_mut(name) {
                    (agent.ready, agent.down, agent.error) = (true, false, None);
                    agent.new_session = session_id;
                }
                self.apply_choice(name);
            }
            AgentEvent::Using(choice) => {
                if let Some(agent) = self.agents.get_mut(name) {
                    agent.active = choice;
                }
            }
            AgentEvent::Configured(choice) => {
                if let Some(agent) = self.agents.get_mut(name) {
                    agent.configured.clone_from(&choice);
                    agent.active = choice;
                    let applied = agent.applying.take();
                    let accepted = applied.or_else(|| (!agent.choice_pending).then(|| agent.spec.choice.clone()));
                    if let Some(accepted) = accepted.filter(|choice| *choice != agent.accepted) {
                        agent.accepted_before = std::mem::replace(&mut agent.accepted, accepted);
                    }
                }
                self.apply_choice(name);
            }
            AgentEvent::ChoiceRejected { reason } => {
                if let Some(agent) = self.agents.get_mut(name) {
                    // Without a pending request, a harness refuses at startup, or the provider only during the turn.
                    let late = if agent.ready { &agent.accepted } else { &agent.spec.choice };
                    let refused = agent.applying.take().unwrap_or_else(|| late.clone());
                    if refused == agent.accepted {
                        // The current choice no longer works. If the one before fails too, the default remains.
                        agent.accepted = std::mem::take(&mut agent.accepted_before);
                    }
                    // If a newer choice is already waiting, that one counts.
                    if !agent.choice_pending && agent.spec.choice != agent.accepted {
                        agent.spec.choice.clone_from(&agent.accepted);
                        agent.choice_pending = true;
                    }
                }
                self.record(name, Entry::Note { text: human!("choice.rejected", reason = reason) });
                self.effects.push(Effect::SpecsChanged);
                self.apply_choice(name);
            }
            AgentEvent::ContextUsed { percent } => {
                if let Some(agent) = self.agents.get_mut(name) {
                    agent.context_percent = Some(percent);
                }
            }
            AgentEvent::Limits(limits) => {
                if let Some(agent) = self.agents.get_mut(name) {
                    agent.limits = limits;
                }
            }
            AgentEvent::TokensUsed(tokens) => {
                if let Some(agent) = self.agents.get_mut(name) {
                    agent.tokens += tokens;
                    if let Some(turn) = &mut agent.turn {
                        turn.tokens += tokens;
                    }
                }
            }
            AgentEvent::LimitReached => {
                if let Some(agent) = self.agents.get_mut(name) {
                    agent.paused = true;
                }
                self.record(name, Entry::Note { text: human!("limit.reached") });
            }
            AgentEvent::Notice { text } => {
                self.record(name, Entry::Note { text });
            }
            AgentEvent::TurnStarted => {
                self.ensure_turn(name);
                let session = self.agents.get_mut(name).and_then(|a| a.new_session.take());
                if let Some(session_id) = session {
                    self.effects.push(Effect::SessionChanged { agent: name.to_owned(), session_id });
                }
            }
            AgentEvent::TextDelta { text } => {
                self.ensure_turn(name);
                if let Some(agent) = self.agents.get_mut(name) {
                    agent.live.push_str(&text);
                }
                self.effects.push(Effect::Delta { agent: name.to_owned(), text });
                self.check_text(name);
                return;
            }
            AgentEvent::Message { text } => {
                self.ensure_turn(name);
                if let Some(agent) = self.agents.get_mut(name) {
                    // Harnesses without fragments only report the finished message.
                    if !agent.live.ends_with(&text) {
                        agent.live.push_str(&text);
                    }
                    agent.live.push('\n');
                    if let Some(turn) = &mut agent.turn {
                        turn.answer.clone_from(&text);
                    }
                }
                self.record(name, Entry::Message { text });
                self.check_text(name);
                return;
            }
            AgentEvent::ToolStarted { id, name: tool, detail } => {
                self.ensure_turn(name);
                let entry = Entry::Tool {
                    id: id.clone(),
                    name: tool,
                    detail,
                    ok: None,
                    output: String::new(),
                    images: vec![],
                };
                let seq = self.record(name, entry);
                self.open(name, format!("tool:{id}"), seq);
            }
            AgentEvent::ToolFinished { id, ok: success, output, images: pictures } => {
                let key = format!("tool:{id}");
                let turn = self.agents.get_mut(name).and_then(|a| a.turn.as_mut());
                if let Some(seq) = turn.and_then(|t| t.open.remove(&key)) {
                    self.update(seq, |e| {
                        if let Entry::Tool { ok, output: out, images, .. } = e {
                            *ok = Some(success);
                            *images = pictures;
                            *out = shorten(&output, TOOL_OUTPUT_LIMIT);
                        }
                    });
                }
            }
            AgentEvent::ApprovalRequested { id, title, detail } => self.ask_human(name, id, title, detail),
            AgentEvent::ApprovalExpired { id } => self.expire_approval(name, &id),
            AgentEvent::InjectRejected { text } => {
                // Back into the queue with sender and chain, as if it had never been injected.
                let known = self.agents.get_mut(name).and_then(|a| {
                    let at = a.injected.iter().position(|(_, sent, _)| *sent == text)?;
                    Some(a.injected.remove(at).2)
                });
                if let Some(delivery) = known {
                    self.enqueue(name, delivery, false);
                }
            }
            AgentEvent::TurnFinished { status, error } => self.close_turn(name, status, error),
            AgentEvent::Exited { error } => {
                let why = error.clone().unwrap_or_else(|| human!("agent.lost"));
                self.close_turn(name, TurnStatus::Failed, Some(why.clone()));
                if let Some(agent) = self.agents.get_mut(name) {
                    (agent.down, agent.ready, agent.error) = (true, false, Some(why.clone()));
                }
                self.fail_requests_to(name, |lang| prompt!(lang, "request.exited", name = name, why = why));
                self.record(name, Entry::Note { text: why });
            }
        }
        self.effects.push(Effect::StateChanged);
        self.pump();
    }

    fn ask_human(&mut self, name: &str, id: String, title: String, detail: String) {
        self.ensure_turn(name);
        let on_behalf_of = self.client_of(name);
        let turn = self.agents.get(name).and_then(|a| a.turn.as_ref());
        let entry = Entry::Approval {
            id: id.clone(),
            title,
            detail,
            on_behalf_of,
            allowed: None,
            without_write: turn.is_some_and(|t| !t.write),
            expired: false,
        };
        let seq = self.record(name, entry);
        self.open(name, format!("approval:{id}"), seq);
        if let Some(turn) = self.agents.get_mut(name).and_then(|a| a.turn.as_mut()) {
            turn.approvals.insert(id);
        }
        self.fire(name, Trigger::ApprovalWaiting, About::Approval, "");
    }

    /// Runs regularly and resolves waits that have expired.
    pub fn tick(&mut self, now: Millis) {
        self.now = now;
        let mut late = Vec::new();
        for (id, request) in &mut self.requests {
            request.waiters.retain(|(call, until)| {
                let keep = *until > now;
                if !keep {
                    late.push((*call, *id));
                }
                keep
            });
        }
        let changed = !late.is_empty();
        for (call, id) in late {
            let client = self.requests.get(&id).map(|r| r.from.clone()).unwrap_or_default();
            let hint = prompt!(self.prompt_language(&client), "request.pending");
            let text = self.request_json(id, Some(&hint));
            self.reply(call, text);
        }
        for watch in self.take_watches(|w| w.until <= now) {
            self.end_watch(watch, "timeout");
        }
        if changed {
            self.effects.push(Effect::StateChanged);
        }
    }

    // ---- Tools of the models ---------------------------------------------------------------------

    pub fn tool_call(&mut self, now: Millis, caller: &str, call: CallId, tool: ToolCall) {
        self.now = now;
        if let Err(text) = self.run_tool(caller, call, tool) {
            self.effects.push(Effect::Reply { call, text, images: vec![], public: false, is_error: true });
        }
        self.effects.push(Effect::StateChanged);
        self.pump();
    }

    fn run_tool(&mut self, caller: &str, call: CallId, mut tool: ToolCall) -> Result<(), String> {
        let lang = self.prompt_language(caller);
        for image in tool.images_mut().into_iter().filter(|image| *image == LAST_IMAGE) {
            let own = self.records.iter().rev().filter(|r| r.agent == caller);
            let newest = own.filter_map(|r| images_of(&r.entry).last()).next();
            image.clone_from(newest.ok_or_else(|| prompt!(lang, "image.none_yet"))?);
        }
        match tool {
            ToolCall::RoomOverview {} => {
                let text = self.overview(caller);
                self.reply(call, text);
            }
            ToolCall::ReadDialog { agent, after_seq, limit, include_tool_output } => {
                self.readable(caller, &agent)?;
                let hidden = self.hidden_since(caller, &agent);
                let limit = limit.unwrap_or(DEFAULT_READ_LIMIT);
                let text = self.dialog(caller, &agent, after_seq, limit, include_tool_output, hidden);
                // The hidden part is news once the round is over.
                let newest = hidden.map_or(self.newest(&agent), |since| self.newest(&agent).min(since));
                if let Some(me) = self.agents.get_mut(caller) {
                    me.seen.insert(agent, newest);
                }
                self.reply(call, text);
            }
            ToolCall::WatchAgent { agent, contains, max_seconds } => {
                self.readable(caller, &agent)?;
                if self.hidden_since(caller, &agent).is_some() {
                    return Err(prompt!(lang, "round.hidden", name = agent));
                }
                let watch = Watch {
                    call,
                    watcher: caller.to_owned(),
                    contains: contains.filter(|c| !c.is_empty()),
                    until: self.deadline(max_seconds.unwrap_or(60)),
                    target: agent.clone(),
                };
                if self.agents.get(&agent).is_none_or(|a| a.turn.is_none()) {
                    self.end_watch(watch, "not_working");
                } else {
                    self.watches.push(watch);
                    self.check_text(&agent);
                }
            }
            ToolCall::SendMessage { agent, text, urgent, images } => {
                self.allowed(caller, &agent, false)?;
                self.viewable(caller, &images)?;
                let delivery = self.delivery(caller, Purpose::Message, text, images, None)?;
                let before = self.status(&agent);
                let injected = self.enqueue(&agent, delivery, urgent);
                let how = match (injected, before) {
                    (true, _) => prompt!(lang, "send.injected"),
                    (_, Status::Idle) => prompt!(lang, "send.woken", name = agent),
                    (_, Status::Paused) => prompt!(lang, "send.paused", name = agent),
                    _ => prompt!(lang, "send.queued", name = agent),
                };
                self.reply(call, how);
            }
            ToolCall::AskAgent { agent, question, images, wait_seconds } => {
                self.allowed(caller, &agent, false)?;
                self.viewable(caller, &images)?;
                let wait = wait_seconds.unwrap_or(120);
                let order =
                    Order { purpose: Purpose::Question, text: question, images, write: false, isolated: false };
                self.request(caller, &agent, order, call, wait)?;
            }
            ToolCall::DelegateTask { agent, goal, context, images, write, isolated, wait_seconds } => {
                self.allowed(caller, &agent, true)?;
                self.viewable(caller, &images)?;
                // In its own copy, it needs no permission for the project.
                let write = write && !isolated;
                if write || isolated {
                    self.lendable(caller, &agent, write)?;
                }
                // Whoever may write anyway does not need to borrow anything and can start at once.
                let write = write && !self.may_write(&agent, None);
                let text = if context.trim().is_empty() {
                    goal
                } else {
                    prompt!(self.prompt_language(&agent), "task.context", goal = goal, context = context)
                };
                // Whoever lends the permission has to end their turn for it and cannot wait inside it.
                let wait = if write { 0 } else { wait_seconds.unwrap_or(0) };
                let order = Order { purpose: Purpose::Task, text, images, write, isolated };
                self.request(caller, &agent, order, call, wait)?;
            }
            ToolCall::SettleChanges { id, accept } => self.settle(caller, call, id, accept)?,
            ToolCall::GetRequest { id, wait_seconds } => {
                let request = self.requests.get(&id).filter(|r| r.from == caller);
                let request = request.ok_or_else(|| prompt!(lang, "request.unknown", id = id))?;
                let needs_my_turn_to_end = request.write && self.another_writes(&request.to);
                let wait = wait_seconds.unwrap_or(0);
                if request.is_open() && wait > 0 && !needs_my_turn_to_end {
                    let to = request.to.clone();
                    self.no_standstill(caller, &to)?;
                    let until = self.deadline(wait);
                    if let Some(request) = self.requests.get_mut(&id) {
                        request.waiters.push((call, until));
                    }
                } else {
                    let text = self.request_json(id, None);
                    self.reply(call, text);
                }
            }
            ToolCall::CancelRequest { id } => {
                let request = self.requests.get(&id).filter(|r| r.from == caller);
                let request = request.ok_or_else(|| prompt!(lang, "request.unknown", id = id))?;
                let mut state = request.state;
                let to = request.to.clone();
                if request.outcome.is_some() {
                    // The work is over, only its changes are still being collected.
                    state = RequestState::Done;
                }
                match state {
                    RequestState::Queued => {
                        if let Some(agent) = self.agents.get_mut(&to) {
                            agent.queue.retain(|d| d.request != Some(id));
                        }
                        self.close_request(id, RequestState::Failed, prompt!(lang, "request.cancelled_early"));
                        self.effects.push(Effect::StateChanged);
                        self.reply(call, prompt!(lang, "request.not_started", name = to));
                    }
                    RequestState::Running => {
                        if let Some(request) = self.requests.get_mut(&id) {
                            request.cancelled = true;
                        }
                        self.record(
                            &to,
                            Entry::Note { text: human!("request.cancelled", name = caller, id = id) },
                        );
                        self.command(&to, AgentCommand::Interrupt);
                        self.reply(call, prompt!(lang, "request.stopping", name = to));
                    }
                    RequestState::Done | RequestState::Failed => {
                        self.reply(call, prompt!(lang, "request.closed", id = id));
                    }
                }
            }
            ToolCall::Subscribe { agent, event, contains, repeat, cancel } => {
                self.readable(caller, &agent)?;
                let same = |s: &Subscription| s.by == caller && s.target == agent && s.event == event;
                self.subscriptions.retain(|s| !same(s));
                if cancel {
                    self.reply(call, prompt!(lang, "subscribe.cancelled"));
                    return Ok(());
                }
                let contains = contains.filter(|c| !c.is_empty());
                if event == Trigger::TextContains && contains.is_none() {
                    return Err(prompt!(lang, "subscribe.needs_text"));
                }
                let (chain, depth) = self.position(caller);
                self.subscriptions.push(Subscription {
                    by: caller.to_owned(),
                    target: agent.clone(),
                    event,
                    contains,
                    repeat,
                    chain,
                    depth,
                    fired_in: None,
                });
                self.reply(call, prompt!(lang, "subscribe.done", name = agent));
                self.check_text(&agent);
            }
            ToolCall::ViewImage { image } => {
                self.viewable(caller, std::slice::from_ref(&image))?;
                let (text, public) = (prompt!(lang, "image.shown", id = image), self.is_public(caller, &image));
                self.effects.push(Effect::Reply { call, text, images: vec![image], public, is_error: false });
            }
            ToolCall::ShowImage { image, caption } => {
                self.viewable(caller, std::slice::from_ref(&image))?;
                self.ensure_turn(caller);
                let text = prompt!(lang, "image.published", id = image);
                self.record(caller, Entry::Image { image, caption });
                self.reply(call, text);
            }
            ToolCall::ProposeMcpServer(mut server) => {
                // Only the human grants trust.
                server.trusted = false;
                if server.agents.is_empty() {
                    server.agents.push(caller.to_owned());
                }
                for agent in server.agents.iter().filter(|a| *a != caller && *a != crate::EVERYONE) {
                    self.exists(caller, agent)?;
                }
                server.check(lang.into())?;
                let id = format!("server-{call}");
                let (title, detail) = ("McpServer".into(), server.describe());
                self.proposals.insert(id.clone(), (call, Proposal::Server(server)));
                self.ask_human(caller, id, title, detail);
            }
        }
        Ok(())
    }

    /// Creates a question or a task and waits if requested.
    fn request(&mut self, from: &str, to: &str, order: Order, call: CallId, wait: u64) -> Result<(), String> {
        let Order { purpose, text, images, write, isolated } = order;
        if wait > 0 {
            self.no_standstill(from, to)?;
        }
        let id = self.next_request + 1;
        let delivery = self.delivery(from, purpose, text.clone(), images, Some(id))?;
        self.next_request = id;
        let (chain, depth) = self.position(from);
        let waiters = if wait > 0 { vec![(call, self.deadline(wait))] } else { Vec::new() };
        self.requests.insert(
            id,
            Request {
                from: from.to_owned(),
                to: to.to_owned(),
                purpose,
                text,
                write,
                isolated,
                tree: None,
                outcome: None,
                cancelled: false,
                chain,
                depth,
                state: RequestState::Queued,
                answer: String::new(),
                waiters,
            },
        );
        if isolated {
            self.effects.push(Effect::PrepareTree(id));
        }
        self.enqueue(to, delivery, false);
        if wait == 0 {
            let lang = self.prompt_language(from);
            let hint = if write {
                prompt!(lang, "request.handed_over_write")
            } else {
                prompt!(lang, "request.handed_over")
            };
            let text = self.request_json(id, Some(&hint));
            self.reply(call, text);
        }
        Ok(())
    }

    // ---- Checks ----------------------------------------------------------------------------------

    fn exists(&self, caller: &str, other: &str) -> Result<(), String> {
        let lang = self.prompt_language(caller);
        if caller == other {
            return Err(prompt!(lang, "agent.self"));
        }
        if self.agents.contains_key(other) {
            return Ok(());
        }
        let others: Vec<_> = self.order.iter().filter(|n| *n != caller).cloned().collect();
        Err(prompt!(lang, "agent.unknown", name = other, others = others.join(", ")))
    }

    fn readable(&self, caller: &str, other: &str) -> Result<(), String> {
        self.exists(caller, other)?;
        if self.agents.get(other).is_some_and(|a| a.spec.private) {
            return Err(prompt!(self.prompt_language(caller), "agent.private", name = other));
        }
        Ok(())
    }

    /// Images from private dialogs stay private. Whatever is not in any dialog yet was just brought along by
    /// the caller.
    fn viewable(&self, caller: &str, images: &[ImageId]) -> Result<(), String> {
        for image in images {
            let mut holders = self.records.iter().filter(|r| images_of(&r.entry).contains(image)).peekable();
            let private = |name: &str| self.agents.get(name).is_some_and(|a| a.spec.private);
            let known = holders.peek().is_some();
            if known && !holders.any(|r| r.agent == caller || sent_by(&r.entry, caller) || !private(&r.agent)) {
                return Err(prompt!(self.prompt_language(caller), "image.private", id = image));
            }
        }
        Ok(())
    }

    /// Is the image in a dialog that everyone may read? Only then may it go into the shared folder.
    fn is_public(&self, caller: &str, image: &ImageId) -> bool {
        let readable = |name: &str| self.agents.get(name).is_some_and(|a| !a.spec.private);
        let mut holders = self.records.iter().filter(|r| images_of(&r.entry).contains(image)).peekable();
        if holders.peek().is_none() { readable(caller) } else { holders.any(|r| readable(&r.agent)) }
    }

    fn allowed(&self, caller: &str, other: &str, task: bool) -> Result<(), String> {
        self.exists(caller, other)?;
        let lang = self.prompt_language(caller);
        if self.agents.get(other).is_some_and(|a| a.down) {
            return Err(prompt!(lang, "agent.down", name = other));
        }
        if self.agents.get(other).is_some_and(|a| a.leaving) {
            return Err(prompt!(lang, "agent.leaving", name = other));
        }
        match self.relations.between(caller, other) {
            Some(Relation::Sub) => Ok(()),
            Some(_) if !task => Ok(()),
            Some(_) => Err(prompt!(lang, "agent.not_sub", name = other)),
            None => Err(prompt!(lang, "agent.no_relation", name = other)),
        }
    }

    /// Only an agent that holds the write permission in the current turn can lend it. Without `project`, the
    /// other one only has to be allowed to write at all.
    fn lendable(&self, from: &str, to: &str, project: bool) -> Result<(), String> {
        let lang = self.prompt_language(from);
        if self.agents.get(to).is_some_and(|a| a.spec.access == Access::Read) {
            return Err(prompt!(lang, "write.not_lendable", name = to));
        }
        let has = self.agents.get(from).and_then(|a| a.turn.as_ref()).is_some_and(|t| t.write);
        if has || !project || self.writer.is_none() || self.writer.as_deref() == Some(to) {
            return Ok(());
        }
        Err(prompt!(lang, "write.nothing_to_lend"))
    }

    /// If `to` already waits for `from`, directly or through others, both would be stuck.
    fn no_standstill(&self, from: &str, to: &str) -> Result<(), String> {
        let mut seen = HashSet::new();
        let mut open = vec![to.to_owned()];
        while let Some(name) = open.pop() {
            for request in self.requests.values().filter(|r| r.from == name && !r.waiters.is_empty()) {
                if request.to == from {
                    return Err(prompt!(self.prompt_language(from), "agent.standstill", name = to));
                }
                if seen.insert(request.to.clone()) {
                    open.push(request.to.clone());
                }
            }
        }
        Ok(())
    }

    /// Chain and depth of the current turn.
    fn position(&self, name: &str) -> (u64, u32) {
        self.agents.get(name).and_then(|a| a.turn.as_ref()).map_or((0, 0), |t| (t.chain, t.depth))
    }

    fn delivery(
        &self,
        from: &str,
        purpose: Purpose,
        text: String,
        images: Vec<ImageId>,
        request: Option<RequestId>,
    ) -> Result<Delivery, String> {
        let (chain, depth) = self.position(from);
        if depth + 1 > MAX_DEPTH {
            return Err(prompt!(self.prompt_language(from), "chain.too_deep", depth = MAX_DEPTH));
        }
        Ok(Delivery {
            from: Sender::Agent(from.to_owned()),
            purpose,
            text,
            about: None,
            images,
            chain,
            depth: depth + 1,
            request,
            recorded: None,
            id: 0,
            editing: false,
            round: None,
        })
    }

    fn deadline(&self, seconds: u64) -> Millis {
        self.now + seconds.min(MAX_WAIT_S) * 1000
    }

    // ---- Delivery --------------------------------------------------------------------------------

    /// Queues or delivers at once. Returns whether the message reached the current turn.
    fn enqueue(&mut self, to: &str, mut delivery: Delivery, urgent: bool) -> bool {
        if delivery.id == 0 {
            self.next_delivery += 1;
            delivery.id = self.next_delivery;
        }
        let halted = self.halted;
        let (lang, reply) = (self.prompt_language(to), self.reply_language(to));
        let Some(agent) = self.agents.get_mut(to) else { return false };
        // A program that is exiting no longer listens. The message waits for the restart.
        let busy = agent.turn.as_ref().is_some_and(|t| t.approvals.is_empty()) && !agent.closing;
        if urgent && busy && !halted && delivery.request.is_none() {
            let text = compose(&delivery, lang, reply);
            let command = AgentCommand::Inject { text: text.clone(), images: delivery.images.clone() };
            let seq = self.record(to, entry_of(&delivery, true));
            if let Some(agent) = self.agents.get_mut(to) {
                agent.injected.push((agent.turn_no, text, Delivery { recorded: Some(seq), ..delivery }));
            }
            self.command(to, command);
            return true;
        }
        // The human comes before the models, the order within each group is kept.
        let at = if delivery.from == Sender::Human {
            agent.queue.iter().position(|d| d.from != Sender::Human).unwrap_or(agent.queue.len())
        } else {
            agent.queue.len()
        };
        agent.queue.insert(at, delivery);
        self.effects.push(Effect::StateChanged);
        // An agent that is only watching should not miss its messages.
        for watch in self.take_watches(|w| w.watcher == to) {
            self.end_watch(watch, "message_for_you");
        }
        false
    }

    /// Starts turns for everyone who is idle and has messages.
    fn pump(&mut self) {
        if self.halted {
            return;
        }
        self.advance_rounds();
        for name in self.order.clone() {
            let another_writes = self.another_writes(&name);
            let Some(agent) = self.agents.get_mut(&name) else { continue };
            let blocked = agent.down || agent.paused || agent.reloading || agent.closing;
            if !agent.ready || blocked || agent.turn.is_some() {
                continue;
            }
            let (chains, requests) = (&self.chains, &self.requests);
            // What the human wrote after a message that they are changing may build on it.
            let edited = agent.queue.iter().position(|d| d.editing).unwrap_or(usize::MAX);
            let held = |(at, d): (usize, &Delivery)| {
                let request = d.request.and_then(|id| requests.get(&id));
                (d.from == Sender::Human && at >= edited)
                    || chains.get(&d.chain).is_some_and(|c| c.halted)
                    || request.is_some_and(|r| (another_writes && r.write) || (r.isolated && r.tree.is_none()))
            };
            let Some(first) = agent.queue.iter().enumerate().position(|d| !held(d)) else { continue };
            let Some(first) = agent.queue.remove(first) else { continue };
            let mut batch = vec![first];
            // Plain messages of the same chain go into one turn together.
            if batch[0].request.is_none() && batch[0].from != Sender::Human {
                while agent
                    .queue
                    .front()
                    .is_some_and(|d| d.request.is_none() && d.from != Sender::Human && d.chain == batch[0].chain)
                {
                    batch.extend(agent.queue.pop_front());
                }
            }
            if batch[0].from != Sender::Human && !self.spend_wake(&name, &batch) {
                if let Some(agent) = self.agents.get_mut(&name) {
                    batch.into_iter().rev().for_each(|d| agent.queue.push_front(d));
                }
                continue;
            }
            self.start_turn(&name, batch);
        }
    }

    /// Books a wake-up. `false` if the chain has reached its budget.
    fn spend_wake(&mut self, name: &str, batch: &[Delivery]) -> bool {
        let limit = self.max_wakes.unwrap_or(MAX_WAKES);
        let chain = self.chains.entry(batch[0].chain).or_default();
        if chain.wakes < limit {
            chain.wakes += 1;
            return true;
        }
        chain.halted = true;
        self.record(name, Entry::Note { text: human!("budget.spent", limit = limit) });
        self.effects.push(Effect::StateChanged);
        false
    }

    fn start_turn(&mut self, name: &str, batch: Vec<Delivery>) {
        let write = self.may_write(name, batch[0].request);
        let (lang, reply) = (self.prompt_language(name), self.reply_language(name));
        // A harness only recognizes commands like `/compact` at the very start of the input.
        let slash = batch[0].from == Sender::Human && batch[0].text.starts_with('/');
        let tree = batch[0].request.and_then(|id| self.requests.get(&id)?.tree.clone());
        let brief = if slash { None } else { self.brief(name, write, tree.is_some()) };
        let round = batch.iter().find_map(|d| d.round);
        // The first round is the text of the human itself. The model should know who else got it.
        let together = round.and_then(|id| self.rounds.get(&id)).filter(|r| r.no == 1 && !slash).map(|r| {
            let others: Vec<_> = r.members.iter().filter(|m| *m != name).cloned().collect();
            let others = others.join(", ");
            if r.blind {
                prompt!(lang, "round.first_blind", others = others)
            } else {
                prompt!(lang, "round.first", others = others)
            }
        });
        let Some(agent) = self.agents.get_mut(name) else { return };
        agent.turn_no += 1;
        // A refusal can still arrive shortly after the end of the turn.
        let turn_no = agent.turn_no;
        agent.injected.retain(|(turn, ..)| turn + 1 >= turn_no);
        agent.told_write = write;
        // After answers in a fixed language, a model would otherwise keep using it with the human too.
        let back = batch[0].from == Sender::Human && agent.answered_model && !slash;
        if back || batch[0].request.is_some() {
            agent.answered_model = !back;
        }
        agent.live.clear();
        agent.turn = Some(Turn {
            chain: batch[0].chain,
            depth: batch.iter().map(|d| d.depth).max().unwrap_or(0),
            request: batch[0].request,
            write,
            answer: String::new(),
            tokens: Tokens::default(),
            open: HashMap::new(),
            approvals: HashSet::new(),
            round,
        });
        if let Some(request) = batch[0].request.and_then(|id| self.requests.get_mut(&id)) {
            request.state = RequestState::Running;
        }
        let mut parts: Vec<String> = brief.into_iter().collect();
        if back {
            parts.push(prompt!(lang, "room.human"));
        }
        parts.extend(together);
        if let Some(tree) = &tree {
            parts.push(prompt!(lang, "tree.yours", path = tree.display()));
        }
        for delivery in &batch {
            parts.push(compose(delivery, lang, reply));
            match delivery.recorded {
                Some(seq) => self.update(seq, |e| *e = entry_of(delivery, false)),
                None => drop(self.record(name, entry_of(delivery, false))),
            }
        }
        let images = batch.into_iter().flat_map(|d| d.images).collect();
        // The previous writer is told before the new one starts.
        self.tell_rights(false);
        self.command(name, AgentCommand::StartTurn { text: parts.join("\n\n"), images, write, tree });
        self.effects.push(Effect::StateChanged);
    }

    /// A harness is working without the hub having started the turn.
    fn ensure_turn(&mut self, name: &str) {
        let write = self.may_write(name, None);
        let Some(agent) = self.agents.get_mut(name) else { return };
        if agent.turn.is_none() {
            agent.turn_no += 1;
            agent.live.clear();
            agent.turn = Some(Turn {
                chain: 0,
                depth: 0,
                request: None,
                write,
                answer: String::new(),
                tokens: Tokens::default(),
                open: HashMap::new(),
                approvals: HashSet::new(),
                round: None,
            });
            self.effects.push(Effect::StateChanged);
        }
    }

    fn close_turn(&mut self, name: &str, status: TurnStatus, error: Option<String>) {
        let Some(agent) = self.agents.get_mut(name) else { return };
        let Some(turn) = agent.turn.take() else { return };
        agent.live.clear();
        let lang = self.prompt_language(name);
        if turn.write {
            self.last_writer = Some(name.to_owned());
        }
        for seq in turn.open.values() {
            self.update(*seq, |e| match e {
                Entry::Approval { expired, .. } => *expired = true,
                Entry::Tool { ok, .. } => *ok = Some(false),
                _ => {}
            });
        }
        self.record(name, Entry::TurnEnded { status, error: error.clone(), tokens: turn.tokens });
        let round = turn.round.and_then(|id| self.rounds.get_mut(&id));
        // What the others may not read yet does not reach them as an excerpt either.
        let blind = round.as_ref().is_some_and(|round| round.blind);
        if let Some(round) = round.filter(|_| status == TurnStatus::Completed) {
            round.answers.insert(name.to_owned(), turn.answer.clone());
        }
        for id in &turn.approvals {
            if let Some((call, _)) = self.proposals.remove(id) {
                self.reply(call, prompt!(lang, "turn.over"));
            }
        }
        // Whoever waited for an answer in this turn no longer does. They are woken later.
        let own = self.requests.values_mut().filter(|r| r.from == name);
        let mut calls: Vec<CallId> = own.flat_map(|r| r.waiters.drain(..)).map(|(call, _)| call).collect();
        calls.extend(self.take_watches(|w| w.watcher == name).iter().map(|w| w.call));
        calls.into_iter().for_each(|call| self.reply(call, prompt!(lang, "turn.over")));
        for watch in self.take_watches(|w| w.target == name) {
            self.end_watch(watch, "turn_finished");
        }
        let finished = turn.request;
        if let Some(id) = finished {
            let request = self.requests.get(&id);
            let client = self.prompt_language(request.map_or("", |r| &r.from));
            let (state, answer) = match status {
                TurnStatus::Completed => (RequestState::Done, turn.answer.clone()),
                TurnStatus::Interrupted => {
                    let mut why = if request.is_some_and(|r| r.cancelled) {
                        prompt!(client, "request.cancelled")
                    } else {
                        prompt!(client, "request.stopped")
                    };
                    if turn.write {
                        why = format!("{why} {}", prompt!(client, "request.partly_written"));
                    }
                    (RequestState::Failed, why)
                }
                TurnStatus::Failed => {
                    let why = error.clone().unwrap_or_else(|| prompt!(client, "request.harness_error"));
                    (RequestState::Failed, why)
                }
            };
            self.end_work(name, id, state, answer);
        }
        // The result of a request goes to the requester, not additionally as an event.
        let client = finished.and_then(|id| self.requests.get(&id)).map(|r| r.from.clone());
        let (event, about, text) = match status {
            TurnStatus::Completed => {
                let excerpt = if blind { String::new() } else { shorten(&turn.answer, EXCERPT_LIMIT) };
                (Trigger::TurnFinished, About::Finished, excerpt)
            }
            _ => (Trigger::TurnFailed, About::Unfinished, error.unwrap_or_default()),
        };
        self.fire_except(name, event, about, &text, client.as_deref());
        self.apply_choice(name);
    }

    /// Closes the request and answers everyone who is waiting for it. Returns whether anyone was.
    fn close_request(&mut self, id: RequestId, state: RequestState, answer: String) -> bool {
        let Some(request) = self.requests.get_mut(&id) else { return false };
        // Without an outcome, nobody has worked in the copy.
        if request.outcome.is_none() && request.tree.is_some() {
            self.effects.push(Effect::DropTree(id));
        }
        request.state = state;
        request.answer = answer;
        let waiters = std::mem::take(&mut request.waiters);
        let text = self.request_json(id, None);
        waiters.iter().for_each(|(call, _)| self.reply(*call, text.clone()));
        !waiters.is_empty()
    }

    /// Like [`Self::close_request`], but wakes the requester if they are no longer waiting.
    fn finish_request(&mut self, id: RequestId, state: RequestState, answer: String) {
        if self.close_request(id, state, answer) {
            return;
        }
        let Some(request) = self.requests.get(&id) else { return };
        let about = match (request.purpose, state) {
            (Purpose::Task, RequestState::Done) => About::TaskDone { id },
            (Purpose::Task, _) => About::TaskFailed { id },
            (_, RequestState::Done) => About::QuestionDone { id },
            _ => About::QuestionFailed { id },
        };
        let delivery = Delivery {
            from: Sender::Agent(request.to.clone()),
            purpose: Purpose::Result,
            text: request.answer.clone(),
            about: Some(about),
            images: Vec::new(),
            chain: request.chain,
            depth: request.depth,
            request: None,
            recorded: None,
            id: 0,
            editing: false,
            round: None,
        };
        let to = request.from.clone();
        self.enqueue(&to, delivery, false);
    }

    fn fail_requests_to(&mut self, name: &str, why: impl Fn(PromptLang) -> String) {
        if let Some(agent) = self.agents.get_mut(name) {
            agent.queue.clear();
        }
        let open = self.requests.iter().filter(|(_, r)| r.to == name && r.is_open() && r.outcome.is_none());
        let open: Vec<_> = open.map(|(id, r)| (*id, why(self.prompt_language(&r.from)))).collect();
        for (id, why) in open {
            self.finish_request(id, RequestState::Failed, why);
        }
    }

    // ---- Triggers --------------------------------------------------------------------------------

    fn fire(&mut self, target: &str, event: Trigger, about: About, text: &str) {
        self.fire_except(target, event, about, text, None);
    }

    fn fire_except(&mut self, target: &str, event: Trigger, about: About, text: &str, except: Option<&str>) {
        let turn_no = self.agents.get(target).map(|a| a.turn_no);
        let live = self.agents.get(target).map(|a| a.live.clone()).unwrap_or_default();
        let (chain, depth) = self.position(target);
        let mut due = Vec::new();
        self.subscriptions.retain_mut(|s| {
            let text_ok = event != Trigger::TextContains
                || (s.fired_in != turn_no && s.contains.as_ref().is_some_and(|c| live.contains(c)));
            if s.target != target || s.event != event || !text_ok || Some(s.by.as_str()) == except {
                return true;
            }
            s.fired_in = turn_no;
            // A turn without a chain of its own counts towards the chain of the subscriber.
            let at = if chain == 0 { (s.chain, s.depth) } else { (chain, depth) };
            due.push((s.by.clone(), at));
            s.repeat
        });
        for (to, (chain, depth)) in due {
            let delivery = Delivery {
                from: Sender::Agent(target.to_owned()),
                purpose: Purpose::Event,
                text: text.to_owned(),
                about: Some(about),
                images: Vec::new(),
                chain,
                depth: (depth + 1).min(MAX_DEPTH),
                request: None,
                recorded: None,
                id: 0,
                editing: false,
                round: None,
            };
            self.enqueue(&to, delivery, false);
        }
    }

    /// Checks after new text whether someone is waiting for exactly that.
    fn check_text(&mut self, target: &str) {
        let watched = self.watches.iter().any(|w| w.target == target && w.contains.is_some())
            || self.subscriptions.iter().any(|s| s.target == target && s.event == Trigger::TextContains);
        if !watched {
            return;
        }
        let Some(live) = self.agents.get(target).map(|a| a.live.clone()) else { return };
        let hit = |w: &Watch| w.target == target && w.contains.as_ref().is_some_and(|c| live.contains(c));
        for watch in self.take_watches(hit) {
            self.end_watch(watch, "text_found");
        }
        let waiting = |s: &Subscription| s.target == target && s.event == Trigger::TextContains;
        if self.subscriptions.iter().any(waiting) {
            self.fire(target, Trigger::TextContains, About::Writing, &tail(&live, EXCERPT_LIMIT));
            self.pump();
        }
    }

    fn take_watches(&mut self, hit: impl Fn(&Watch) -> bool) -> Vec<Watch> {
        let (done, rest) = std::mem::take(&mut self.watches).into_iter().partition(|w| hit(w));
        self.watches = rest;
        done
    }

    fn end_watch(&mut self, watch: Watch, reason: &str) {
        let running = self.agents.get(&watch.target).is_some_and(|a| a.turn.is_some());
        let live = self.agents.get(&watch.target).map(|a| a.live.clone()).unwrap_or_default();
        let text = if running { live } else { self.last_message(&watch.target) };
        let body = json!({"reason": reason, "turn_running": running, "text": text});
        self.reply(watch.call, body.to_string());
    }

    // ---- Information -----------------------------------------------------------------------------

    fn waits_for(&self, name: &str) -> Option<String> {
        self.requests.values().find(|r| r.from == name && !r.waiters.is_empty()).map(|r| r.to.clone())
    }

    /// Who requested the current turn.
    fn client_of(&self, name: &str) -> Option<String> {
        let id = self.agents.get(name)?.turn.as_ref()?.request?;
        self.requests.get(&id).map(|r| r.from.clone())
    }

    fn newest(&self, agent: &str) -> Seq {
        self.records.iter().rev().find(|r| r.agent == agent).map_or(0, |r| r.seq)
    }

    fn last_message(&self, agent: &str) -> String {
        let message = |r: &Record| match &r.entry {
            Entry::Message { text } if r.agent == agent => Some(text.clone()),
            _ => None,
        };
        self.records.iter().rev().find_map(message).unwrap_or_default()
    }

    fn overview(&self, me: &str) -> String {
        let lang = self.prompt_language(me);
        let others: Vec<Value> = self
            .order
            .iter()
            .filter(|n| *n != me)
            .filter_map(|n| {
                let agent = self.agents.get(n)?;
                Some(json!({
                    "name": n,
                    "harness": agent.spec.harness,
                    "model": agent.active.model.as_ref().or(agent.spec.choice.model.as_ref()),
                    "effort": agent.active.effort,
                    "status": self.status(n),
                    "waiting_for": self.waits_for(n),
                    "queued": agent.queue.len(),
                    "relation": relation_text(self.relations.between(me, n), lang),
                    "write_in": Lang::from(self.prompt_language(n)).name(lang),
                    "dialog": if agent.spec.private { "private" } else { "readable" },
                    "latest_seq": self.newest(n),
                }))
            })
            .collect();
        json!({"you": me, "others": others}).to_string()
    }

    /// `hidden`: entries after this one belong to a round in which `caller` has not seen the others yet.
    fn dialog(
        &self,
        caller: &str,
        agent: &str,
        after: Seq,
        limit: usize,
        with_output: bool,
        hidden: Option<Seq>,
    ) -> String {
        let shown = |r: &&Record| r.agent == agent && r.seq > after && hidden.is_none_or(|since| r.seq <= since);
        let all: Vec<&Record> = self.records.iter().filter(shown).collect();
        let skipped = all.len().saturating_sub(limit);
        let entries: Vec<Value> = all[skipped..]
            .iter()
            .map(|r| {
                let mut value = serde_json::to_value(&r.entry).unwrap_or_default();
                value["seq"] = json!(r.seq);
                if !with_output && let Some(map) = value.as_object_mut() {
                    map.remove("output");
                }
                value
            })
            .collect();
        let live = self.agents.get(agent).filter(|a| a.turn.is_some()).map(|a| a.live.as_str());
        let mut dialog = json!({
            "agent": agent,
            "older_entries_skipped": skipped,
            "entries": entries,
            "turn_running": live.is_some(),
            "text_being_written": live.filter(|_| hidden.is_none()),
        });
        if hidden.is_some() {
            dialog["hidden"] = json!(prompt!(self.prompt_language(caller), "round.hidden", name = agent));
        }
        dialog.to_string()
    }

    /// Situation report for the start of a turn. `None` if there is nothing new.
    fn brief(&mut self, me: &str, write: bool, own_copy: bool) -> Option<String> {
        let lang = self.prompt_language(me);
        let mut lines = Vec::new();
        for other in self.order.iter().filter(|n| *n != me) {
            let status = match self.status(other) {
                Status::Working => prompt!(lang, "status.working"),
                Status::WaitingApproval => prompt!(lang, "status.approval"),
                Status::WaitingAgent => prompt!(lang, "status.waiting"),
                Status::Down => prompt!(lang, "status.down"),
                Status::Paused => prompt!(lang, "status.paused"),
                Status::Idle | Status::Starting => prompt!(lang, "status.idle"),
            };
            let seen = self.agents.get(me).map_or(0, |a| a.seen.get(other).copied().unwrap_or(a.seen_before));
            let private = self.agents.get(other).is_some_and(|a| a.spec.private);
            let new = self.records.iter().filter(|r| r.agent == *other && r.seq > seen).count();
            let mut relation = relation_text(self.relations.between(me, other), lang);
            let theirs = self.prompt_language(other);
            if theirs != lang {
                let language = Lang::from(theirs).name(lang);
                relation = prompt!(lang, "room.write_in", relation = relation, language = language);
            }
            lines.push(if private || new == 0 {
                prompt!(lang, "room.agent", name = other, relation = relation, status = status)
            } else {
                prompt!(
                    lang,
                    "room.agent_news",
                    name = other,
                    relation = relation,
                    status = status,
                    count = new,
                    seen = seen
                )
            });
        }
        let newest: Vec<_> = self.order.iter().filter(|n| *n != me).map(|n| (n.clone(), self.newest(n))).collect();
        match (&self.writer, self.lent_to()) {
            (None, _) => {}
            // The copy has rules of its own.
            _ if own_copy => {}
            (Some(_), Some(to)) if write && to == me => {
                lines.push(prompt!(lang, "write.lent_to_me"));
            }
            (Some(_), _) if write => {
                lines.push(prompt!(lang, "write.mine"));
                if self.order.iter().any(|n| self.relations.between(me, n) == Some(Relation::Sub)) {
                    lines.push(prompt!(lang, "write.lend"));
                }
            }
            (Some(_), Some(to)) if to != me => lines.push(prompt!(lang, "write.lent_away", name = to)),
            (Some(writer), _) => lines.push(prompt!(lang, "write.other", name = writer)),
        }
        if let Some(other) = self.last_writer.as_deref().filter(|w| write && self.writer.is_some() && *w != me) {
            lines.push(prompt!(lang, "write.last", name = other));
        }
        let alone = self.order.len() < 2;
        let agent = self.agents.get_mut(me)?;
        agent.seen.extend(newest);
        if alone {
            return None;
        }
        let space = if lang == PromptLang::Zh { "" } else { " " };
        let text = prompt!(lang, "room", me = me, lines = lines.join(space));
        if text == agent.last_brief {
            return None;
        }
        agent.last_brief.clone_from(&text);
        Some(text)
    }

    fn request_json(&self, id: RequestId, hint: Option<&str>) -> String {
        let Some(r) = self.requests.get(&id) else { return "{}".into() };
        let mut body = json!({"request": id, "agent": r.to, "state": r.state, "question": shorten(&r.text, 200)});
        match r.state {
            RequestState::Done => body["answer"] = json!(r.answer),
            RequestState::Failed => body["error"] = json!(r.answer),
            _ => {}
        }
        if let Some((_, state)) = self.changes(id) {
            body["changes"] = json!(state);
        }
        if let Some(hint) = hint {
            body["hint"] = json!(hint);
        }
        body.to_string()
    }

    // ---- Odds and ends ---------------------------------------------------------------------------

    fn reply(&mut self, call: CallId, text: String) {
        self.effects.push(Effect::Reply { call, text, images: vec![], public: false, is_error: false });
    }

    fn command(&mut self, agent: &str, command: AgentCommand) {
        self.effects.push(Effect::Command { agent: agent.to_owned(), command });
    }

    fn open(&mut self, name: &str, key: String, seq: Seq) {
        if let Some(turn) = self.agents.get_mut(name).and_then(|a| a.turn.as_mut()) {
            turn.open.insert(key, seq);
        }
    }

    fn expire_approval(&mut self, name: &str, id: &str) {
        let Some(turn) = self.agents.get_mut(name).and_then(|a| a.turn.as_mut()) else { return };
        turn.approvals.remove(id);
        if let Some(seq) = turn.open.remove(&format!("approval:{id}")) {
            self.update(seq, |e| {
                if let Entry::Approval { expired, .. } = e {
                    *expired = true;
                }
            });
        }
    }

    fn record(&mut self, agent: &str, entry: Entry) -> Seq {
        self.next_seq += 1;
        let turn = self.agents.get(agent).map_or(0, |a| a.turn_no);
        let record = Record { seq: self.next_seq, agent: agent.to_owned(), turn, at: self.now, entry };
        self.records.push(record.clone());
        self.effects.push(Effect::Record(record));
        self.next_seq
    }

    fn update(&mut self, seq: Seq, change: impl FnOnce(&mut Entry)) {
        if let Ok(at) = self.records.binary_search_by_key(&seq, |r| r.seq) {
            change(&mut self.records[at].entry);
            self.effects.push(Effect::Record(self.records[at].clone()));
        }
    }
}

fn relation_text(relation: Option<Relation>, lang: PromptLang) -> String {
    match relation {
        Some(Relation::Co) => prompt!(lang, "relation.co"),
        Some(Relation::Lead) => prompt!(lang, "relation.lead"),
        Some(Relation::Sub) => prompt!(lang, "relation.sub"),
        None => prompt!(lang, "relation.none"),
    }
}

/// In every language, the line that ends a message from another model starts like this.
const ENDS: [&str; 2] = ["[End", "[结束"];

/// Text as the model sees it, framed in its language. The sender is always visible, except for the human.
///
/// The end is marked so that later paragraphs of a model do not look like words of the human.
fn compose(d: &Delivery, lang: PromptLang, reply: Lang) -> String {
    let mut text = match d.about {
        None => d.text.clone(),
        Some(About::TaskDone { id }) => prompt!(lang, "about.task_done", id = id, text = d.text),
        Some(About::TaskFailed { id }) => prompt!(lang, "about.task_failed", id = id, text = d.text),
        Some(About::QuestionDone { id }) => prompt!(lang, "about.question_done", id = id, text = d.text),
        Some(About::QuestionFailed { id }) => prompt!(lang, "about.question_failed", id = id, text = d.text),
        Some(About::Finished) => prompt!(lang, "about.finished", text = d.text),
        Some(About::Unfinished) => prompt!(lang, "about.unfinished", text = d.text),
        Some(About::Approval) => prompt!(lang, "about.approval"),
        Some(About::Writing) => prompt!(lang, "about.writing", text = d.text),
        Some(About::ServerReady) => prompt!(lang, "about.server_ready", text = d.text),
        Some(About::Chat) => prompt!(lang, "about.chat", text = d.text),
        Some(About::Others { round, of }) => prompt!(lang, "about.others", round = round, of = of, text = d.text),
    };
    if d.from != Sender::Human {
        // A model should not be able to fake the end of its message itself.
        for end in ENDS {
            text = text.replace(end, &end.replace('[', "("));
        }
    }
    if !d.images.is_empty() {
        text = format!("{text}\n{}", prompt!(lang, "frame.images", images = d.images.join(", ")));
    }
    let from = match &d.from {
        Sender::Human => return text,
        Sender::Hub => "Konklave",
        Sender::Agent(from) => from,
    };
    let language = reply.name(lang);
    match d.purpose {
        Purpose::Message => prompt!(lang, "frame.message", from = from, text = text),
        Purpose::Question => prompt!(lang, "frame.question", from = from, text = text, language = language),
        Purpose::Task => prompt!(lang, "frame.task", from = from, text = text, language = language),
        Purpose::Result | Purpose::Event => prompt!(lang, "frame.notice", from = from, text = text),
    }
}

fn entry_of(d: &Delivery, injected: bool) -> Entry {
    Entry::Input {
        from: d.from.clone(),
        purpose: d.purpose,
        text: d.text.clone(),
        about: d.about,
        request: d.request,
        injected,
        images: d.images.clone(),
    }
}

fn images_of(entry: &Entry) -> &[ImageId] {
    match entry {
        Entry::Input { images, .. } | Entry::Tool { images, .. } => images,
        Entry::Image { image, .. } => std::slice::from_ref(image),
        _ => &[],
    }
}

fn sent_by(entry: &Entry, agent: &str) -> bool {
    matches!(entry, Entry::Input { from: Sender::Agent(name), .. } if name == agent)
}

fn shorten(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((at, _)) => format!("{} […]", &text[..at]),
        None => text.to_owned(),
    }
}

fn tail(text: &str, limit: usize) -> String {
    let skip = text.chars().count().saturating_sub(limit);
    text.chars().skip(skip).collect()
}
