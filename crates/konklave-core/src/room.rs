//! The room as a state machine: inputs in, effects out.
//!
//! Every decision that can go wrong is made here: who may address whom, when an agent is woken, when a chain
//! stops. The core carries out nothing itself and reads no clock.

mod advising;
mod changes;
mod clearing;
mod deciding;
mod history;
mod pending;
mod posting;
mod quota;
mod resources;
mod resting;
mod timers;
mod updates;
mod waiting;

use self::advising::HELPER;
use crate::model::*;
use crate::relations::{EVERYONE, Relation, Relations};
use crate::roles::{RoleView, Roles};
use crate::text::{Lang, PromptLang, ui_language};
use crate::time::format_instant;
use crate::tools::{LAST_IMAGE, Report, ToolCall, Trigger};
use crate::{human, prompt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;

pub use self::advising::{Advisor, MAX_HELPERS};
pub use history::Excerpt;
pub use pending::Pending;
pub use posting::{MailView, Posting};
pub use quota::Exhausted;
pub use resources::ClaimView;
pub use resting::RequestView;
pub use timers::TimerView;
pub use waiting::WaitingView;

/// This deep may an impulse be passed on from model to model, until the settings of the human reach the room.
pub const MAX_DEPTH: u32 = 8;
/// This many turns may models trigger per input of the human, until their settings reach the room.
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
    /// An agent that the room has added itself. Its program has to start.
    Launch(String),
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
    /// What it should focus on, see [`Roles`]. `None`: everything, including roles that are added later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<String>>,
    /// How its messages reach other models. `None`: as in the whole room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posting: Option<Posting>,
    /// Deviates from that for single recipients.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub posting_to: BTreeMap<String, Posting>,
    /// Who takes questions and tasks for it that have not started, while its quota is used up: the first who can. Only
    /// the human sets this.
    #[serde(default, deserialize_with = "one_or_many", skip_serializing_if = "Vec::is_empty")]
    pub fallback: Vec<String>,
    /// It leads as an adviser and starts helpers for its tasks, which run with this. See [`advising`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisor: Option<Advisor>,
    /// It is such a helper of this agent. It gets one task and leaves the room after that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helps: Option<String>,
    /// Slot in the color palette, below [`COLORS`]. Stays the same even when other agents leave. `None`: the room
    /// chooses one when the agent is added.
    #[serde(default)]
    pub color: Option<usize>,
}

/// Until 0.1.6, only one could stand in, stored as a single name.
fn one_or_many<'de, D: serde::Deserializer<'de>>(stored: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Many(Vec<String>),
        One(Option<String>),
    }
    Ok(match Stored::deserialize(stored)? {
        Stored::Many(names) => names,
        Stored::One(name) => name.into_iter().collect(),
    })
}

/// So many colors the window has for the agents.
pub const COLORS: usize = 12;

/// What an agent runs with: the program, its provider and the model there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Program {
    pub harness: String,
    pub provider: Option<Provider>,
    #[serde(flatten)]
    pub choice: Choice,
    /// The new program gets the dialog so far to read.
    pub handover: bool,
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
            roles: None,
            posting: None,
            posting_to: BTreeMap::new(),
            fallback: Vec::new(),
            advisor: None,
            helps: None,
            color: None,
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
    /// The program that it changes to after the current turn.
    pub next_program: Option<Program>,
    pub status: Status,
    /// Running text that is not in the history yet.
    pub live: String,
    pub queued: usize,
    /// What of that comes from the human and can still be changed.
    pub waiting: Vec<WaitingView>,
    /// Messages of other models among them.
    pub mail: Vec<MailView>,
    pub waiting_for: Option<String>,
    pub context_percent: Option<u8>,
    /// The session of the harness already holds a conversation that can be compacted.
    pub has_session: bool,
    pub limits: Vec<Limit>,
    /// Its quota is used up, with what is known about it. Then it is paused, too.
    pub quota: Option<Exhausted>,
    /// It goes on by itself once the quota is available again.
    pub quota_auto: bool,
    /// The human has stopped it. Nothing continues it but the human.
    pub stopped: bool,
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
    /// Only matters for messages between models.
    #[serde(default)]
    posting: Posting,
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
    /// Belongs to a conversation that the human has cleared, see [`clearing`].
    #[serde(skip)]
    void: bool,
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
    /// Waits for the end of the turn, then for the restart.
    next_program: Option<Program>,
    context_percent: Option<u8>,
    has_session: bool,
    /// Roles its session was last told about, as text. `None`: not known, or no longer part of the conversation.
    told_roles: Option<String>,
    limits: Vec<Limit>,
    /// Everything it has used in this room.
    tokens: Tokens,
    /// Used by helpers that are gone, and not in the history yet.
    helper_tokens: Tokens,
    /// Id that can only be continued after the first turn.
    new_session: Option<String>,
    /// Injected messages the harness can still refuse: turn, text as sent to the harness, and message.
    injected: Vec<(u64, String, Delivery)>,
    ready: bool,
    error: Option<String>,
    down: bool,
    paused: bool,
    /// The human has stopped it, as opposed to a pause for a used-up quota.
    stopped: bool,
    quota: Option<Exhausted>,
    /// When its program was last asked whether the quota is available again.
    quota_asked: Millis,
    /// Is about to restart and gets nothing delivered until then.
    reloading: bool,
    /// Its program is exiting. Until it is gone, its turn including the write permission counts as open.
    closing: bool,
    /// Does not come back afterwards.
    leaving: bool,
    /// Its harness takes messages during a turn.
    steerable: bool,
    queue: VecDeque<Delivery>,
    turn: Option<Turn>,
    turn_no: u64,
    /// Write permission the harness was last told about.
    told_write: bool,
    /// The last answer went to a model, in the language set for that.
    answered_model: bool,
    live: String,
    /// Up to here, the running text is in the history as finished messages.
    written: usize,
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
    /// A turn on it has ended without finishing it. See [`resting`].
    Paused,
    Done,
    Failed,
}

impl RequestState {
    fn name(self) -> &'static str {
        match self {
            RequestState::Queued => "queued",
            RequestState::Running => "running",
            RequestState::Paused => "paused",
            RequestState::Done => "done",
            RequestState::Failed => "failed",
        }
    }
}

