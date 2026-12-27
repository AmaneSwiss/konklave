//! Translates between the harnesses and the common event model.

mod abacus;
mod accounts;
mod acp;
mod antigravity;
mod chats;
mod claude;
mod codex;
mod history;
mod images;
mod opencode;
mod platform;
mod process;
mod sim;
pub mod templates;
mod vscode;

pub use accounts::{ACCOUNTS, sign_in, signed_in};
pub use chats::{Chat, ChatRef, Places, chats, continues, dialog, remove_chats};
pub use history::History;
pub use images::{Images, MAX_BYTES};
pub use platform::{find, private_dir, real_path, system_locale, write_private};

use anyhow::{Context, Result, bail};
use konklave_core::{
    Access, AgentCommand, AgentEvent, COMPACT, Choice, Lang, McpServer, ModelInfo, PromptLang, Provider, Tokens,
    human, prompt,
};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc;

/// Keeps chats without being a harness: VS Code.
pub use vscode::{NAME as VSCODE, erase, forget};

pub const HARNESSES: [&str; 6] = ["claude", "codex", "antigravity", "opencode", "abacus", "sim"];

/// Does this program take messages during a turn? The others only take them between two turns.
pub fn steerable(harness: &str) -> bool {
    acp::Agent::of(harness).is_none()
}

/// Can the program run a session without keeping a chat of it?
pub fn forgets(harness: &str) -> bool {
    matches!(harness, "claude" | "codex" | "sim")
}

/// What an adapter needs to start.
#[derive(Clone, Debug)]
pub struct Launch {
    pub name: String,
    pub harness: String,
    pub choice: Choice,
    pub access: Access,
    pub cwd: PathBuf,
    /// Folder that holds the own copies of the project. Every model may read there.
    pub copies: PathBuf,
    /// Address of the MCP endpoint in the hub.
    pub mcp_url: String,
    /// Identifies the agent to the hub. Never belongs in a log or on a command line.
    pub mcp_token: String,
    /// Folder for short-lived files with permissions 0700.
    pub runtime_dir: PathBuf,
    /// Earlier session of the harness that should be continued.
    pub resume: Option<String>,
    /// Exists for one task only. Programs that can do so keep no chat of it, see [`forgets`].
    pub fleeting: bool,
    /// Custom endpoint instead of the provider the harness normally uses.
    pub provider: Option<Provider>,
    /// Key for this endpoint. Like the token, it never belongs in a log or on a command line.
    pub key: Option<String>,
    /// MCP servers the human gave to this agent.
    pub servers: Vec<McpServer>,
    /// What the human wants it to focus on, in the same language.
    pub roles: Option<String>,
    /// Language of all control prompts to this agent.
    pub language: PromptLang,
    pub images: Images,
}

/// Name under which the models see the tools of the hub.
pub const MCP_NAME: &str = "konklave";
/// Query on the MCP endpoint: name images only as files, do not send them along.
pub const FILES_ONLY: &str = "images=files";
const MCP_TIMEOUT_S: u64 = 660;

pub type Events = mpsc::UnboundedSender<(String, AgentEvent)>;
pub type Commands = mpsc::UnboundedSender<AgentCommand>;

/// Starts the harness. Errors come back as [`AgentEvent::Exited`].
pub fn launch(launch: Launch, events: Events) -> Commands {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let name = launch.name.clone();
        let secrets = [Some(launch.mcp_token.clone()), launch.key.clone()];
        let out = Out { name: name.clone(), events: events.clone() };
        let result = match launch.harness.as_str() {
            "claude" => claude::run(launch, out, rx).await,
            "codex" => codex::run(launch, out, rx).await,
            "antigravity" => acp::run(acp::Agent::Antigravity, launch, out, rx).await,
            "opencode" => acp::run(acp::Agent::Opencode, launch, out, rx).await,
            "abacus" => abacus::run(launch, out, rx).await,
            "sim" => sim::run(launch, out, rx).await,
            other => Err(unknown(other)),
        };
        // Error output ends up in the history. Neither the token nor the key may ever appear there.
        let error = result.err().map(|e| hide(&format!("{e:#}"), &secrets));
        let _ = events.send((name, AgentEvent::Exited { error }));
    });
    tx
}

/// Only the Abacus CLI can connect a custom endpoint.
pub fn accepts_provider(harness: &str) -> bool {
    harness == "abacus"
}

/// Asks a program which models and effort levels it offers. Uses no quota.
pub async fn catalog(
    harness: &str,
    cwd: &Path,
    provider: Option<&Provider>,
    key: Option<&str>,
    runtime_dir: &Path,
) -> Result<Vec<ModelInfo>> {
    let ask = async {
        match harness {
            "claude" => claude::catalog(cwd).await,
            "codex" => codex::catalog(cwd).await,
            "antigravity" => acp::catalog(acp::Agent::Antigravity, cwd, runtime_dir).await,
            "opencode" => acp::catalog(acp::Agent::Opencode, cwd, runtime_dir).await,
            "abacus" => abacus::catalog(cwd, provider, key, runtime_dir).await,
            "sim" => Ok(sim::catalog()),
            other => bail!(unknown(other)),
        }
    };
    tokio::time::timeout(Duration::from_secs(40), ask).await.with_context(|| human!("program.no_models"))?
}

