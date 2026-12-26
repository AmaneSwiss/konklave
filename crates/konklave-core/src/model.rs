//! Common data types: entries in the dialog, events from the harnesses, commands to them.

use crate::text::Lang;
use crate::{human, message};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Milliseconds since 1970. The core never reads the clock itself.
pub type Millis = u64;
pub type Seq = u64;
pub type CallId = u64;
pub type RequestId = u64;
/// File name of an image in the store of the room.
pub type ImageId = String;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Read only.
    Read,
    /// Write in the project, the human approves anything beyond that.
    Ask,
    /// Write in the project without asking.
    Auto,
    /// Never ask while holding the write permission, not even before commands.
    Full,
}

impl Access {
    /// Files in the project may be changed without asking.
    pub fn unattended(self) -> bool {
        matches!(self, Access::Auto | Access::Full)
    }
}

/// Model and effort. Empty means: whatever is set in the program itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

/// A model offered by a harness, with the effort levels it understands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Full name behind a short one like `opus`.
    pub resolves_to: Option<String>,
    /// Empty: the effort cannot be chosen.
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
}

impl ModelInfo {
    pub fn is(&self, model: &str) -> bool {
        self.id == model || self.resolves_to.as_deref() == Some(model)
    }
}

/// Custom endpoint that the harness uses instead of its provider, for example Ollama.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    /// Prefix in front of the model names.
    pub id: String,
    pub base_url: String,
    /// Name of the environment variable that holds the key, for agents from before keys could be entered. Never the
    /// key itself: what is in here ends up in the database and in the window.
    #[serde(default)]
    pub key_env: Option<String>,
}

impl Provider {
    /// The reason comes in the language `lang`.
    pub fn check(&self, lang: Lang) -> Result<(), String> {
        if !is_slug(&self.id) {
            return Err(message!(lang, "provider.bad_id"));
        }
        check_url(&self.base_url, lang)?;
        self.key_env.iter().try_for_each(|name| check_variable(name, lang))
    }
}

/// An MCP server that the human gives to the models in the room. Either `command` or `url`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServer {
    pub name: String,
    /// Program and arguments.
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub url: Option<String>,
    /// Without a value, the one from Konklave's environment applies. That way no secret is ever stored here.
    #[serde(default)]
    pub env: BTreeMap<String, Option<String>>,
    /// Environment variable that holds the token for `url`.
    #[serde(default)]
    pub token_env: Option<String>,
    /// Who uses it. [`EVERYONE`](crate::EVERYONE) includes future models.
    #[serde(default)]
    pub agents: Vec<String>,
    /// Its tools run without asking.
    #[serde(default)]
    pub trusted: bool,
}

impl McpServer {
    /// The reason comes in the language `lang`, because a model can propose a server too.
    pub fn check(&self, lang: Lang) -> Result<(), String> {
        if !is_slug(&self.name) || self.name == "konklave" {
            return Err(message!(lang, "server.bad_name"));
        }
        match (&self.command[..], &self.url) {
            ([], Some(url)) => check_url(url, lang)?,
            ([program, ..], None) if !program.trim().is_empty() => {}
            _ => return Err(message!(lang, "server.no_target")),
        }
        for (name, value) in &self.env {
            check_variable(name, lang)?;
            let secret = ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|s| name.to_uppercase().contains(s));
            if secret && value.is_some() {
                return Err(message!(lang, "server.secret", name = name));
            }
        }
        self.token_env.iter().try_for_each(|name| check_variable(name, lang))
    }

    pub fn serves(&self, agent: &str) -> bool {
        self.agents.iter().any(|a| a == agent || a == crate::EVERYONE)
    }

    /// What exactly would be set up, for the approval by the human.
    pub fn describe(&self) -> String {
        // Anything unusual is put in quotes. Otherwise lines could be faked, or different arguments
        // would look the same.
        let exact = |word: &String| {
            let harmless = |c: char| c.is_alphanumeric() || "-_./:@=+,%~".contains(c);
            let plain = !word.is_empty() && word.chars().all(harmless);
            if plain { word.clone() } else { format!("{word:?}") }
        };
        let command = || self.command.iter().map(exact).collect::<Vec<_>>().join(" ");
        let mut lines = vec![format!("{}: {}", self.name, self.url.as_ref().map_or_else(command, exact))];
        lines.extend(self.env.iter().map(|(name, value)| match value {
            Some(value) => format!("{name}={}", exact(value)),
            None => human!("server.from_environment", name = name),
        }));
        lines.extend(self.token_env.iter().map(|name| human!("server.token", name = name)));
        let names = self.agents.join(", ").replace(crate::EVERYONE, &human!("server.everyone"));
        lines.push(human!("server.users", names = names));
        lines.join("\n")
    }
}

