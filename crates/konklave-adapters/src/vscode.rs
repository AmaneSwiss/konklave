//! Chats of VS Code. It is no harness. What is to disappear from the list of its agent host, it removes itself. For chats of
//! its own kind it has no such request, so their files are removed here, but only while it is closed.
//!
//! It keeps two kinds. Those of its own chat (Copilot) are files, one per chat, in the storage of the workspace. Besides,
//! its agent host lists the sessions of Claude Code, Codex and the Copilot CLI that it has seen anywhere, also those of
//! Konklave. The list has only title, folder and time, and it keeps an entry when the program no longer has the chat.
//!
//! While VS Code runs, its agent host takes requests from other programs of the same user (Agent Host Protocol, JSON-RPC over
//! a WebSocket). Where it listens is in a folder that is meant for that, the same that `code agent endpoints` prints.

use crate::chats::{Chat, delete, is_id, is_report, lines, title_of};
use crate::clip;
use crate::history::{self, History};
use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use konklave_core::{Millis, human};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

/// Name among the harnesses in the list of chats.
pub const NAME: &str = "vscode";
/// Folders of the editions that share this layout.
const EDITIONS: [&str; 3] = ["Code", "Code - Insiders", "VSCodium"];

pub fn chats() -> Result<Vec<Chat>> {
    let mut found = Vec::new();
    for user in users() {
        found.extend(listed(&user)?);
        for store in stores(&user) {
            // One broken workspace should not hide the others.
            let chats = store.chats().inspect_err(|e| tracing::warn!("{}: {e:#}", store.index.display()));
            found.extend(chats.unwrap_or_default());
        }
    }
    Ok(found)
}

pub fn dialog(id: &str) -> Result<History> {
    let stores = users().into_iter().flat_map(|user| stores(&user));
    let file = stores.into_iter().find_map(|store| store.file(id)).with_context(|| human!("chat.unknown"))?;
    Ok(history::vscode(&state(&file)?))
}

/// The folders with the data of the human, one per edition.
fn users() -> Vec<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default();
    let set = |name: &str| std::env::var_os(name).filter(|dir| !dir.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        set("APPDATA").unwrap_or_else(|| home.join("AppData/Roaming"))
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        set("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"))
    };
    EDITIONS.iter().map(|edition| base.join(edition).join("User")).filter(|user| user.is_dir()).collect()
}

/// Lets VS Code delete entries of its list, given as program and id. Returns how many it has deleted, or `None` if it
/// does not run. Only for chats that their program no longer has: VS Code would remove those from there as well.
pub async fn forget(chats: &HashSet<(String, String)>) -> Result<Option<usize>> {
    let mut gone = None;
    for user in users() {
        let entries = user.parent().unwrap_or(&user).join("agent-host/local-endpoint/entries");
        for file in fs::read_dir(entries).into_iter().flatten().flatten() {
            let Some(host) = fs::read(file.path()).ok().and_then(|text| serde_json::from_slice(&text).ok()) else {
                continue;
            };
            // Windows that were closed leave their entry behind.
            match timeout(Duration::from_secs(120), forget_at(&host, chats)).await {
                Ok(Ok(count)) => gone = Some(gone.unwrap_or(0) + count),
                Ok(Err(e)) => tracing::debug!("VS Code not reached: {e:#}"),
                Err(_) => bail!("VS Code does not answer"),
            }
        }
    }
    Ok(gone)
}