fn unknown(harness: &str) -> anyhow::Error {
    anyhow::anyhow!(human!("harness.unknown", name = harness, known = HARNESSES.join(", ")))
}

/// Reads `2027-01-11T23:55:40+00:00`. The programs always give times in UTC.
pub(crate) fn epoch_ms(text: &str) -> Option<u64> {
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<u64>().ok();
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let time = number(11, 13)? * 3600 + number(14, 16)? * 60 + number(17, 19)?;
    // Days since 1970 with a year that starts in March. That puts the leap day at the end.
    let (y, m) = if month > 2 { (year, month - 3) } else { (year.checked_sub(1)?, month + 9) };
    let days = (365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day).checked_sub(719_469)?;
    Some((days * 86_400 + time) * 1000)
}

/// Output of an adapter with a fixed sender.
struct Out {
    name: String,
    events: Events,
}

impl Out {
    fn send(&self, event: AgentEvent) {
        let _ = self.events.send((self.name.clone(), event));
    }
}

/// Role text at startup. Relations are in the situation report of every turn, because they can change.
fn role_text(launch: &Launch) -> String {
    let lang = launch.language;
    let pictures = if launch.provider.is_some() {
        prompt!(lang, "role.pictures_blind")
    } else {
        prompt!(lang, "role.pictures")
    };
    let shared = launch.images.shared().display();
    let language = Lang::from(lang).name(lang);
    let text = prompt!(
        lang,
        "role",
        name = launch.name,
        mcp = MCP_NAME,
        shared = shared,
        pictures = pictures,
        language = language
    );
    launch.roles.iter().fold(text, |text, roles| format!("{text}\n{roles}"))
}

/// Like [`redact`], for several secrets at once.
pub(crate) fn hide(text: &str, secrets: &[Option<String>]) -> String {
    let secrets = secrets.iter().flatten();
    secrets.fold(text.to_owned(), |text, secret| redact(&text, secret))
}

/// Removes the agent's own token and everything that looks like an authorization header or key.
fn redact(text: &str, token: &str) -> String {
    let text = if token.is_empty() { text.to_owned() } else { text.replace(token, "***") };
    let mut hide = false;
    let word = |word: &str| {
        let bare = word.trim_start_matches(['"', '\'', '=', ':']);
        let secret = std::mem::replace(&mut hide, bare.trim_end().eq_ignore_ascii_case("bearer"));
        let key = ["sk-", "ey"].iter().any(|p| bare.starts_with(p)) && bare.trim_end().len() > 20;
        if secret || key { format!("***{}", &word[word.trim_end().len()..]) } else { word.to_owned() }
    };
    text.split_inclusive(char::is_whitespace).map(word).collect()
}

/// Fill level of the context window.
fn percent(used: Option<u64>, window: Option<u64>) -> Option<u8> {
    let window = window.filter(|w| *w > 0)?;
    u8::try_from((used? * 100 / window).min(100)).ok()
}

/// Reports consumption, if there was any.
fn used(tokens: Tokens) -> Option<AgentEvent> {
    (!tokens.is_empty()).then_some(AgentEvent::TokensUsed(tokens))
}

/// The program summarizes the conversation, because the human wants it or because the context is full.
fn compacting(id: &str) -> AgentEvent {
    AgentEvent::ToolStarted { id: id.to_owned(), name: COMPACT.to_owned(), detail: String::new() }
}

fn compacted(id: &str, ok: bool, output: &str) -> AgentEvent {
    AgentEvent::ToolFinished { id: id.to_owned(), ok, output: output.to_owned(), images: vec![] }
}

/// The human asks for a compaction. All programs know this command.
fn asks_to_compact(text: &str) -> bool {
    text.trim() == "/compact"
}

/// Shortens long values for display.
fn clip(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((at, _)) => format!("{} …", &text[..at]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_never_reach_the_dialog() {
        let text = "Error at http://x?t=secret\nAuthorization: Bearer abc123 sk-proj-0123456789abcdefghij End";
        assert_eq!(redact(text, "secret"), "Error at http://x?t=***\nAuthorization: Bearer *** *** End");
    }

    #[test]
    fn the_context_is_never_fuller_than_full() {
        assert_eq!(percent(Some(50), Some(200)), Some(25));
        assert_eq!(percent(Some(500), Some(200)), Some(100));
        assert_eq!((percent(None, Some(1)), percent(Some(1), Some(0))), (None, None));
    }
}
