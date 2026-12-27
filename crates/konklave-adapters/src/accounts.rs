//! Signing in to the programs.
//!
//! Every program does that itself, in the browser or in a window of its own. Konklave only starts its command and asks afterwards whether it
//! worked. It never sees credentials.

use crate::antigravity;
use crate::platform::find;
use crate::process::without_session;
use crate::{opencode, redact, sim, unknown};
use anyhow::{Context, Result, bail};
use konklave_core::human;
use serde_json::Value;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

/// Programs whose sign-in can be started from the outside.
pub const ACCOUNTS: [&str; 6] = ["claude", "codex", "antigravity", "opencode", "abacus", "sim"];

const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// Enough to look for a password or a second device.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(600);

/// Name of the program that belongs to a harness.
fn program(harness: &str) -> &str {
    match harness {
        "abacus" => crate::abacus::PROGRAM,
        other => crate::acp::Agent::of(other).map_or(other, |agent| agent.program()),
    }
}

fn command(harness: &str, args: &[&str]) -> Result<Command> {
    let program = program(harness);
    let file = find(program).with_context(|| human!("template.not_installed", program = program))?;
    let mut command = Command::new(file);
    command.args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    without_session(&mut command);
    Ok(command)
}

/// Asks the program whether somebody is signed in. Uses no quota.
pub async fn signed_in(harness: &str) -> Result<bool> {
    let args: &[&str] = match harness {
        "claude" => &["auth", "status"],
        "codex" => &["login", "status"],
        "antigravity" => &["login", "--status"],
        // An account is one way of several to reach a model there. Without one, opencode still works.
        "opencode" => {
            let answer = timeout(CHECK_TIMEOUT, opencode::signed_in()).await;
            return answer.with_context(|| human!("program.silent"))?;
        }
        "abacus" => &["auth", "status"],
        "sim" => return Ok(sim::signed_in()),
        other => bail!(unknown(other)),
    };
    let mut command = command(harness, args)?;
    if harness == "antigravity" {
        antigravity::for_status(&mut command);
    }
    let output = command.stdin(Stdio::null()).output();
    let output = timeout(CHECK_TIMEOUT, output).await.with_context(|| human!("program.silent"))??;
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    let answer = if harness == "claude" {
        let status: Option<Value> = serde_json::from_slice(&output.stdout).ok();
        status.and_then(|s| s["loggedIn"].as_bool())
    } else if harness == "antigravity" {
        // Only the exit code tells. Anything but 0 and 1 is a disruption.
        output.status.code().filter(|code| *code <= 1).map(|code| code == 0)
    } else if harness == "abacus" {
        // The exit code is the same in both cases.
        if text.contains("Method:") { Some(true) } else { signed_out(&text).then_some(false) }
    } else if output.status.success() {
        Some(true)
    } else {
        signed_out(&text).then_some(false)
    };
    answer.with_context(|| human!("account.unclear", reason = reason(text.lines())))
}

/// Starts the sign-in of the program and waits until it is done. `link` receives the page, in case the browser did
/// not open. Whoever drops the future ends the program. `data_dir`: folder of Konklave.
pub async fn sign_in(
    harness: &str,
    data_dir: &Path,
    link: impl Fn(String) + Clone + Send + 'static,
) -> Result<()> {
    let args: &[&str] = match harness {
        "claude" => &["auth", "login"],
        "codex" | "antigravity" => &["login"],
        // Both ask in the terminal what to sign in to.
        "abacus" | "opencode" => return in_window(harness, &["auth", "login"], data_dir).await,
        "sim" => return sim::sign_in(link).await,
        other => bail!(unknown(other)),
    };
    let mut command = command(harness, args)?;
    if harness == "antigravity" {
        antigravity::for_sign_in(&mut command, data_dir)?;
    }
    let mut child = command
        .stdin(Stdio::piped())
        .spawn()
        .with_context(|| human!("program.not_started", program = program(harness)))?;
    // Claude Code also accepts a code here. A closed input could look like a refusal.
    let _input = child.stdin.take();
    let lines = Arc::new(Mutex::new(Vec::new()));
    // Ends with this future, even if the browser has inherited the output and keeps it open.
    let mut readers = JoinSet::new();
    readers.spawn(read(child.stdout.take().context("no output")?, lines.clone(), link.clone()));
    readers.spawn(read(child.stderr.take().context("no error output")?, lines.clone(), link));
    let status = timeout(SIGN_IN_TIMEOUT, child.wait()).await.with_context(|| human!("account.timeout"))??;
    if status.success() {
        return Ok(());
    }
    // The last lines may still be on their way.
    let _ = timeout(Duration::from_millis(500), async { while readers.join_next().await.is_some() {} }).await;
    let lines = lines.lock().map(|l| l.clone()).unwrap_or_default();
    let reason = reason(lines.iter().map(String::as_str));
    bail!(human!("account.failed", reason = if reason.is_empty() { status.to_string() } else { reason }))
}