/// Deletes chats of the own kind. VS Code keeps their index in memory and would write it back, so nothing happens while it
/// runs. Returns those that are gone. The others can be tried again later.
pub async fn erase(ids: HashSet<String>) -> HashSet<String> {
    let mut left = HashSet::new();
    for user in users() {
        let named = |store: &Store| ids.iter().filter(|id| store.file(id).is_some()).cloned().collect::<Vec<_>>();
        let found: Vec<_> = stores(&user).into_iter().map(|store| (named(&store), store)).collect();
        let found: Vec<_> = found.into_iter().filter(|(ids, _)| !ids.is_empty()).collect();
        if found.is_empty() {
            continue;
        }
        let mut closed = !runs(&user);
        if closed {
            // On its way out it gives up its lock before the last things are written.
            tokio::time::sleep(Duration::from_secs(5)).await;
            closed = !runs(&user);
        }
        for (id, store) in found.iter().flat_map(|(ids, store)| ids.iter().map(move |id| (id, store))) {
            let result = if closed { store.erase(id) } else { Err(anyhow::anyhow!("VS Code is open")) };
            if let Err(e) = result {
                tracing::debug!("Chat {id} stays in VS Code for now: {e:#}");
                left.insert(id.clone());
            }
        }
    }
    ids.difference(&left).cloned().collect()
}

