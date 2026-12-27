//! Starting Antigravity: the folder it gets in place of `~/.gemini`, and where its sign-in is.
//!
//! The sign-in is the one of the human, as with the other programs: whoever is signed in in the terminal is signed in
//! here. Antigravity keeps it in the keyring of the system, or in a file in `~/.gemini` if it cannot use the keyring.
//!
//! On Linux, signing in from Konklave chooses the file, and an existing file comes first. Right after logging in to the
//! computer the keyring may not answer yet, and Antigravity would count as signed out. It has no option for that, so
//! Konklave makes it believe that there is no keyring. Links lead from its folder to the file. Konklave never opens it.

use crate::chats::{Chat, changed_at, is_id, lines, title_of};
use crate::platform::{private_dir, program};
use crate::process::JsonProcess;
use crate::{history, vscode};
use anyhow::{Context, Result, bail};
use konklave_core::{Entry, human};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

pub const PROGRAM: &str = "agy";
pub const NAME: &str = "Antigravity";

const FILES: bool = cfg!(target_os = "linux");
/// What belongs to a sign-in in files. The last one is only a mark: if it is there, the second one counts.
const SIGN_IN: [&str; 3] =
    ["antigravity-oauth-token", "antigravity-oauth-token-unified", "antigravity-oauth-token-unified-session"];
/// Folder for the files of the CLI, in `~/.gemini` and in what stands in for it.
const CLI: &str = "antigravity-cli";
/// Folder for the chats in there.
const CHATS: &str = "conversations";
/// Folder in the folder of a room that stands in for `~/.gemini`.
pub const OWN: &str = "antigravity";

/// Makes Antigravity ask before it writes. Konklave answers by the right to write.
const SETTINGS: &str = r#"{"permissions": {"ask": ["write_file(*)"]}}"#;

/// Antigravity leaves this note once the keyring did not answer. For an hour it then no longer looks there, and would
/// miss even a new sign-in.
const KEYRING_NOTE: &str = "cache/antigravity-keyring-unavailable";

/// In a session over SSH, Antigravity leaves the keyring alone. Unlike a wrong address of the bus, this does not take
/// the keyring from the commands it runs.
const REMOTE: (&str, &str) = ("SSH_CONNECTION", "127.0.0.1 1 127.0.0.1 22");

/// Opens the sign-in page with the environment of the human. Otherwise it could not reach a browser that is
/// already open.
const BROWSER: &str = r#"#!/bin/sh
back() {
    if [ -n "$2" ]; then export "$1=$2"; else unset "$1"; fi
}
back PATH "$KONKLAVE_PATH"
back BROWSER "$KONKLAVE_BROWSER"
back DBUS_SESSION_BUS_ADDRESS "$KONKLAVE_DBUS_SESSION_BUS_ADDRESS"
exec xdg-open "$@"
"#;

/// What the sign-in changes in the environment, and `BROWSER` puts back.
const CHANGED: [&str; 3] = ["PATH", "BROWSER", "DBUS_SESSION_BUS_ADDRESS"];

/// Where the human's own Antigravity keeps its files, if the sign-in is among them.
fn signed_in_by_file() -> Option<PathBuf> {
    let folder = std::env::home_dir()?.join(".gemini").join(CLI);
    (FILES && has_sign_in(&folder)).then_some(folder)
}

fn has_sign_in(folder: &Path) -> bool {
    SIGN_IN[..2].iter().any(|name| folder.join(name).exists())
}