/// The Abacus CLI and opencode only sign in inside of a terminal. They get a window of their own, and the human
/// continues there. The window stays if somebody drops the future.
#[cfg(windows)]
async fn in_window(harness: &str, args: &[&str], _: &Path) -> Result<()> {
    let name = program(harness);
    let file = find(name).with_context(|| human!("template.not_installed", program = name))?;
    let mut command = Command::new("cmd");
    // The first quoted word is the title of the window.
    command.raw_arg(format!(r#"/d /c start "{name}" /wait "{}" {}"#, file.display(), args.join(" ")));
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    without_session(&mut command);
    let mut child = command.spawn().with_context(|| human!("program.not_started", program = name))?;
    timeout(SIGN_IN_TIMEOUT, child.wait()).await.with_context(|| human!("account.timeout"))??;
    // The exit code says nothing here.
    if signed_in(harness).await? { Ok(()) } else { bail!(human!("account.closed")) }
}

/// Terminals and what they want to see before a command. The first one starts the terminal that the human has chosen.
#[cfg(target_os = "linux")]
const TERMINALS: [(&str, &[&str]); 9] = [
    ("xdg-terminal-exec", &[]),
    ("ptyxis", &["--"]),
    ("gnome-terminal", &["--"]),
    ("konsole", &["-e"]),
    ("xfce4-terminal", &["-x"]),
    ("kitty", &[]),
    ("alacritty", &["-e"]),
    ("foot", &[]),
    ("x-terminal-emulator", &["-e"]),
];

/// Runs the command in its arguments and creates the file `$0` at the end, also when the window is closed. After an
/// error, the window waits for the Enter key, so that the message can be read.
#[cfg(target_os = "linux")]
const IN_TERMINAL: &str = r#"trap 'exit 1' HUP TERM; trap ': > "$0"' EXIT; "$@" || read -r _"#;

/// Like under Windows. Most terminals hand the window to a process that runs already and end at once, so a file tells
/// when the command is done.
#[cfg(target_os = "linux")]
async fn in_window(harness: &str, args: &[&str], data_dir: &Path) -> Result<()> {
    let name = program(harness);
    let file = find(name).with_context(|| human!("template.not_installed", program = name))?;
    let by_hand = || human!("account.terminal", command = format!("{} {}", file.display(), args.join(" ")));
    let screen = ["WAYLAND_DISPLAY", "DISPLAY"].iter().any(|name| std::env::var_os(name).is_some());
    let mut terminals = TERMINALS.iter().filter_map(|(name, before)| Some((find(name)?, before)));
    let Some((terminal, before)) = terminals.next().filter(|_| screen) else { bail!(by_hand()) };
    crate::private_dir(data_dir)?;
    let done = data_dir.join(format!("sign-in-{harness}-{}", std::process::id()));
    let _ = std::fs::remove_file(&done);
    let mut command = Command::new(terminal);
    command.args(*before).args(["sh", "-c", IN_TERMINAL]).arg(&done).arg(&file).args(args);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    without_session(&mut command);
    let mut child = command.spawn().with_context(by_hand)?;
    let closed = async {
        while !done.exists() {
            if child.try_wait()?.is_some_and(|status| !status.success()) {
                bail!(by_hand());
            }
            sleep(Duration::from_millis(300)).await;
        }
        Ok(())
    };
    let result = timeout(SIGN_IN_TIMEOUT, closed).await;
    let _ = std::fs::remove_file(&done);
    result.with_context(|| human!("account.timeout"))??;
    // The exit code says nothing here.
    if signed_in(harness).await? { Ok(()) } else { bail!(human!("account.closed")) }
}

#[cfg(not(any(windows, target_os = "linux")))]
async fn in_window(harness: &str, args: &[&str], _: &Path) -> Result<()> {
    bail!(human!("account.terminal", command = format!("{} {}", program(harness), args.join(" "))))
}

async fn read(stream: impl AsyncRead + Unpin, lines: Arc<Mutex<Vec<String>>>, link: impl Fn(String)) {
    let mut stream = BufReader::new(stream).lines();
    while let Ok(Some(line)) = stream.next_line().await {
        match page(&line) {
            Some(url) => link(url.to_owned()),
            None => drop(lines.lock().map(|mut l| l.push(line))),
        }
    }
}

fn signed_out(text: &str) -> bool {
    let text = text.to_lowercase();
    ["not logged in", "not authenticated", "not signed in", "no active session"]
        .iter()
        .any(|words| text.contains(words))
}

/// The address of the sign-in page in a line. Only `https`, because the human is going to click it.
fn page(line: &str) -> Option<&str> {
    line.split_whitespace().find(|word| word.starts_with("https://"))
}

/// The last lines of the output, without anything that could be a secret.
fn reason<'a>(lines: impl Iterator<Item = &'a str>) -> String {
    let lines: Vec<_> = lines.map(str::trim).filter(|l| !l.is_empty() && !l.contains("://")).collect();
    redact(&lines[lines.len().saturating_sub(3)..].join(" "), "")
}

/// A moment in which the human could still change their mind, for the made-up program.
pub(crate) async fn pause() {
    sleep(Duration::from_millis(700)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_found_and_stays_out_of_the_reason() {
        assert_eq!(
            page("https://claude.ai/oauth/authorize?code=true"),
            Some("https://claude.ai/oauth/authorize?code=true")
        );
        assert_eq!(page("Starting local login server on http://localhost:1455."), None);
        let lines = ["Opening browser", "", "visit https://x.example/?state=1", "Login failed", "Bearer abc"];
        assert_eq!(reason(lines.into_iter()), "Opening browser Login failed Bearer ***");
    }
}