/// What one model wants from another.
struct Order {
    purpose: Purpose,
    text: String,
    images: Vec<ImageId>,
    write: bool,
    /// The client has lent the write permission, whether the recipient needs that or not.
    lent: bool,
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
    /// The client has lent it, even if the recipient may write anyway. Counts when the request changes places.
    #[serde(default)]
    lent: bool,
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
    /// What the worker has reported in between, the newest last.
    #[serde(default)]
    updates: Vec<updates::Update>,
    /// Somebody wants it to rest. Nothing of it is delivered, and a running turn is asked to stop at a safe point.
    #[serde(default)]
    held: Option<resting::Hold>,
    /// The turn on it ended without finishing it, with this as its last words. The next turn goes on from there.
    #[serde(default)]
    checkpoint: Option<String>,
    /// It was meant for this agent, whose quota was used up. If it is available again before the work starts, it
    /// goes back there.
    #[serde(default)]
    moved_from: Option<String>,
    /// It rests because the quota of its worker ran out in the middle of it, and goes on when that works again.
    #[serde(default)]
    starved: bool,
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
        matches!(self.state, RequestState::Queued | RequestState::Running | RequestState::Paused)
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
    /// Wake-ups per input of the human. `None`: without limit.
    max_wakes: Option<u32>,
    /// How deep a chain may get. `None`: without limit.
    max_depth: Option<u32>,
    /// What applies to all agents without a setting of their own.
    prompt_language: PromptLang,
    reply_language: Lang,
    posting: Posting,
    roles: Roles,
    /// Who may write in the project. `None`: everyone, according to their own access level.
    writer: Option<String>,
    /// Who last had a turn with write permission.
    last_writer: Option<String>,
    rounds: BTreeMap<u64, Round>,
    next_round: u64,
    next_delivery: u64,
    /// Who holds which resource of the machine, and who waits for one.
    claims: Vec<resources::Claim>,
    next_claim: u64,
    /// Wake-ups that models have asked for.
    timers: Vec<timers::Timer>,
    next_timer: u64,
    /// The model that decides in place of the human. `None`: the human.
    decider: Option<String>,
    decisions: Vec<deciding::Decision>,
    next_decision: u64,
    /// Agents go on by themselves once a used-up quota is available again.
    quota_resume: bool,
    now: Millis,
    effects: Vec<Effect>,
}

impl Room {
    /// Restores a room from stored entries.
    pub fn restore(relations: Relations, records: Vec<Record>) -> Self {
        let next_seq = records.last().map_or(0, |r| r.seq);
        let (max_wakes, max_depth) = (Some(MAX_WAKES), Some(MAX_DEPTH));
        Room { next_seq, relations, records, max_wakes, max_depth, ..Default::default() }
    }

