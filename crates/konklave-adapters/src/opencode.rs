//! What opencode is asked besides its sessions: its chats, one of them, how full it is, and the sign-in.
//!
//! Its version decides how, never an attempt. Version 2 dropped `db` and `export`, and takes a word that is no command
//! for a folder to open. It also answers through a server in the background, which every command would start and leave
//! behind, so all of them get one of their own.

use crate::chats::{Chat, Places, title_of};
use crate::history::{self, History};
use crate::platform::{private_dir, program, write_private};
use crate::process::without_session;
use crate::{Launch, acp, percent};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::process::Command;

pub const PROGRAM: &str = "opencode";
/// Option of version 2 for a server that ends with the command.
const ALONE: &str = "--standalone";

fn command(args: &[&str]) -> Command {
    let mut command = Command::new(program(PROGRAM));
    command.args(args).stdin(Stdio::null()).kill_on_drop(true);
    without_session(&mut command);
    command
}

/// `opencode v2.6.7`, before version 2 only `1.19.6`.
async fn is_v2() -> Result<bool> {
    let output = command(&["--version"]).output().await?;
    let text = String::from_utf8_lossy(&output.stdout);
    major(&text).map(|major| major >= 2).with_context(|| format!("opencode --version: {}", text.trim()))
}

fn major(version: &str) -> Option<u32> {
    let number = version.trim().rsplit(' ').next()?.trim_start_matches('v');
    number.split('.').next()?.parse().ok()
}

/// Whether an account or a key is set up.
pub async fn signed_in() -> Result<bool> {
    let v2 = is_v2().await?;
    let args: &[&str] = if v2 { &[ALONE, "auth", "list", "--format", "json"] } else { &["auth", "list"] };
    let output = command(args).output().await?;
    if !output.status.success() {
        bail!("opencode auth list: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    if v2 {
        let accounts: Value = serde_json::from_slice(&output.stdout)?;
        return Ok(accounts.as_array().is_some_and(|accounts| !accounts.is_empty()));
    }
    let text = [output.stdout, output.stderr].concat();
    Ok(!String::from_utf8_lossy(&text).contains("No authenticated"))
}

/// Removes a chat, with those of its sub-agents.
pub async fn delete(cwd: &Path, id: &str) -> Result<()> {
    let args: &[&str] = &[ALONE, "session", "delete", id];
    let output = command(if is_v2().await? { args } else { &args[1..] }).current_dir(cwd).output().await?;
    if output.status.success() {
        return Ok(());
    }
    bail!("opencode session delete: {}", String::from_utf8_lossy(&output.stderr).trim())
}

/// What a command of opencode prints. Through a pipe, opencode loses the end of long answers (1.19), so they go through
/// a file.
async fn ask(places: &Places, args: &[&str]) -> Result<Value> {
    private_dir(&places.rooms)?;
    let text = output(&places.cwd, &places.rooms, args).await?;
    // Without any chat it prints nothing at all.
    if text.trim_ascii().is_empty() { Ok(Value::Null) } else { Ok(serde_json::from_slice(&text)?) }
}

async fn output(cwd: &Path, dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    static FILES: AtomicU64 = AtomicU64::new(0);
    let name = format!("opencode-{}-{}.json", std::process::id(), FILES.fetch_add(1, Ordering::Relaxed));
    let file = write_private(dir, &name, "")?;
    let work = async {
        let mut command = command(args);
        command.current_dir(cwd);
        // Not `output()`, which always replaces the file by a pipe.
        let child = command.stdout(std::fs::File::create(&file)?).stderr(Stdio::piped()).spawn()?;
        let output = child.wait_with_output().await?;
        if !output.status.success() {
            bail!("opencode {}: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim());
        }
        Ok(std::fs::read(&file)?)
    };
    let result = work.await;
    let _ = std::fs::remove_file(&file);
    result
}

/// How full the context of a session was after its last answer.
pub async fn fill_level(launch: &Launch, session: &str) -> Result<Option<u8>> {
    if !session.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!("unexpected session id");
    }
    let (cwd, dir) = (&launch.cwd, &launch.runtime_dir);
    if is_v2().await? {
        let session = format!("sessionID={session}");
        let args = [ALONE, "api", "experimental.session.contextUsage", "--param", &session];
        let usage: Value = serde_json::from_slice(&output(cwd, dir, &args).await?)?;
        let window = &usage["data"]["window"];
        return Ok(percent(window["measured"].as_u64().filter(|used| *used > 0), window["limit"].as_u64()));
    }
    // Aborted answers count nothing.
    let query = format!(
        "SELECT data FROM message WHERE session_id = '{session}' AND json_extract(data, '$.role') = 'assistant' \
         AND json_extract(data, '$.tokens.input') + json_extract(data, '$.tokens.cache.read') > 0 \
         ORDER BY time_created DESC LIMIT 1"
    );
    let rows = output(cwd, dir, &["db", &query, "--format", "json"]).await?;
    let rows: Value = serde_json::from_slice(&rows)?;
    let last: Value = serde_json::from_str(rows[0]["data"].as_str().context("no answer yet")?)?;
    let provider = last["providerID"].as_str().unwrap_or_default();
    let models = output(cwd, dir, &["models", provider, "--verbose"]).await?;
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

/// Chats of all projects. Before version 2, the ACP server only named the newest hundred, and `session list` only names
/// those of the project in which it runs. Those of sub-agents belong to another chat and go with it.
pub async fn chats(places: &Places) -> Result<Vec<Chat>> {
    if is_v2().await? {
        return acp::chats_of_opencode(&places.cwd).await;
    }
    let query = "SELECT id, title, time_updated AS updated, directory FROM session WHERE parent_id IS NULL";
    let all = ask(places, &["db", query, "--format", "json"]).await?;
    let chat = |session: &Value| Chat {
        id: session["id"].as_str().unwrap_or_default().to_owned(),
        title: title_of(session["title"].as_str().unwrap_or_default()),
        updated_at: session["updated"].as_u64().unwrap_or(0),
        own: false,
        project: session["directory"].as_str().unwrap_or_default().to_owned(),
        trace_of: None,
    };
    Ok(all.as_array().into_iter().flatten().map(chat).collect())
}

pub async fn dialog(places: &Places, id: &str) -> Result<History> {
    let args: &[&str] = if is_v2().await? { &[ALONE, "session", "export", id] } else { &["export", id] };
    Ok(history::opencode(&ask(places, args).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_version_is_read_in_both_spellings() {
        assert_eq!((major("opencode v2.6.7\n"), major("1.19.6\n"), major("")), (Some(2), Some(1), None));
    }

    #[test]
    fn the_last_answer_tells_how_full_the_context_is() {
        let models =
            "x/qwen-large\n{\n  \"limit\": {\"context\": 10}\n}\nx/qwen\n{\n  \"limit\": {\"context\": 1000}\n}\n";
        let mut last =
            json!({"providerID": "x", "modelID": "qwen", "tokens": {"input": 100, "cache": {"read": 300}}});
        assert_eq!(filled(&last, models), Some(40));
        assert_eq!(filled(&last, "y/other\n{}\n"), None);
        last["summary"] = json!(true);
        assert_eq!(filled(&last, models), None);
    }
}