/// Makes `folder` use the sign-in in `from`. Without one there, what is left of an earlier one goes.
#[cfg(unix)]
fn link(folder: &Path, from: Option<&Path>) -> Result<()> {
    for name in SIGN_IN {
        let link = folder.join(name);
        match from.map(|from| from.join(name)).filter(|file| file.exists()) {
            Some(file) if std::fs::read_link(&link).is_ok_and(|to| to == file) => {}
            Some(file) => {
                // Antigravity may have put a renewed sign-in in place of the link. The next start renews it again.
                let new = folder.join(format!("{name}.{}.new", std::process::id()));
                let _ = std::fs::remove_file(&new);
                std::os::unix::fs::symlink(file, &new)?;
                std::fs::rename(new, link)?;
            }
            None => remove(&link)?,
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn link(_: &Path, _: Option<&Path>) -> Result<()> {
    Ok(())
}

fn remove(file: &Path) -> Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

fn prepare(home: &Path) -> Result<()> {
    let folder = home.join(CLI);
    private_dir(&folder)?;
    let settings = folder.join("settings.json");
    // Others may be starting with the same file right now. They must never see it without the rule.
    if std::fs::read_to_string(&settings).ok().as_deref() != Some(SETTINGS) {
        let new = folder.join(format!("settings.{}.new", std::process::id()));
        std::fs::write(&new, SETTINGS)?;
        std::fs::rename(new, settings)?;
    }
    remove(&folder.join(KEYRING_NOTE))
}

/// The program as an ACP server. `home`: folder that stands in for `~/.gemini`.
pub fn serve(cwd: &Path, home: &Path) -> Result<JsonProcess> {
    prepare(home)?;
    let mut command = Command::new(program(PROGRAM));
    command.arg("acp").arg("--gemini-dir").arg(home).current_dir(cwd);
    let files = signed_in_by_file();
    if FILES {
        link(&home.join(CLI), files.as_deref())?;
    }
    if files.is_some() {
        command.env(REMOTE.0, REMOTE.1);
    }
    JsonProcess::spawn(NAME, command)
}

/// The program as the human uses it in the terminal. Only to ask for their chats.
pub fn serve_human(cwd: &Path) -> Result<JsonProcess> {
    let mut command = Command::new(program(PROGRAM));
    command.arg("acp").current_dir(cwd);
    for_status(&mut command);
    JsonProcess::spawn(NAME, command)
}

/// Every folder with chats, and whether it is one of Konklave. `rooms`: folder with the folders of all rooms.
pub fn folders(rooms: &Path) -> Vec<(PathBuf, bool)> {
    let human = std::env::home_dir().map(|home| (home.join(".gemini"), false));
    let own = std::fs::read_dir(rooms).into_iter().flatten().flatten().map(|room| (room.path().join(OWN), true));
    let filled = |folder: &Path| {
        std::fs::read_dir(folder.join(CLI).join(CHATS)).is_ok_and(|mut chats| chats.next().is_some())
    };
    human.into_iter().chain(own).filter(|(folder, _)| filled(folder)).collect()
}

/// Whether the chat is in this folder.
pub fn holds(folder: &Path, id: &str) -> bool {
    folder.join(CLI).join(CHATS).join(format!("{id}.db")).is_file()
}

/// The chats in this folder, from its files. Antigravity names them only while it is signed in, and leaves out those
/// that nobody has written in.
pub fn kept(folder: &Path, own: bool) -> Vec<Chat> {
    let cli = folder.join(CLI);
    let projects = projects(&cli).unwrap_or_else(|e| {
        tracing::warn!("{}: {e:#}", cli.display());
        HashMap::new()
    });
    let files = std::fs::read_dir(cli.join(CHATS)).into_iter().flatten().flatten().map(|file| file.path());
    let chat = |file: PathBuf| {
        let id = file.file_stem()?.to_str().filter(|id| is_id(id))?.to_owned();
        if file.extension().is_none_or(|ending| ending != "db") {
            return None;
        }
        let project = projects.get(&id).cloned().unwrap_or_default();
        Some(Chat {
            title: first_words(folder, &id).unwrap_or_default(),
            updated_at: changed_at(&file),
            own,
            project,
            trace_of: None,
            id,
        })
    };
    files.filter_map(chat).collect()
}

/// Folder in which each chat was started.
fn projects(cli: &Path) -> Result<HashMap<String, String>> {
    let index = cli.join("conversation_summaries.db");
    if !index.is_file() {
        return Ok(HashMap::new());
    }
    let db = vscode::open(&index)?;
    let mut query = db.prepare("SELECT conversation_id, workspace_uris FROM conversation_summaries")?;
    let rows = query.query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?;
    let first = |folders: String| {
        let folders: Vec<String> = serde_json::from_str(&folders).unwrap_or_default();
        folders.first().map(|folder| vscode::path_of(folder)).unwrap_or_default()
    };
    Ok(rows.map(|row| row.map(|(id, folders)| (id, first(folders)))).collect::<Result<_, _>>()?)
}

fn first_words(folder: &Path, id: &str) -> Option<String> {
    let said = history::antigravity(lines(&transcript_in(folder, id)?).ok()?);
    said.into_iter().find_map(|(_, entry)| match entry {
        Entry::Input { text, .. } => Some(title_of(&text)).filter(|title| !title.is_empty()),
        _ => None,
    })
}

/// What was said in a chat, as Antigravity itself writes it down.
pub fn transcript(id: &str, rooms: &Path) -> Option<PathBuf> {
    let (folder, _) = folders(rooms).into_iter().find(|(folder, _)| holds(folder, id))?;
    transcript_in(&folder, id)
}

fn transcript_in(folder: &Path, id: &str) -> Option<PathBuf> {
    let logs = folder.join(CLI).join("brain").join(id).join(".system_generated/logs");
    ["transcript_full.jsonl", "transcript.jsonl"]
        .into_iter()
        .map(|name| logs.join(name))
        .find(|file| file.is_file())
}

/// Antigravity removes the chats of the human itself, except for the record of what was said. Its command does not know
/// the folders of Konklave, so everything in there is removed here.
pub async fn remove_chat(id: &str, rooms: &Path) -> Result<()> {
    let found = folders(rooms).into_iter().find(|(folder, _)| holds(folder, id));
    let (folder, own) = found.with_context(|| human!("chat.unknown"))?;
    let cli = folder.join(CLI);
    // The main file goes last. If something fails before, the chat stays visible and can be tried again.
    crate::chats::delete(&cli.join("brain").join(id))?;
    crate::chats::delete(&cli.join("annotations").join(format!("{id}.pbtxt")))?;
    if !own {
        let mut command = Command::new(program(PROGRAM));
        command.args(["conversations", "clean", "--yes", id]).stdin(Stdio::null()).kill_on_drop(true);
        let output = command.output().await?;
        if !output.status.success() {
            bail!("agy conversations clean: {}", String::from_utf8_lossy(&output.stderr).trim());
        }
        return Ok(());
    }
    for end in ["-wal", "-shm", ""] {
        crate::chats::delete(&cli.join(CHATS).join(format!("{id}.db{end}")))?;
    }
    Ok(())
}

/// Lets `agy login --status` look where [`serve`] does.
pub fn for_status(command: &mut Command) {
    if signed_in_by_file().is_some() {
        command.env(REMOTE.0, REMOTE.1);
    }
}

/// Lets `agy login` put the sign-in into the file. Not with `REMOTE`: then it would ask for a code instead of using
/// the browser. `data_dir`: folder of Konklave.
pub fn for_sign_in(command: &mut Command, data_dir: &Path) -> Result<()> {
    if !FILES {
        return Ok(());
    }
    let tools = data_dir.join("browser");
    private_dir(&tools)?;
    write_script(&tools.join("xdg-open"))?;
    for name in CHANGED {
        command.env(format!("KONKLAVE_{name}"), std::env::var_os(name).unwrap_or_default());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(std::iter::once(tools).chain(std::env::split_paths(&path)))?;
    command.env("PATH", path).env_remove("BROWSER");
    // Nobody answers there, so Antigravity takes the file.
    command.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null");
    Ok(())
}

fn write_script(file: &Path) -> Result<()> {
    std::fs::write(file, BROWSER)?;
    #[cfg(unix)]
    std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap();
        root.join("target/tests").join(name)
    }

    #[test]
    fn every_start_has_the_rule_and_looks_into_the_keyring_again() {
        let home = folder("antigravity-home");
        let (note, settings) =
            (home.join("antigravity-cli").join(KEYRING_NOTE), home.join("antigravity-cli/settings.json"));
        std::fs::create_dir_all(note.parent().unwrap()).unwrap();
        std::fs::write(&note, "2026-12-18T09:29:47Z").unwrap();
        std::fs::write(&settings, "{}").unwrap();
        prepare(&home).unwrap();
        assert!(!note.exists());
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), SETTINGS);
        prepare(&home).expect("usually there is no note");
    }

    #[cfg(unix)]
    #[test]
    fn the_sign_in_of_the_human_is_linked_and_goes_with_it() {
        let root = folder("antigravity-link");
        let _ = std::fs::remove_dir_all(&root);
        let (human, own) = (root.join("human"), root.join("own"));
        std::fs::create_dir_all(&human).unwrap();
        std::fs::create_dir_all(&own).unwrap();
        let [token, unified, mark] = SIGN_IN;
        std::fs::write(human.join(mark), "").unwrap();
        assert!(!has_sign_in(&human), "the mark alone is not a sign-in");
        std::fs::write(human.join(unified), "made-up").unwrap();
        assert!(has_sign_in(&human));
        // A renewed sign-in that Antigravity left in place of the link.
        std::fs::write(own.join(unified), "renewed").unwrap();
        for _ in 0..2 {
            link(&own, Some(&human)).unwrap();
            assert_eq!(std::fs::read_link(own.join(unified)).unwrap(), human.join(unified));
            assert!(own.join(mark).exists() && !own.join(token).exists());
        }
        link(&own, None).unwrap();
        assert_eq!(std::fs::read_dir(&own).unwrap().count(), 0, "signed out there means signed out here");
        assert!(human.join(unified).exists());
    }

    #[tokio::test]
    async fn a_chat_in_the_folder_of_a_room_goes_with_all_its_files() {
        let rooms = folder("antigravity-rooms");
        let _ = std::fs::remove_dir_all(&rooms);
        let cli = rooms.join("a").join(OWN).join(CLI);
        for id in ["one", "two"] {
            let logs = cli.join("brain").join(id).join(".system_generated/logs");
            std::fs::create_dir_all(&logs).unwrap();
            std::fs::create_dir_all(cli.join(CHATS)).unwrap();
            let said = r#"{"type": "USER_INPUT", "content": "<USER_REQUEST>\nHello\nyou\n</USER_REQUEST>"}"#;
            std::fs::write(logs.join("transcript.jsonl"), said).unwrap();
            std::fs::write(cli.join(CHATS).join(format!("{id}.db")), "").unwrap();
        }
        let index = rusqlite::Connection::open(cli.join("conversation_summaries.db")).unwrap();
        index
            .execute_batch(
                r#"CREATE TABLE conversation_summaries (conversation_id TEXT, workspace_uris TEXT);
                   INSERT INTO conversation_summaries VALUES ('one', '["file:///a%20b","file:///c"]'), ('gone', '');"#,
            )
            .unwrap();
        std::fs::write(cli.join(CHATS).join("one.db-wal"), "").unwrap();
        let mut found: Vec<_> = kept(&rooms.join("a").join(OWN), true)
            .into_iter()
            .map(|chat| (chat.id, chat.title, chat.project))
            .collect();
        found.sort();
        let chat = |id: &str, project: String| (id.to_owned(), "Hello".to_owned(), project);
        assert_eq!(found, [chat("one", vscode::path_of("file:///a%20b")), chat("two", String::new())]);
        assert!(transcript("one", &rooms).is_some());
        remove_chat("one", &rooms).await.unwrap();
        assert!(remove_chat("one", &rooms).await.is_err(), "it is gone");
        assert!(!cli.join("brain/one").exists() && cli.join("brain/two").exists());
        assert!(holds(&rooms.join("a").join(OWN), "two"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_browser_gets_the_environment_of_the_human_back() {
        let data = folder("antigravity-sign-in");
        let mut command = Command::new("agy");
        for_sign_in(&mut command, &data).unwrap();
        let set = |name: &str| {
            let mut all = command.as_std().get_envs();
            all.find(|(key, _)| *key == name).and_then(|(_, value)| value).map(|v| v.to_str().unwrap().to_owned())
        };
        assert_eq!(set("HOME"), None, "the file belongs into the folder of the human");
        // A browser that only tells what it sees.
        let tools = data.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        let browser = tools.join("xdg-open");
        let tell = "#!/bin/sh\necho \"${BROWSER-none}|$DBUS_SESSION_BUS_ADDRESS|$1\"\n";
        std::fs::write(&browser, tell).unwrap();
        std::fs::set_permissions(&browser, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let script = set("PATH").unwrap().split(':').next().unwrap().to_owned() + "/xdg-open";
        let output = std::process::Command::new("/bin/sh")
            .args([&script, "https://x.example/?a=1&b=2"])
            .env("KONKLAVE_PATH", format!("{}:/usr/bin:/bin", tools.display()))
            .env("KONKLAVE_BROWSER", "")
            .env("KONKLAVE_DBUS_SESSION_BUS_ADDRESS", "unix:path=/bus")
            .output()
            .unwrap();
        let seen = String::from_utf8(output.stdout).unwrap();
        assert_eq!(seen, "none|unix:path=/bus|https://x.example/?a=1&b=2\n");
    }
}