fn is_slug(text: &str) -> bool {
    let valid = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    !text.is_empty() && text.len() <= 32 && text.chars().all(valid)
}

fn check_url(url: &str, lang: Lang) -> Result<(), String> {
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://"));
    match rest {
        Some(rest) if rest.contains('@') => Err(message!(lang, "address.credentials")),
        Some(rest) if !rest.is_empty() && !url.contains(char::is_whitespace) => Ok(()),
        _ => Err(message!(lang, "address.invalid", url = url)),
    }
}

fn check_variable(name: &str, lang: Lang) -> Result<(), String> {
    let valid = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if !name.is_empty() && name.chars().all(valid) && !name.starts_with(|c: char| c.is_ascii_digit()) {
        return Ok(());
    }
    // Do not repeat the text: a key may have been pasted here by mistake.
    Err(message!(lang, "variable.invalid"))
}

/// A quota of the account, for example the weekly one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limit {
    pub minutes: u64,
    /// Counts only turns with this model, as the provider names it. `None`: counts everything.
    pub model: Option<String>,
    pub used_percent: u8,
    pub resets_at: Option<Millis>,
}

/// What a model has read and written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    /// Read anew, without `cached`.
    pub input: u64,
    /// Read from the cache of the provider, which costs only a fraction.
    pub cached: u64,
    pub output: u64,
}

impl Tokens {
    pub fn is_empty(&self) -> bool {
        *self == Tokens::default()
    }

    /// Difference between two sums of a harness. If it started counting anew, the new sum counts.
    pub fn since(self, before: Tokens) -> Tokens {
        let less = |now: u64, before: u64| now.checked_sub(before);
        let difference = less(self.input, before.input)
            .zip(less(self.cached, before.cached))
            .zip(less(self.output, before.output));
        difference.map_or(self, |((input, cached), output)| Tokens { input, cached, output })
    }
}

impl std::ops::AddAssign for Tokens {
    fn add_assign(&mut self, other: Tokens) {
        self.input += other.input;
        self.cached += other.cached;
        self.output += other.output;
    }
}

impl std::iter::Sum for Tokens {
    fn sum<I: Iterator<Item = Tokens>>(all: I) -> Tokens {
        all.fold(Tokens::default(), |mut sum, tokens| {
            sum += tokens;
            sum
        })
    }
}

/// Who sent an input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "name", rename_all = "snake_case")]
pub enum Sender {
    Human,
    Agent(String),
    Hub,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Message,
    Question,
    Task,
    Result,
    Event,
}

/// What the hub says about a text, for example that it answers a task. Every reader gets the sentence for it
/// in their language: the model from `texts/prompts.*.md`, the human from `ui/lang/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum About {
    TaskDone {
        id: RequestId,
    },
    TaskFailed {
        id: RequestId,
    },
    QuestionDone {
        id: RequestId,
    },
    QuestionFailed {
        id: RequestId,
    },
    /// A turn ended, the text is an excerpt of the answer.
    Finished,
    Unfinished,
    /// Waits for an approval.
    Approval,
    Writing,
    /// The text holds what the other members of a round answered.
    Others {
        round: u8,
        of: u8,
    },
    /// The text is the name of the MCP server.
    ServerReady,
    /// The human hands over an earlier chat. The text is the file with what was said.
    Chat,
    /// The worker of a request tells its client how it is going, while it keeps working.
    Progress {
        id: RequestId,
    },
    /// The worker of a request cannot go on without its client.
    Blocker {
        id: RequestId,
    },
    /// The worker of a request has a question about it.
    Clarify {
        id: RequestId,
    },
    /// A running task should rest. The text is the reason, if one was given.
    PauseWanted {
        id: RequestId,
    },
    /// A task rests at a safe point. The text is what its worker wrote there.
    TaskPaused {
        id: RequestId,
    },
    /// The human has paused a task, which rests at a safe point now. The text is what its worker wrote there.
    TaskHeld {
        id: RequestId,
    },
    /// The quota of the worker ran out during a task. The task rests, and the text is what its worker wrote last.
    TaskStarved {
        id: RequestId,
    },
    /// A claim on a resource is granted. The text names the resource.
    ResourceReady {
        id: u64,
    },
    /// A claim on a resource is gone without its owner giving it back. The text names the resource.
    ResourceLost {
        id: u64,
    },
    /// A wake-up the model has asked for is due. The text is its own note.
    Timer {
        id: u64,
    },
    /// Somebody needs a decision from the reader. The text is the question with its options.
    DecisionWanted {
        id: u64,
    },
    /// The reader decides in place of the human about an approval. The text is what should be allowed.
    ApprovalWanted {
        id: u64,
    },
    /// The decision the reader has asked for. From the hub if the human made it.
    Decided {
        id: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Completed,
    Interrupted,
    Failed,
}