/// Is this edition open? It keeps its process number in a file for as long as it runs. After a crash the file stays.
/// Where that cannot be told apart, the edition counts as open.
fn runs(user: &Path) -> bool {
    match fs::read_to_string(user.with_file_name("code.lock")) {
        Ok(process) => !cfg!(target_os = "linux") || Path::new("/proc").join(process.trim()).exists(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

async fn forget_at(host: &Value, chats: &HashSet<(String, String)>) -> Result<usize> {
    let (endpoint, token) = (&host["endpoint"], host["connectionToken"].as_str().unwrap_or_default());
    match endpoint["type"].as_str() {
        Some("tcp") => {
            let name = endpoint["host"].as_str().context("no host")?;
            let port = u16::try_from(endpoint["port"].as_u64().context("no port")?)?;
            // Not over the network: the token would travel in the clear.
            if !["localhost", "127.0.0.1", "::1"].contains(&name) {
                bail!("not on this computer");
            }
            forget_through(tokio::net::TcpStream::connect((name, port)).await?, token, chats).await
        }
        Some("socket") => {
            let path = endpoint["path"].as_str().context("no path")?;
            #[cfg(unix)]
            let stream = tokio::net::UnixStream::connect(path).await?;
            #[cfg(windows)]
            let stream = tokio::net::windows::named_pipe::ClientOptions::new().open(path)?;
            forget_through(stream, token, chats).await
        }
        _ => bail!("unknown kind of address"),
    }
}

async fn forget_through<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    token: &str,
    chats: &HashSet<(String, String)>,
) -> Result<usize> {
    let (mut socket, _) = tokio_tungstenite::client_async(format!("ws://localhost/?tkn={token}"), stream)
        .await
        // The address in the message would contain the token.
        .map_err(|_| anyhow::anyhow!("connection refused"))?;
    let mut last = 0;
    let mut ask = async |method: &str, params: Value| -> Result<Value> {
        last += 1;
        let call = json!({"jsonrpc": "2.0", "id": last, "method": method, "params": params});
        socket.send(Message::text(call.to_string())).await?;
        while let Some(message) = socket.next().await {
            let Message::Text(text) = message? else { continue };
            let mut answer: Value = serde_json::from_str(&text)?;
            // In between it tells what changes.
            if answer["id"] != last || answer["method"].is_string() {
                continue;
            }
            if let Some(error) = answer.get("error") {
                bail!("{method}: {}", clip(error["message"].as_str().unwrap_or("?"), 200));
            }
            return Ok(answer["result"].take());
        }
        bail!("{method}: connection closed")
    };
    let root = "ahp-root://";
    let hello = json!({"channel": root, "clientId": format!("konklave-{}", std::process::id()),
                       "protocolVersions": ["1.2.0", "1.0.0"],
                       "clientInfo": {"name": "konklave", "version": env!("CARGO_PKG_VERSION")}});
    ask("initialize", hello).await?;
    let list = ask("listSessions", json!({"channel": root})).await?;
    let mut gone = 0;
    for address in listed_addresses(&list, chats) {
        match ask("disposeSession", json!({"channel": address})).await {
            Ok(_) => gone += 1,
            // One that does not work out keeps nobody else.
            Err(e) => tracing::warn!("VS Code keeps an entry: {e:#}"),
        }
    }
    Ok(gone)
}

/// The addresses of these chats in an answer to `listSessions`.
fn listed_addresses(list: &Value, chats: &HashSet<(String, String)>) -> Vec<String> {
    let sessions = list["items"].as_array().or_else(|| list["sessions"].as_array()).into_iter().flatten();
    let address = |session: &Value| {
        let address = session["resource"].as_str()?;
        let chat = (program(session["provider"].as_str()?).to_owned(), address.rsplit('/').next()?.to_owned());
        chats.contains(&chat).then(|| address.to_owned())
    };
    sessions.filter_map(address).collect()
}

/// The Copilot CLI is no program of its own here.
fn program(provider: &str) -> &str {
    if provider == "copilotcli" { NAME } else { provider }
}

/// Its owner may be writing at the same time.
pub(crate) fn open(file: &Path) -> Result<Connection> {
    let db =
        Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    db.busy_timeout(Duration::from_secs(3))?;
    Ok(db)
}

/// What the agent host lists.
fn listed(user: &Path) -> Result<Vec<Chat>> {
    let file = user.join("globalStorage/agent-host.db");
    if !file.is_file() {
        return Ok(Vec::new());
    }
    let db = open(&file)?;
    let mut query = db.prepare(
        "SELECT session_uri, provider, modified_time, payload FROM sessions_v2 WHERE is_chat_backing = 0",
    )?;
    let rows = query.query_map([], |row| {
        let (uri, provider, at): (String, String, i64) = (row.get(0)?, row.get(1)?, row.get(2)?);
        Ok(entry(&uri, &provider, at, &row.get::<_, Option<String>>(3)?.unwrap_or_default()))
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect())
}

fn entry(uri: &str, provider: &str, at: i64, payload: &str) -> Option<Chat> {
    let id = uri.rsplit('/').next().filter(|id| is_id(id))?;
    let payload: Value = serde_json::from_str(payload).unwrap_or_default();
    let data = &payload["data"];
    let said = [&data["title"], &data["summary"]].into_iter().find_map(|t| t.as_str()).unwrap_or_default();
    // The list keeps only the beginning. Often that is nothing but the situation report.
    let title = Some(title_of(said)).filter(|title| !title.is_empty()).unwrap_or_else(|| clip(said.trim(), 120));
    Some(Chat {
        id: id.to_owned(),
        title,
        updated_at: Millis::try_from(at).unwrap_or(0),
        own: is_report(said),
        project: data["workingDirectories"][0].as_str().map(path_of).unwrap_or_default(),
        trace_of: Some(program(provider).to_owned()),
    })
}

/// Where chats of the own kind lie, together with their index.
struct Store {
    index: PathBuf,
    folder: PathBuf,
    project: String,
}

/// One per workspace, and one for windows without a folder.
fn stores(user: &Path) -> Vec<Store> {
    let workspaces = fs::read_dir(user.join("workspaceStorage")).into_iter().flatten().flatten();
    let workspace = |dir: PathBuf| {
        let about: Value = serde_json::from_slice(&fs::read(dir.join("workspace.json")).ok()?).ok()?;
        let project = match about["folder"].as_str() {
            Some(folder) => path_of(folder),
            // A file that names several folders. The one that contains it stands for all of them.
            None => {
                let file = path_of(about["workspace"].as_str()?);
                Path::new(&file).parent()?.to_string_lossy().into_owned()
            }
        };
        Some(Store { index: dir.join("state.vscdb"), folder: dir.join("chatSessions"), project })
    };
    let global = user.join("globalStorage");
    let without = Store {
        index: global.join("state.vscdb"),
        folder: global.join("emptyWindowChatSessions"),
        project: String::new(),
    };
    workspaces.filter_map(|dir| workspace(dir.path())).chain([without]).collect()
}

impl Store {
    fn chats(&self) -> Result<Vec<Chat>> {
        // Saves opening the index of every workspace that has never seen a chat.
        if !self.index.is_file() || !self.folder.is_dir() {
            return Ok(Vec::new());
        }
        let db = open(&self.index)?;
        let mut query = db.prepare("SELECT value FROM ItemTable WHERE key = 'chat.ChatSessionStore.index'")?;
        let mut rows = query.query([])?;
        let Some(row) = rows.next()? else { return Ok(Vec::new()) };
        let index: Value = serde_json::from_slice(row.get_ref(0)?.as_bytes()?)?;
        let entries = index["entries"].as_object().into_iter().flatten();
        // It also names chats that nobody has written in, and sessions of the agent host, whose ids are addresses.
        let written = entries.filter(|(id, chat)| chat["isEmpty"] != true && self.file(id).is_some());
        let chat = |(id, chat): (&String, &Value)| Chat {
            id: id.clone(),
            title: title_of(chat["title"].as_str().unwrap_or_default()),
            updated_at: chat["lastMessageDate"].as_u64().unwrap_or(0),
            own: false,
            project: self.project.clone(),
            trace_of: None,
        };
        Ok(written.map(chat).collect())
    }

    fn file(&self, id: &str) -> Option<PathBuf> {
        let files = ["jsonl", "json"].map(|ending| self.folder.join(format!("{id}.{ending}")));
        files.into_iter().find(|file| is_id(id) && file.is_file())
    }

    /// Removes a chat with everything that belongs to it. Only while VS Code is closed.
    fn erase(&self, id: &str) -> Result<()> {
        let file = self.file(id).with_context(|| human!("chat.unknown"))?;
        if self.index.is_file() {
            let db = Connection::open_with_flags(&self.index, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            db.busy_timeout(Duration::from_secs(3))?;
            let sql = "UPDATE ItemTable SET value = CASE typeof(value)
                           WHEN 'blob' THEN CAST(json_remove(CAST(value AS TEXT), ?1) AS BLOB)
                           ELSE json_remove(value, ?1) END
                       WHERE key = 'chat.ChatSessionStore.index'";
            db.execute(sql, [format!(r#"$.entries."{id}""#)])?;
        }
        let copilot = "GitHub.copilot-chat";
        let rest = [
            format!("chatEditingSessions/{id}"),
            format!("{copilot}/debug-logs/{id}"),
            format!("{copilot}/transcripts/{id}.jsonl"),
            format!("{copilot}/chat-session-resources/{id}"),
        ];
        let storage = self.folder.parent().unwrap_or(&self.folder);
        // The main file goes last. If something fails before, the chat is still found and can be tried again.
        rest.iter().map(|part| storage.join(part)).chain([file]).try_for_each(|part| delete(&part))?;
        Ok(())
    }
}

/// A chat as VS Code has it in memory. Older versions wrote it as a whole, newer ones write a log of changes.
fn state(file: &Path) -> Result<Value> {
    if file.extension().is_some_and(|ending| ending == "json") {
        return Ok(serde_json::from_slice(&fs::read(file)?)?);
    }
    Ok(replay(lines(file)?))
}

/// The kinds of lines: 0 begins anew, 1 sets a value, 2 adds to a list and first cuts it at `i`, 3 removes a value.
fn replay(lines: impl Iterator<Item = Value>) -> Value {
    let mut state = Value::Null;
    for mut line in lines {
        let (kind, cut, value) = (line["kind"].as_u64(), line["i"].as_u64(), line["v"].take());
        if kind == Some(0) {
            state = value;
            continue;
        }
        let path = line["k"].as_array().map(Vec::as_slice).unwrap_or_default();
        let Some((last, path)) = path.split_last() else { continue };
        let Some(place) = path.iter().try_fold(&mut state, |place, key| inner(place, key)) else { continue };
        if kind == Some(3) {
            if let (Some(object), Some(key)) = (place.as_object_mut(), last.as_str()) {
                object.remove(key);
            }
            continue;
        }
        let Some(place) = inner(place, last) else { continue };
        match (kind, value) {
            (Some(1), value) => *place = value,
            (Some(2), value) => {
                if !place.is_array() {
                    *place = Value::Array(Vec::new());
                }
                if let Some(list) = place.as_array_mut() {
                    list.truncate(cut.and_then(|cut| usize::try_from(cut).ok()).unwrap_or(usize::MAX));
                    list.extend(value.as_array().cloned().unwrap_or_default());
                }
            }
            _ => {}
        }
    }
    state
}

fn inner<'a>(place: &'a mut Value, key: &Value) -> Option<&'a mut Value> {
    match key.as_str() {
        Some(key) => Some(place.as_object_mut()?.entry(key).or_insert(Value::Null)),
        None => place.get_mut(usize::try_from(key.as_u64()?).ok()?),
    }
}

/// The path in a `file` address. Addresses of other computers stay as they are.
pub(crate) fn path_of(uri: &str) -> String {
    let Some(path) = uri.strip_prefix("file://") else { return uri.to_owned() };
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        let code = after.get(..2).filter(|_| *first == b'%').and_then(|code| std::str::from_utf8(code).ok());
        match code.and_then(|code| u8::from_str_radix(code, 16).ok()) {
            Some(byte) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            None => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    let path = String::from_utf8_lossy(&bytes).into_owned();
    if cfg!(windows) { windows_path(&path) } else { path }
}

/// `/c:/Users/x` → `C:\Users\x`
fn windows_path(path: &str) -> String {
    let path = path.trim_start_matches('/').replace('/', r"\");
    let mut letters = path.chars();
    letters.next().map(|drive| format!("{}{}", drive.to_ascii_uppercase(), letters.as_str())).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_chat_is_rebuilt_from_its_changes() {
        let lines = [
            json!({"kind": 0, "v": {"requests": [], "draft": "x"}}),
            json!({"kind": 2, "k": ["requests"], "v": [{"response": [1, 2, 3]}]}),
            json!({"kind": 2, "k": ["requests", 0, "response"], "i": 1, "v": [4]}),
            json!({"kind": 2, "k": ["requests", 0, "response"], "v": [5]}),
            json!({"kind": 1, "k": ["requests", 0, "result"], "v": "ok"}),
            json!({"kind": 1, "k": ["requests", 7, "result"], "v": "nowhere"}),
            json!({"kind": 1, "k": ["title"], "v": "T"}),
            json!({"kind": 3, "k": ["draft"]}),
        ];
        let expected = json!({"requests": [{"response": [1, 4, 5], "result": "ok"}], "title": "T"});
        assert_eq!(replay(lines.into_iter()), expected);
    }

    #[test]
    fn an_entry_of_the_list_is_named_after_what_was_said() {
        let named = |said: &str| {
            let payload =
                json!({"data": {"summary": said, "workingDirectories": ["file:///a%20b/c"]}}).to_string();
            let chat = entry("codex:/01a2-b", "codex", 5, &payload).unwrap();
            assert_eq!((&*chat.id, chat.updated_at, chat.trace_of.as_deref()), ("01a2-b", 5, Some("codex")));
            (chat.title, chat.own)
        };
        assert_eq!(named("[Room: You are co.]\n\nBuild it"), ("Build it".to_owned(), true));
        assert_eq!(named("[Room: You are co.]"), ("[Room: You are co.]".to_owned(), true));
        assert_eq!(named("Fix the wiki"), ("Fix the wiki".to_owned(), false));
        assert_eq!(entry("copilotcli:/x", "copilotcli", 0, "").unwrap().trace_of.as_deref(), Some(NAME));
        assert!(entry("codex:/..", "codex", 0, "").is_none());
    }

    #[test]
    fn only_the_named_chats_of_the_right_program_are_given_up() {
        let session =
            |provider: &str, id: &str| json!({"provider": provider, "resource": format!("ahp-session:/{id}")});
        let list = json!({"items": [session("claude", "a"), session("codex", "a"), session("claude", "b")]});
        let chats = HashSet::from([("claude".to_owned(), "a".to_owned()), ("claude".to_owned(), "c".to_owned())]);
        assert_eq!(listed_addresses(&list, &chats), ["ahp-session:/a"]);
        let copilot = HashSet::from([(NAME.to_owned(), "a".to_owned())]);
        assert_eq!(
            listed_addresses(&json!({"items": [session("copilotcli", "a")]}), &copilot),
            ["ahp-session:/a"]
        );
        assert!(listed_addresses(&json!(null), &chats).is_empty());
    }

    #[test]
    fn both_kinds_are_found_and_nothing_empty() {
        let user = std::env::temp_dir().join(format!("konklave-vscode-{}", std::process::id()));
        let (global, workspace) = (user.join("globalStorage"), user.join("workspaceStorage/abc"));
        fs::create_dir_all(workspace.join("chatSessions")).unwrap();
        fs::create_dir_all(&global).unwrap();
        let host = Connection::open(global.join("agent-host.db")).unwrap();
        host.execute_batch(
            "CREATE TABLE sessions_v2 (session_uri, provider, modified_time, payload, is_chat_backing);
             INSERT INTO sessions_v2 VALUES ('claude:/a', 'claude', 1, NULL, 0), ('claude:/b', 'claude', 1, NULL, 1);",
        )
        .unwrap();
        let index = json!({"entries": {
            "full": {"title": "Full", "lastMessageDate": 7, "isEmpty": false},
            "empty": {"title": "New Chat", "isEmpty": true},
            "gone": {"title": "Gone", "isEmpty": false},
            "agent-host-codex:/x": {"title": "Elsewhere", "isEmpty": false}}});
        let state = Connection::open(workspace.join("state.vscdb")).unwrap();
        state.execute_batch("CREATE TABLE ItemTable (key TEXT UNIQUE, value BLOB)").unwrap();
        let row = ("chat.ChatSessionStore.index", index.to_string());
        state.execute("INSERT INTO ItemTable VALUES (?1, ?2)", row).unwrap();
        fs::write(workspace.join("workspace.json"), r#"{"folder": "file:///work"}"#).unwrap();
        for id in ["full", "empty"] {
            fs::write(workspace.join(format!("chatSessions/{id}.jsonl")), "").unwrap();
        }

        fs::create_dir_all(workspace.join("chatEditingSessions/full")).unwrap();

        let traces = listed(&user).unwrap();
        let all = || stores(&user).iter().flat_map(|store| store.chats().unwrap()).collect::<Vec<_>>();
        let chats = all();
        let store = stores(&user).into_iter().find(|store| store.file("full").is_some()).unwrap();
        store.erase("full").unwrap();
        assert!(all().is_empty() && store.erase("full").is_err());
        let index = "SELECT value FROM ItemTable WHERE typeof(value) = 'text'";
        let index: Value =
            serde_json::from_str(&state.query_row(index, [], |r| r.get::<_, String>(0)).unwrap()).unwrap();
        assert!(index["entries"].get("full").is_none() && index["entries"].as_object().unwrap().len() == 3);
        assert!(!workspace.join("chatEditingSessions/full").exists());
        assert!(workspace.join("chatSessions/empty.jsonl").exists());
        fs::remove_dir_all(&user).unwrap();
        assert_eq!(traces.iter().map(|chat| &*chat.id).collect::<Vec<_>>(), ["a"]);
        let work = path_of("file:///work");
        let found: Vec<_> = chats.iter().map(|c| (&*c.id, &*c.title, c.updated_at, &*c.project)).collect();
        assert_eq!(found, [("full", "Full", 7, &*work)]);
    }

    #[test]
    fn addresses_become_paths() {
        assert_eq!(windows_path("/c:/Users/x y"), r"C:\Users\x y");
        assert_eq!(path_of("vscode-remote://host/x"), "vscode-remote://host/x");
        if !cfg!(windows) {
            assert_eq!(path_of("file:///a%20b/%C3%A4%"), "/a b/ä%");
        }
    }
}