    /// Returns and clears the accumulated effects.
    pub fn take_effects(&mut self) -> Vec<Effect> {
        // Revoke first, then grant.
        self.tell_rights(false);
        self.tell_rights(true);
        // Running text comes far more often and changes nothing about this.
        if self.effects.contains(&Effect::StateChanged) {
            self.leave_changes();
        }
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
                next_program: agent.next_program.clone(),
                status: self.status(name),
                live: agent.live[agent.written..].to_owned(),
                queued: agent.queue.len(),
                waiting: agent.waiting(),
                mail: agent.mail(),
                waiting_for: self.waits_for(name),
                context_percent: agent.context_percent,
                has_session: agent.has_session,
                limits: agent.limits.clone(),
                quota: agent.quota.clone(),
                quota_auto: self.goes_on_alone(agent),
                stopped: agent.stopped,
                tokens: agent.tokens,
                error: agent.error.clone(),
                may_write: match &agent.turn {
                    Some(turn) => turn.write,
                    None => self.lent_to() == Some(name) || self.may_write(name, None),
                },
                relations: self.order.iter().filter_map(|o| Some((o.clone(), self.relation(name, o)?))).collect(),
            })
        };
        self.order.iter().filter_map(view).collect()
    }

    fn status(&self, name: &str) -> Status {
        let Some(agent) = self.agents.get(name) else { return Status::Down };
        if agent.down {
            Status::Down
        } else if let Some(turn) = agent.turn.as_ref().filter(|turn| !turn.void) {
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
        spec.color = Some(spec.color.map_or_else(|| self.next_color(), |color| color % COLORS));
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
                next_program: None,
                context_percent: None,
                has_session: false,
                told_roles: None,
                limits: Vec::new(),
                tokens,
                helper_tokens: Tokens::default(),
                new_session: None,
                injected: Vec::new(),
                ready: false,
                error: None,
                down: false,
                paused: false,
                stopped: false,
                quota: None,
                quota_asked: 0,
                reloading: false,
                closing: false,
                leaving: false,
                steerable: true,
                queue: VecDeque::new(),
                turn: None,
                turn_no,
                told_write: false,
                answered_model: false,
                live: String::new(),
                written: 0,
                seen: HashMap::new(),
                seen_before,
                last_brief: String::new(),
            },
        );
        self.effects.push(Effect::StateChanged);
        Ok(())
    }

    /// The color for the next agent: the one that the fewest have, and among those the first one.
    pub fn next_color(&self) -> usize {
        let columns = || self.agents.values().filter(|a| a.spec.helps.is_none());
        let users = |color: &usize| columns().filter(|a| a.spec.color == Some(*color)).count();
        (0..COLORS).min_by_key(users).unwrap_or_default()
    }

    /// Several agents may have the same color, if the human wants that.
    pub fn set_color(&mut self, name: &str, color: usize) -> Result<(), String> {
        let agent = self.agents.get_mut(name).ok_or_else(|| human!("agent.unknown", name = name))?;
        if color >= COLORS {
            return Err(human!("color.unknown"));
        }
        agent.spec.color = Some(color);
        self.effects.push(Effect::StateChanged);
        Ok(())
    }

    /// Puts an agent before another one, without `before` at the end. Only the order of the columns, of the situation
    /// report and of the overview changes, never who may write or who works for whom.
    pub fn move_agent(&mut self, name: &str, before: Option<&str>) -> Result<(), String> {
        for known in std::iter::once(name).chain(before) {
            if !self.agents.contains_key(known) {
                return Err(human!("agent.unknown", name = known));
            }
        }
        let old = self.order.clone();
        if before != Some(name) {
            self.order.retain(|n| n != name);
            let at = before.and_then(|b| self.order.iter().position(|n| n == b)).unwrap_or(self.order.len());
            self.order.insert(at, name.to_owned());
        }
        if self.order != old {
            self.effects.push(Effect::StateChanged);
        }
        Ok(())
    }

    pub fn remove_agent(&mut self, now: Millis, name: &str) {
        self.now = now;
        if !self.agents.contains_key(name) {
            return;
        }
        self.command(name, AgentCommand::Shutdown);
        self.close_turn(name, TurnStatus::Interrupted, Some(human!("turn.removed")));
        let lead = self.agents.get(name).and_then(|a| a.spec.helps.clone());
        self.asker_gone(name, lead.as_deref());
        self.fail_requests_to(name, |lang| prompt!(lang, "request.removed", name = name));
        if let Some(helper) = self.agents.remove(name) {
            self.helper_gone(helper);
        }
        self.decider.take_if(|decider| decider == name);
        self.decider_gone(name);
        self.order.retain(|n| n != name);
        self.relations.remove(name);
        for other in self.agents.values_mut() {
            other.spec.posting_to.remove(name);
            other.spec.fallback.retain(|fallback| fallback != name);
        }
        for request in self.requests.values_mut() {
            // Somebody who takes the name later has nothing to do with it.
            request.moved_from.take_if(|meant| meant == name);
        }
        self.subscriptions.retain(|s| s.by != name && s.target != name);
        self.drop_timers_of(name);
        self.drop_claims_of(name);
        if self.writer.as_deref() == Some(name) {
            // Not to everyone: the permission should never widen unnoticed.
            let next = self.specs().into_iter().find(|s| s.access != Access::Read && s.helps.is_none());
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

    /// What the human has written or changed.
    pub fn set_roles(&mut self, roles: Roles) {
        self.with_roles(|room| room.roles = roles);
    }

    /// Chooses the roles of an agent. `None`: all of them.
    pub fn choose_roles(&mut self, name: &str, roles: Option<Vec<String>>) -> Result<(), String> {
        if !self.agents.contains_key(name) {
            return Err(human!("agent.unknown", name = name));
        }
        self.with_roles(|room| {
            if let Some(agent) = room.agents.get_mut(name) {
                agent.spec.roles = roles;
            }
        });
        Ok(())
    }

    /// A harness reads its role text only at startup, so whoever is concerned starts again after its turn.
    fn with_roles(&mut self, change: impl FnOnce(&mut Self)) {
        let before: Vec<_> = self.order.iter().map(|name| (name.clone(), self.role_prompt(name))).collect();
        change(self);
        for (name, text) in before {
            if self.role_prompt(&name) != text {
                self.reload(&name);
            }
        }
        self.effects.push(Effect::StateChanged);
    }

    pub fn role_views(&self) -> Vec<RoleView> {
        self.roles.views(ui_language())
    }

    /// Roles of an agent, as it should read them at startup.
    pub fn role_prompt(&self, name: &str) -> Option<String> {
        let (agent, lang) = (self.agents.get(name)?, self.prompt_language(name));
        let roles = self.roles.prompt(agent.spec.roles.as_deref(), lang);
        let place = match (&agent.spec.helps, &agent.spec.advisor) {
            (Some(lead), _) => Some(prompt!(lang, "advisor.helper", lead = lead)),
            (None, Some(advisor)) => Some(prompt!(lang, "advisor.lead", count = advisor.count)),
            (None, None) => None,
        };
        let decides = (self.decider() == Some(name)).then(|| prompt!(lang, "decider.you"));
        let parts: Vec<_> = roles.into_iter().chain(place).chain(decides).collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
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
            posting: Posting::default(),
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

    /// Changes what the agent runs with. It finishes its turn first, restarts, and then follows
    /// [`switched`](Self::switched). With the program that it has already, only the model changes, and an earlier wish
    /// for another program is dropped.
    pub fn change_program(&mut self, now: Millis, name: &str, program: Program) -> Result<(), String> {
        let agent = self.agents.get_mut(name).ok_or_else(|| human!("agent.unknown", name = name))?;
        if (&agent.spec.harness, &agent.spec.provider) == (&program.harness, &program.provider) {
            agent.next_program = None;
            return self.choose(now, name, program.choice);
        }
        agent.next_program = Some(program);
        self.reload(name);
        Ok(())
    }

    /// The old program of the agent is gone, so a wish for another one applies now. `label`: how the human knows a
    /// program. Name, history, roles, relations and rights stay. The conversation is unknown to the new program.
    pub fn switched(&mut self, now: Millis, name: &str, label: impl Fn(&Program) -> String) -> Option<Program> {
        self.now = now;
        let agent = self.agents.get_mut(name)?;
        let program = agent.next_program.take()?;
        (agent.spec.harness, agent.spec.provider) = (program.harness.clone(), program.provider.clone());
        agent.spec.choice = program.choice.clone();
        (agent.accepted, agent.accepted_before) = (Choice::default(), Choice::default());
        agent.limits.clear();
        // The used-up quota was that of the old provider. A stop of the human still holds.
        if agent.stopped {
            agent.quota = None;
        } else if agent.quota.is_some() {
            agent.unpause();
        }
        self.forget_session(name);
        let text = human!("program.switched", name = name, program = label(&program));
        self.record(name, Entry::Note { text });
        self.effects.push(Effect::StateChanged);
        Some(program)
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

    /// A new agent exchanges with all others as equals, until the human decides otherwise. Who gives tasks to everyone
    /// or takes them from everyone also does so with the new one.
    pub fn introduce(&mut self, name: &str) -> Result<(), String> {
        self.set_relations(name, &[EVERYONE.to_owned()], &[])
    }

    pub fn set_relations(&mut self, agent: &str, co: &[String], leads: &[String]) -> Result<(), String> {
        let all: Vec<_> = self.order.iter().filter(|n| !self.is_helper(n)).cloned().collect();
        self.relations.set(agent, co, leads, &all)?;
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
        // The human has decided anew. Waiting tasks run without a borrowed permission. One that has worked already
        // and rests keeps its wish: when it is continued, that is checked against what applies then.
        self.requests
            .values_mut()
            .filter(|r| r.state == RequestState::Queued)
            .for_each(|r| (r.write, r.lent) = (false, false));
        self.effects.push(Effect::StateChanged);
        Ok(())
    }

    /// Sets the stored write permission unchecked. If the named agent may not write, nobody writes.
    pub fn restore_writer(&mut self, writer: Option<String>) {
        self.writer = writer;
    }

    /// The harness continues a session from before.
    pub fn continues(&mut self, name: &str) {
        if let Some(agent) = self.agents.get_mut(name) {
            agent.has_session = true;
        }
    }

    /// The session of the harness starts from scratch.
    pub fn forgotten(&mut self, now: Millis, name: &str) {
        self.now = now;
        if self.agents.contains_key(name) {
            self.asker_gone(name, None);
            self.forget_session(name);
            let text = human!("session.fresh", name = name);
            self.record(name, Entry::Note { text });
        }
    }

    fn forget_session(&mut self, name: &str) {
        if let Some(agent) = self.agents.get_mut(name) {
            agent.seen.clear();
            agent.seen_before = 0;
            agent.has_session = false;
            agent.told_roles = None;
        }
    }

    /// To whom the write permission is lent for a task, even if that task is still waiting. A task that rests
    /// lends nothing: until it goes on, the permission is back where it came from.
    pub fn lent_to(&self) -> Option<&str> {
        self.requests.values().find(|r| r.write && r.is_open() && !r.rests()).map(|r| r.to.as_str())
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
                posting: Posting::default(),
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

    /// Empties the dialog of an agent that stays. Its harness has to start a new session. What others still want from it
    /// stays, see [`clear_room`](Self::clear_room).
    pub fn clear(&mut self, now: Millis, name: &str) {
        if self.agents.contains_key(name) {
            self.records.retain(|r| r.agent != name);
            self.forgotten(now, name);
            self.effects.push(Effect::StateChanged);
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
            agent.unpause();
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
            posting: Posting::default(),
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
                    posting: Posting::default(),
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
        self.close_approval(name, id, allow, None)?;
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(())
    }

    /// `decided`: the model that answers in place of the human, and its reason.
    fn close_approval(
        &mut self,
        name: &str,
        id: &str,
        allow: bool,
        decided: Option<(&str, &str)>,
    ) -> Result<(), String> {
        let open = self
            .agents
            .get_mut(name)
            .and_then(|a| a.turn.as_mut())
            .and_then(|t| t.approvals.remove(id).then(|| t.open.remove(&format!("approval:{id}"))).flatten());
        let seq = open.ok_or_else(|| human!("approval.closed"))?;
        self.update(seq, |e| {
            if let Entry::Approval { allowed, decided_by, .. } = e {
                *allowed = Some(allow);
                *decided_by = decided.map(|(name, why)| (name.to_owned(), why.to_owned()));
            }
        });
        self.approval_over(name, id);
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
        Ok(())
    }

    /// Stops an agent. Waiting messages stay queued until the human continues.
    pub fn stop_agent(&mut self, now: Millis, name: &str) {
        self.now = now;
        // Whoever stops an adviser means what it has set going as well.
        for name in self.helpers(name).iter().map(String::as_str).chain([name]) {
            if let Some(agent) = self.agents.get_mut(name) {
                (agent.paused, agent.stopped) = (true, true);
                if agent.turn.is_some() {
                    self.command(name, AgentCommand::Interrupt);
                }
                self.effects.push(Effect::StateChanged);
            }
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

    /// Sets how often the models may wake each other per input of the human. `None`: without limit. Chains that a
    /// lower limit has stopped go on.
    pub fn set_max_wakes(&mut self, now: Millis, limit: Option<u32>) {
        self.now = now;
        self.max_wakes = limit;
        for chain in self.chains.values_mut() {
            chain.halted &= limit.is_some_and(|limit| chain.wakes >= limit);
        }
        self.effects.push(Effect::StateChanged);
        self.pump();
    }

    /// Sets how deep models may pass on an impulse of the human. `None`: without limit. Chains that a lower limit has
    /// held up get through with their next call.
    pub fn set_max_depth(&mut self, limit: Option<u32>) {
        self.max_depth = limit;
    }

    /// Whether nothing new may start from this level.
    fn deepest(&self, depth: u32) -> bool {
        self.max_depth.is_some_and(|max| depth >= max)
    }

    /// Continues after "stop" and gives exhausted chains a new budget.
    pub fn resume(&mut self, now: Millis, name: Option<&str>) {
        self.now = now;
        if let Some(name) = name.filter(|n| self.agents.contains_key(*n)) {
            for name in self.helpers(name).iter().map(String::as_str).chain([name]) {
                self.agents.get_mut(name).into_iter().for_each(Agent::unpause);
            }
        } else if name.is_none() {
            self.halted = false;
            self.agents.values_mut().for_each(Agent::unpause);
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
                self.quota_reported(name);
            }
            AgentEvent::TokensUsed(tokens) => {
                if let Some(agent) = self.agents.get_mut(name) {
                    agent.tokens += tokens;
                    if let Some(turn) = &mut agent.turn {
                        turn.tokens += tokens;
                    }
                }
            }
            AgentEvent::LimitReached => self.quota_reached(name),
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
                    agent.written = agent.live.len();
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
                    let mut compacted = false;
                    self.update(seq, |e| {
                        if let Entry::Tool { name, ok, output: out, images, .. } = e {
                            compacted = success && name == COMPACT;
                            *ok = Some(success);
                            *images = pictures;
                            *out = shorten(&output, TOOL_OUTPUT_LIMIT);
                        }
                    });
                    // A summary may have dropped them.
                    if compacted && let Some(agent) = self.agents.get_mut(name) {
                        agent.told_roles.take_if(|_| agent.spec.roles.is_some());
                    }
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
                match known {
                    // A turn that never read it cannot stop for it, and a later one has nothing to stop.
                    Some(Delivery { about: Some(About::PauseWanted { id }), .. }) => self.pause_missed(id),
                    Some(delivery) => {
                        self.wanted_read(delivery.about, false);
                        self.enqueue(name, delivery, false);
                    }
                    None => {}
                }
            }
            AgentEvent::TurnFinished { status, error } => {
                if status == TurnStatus::Completed
                    && let Some(agent) = self.agents.get_mut(name)
                {
                    agent.has_session = true;
                }
                self.close_turn(name, status, error);
            }
            AgentEvent::Exited { error } => {
                let why = error.clone().unwrap_or_else(|| human!("agent.lost"));
                self.close_turn(name, TurnStatus::Failed, Some(why.clone()));
                if let Some(agent) = self.agents.get_mut(name) {
                    (agent.down, agent.ready, agent.error) = (true, false, Some(why.clone()));
                }
                self.fail_requests_to(name, |lang| prompt!(lang, "request.exited", name = name, why = why));
                self.decider_gone(name);
                // Whatever it had started on the machine went down with it.
                self.drop_timers_of(name);
                self.drop_claims_of(name);
                self.record(name, Entry::Note { text: why });
            }
        }
        self.effects.push(Effect::StateChanged);
        self.pump();
    }

    /// Asks for an approval: the human, or the model that decides in their place.
    fn ask_human(&mut self, name: &str, id: String, title: String, detail: String) {
        self.ensure_turn(name);
        let on_behalf_of = self.client_of(name);
        let turn = self.agents.get(name).and_then(|a| a.turn.as_ref());
        let without_write = turn.is_some_and(|t| !t.write);
        let what = format!("{title}\n{detail}");
        let entry = Entry::Approval {
            id: id.clone(),
            title,
            detail,
            on_behalf_of,
            allowed: None,
            without_write,
            expired: false,
            to: None,
            decided_by: None,
        };
        let seq = self.record(name, entry);
        self.open(name, format!("approval:{id}"), seq);
        if let Some(turn) = self.agents.get_mut(name).and_then(|a| a.turn.as_mut()) {
            turn.approvals.insert(id.clone());
        }
        self.submit_approval(name, &id, seq, what, without_write);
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
            let lang = self.prompt_language(&client);
            let hint = if self.answers_directly(id) {
                prompt!(lang, "request.pending_direct")
            } else {
                prompt!(lang, "request.pending")
            };
            let text = self.request_json(id, Some(&hint));
            self.reply(call, text);
        }
        for watch in self.take_watches(|w| w.until <= now) {
            self.end_watch(watch, "timeout");
        }
        // In this order: a claim that has run out frees its place before the next one is woken.
        let woken = [self.expire_claims(), self.fire_timers(), self.recover_quotas()].contains(&true);
        self.ask_quotas();
        if changed || woken {
            self.effects.push(Effect::StateChanged);
        }
        if woken {
            self.pump();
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
                if !self.works(&agent) {
                    self.end_watch(watch, "not_working");
                } else {
                    self.watches.push(watch);
                    self.check_text(&agent);
                }
            }
            ToolCall::SendMessage { agent, text, urgent, images } => {
                self.allowed(caller, &agent, false)?;
                self.viewable(caller, &images)?;
                // At the deepest level, the client of the running request is still within reach: it is one level
                // up, where the result goes anyway.
                let too_deep = self.deepest(self.position(caller).1);
                if let Some(id) = self.request_for(caller, &agent).filter(|_| too_deep) {
                    let note = updates::Note { id: Some(id), kind: Report::Progress, text, images, urgent };
                    return self.report(caller, call, note);
                }
                let mut delivery = self.delivery(caller, Purpose::Message, text, images, None)?;
                delivery.posting = self.posting(caller, &agent);
                let how = self.send(&agent, delivery, urgent, lang);
                self.reply(call, how);
            }
            ToolCall::AskAgent { agent, question, images, wait_seconds } => {
                self.allowed(caller, &agent, false)?;
                self.viewable(caller, &images)?;
                let wait = wait_seconds.unwrap_or(120);
                let order = Order {
                    purpose: Purpose::Question,
                    text: question,
                    images,
                    write: false,
                    lent: false,
                    isolated: false,
                };
                self.request(caller, &agent, order, call, wait)?;
            }
            ToolCall::DelegateTask { agent, goal, context, images, write, isolated, wait_seconds } => {
                self.viewable(caller, &images)?;
                if agent == HELPER && self.agents.get(caller).is_some_and(|a| a.spec.advisor.is_some()) {
                    let name = self.start_helper(caller)?;
                    let task = ToolCall::DelegateTask {
                        agent: name.clone(),
                        goal,
                        context,
                        images,
                        write,
                        isolated,
                        wait_seconds,
                    };
                    // Without its task, it has nothing to do here.
                    return self.run_tool(caller, call, task).inspect_err(|_| self.remove_agent(self.now, &name));
                }
                self.allowed(caller, &agent, true)?;
                // In its own copy, it needs no permission for the project.
                let write = write && !isolated;
                if write || isolated {
                    self.lendable(caller, &agent, write)?;
                }
                // Whoever may write anyway does not need to borrow anything and can start at once.
                let (lent, write) = (write, write && !self.may_write(&agent, None));
                let text = if context.trim().is_empty() {
                    goal
                } else {
                    prompt!(self.prompt_language(&agent), "task.context", goal = goal, context = context)
                };
                // Whoever lends the permission has to end their turn for it and cannot wait inside it.
                let wait = if write { 0 } else { wait_seconds.unwrap_or(0) };
                let order = Order { purpose: Purpose::Task, text, images, write, lent, isolated };
                self.request(caller, &agent, order, call, wait)?;
            }
            ToolCall::SettleChanges { id, accept } => self.settle(caller, call, id, accept)?,
            ToolCall::GetRequest { id, wait_seconds } => {
                let request = self.requests.get(&id).filter(|r| r.from == caller);
                let request = request.ok_or_else(|| prompt!(lang, "request.unknown", id = id))?;
                let needs_my_turn_to_end = request.write && self.another_writes(&request.to);
                let wait = wait_seconds.unwrap_or(0);
                // Nobody works on a request that rests, so there is nothing to wait for.
                if request.is_open() && !request.rests() && wait > 0 && !needs_my_turn_to_end {
                    let to = request.to.clone();
                    self.no_standstill(caller, &to)?;
                    let until = self.deadline(wait);
                    if let Some(request) = self.requests.get_mut(&id) {
                        request.waiters.push((call, until));
                    }
                } else {
                    let text = self.request_json(id, None);
                    self.reply(call, text);
                    self.drop_fetched(id);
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
                } else if state == RequestState::Queued && request.checkpoint.is_some() {
                    // It waits to go on, so it has worked already.
                    state = RequestState::Paused;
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
                    RequestState::Paused => {
                        // It has worked already. From an own copy, what it changed there is still collected.
                        if let Some(agent) = self.agents.get_mut(&to) {
                            agent.queue.retain(|d| d.request != Some(id));
                        }
                        self.record(
                            &to,
                            Entry::Note { text: human!("request.cancelled", name = caller, id = id) },
                        );
                        let why = prompt!(lang, "request.cancelled");
                        if self.requests.get(&id).is_some_and(|r| r.tree.is_some()) {
                            self.end_work(&to, id, RequestState::Failed, why);
                        } else {
                            self.close_request(id, RequestState::Failed, why);
                        }
                        self.effects.push(Effect::StateChanged);
                        self.reply(call, prompt!(lang, "request.cancelled_resting", name = to));
                    }
                    RequestState::Done | RequestState::Failed => {
                        self.reply(call, prompt!(lang, "request.closed", id = id));
                    }
                }
            }
            ToolCall::ReportProgress { text, kind, id, urgent, images } => {
                self.report(caller, call, updates::Note { id, kind, text, images, urgent })?;
            }
            ToolCall::PauseRequest { id, resume, reason } => self.pause_tool(caller, call, id, resume, &reason)?,
            ToolCall::ClaimResource { resource, purpose, priority, heavy, minutes } => {
                self.claim(caller, call, resources::Wanted { resource, purpose, priority, heavy, minutes })?;
            }
            ToolCall::ReleaseResource { id } => self.release(caller, call, id)?,
            ToolCall::ResourceStatus {} => {
                let text = self.resource_status(caller);
                self.reply(call, text);
            }
            ToolCall::WakeMe { in_seconds, at, note, cancel } => {
                self.wake_me(caller, call, timers::WakeUp { in_seconds, at, note, cancel })?;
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
            ToolCall::RequestDecision { question, why, options, recommended, role, blocking } => {
                let wanted = deciding::Wanted { question, why, options, recommended, role, blocking };
                self.request_decision(caller, call, wanted)?;
            }
            ToolCall::Decide { id, option, comment, pass_on, withdraw } => {
                self.decide_tool(caller, call, deciding::Choosing { id, option, comment, pass_on, withdraw })?;
            }
        }
        Ok(())
    }

    /// Creates a question or a task and waits if requested.
    fn request(&mut self, from: &str, to: &str, order: Order, call: CallId, mut wait: u64) -> Result<(), String> {
        let Order { purpose, text, images, mut write, lent, isolated } = order;
        // The quota of the recipient is used up, and the human has named who takes its work then.
        let task = purpose == Purpose::Task;
        let piece = quota::Piece { client: from, task, changes_files: lent || isolated, waited_for: wait > 0 };
        let stand_in = self.stand_in(to, &piece);
        let moved_from = stand_in.is_some().then(|| to.to_owned());
        let to = stand_in.as_deref().unwrap_or(to);
        if wait > 0 {
            self.no_standstill(from, to)?;
        }
        let id = self.next_request + 1;
        let said = match &moved_from {
            Some(meant) => {
                write = self.borrows(to, meant, task && !isolated, lent);
                // Whoever writes right now has to end their turn first and cannot wait inside it.
                wait = if write && self.another_writes(to) { 0 } else { wait };
                self.said_to_stand_in(to, meant, &text)
            }
            None => text.clone(),
        };
        let delivery = self.delivery(from, purpose, said, images, Some(id))?;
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
                lent,
                isolated,
                tree: None,
                outcome: None,
                cancelled: false,
                chain,
                depth,
                updates: Vec::new(),
                held: None,
                checkpoint: None,
                moved_from: moved_from.clone(),
                starved: false,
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
            let mut hint = if write {
                prompt!(lang, "request.handed_over_write")
            } else if self.answers_directly(id) {
                prompt!(lang, "request.handed_over_direct")
            } else {
                prompt!(lang, "request.handed_over")
            };
            if let Some(meant) = &moved_from {
                hint = format!("{} {hint}", prompt!(lang, "request.moved", name = meant, other = to));
            }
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
        let others: Vec<_> = self.order.iter().filter(|n| self.sees(caller, n)).cloned().collect();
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
        match self.relation(caller, other) {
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
        if self.deepest(depth) {
            let lang = self.prompt_language(from);
            // Whoever works on a request can still reach the one who gave it.
            return Err(match self.client_of(from) {
                Some(client) => prompt!(lang, "chain.too_deep_task", depth = depth, name = client),
                None => prompt!(lang, "chain.too_deep", depth = depth),
            });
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
            posting: Posting::default(),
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
            // The turn keeps its chain. The human has spoken, so that chain gets a new budget like a new one would.
            if delivery.from == Sender::Human
                && let Some(chain) = agent.turn.as_ref().and_then(|turn| self.chains.get_mut(&turn.chain))
            {
                *chain = Chain::default();
            }
            let text = compose(&delivery, lang, reply);
            let command = AgentCommand::Inject { text: text.clone(), images: delivery.images.clone() };
            let seq = self.record(to, entry_of(&delivery, true));
            self.wanted_read(delivery.about, true);
            if let Some(agent) = self.agents.get_mut(to) {
                agent.injected.push((agent.turn_no, text, Delivery { recorded: Some(seq), ..delivery }));
            }
            self.command(to, command);
            self.stop_watching(to);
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
        self.stop_watching(to);
        false
    }

    /// An agent that is only watching should not miss its messages.
    fn stop_watching(&mut self, name: &str) {
        for watch in self.take_watches(|w| w.watcher == name) {
            self.end_watch(watch, "message_for_you");
        }
    }

    /// Starts turns for everyone who is idle and has messages.
    fn pump(&mut self) {
        self.settle_stand_ins();
        if self.halted {
            return;
        }
        self.advance_rounds();
        for name in self.order.clone() {
            self.feed(&name);
            self.post_waiting(&name);
            if self.old_writer_exits(&name) {
                continue;
            }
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
                d.is_left()
                    || (d.from == Sender::Human && at >= edited)
                    || chains.get(&d.chain).is_some_and(|c| c.halted)
                    || request.is_some_and(|r| {
                        (another_writes && r.write) || (r.isolated && r.tree.is_none()) || r.held.is_some()
                    })
            };
            let Some(first) = agent.queue.iter().enumerate().position(|d| !held(d)) else { continue };
            let Some(first) = agent.queue.remove(first) else { continue };
            // What was left for it comes along with any turn, except with commands like `/compact`.
            let mut along = Vec::new();
            if !is_command(&first) {
                let halted = |d: &Delivery| chains.get(&d.chain).is_some_and(|c| c.halted);
                let (left, rest): (Vec<_>, Vec<_>) =
                    agent.queue.drain(..).partition(|d| d.is_left() && !halted(d));
                (along, agent.queue) = (left, rest.into());
            }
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
                    along.into_iter().chain(batch).rev().for_each(|d| agent.queue.push_front(d));
                }
                continue;
            }
            self.start_turn(&name, along, batch);
        }
    }

    /// Whether this chain can wake nobody any more until the human continues.
    fn budget_spent(&self, chain: u64) -> bool {
        self.chains.get(&chain).is_some_and(|c| c.halted || self.max_wakes.is_some_and(|max| c.wakes >= max))
    }

    /// Books a wake-up. `false` if the chain has reached its budget.
    fn spend_wake(&mut self, name: &str, batch: &[Delivery]) -> bool {
        let chain = self.chains.entry(batch[0].chain).or_default();
        let Some(limit) = self.max_wakes.filter(|max| chain.wakes >= *max) else {
            // Counted without a limit too, so that a new one applies to what happened before.
            chain.wakes = chain.wakes.saturating_add(1);
            return true;
        };
        chain.halted = true;
        self.record(name, Entry::Note { text: human!("budget.spent", limit = limit) });
        self.effects.push(Effect::StateChanged);
        false
    }

    /// Starts a turn for `batch`. What is in `along` only comes with it: chain, depth and answer follow the batch.
    fn start_turn(&mut self, name: &str, along: Vec<Delivery>, batch: Vec<Delivery>) {
        let write = self.may_write(name, batch[0].request);
        let (lang, reply) = (self.prompt_language(name), self.reply_language(name));
        let slash = is_command(&batch[0]);
        let tree = batch[0].request.and_then(|id| self.requests.get(&id)?.tree.clone());
        // A request that rested goes on. Its worker reads where it stopped, and that this turn ends it.
        let goes_on = batch[0].request.and_then(|id| {
            let request = self.requests.get_mut(&id)?;
            let checkpoint = request.checkpoint.take()?;
            let (language, from) = (reply.name(lang), &request.from);
            let text = shorten(&checkpoint, ROUND_ANSWER_LIMIT);
            Some(if std::mem::take(&mut request.starved) {
                prompt!(lang, "task.goes_on_quota", id = id, from = from, text = text, language = language)
            } else {
                prompt!(lang, "task.goes_on", id = id, from = from, text = text, language = language)
            })
        });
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
        agent.clear_live();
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
            void: false,
        });
        if let Some(request) = batch[0].request.and_then(|id| self.requests.get_mut(&id)) {
            request.state = RequestState::Running;
        }
        let mut parts: Vec<String> = brief.into_iter().collect();
        if !slash {
            parts.extend(self.role_news(name));
        }
        for delivery in &along {
            parts.push(self.hand_over(name, delivery, lang, reply));
        }
        if back {
            parts.push(prompt!(lang, "room.human"));
        }
        parts.extend(together);
        if let Some(tree) = &tree {
            parts.push(prompt!(lang, "tree.yours", path = tree.display()));
        }
        parts.extend(goes_on);
        for delivery in &batch {
            parts.push(self.hand_over(name, delivery, lang, reply));
        }
        let images = along.into_iter().chain(batch).flat_map(|d| d.images).collect();
        // The previous writer is told before the new one starts.
        self.tell_rights(false);
        let commands = self.commands_like_lead(name);
        self.command(name, AgentCommand::StartTurn { text: parts.join("\n\n"), images, write, commands, tree });
        self.effects.push(Effect::StateChanged);
    }

    /// Programs that continue a session do not all read their role text again, and the conversation still tells of the
    /// old roles. So the next turn says what applies now.
    fn role_news(&mut self, name: &str) -> Option<String> {
        let lang = self.prompt_language(name);
        let roles = self.role_prompt(name).unwrap_or_else(|| prompt!(lang, "roles.none"));
        let agent = self.agents.get_mut(name)?;
        let before = agent.told_roles.replace(roles.clone());
        // A new session has just read them at startup.
        let known = before.map_or(!agent.has_session, |before| before == roles);
        (!known).then(|| prompt!(lang, "roles.news", roles = roles))
    }

    /// Enters a message into the history of its recipient and returns it as the model reads it.
    fn hand_over(&mut self, name: &str, delivery: &Delivery, lang: PromptLang, reply: Lang) -> String {
        match delivery.recorded {
            Some(seq) => self.update(seq, |e| *e = entry_of(delivery, false)),
            None => drop(self.record(name, entry_of(delivery, false))),
        }
        self.wanted_read(delivery.about, true);
        compose(delivery, lang, reply)
    }

    /// A harness is working without the hub having started the turn.
    fn ensure_turn(&mut self, name: &str) {
        let write = self.may_write(name, None);
        let Some(agent) = self.agents.get_mut(name) else { return };
        if agent.turn.is_none() {
            agent.turn_no += 1;
            agent.clear_live();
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
                void: false,
            });
            self.effects.push(Effect::StateChanged);
        }
    }

    fn close_turn(&mut self, name: &str, status: TurnStatus, error: Option<String>) {
        let Some(agent) = self.agents.get_mut(name) else { return };
        let Some(mut turn) = agent.turn.take() else { return };
        // What its helpers have used belongs to it, also after a restart, when only the history tells.
        turn.tokens += std::mem::take(&mut agent.helper_tokens);
        agent.clear_live();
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
        // The dialog that a void turn belongs to is empty by now, unless its agent leaves one behind.
        if !turn.void || self.agents.get(name).is_some_and(Agent::leaves_a_dialog) {
            self.record(name, Entry::TurnEnded { status, error: error.clone(), tokens: turn.tokens });
        }
        if turn.void {
            return;
        }
        let round = turn.round.and_then(|id| self.rounds.get_mut(&id));
        // What the others may not read yet does not reach them as an excerpt either.
        let blind = round.as_ref().is_some_and(|round| round.blind);
        if let Some(round) = round.filter(|_| status == TurnStatus::Completed) {
            round.answers.insert(name.to_owned(), turn.answer.clone());
        }
        for id in &turn.approvals {
            self.approval_over(name, id);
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
        // The harness reports a used-up quota just before the turn fails for it. That is no failure of the work.
        let starved = status == TurnStatus::Failed && self.starves(name, finished);
        if let Some(id) =
            finished.filter(|id| starved || (status == TurnStatus::Completed && self.rests_after(*id)))
        {
            // Out of quota, asked to stop at a safe point, or waiting for its own wake-up: the request stays open.
            self.park(name, id, turn.answer.clone(), starved);
        } else if let Some(id) = finished {
            let request = self.requests.get(&id);
            let client = self.prompt_language(request.map_or("", |r| &r.from));
            let (state, answer) = match status {
                TurnStatus::Completed => (RequestState::Done, turn.answer.clone()),
                TurnStatus::Interrupted => {
                    let mut why = if request.is_some_and(|r| r.cancelled) {
                        prompt!(client, "request.cancelled")
                    } else if self.is_helper(name) {
                        prompt!(client, "advisor.ended")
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
        self.undecided_by(name, status == TurnStatus::Completed);
        self.apply_choice(name);
    }

    /// Closes the request and answers everyone who is waiting for it. Returns whether anyone was.
    fn close_request(&mut self, id: RequestId, state: RequestState, answer: String) -> bool {
        // What its worker claimed or scheduled for it ends with it.
        self.unbind(id);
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
            posting: self.posting(&request.to, &request.from),
            round: None,
        };
        let to = request.from.clone();
        self.post(&to, delivery, false);
    }

    fn fail_requests_to(&mut self, name: &str, why: impl Fn(PromptLang) -> String) {
        if let Some(agent) = self.agents.get_mut(name) {
            agent.queue.clear();
        }
        let open = self.requests.iter().filter(|(_, r)| r.to == name && r.is_open() && r.outcome.is_none());
        let open: Vec<_> = open.map(|(id, r)| (*id, why(self.prompt_language(&r.from)))).collect();
        for (id, why) in open {
            // A request that rests has worked already. From an own copy, what it changed there is still collected.
            if self.requests.get(&id).is_some_and(|r| r.checkpoint.is_some() && r.tree.is_some()) {
                self.end_work(name, id, RequestState::Failed, why);
            } else {
                self.finish_request(id, RequestState::Failed, why);
            }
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
                depth: self.max_depth.map_or(depth + 1, |max| max.min(depth + 1)),
                request: None,
                recorded: None,
                id: 0,
                editing: false,
                posting: Posting::default(),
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
        let running = self.works(&watch.target);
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
            .filter(|n| self.sees(me, n))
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
                    "relation": relation_text(self.relation(me, n), lang),
                    "roles": self.roles.names(agent.spec.roles.as_deref(), lang),
                    "write_in": Lang::from(self.prompt_language(n)).name(lang),
                    "dialog": if agent.spec.private { "private" } else { "readable" },
                    "latest_seq": self.newest(n),
                    "quota_used_up": agent.quota.as_ref().map(|quota| self.quota_json(n, quota)),
                }))
            })
            .collect();
        let wake = |t: TimerView| json!({"wake": t.id, "at": format_instant(t.at), "note": t.note});
        let wakes: Vec<Value> = self.timer_views().into_iter().filter(|t| t.agent == me).map(wake).collect();
        json!({"you": me, "now": format_instant(self.now), "your_wake_ups": wakes, "decider": self.decider().unwrap_or("human"),
               "your_open_decisions": self.decisions_of(me), "others": others})
        .to_string()
    }

    /// What is known about the used-up quota of `name`, for a model. Unknown stays unknown.
    fn quota_json(&self, name: &str, quota: &Exhausted) -> Value {
        let limit = |l: &Limit| {
            json!({"minutes": l.minutes, "model": l.model, "used_percent": l.used_percent,
                   "resets_at": l.resets_at.map(format_instant)})
        };
        json!({
            "since": format_instant(quota.since),
            "quotas": if quota.limits.is_empty() { json!("unknown") } else { quota.limits.iter().map(limit).collect() },
            "resets_at": quota.resets_at.map_or_else(|| json!("unknown"), |at| json!(format_instant(at))),
            "continues_by_itself": self.agents.get(name).is_some_and(|a| self.goes_on_alone(a)),
            "stand_ins": self.agents.get(name).map(|a| &a.spec.fallback),
        })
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
        let live = self.agents.get(agent).filter(|_| self.works(agent)).map(|a| a.live.as_str());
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
        for other in self.order.iter().filter(|n| self.sees(me, n)) {
            let quota = self.agents.get(other).and_then(|a| a.quota.as_ref());
            let status = match self.status(other) {
                Status::Paused if quota.is_some() => match quota.and_then(|quota| quota.resets_at) {
                    Some(at) => prompt!(lang, "status.quota_until", time = format_instant(at)),
                    None => prompt!(lang, "status.quota"),
                },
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
            let mut relation = relation_text(self.relation(me, other), lang);
            let chosen = self.agents.get(other).and_then(|a| a.spec.roles.as_deref());
            if let Some(roles) = self.roles.label(chosen, lang) {
                relation = prompt!(lang, "room.roles", relation = relation, roles = roles);
            } else if chosen.is_some() && self.roles.names(chosen, lang).is_empty() {
                // Otherwise it would look like a model with all of them, and work would be handed to it.
                relation = prompt!(lang, "room.no_roles", relation = relation);
            }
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
        let newest: Vec<_> =
            self.order.iter().filter(|n| self.sees(me, n)).map(|n| (n.clone(), self.newest(n))).collect();
        match (&self.writer, self.lent_to()) {
            (None, _) => {}
            // The copy has rules of its own.
            _ if own_copy => {}
            (Some(_), Some(to)) if write && to == me => {
                lines.push(prompt!(lang, "write.lent_to_me"));
            }
            (Some(_), _) if write => {
                lines.push(prompt!(lang, "write.mine"));
                if self.order.iter().any(|n| self.relation(me, n) == Some(Relation::Sub)) {
                    lines.push(prompt!(lang, "write.lend"));
                }
            }
            (Some(_), Some(to)) if to != me => lines.push(prompt!(lang, "write.lent_away", name = to)),
            (Some(writer), _) => lines.push(prompt!(lang, "write.other", name = writer)),
        }
        if let Some(other) = self.last_writer.as_deref().filter(|w| write && self.writer.is_some() && *w != me) {
            lines.push(prompt!(lang, "write.last", name = other));
        }
        if let Some(decider) = self.decider().filter(|name| *name != me) {
            lines.push(prompt!(lang, "room.decider", name = decider));
        }
        let alone = newest.is_empty();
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
        let state = r.shown_state();
        let mut body = json!({"request": id, "agent": r.to, "state": state, "question": shorten(&r.text, 200)});
        match r.state {
            RequestState::Done => body["answer"] = json!(r.answer),
            RequestState::Failed => body["error"] = json!(r.answer),
            _ => {}
        }
        if let Some(by) = r.paused_by() {
            body["paused_by"] = json!(by);
        }
        if let Some(checkpoint) = r.checkpoint.as_ref().filter(|_| r.is_open()) {
            body["checkpoint"] = json!(checkpoint);
        }
        if !r.updates.is_empty() {
            body["updates"] = r.updates_json();
        }
        if let Some(meant) = &r.moved_from {
            body["moved_from"] = json!(meant);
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
        let seq = turn.open.remove(&format!("approval:{id}"));
        self.approval_over(name, id);
        if let Some(seq) = seq {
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
        Some(About::Progress { id }) => prompt!(lang, "about.progress", id = id, text = d.text),
        Some(About::Blocker { id }) => prompt!(lang, "about.blocker", id = id, text = d.text),
        Some(About::Clarify { id }) => prompt!(lang, "about.clarify", id = id, text = d.text),
        Some(About::PauseWanted { id }) => prompt!(lang, "about.pause_wanted", id = id, text = d.text),
        Some(About::TaskPaused { id }) => prompt!(lang, "about.task_paused", id = id, text = d.text),
        Some(About::TaskHeld { id }) => prompt!(lang, "about.task_held", id = id, text = d.text),
        Some(About::TaskStarved { id }) => prompt!(lang, "about.task_starved", id = id, text = d.text),
        Some(About::ResourceReady { id }) => prompt!(lang, "about.resource_ready", id = id, text = d.text),
        Some(About::ResourceLost { id }) => prompt!(lang, "about.resource_lost", id = id, text = d.text),
        Some(About::Timer { id }) => prompt!(lang, "about.timer", id = id, text = d.text),
        Some(About::DecisionWanted { id }) => prompt!(lang, "about.decision_wanted", id = id, text = d.text),
        Some(About::ApprovalWanted { id }) => prompt!(lang, "about.approval_wanted", id = id, text = d.text),
        Some(About::Decided { id }) if d.from == Sender::Hub => {
            prompt!(lang, "about.decided_human", id = id, text = d.text)
        }
        Some(About::Decided { id }) => prompt!(lang, "about.decided", id = id, text = d.text),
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

/// A harness only recognizes commands like `/compact` at the very start of the input.
fn is_command(d: &Delivery) -> bool {
    d.from == Sender::Human && d.text.starts_with('/')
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