/// A file that a sub-agent has changed in its own copy of the project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// From the top folder of the repository.
    pub path: String,
    /// Lines. `None` for files that are not text.
    pub added: Option<u64>,
    pub removed: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangesState {
    /// Nobody has decided yet. Only the copy is changed.
    Open,
    Applied,
    Discarded,
}

/// One of the answers a decision offers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

/// How a decision was made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    /// Position in the options. `None`: none of them, the comment is the answer.
    pub option: Option<usize>,
    pub comment: String,
    pub by: Sender,
}

/// Name of the tool entry for a compaction of the context. The interface translates it.
pub const COMPACT: &str = "Compact";

/// An entry in the dialog of an agent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    Input {
        from: Sender,
        purpose: Purpose,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        about: Option<About>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<RequestId>,
        /// Delivered into the current turn instead of as a new one.
        #[serde(default)]
        injected: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageId>,
    },
    /// An image that a model shows to everyone.
    Image {
        image: ImageId,
        caption: String,
    },
    Message {
        text: String,
    },
    Tool {
        id: String,
        name: String,
        detail: String,
        /// `None` while the tool is running.
        ok: Option<bool>,
        #[serde(default)]
        output: String,
        /// Images in the result, for example a view from Blender.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageId>,
    },
    Approval {
        id: String,
        title: String,
        detail: String,
        /// Requester, if the turn comes from a task.
        on_behalf_of: Option<String>,
        /// `None` as long as the human has not decided.
        allowed: Option<bool>,
        /// The agent has no write permission right now. An approval can bypass that.
        #[serde(default)]
        without_write: bool,
        /// The request was settled without a decision.
        #[serde(default)]
        expired: bool,
        /// The model that is asked in place of the human.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
        /// The model that decided in place of the human, and its reason.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decided_by: Option<(String, String)>,
    },
    /// Something a model did not want to decide alone.
    Decision {
        id: u64,
        by: String,
        question: String,
        /// Why neither it nor its role can decide.
        why: String,
        options: Vec<DecisionOption>,
        /// Position in the options.
        recommended: usize,
        /// Its work rests until then.
        blocking: bool,
        /// Who is asked: the human or a model.
        to: Sender,
        /// What models said when they passed it on.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notes: Vec<(String, String)>,
        verdict: Option<Verdict>,
        /// Nobody needs it any more.
        #[serde(default)]
        withdrawn: bool,
    },
    TurnEnded {
        status: TurnStatus,
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Tokens::is_empty")]
        tokens: Tokens,
    },
    Note {
        text: String,
    },
    /// What a task has changed in its own copy of the project.
    Changes {
        request: RequestId,
        /// Who gave the task.
        client: String,
        files: Vec<FileChange>,
        state: ChangesState,
        /// The client has not decided, or cannot. From then on the human is asked. Until then, they only may.
        #[serde(default)]
        left: bool,
    },
}

impl Entry {
    /// Whether the human still has to decide about it.
    pub fn is_open(&self) -> bool {
        match self {
            Entry::Approval { allowed, expired, .. } => allowed.is_none() && !expired,
            Entry::Changes { state, .. } => *state == ChangesState::Open,
            Entry::Decision { verdict, withdrawn, .. } => verdict.is_none() && !withdrawn,
            _ => false,
        }
    }

    /// The entry outside of the room it was made in: nothing to decide, no images, and no numbers that mean something
    /// else elsewhere. `None` if nothing of it is left.
    pub fn taken_out(mut self) -> Option<Self> {
        match &mut self {
            Entry::Input { request, images, .. } => (*request, *images) = (None, Vec::new()),
            Entry::Tool { ok, images, .. } => {
                images.clear();
                // It may have been cut off. Nothing is running any more.
                ok.get_or_insert(false);
            }
            Entry::Approval { allowed, expired, .. } => *expired |= allowed.is_none(),
            Entry::Decision { verdict, withdrawn, .. } => *withdrawn |= verdict.is_none(),
            // What it used was counted there.
            Entry::TurnEnded { tokens, .. } => *tokens = Tokens::default(),
            Entry::Image { .. } | Entry::Changes { .. } => return None,
            Entry::Message { .. } | Entry::Note { .. } => {}
        }
        Some(self)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub seq: Seq,
    pub agent: String,
    pub turn: u64,
    pub at: Millis,
    pub entry: Entry,
}

/// What a harness reports, independent of the vendor.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    Ready {
        session_id: Option<String>,
    },
    /// The requested choice applies, at startup or in response to [`AgentCommand::Configure`]. Names what the
    /// harness made of it, for the default as well.
    Configured(Choice),
    /// What the harness is using right now, for example after a reroute. Not an answer to a choice.
    Using(Choice),
    /// The requested choice is not possible. What applied before still applies.
    ChoiceRejected {
        reason: String,
    },
    /// This is how full the context window is.
    ContextUsed {
        percent: u8,
    },
    Limits(Vec<Limit>),
    /// Used since the last message of this kind. Comes before the end of the turn.
    TokensUsed(Tokens),
    /// The quota is used up. Further turns would only fail.
    LimitReached,
    /// Note for the human, for example a retry after a disruption.
    Notice {
        text: String,
    },
    TurnStarted,
    TextDelta {
        text: String,
    },
    Message {
        text: String,
    },
    ToolStarted {
        id: String,
        name: String,
        detail: String,
    },
    ToolFinished {
        id: String,
        ok: bool,
        output: String,
        images: Vec<ImageId>,
    },
    ApprovalRequested {
        id: String,
        title: String,
        detail: String,
    },
    ApprovalExpired {
        id: String,
    },
    /// A message came too late for the current turn.
    InjectRejected {
        text: String,
    },
    TurnFinished {
        status: TurnStatus,
        error: Option<String>,
    },
    Exited {
        error: Option<String>,
    },
}

/// What the hub asks of a harness.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentCommand {
    /// `write`: the agent may write in the project during this turn.
    /// `commands`: without `write`, the access level "full" still covers everything but changing files in the project.
    /// Only for helpers, see `Room::commands_like_lead`.
    /// `tree`: own copy of the project, in which it may write in any case.
    StartTurn {
        text: String,
        images: Vec<ImageId>,
        write: bool,
        commands: bool,
        tree: Option<PathBuf>,
    },
    Inject {
        text: String,
        images: Vec<ImageId>,
    },
    /// Applies from the next turn on. Only sent while none is running.
    Configure(Choice),
    /// What applies to turns the harness starts itself, for instance when a background command ends.
    Rights {
        write: bool,
    },
    /// Asks for the current quotas, which come back as [`AgentEvent::Limits`]. Must not use any of them. Programs
    /// that cannot say ignore it.
    AskLimits,
    Interrupt,
    AnswerApproval {
        id: String,
        allow: bool,
    },
    Shutdown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_variables_may_have_underscores() {
        let check = |name: &str| {
            Provider { id: "p".into(), base_url: "http://x/v1".into(), key_env: Some(name.into()) }.check(Lang::En)
        };
        for good in ["DEEPSEEK_API_KEY", "_KEY", "my_key_2"] {
            assert!(check(good).is_ok(), "{good}");
        }
        for bad in ["", "2_KEY", "MY-KEY", "MY KEY", "sk-abc_def"] {
            assert!(check(bad).is_err(), "{bad}");
        }
    }
}
