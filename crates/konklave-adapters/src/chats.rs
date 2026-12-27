//! The conversations that the programs keep, of every project: listing them, reading one, and removing single ones on
//! request of the human.
//!
//! Codex, opencode and Antigravity do that themselves. Claude Code and the Abacus CLI have no command for it, so their
//! files are read and removed here. That is the only place where Konklave touches files of the programs. Renaming
//! is not among it: a title that the human gives stays in Konklave. What VS Code keeps goes its own way, see there.

use crate::history::{self, History};
use crate::platform::{find, real_path};
use crate::{abacus, acp, antigravity, claude, codex, opencode, sim, unknown, vscode};
use anyhow::{Context, Result, bail};
use konklave_core::{Millis, human};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// Titles are at the beginning or the end of a history that can be many megabytes long.
const EXCERPT: u64 = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Chat {
    pub id: String,
    pub title: String,
    pub updated_at: Millis,
    /// Started by Konklave, as far as the program itself knows.
    pub own: bool,
    /// Folder in which the program was running.
    pub project: String,
    /// Program that the chat belongs to, if this is only its entry in the list of VS Code. The program may have
    /// removed the chat long ago.
    #[serde(skip)]
    pub trace_of: Option<String>,
}

/// Names a chat of a program.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatRef {
    pub harness: String,
    pub id: String,
    pub project: String,
}

/// Where to look.
#[derive(Clone, Debug)]
pub struct Places {
    /// Project of the room that asks.
    pub cwd: PathBuf,
    /// Folder with the folders of all rooms. Antigravity keeps its chats there.
    pub rooms: PathBuf,
}

/// All chats of a program, the newest first. Nothing if the program is not installed.
pub async fn chats(harness: &str, places: &Places) -> Result<Vec<Chat>> {
    let work = async {
        match harness {
            "codex" if find("codex").is_some() => codex::chats(&places.cwd).await,
            "antigravity" if find(antigravity::PROGRAM).is_some() => acp::chats(places).await,
            "opencode" if find("opencode").is_some() => opencode::chats(places).await,
            "codex" | "antigravity" | "opencode" => Ok(Vec::new()),
            "sim" => Ok(sim::chats(&places.cwd)),
            "claude" => in_background(|| Ok(on_disk(&Claude::new()?))).await,
            "abacus" => in_background(|| Ok(on_disk(&Abacus::new()?))).await,
            vscode::NAME => in_background(vscode::chats).await,
            other => bail!(unknown(other)),
        }
    };
    let mut chats = in_time(work).await?;
    chats.sort_by_key(|chat| std::cmp::Reverse(chat.updated_at));
    Ok(chats)
}

/// Removes chats of one program. Whatever fails does not keep the others, the first error comes back.
pub async fn remove_chats(harness: &str, places: &Places, chats: Vec<ChatRef>) -> Result<()> {
    if chats.iter().any(|chat| !is_id(&chat.id)) {
        bail!(human!("chat.unknown"));
    }
    let work = async {
        match harness {
            "codex" => codex::remove_chats(&places.cwd, &chats).await,
            "antigravity" | "opencode" => {
                let mut result = Ok(());
                for chat in &chats {
                    result = result.and(match harness {
                        "opencode" => opencode::delete(&places.cwd, &chat.id).await,
                        _ => antigravity::remove_chat(&chat.id, &places.rooms).await,
                    });
                }
                result
            }
            "sim" => sim::remove_chats(&chats),
            "claude" => in_background(move || remove_files(&Claude::new()?, &chats)).await,
            "abacus" => in_background(move || remove_files(&Abacus::new()?, &chats)).await,
            other => bail!(unknown(other)),
        }
    };
    in_time(work).await
}

/// What was said in a chat.
pub async fn dialog(chat: &ChatRef, places: &Places) -> Result<History> {
    if !is_id(&chat.id) {
        bail!(human!("chat.unknown"));
    }
    let (chat, places) = (chat.clone(), places.clone());
    let work = async {
        match chat.harness.as_str() {
            "codex" => codex::dialog(&places.cwd, &chat.id).await,
            "opencode" => opencode::dialog(&places, &chat.id).await,
            "sim" => Ok(sim::dialog()),
            "claude" => {
                in_background(move || {
                    let file = file_of(&Claude::new()?, &chat)?;
                    Ok(history::claude(lines(&file)?, claude::describe))
                })
                .await
            }
            "abacus" => {
                in_background(move || {
                    let messages = file_of(&Abacus::new()?, &chat)?.with_extension("").join("messages.jsonl");
                    Ok(history::abacus(lines(&messages)?, abacus::describe))
                })
                .await
            }
            "antigravity" => {
                in_background(move || {
                    let file = antigravity::transcript(&chat.id, &places.rooms);
                    Ok(history::antigravity(lines(&file.with_context(|| human!("chat.unknown"))?)?))
                })
                .await
            }
            vscode::NAME => in_background(move || vscode::dialog(&chat.id)).await,
            other => bail!(unknown(other)),
        }
    };
    in_time(work).await
}

/// Can `harness` take up this chat again in `cwd`? All programs bind a chat to the folder it was started in.
/// `copies`: as in [`Launch`](crate::Launch).
pub fn continues(chat: &ChatRef, harness: &str, cwd: &Path, copies: &Path) -> bool {
    chat.harness == harness
        && real_path(Path::new(&chat.project)).is_ok_and(|project| real_path(cwd).is_ok_and(|cwd| cwd == project))
        && (harness != "antigravity" || antigravity::holds(&acp::home(copies), &chat.id))
}

/// Ids become file names and arguments of a command line.
pub(crate) fn is_id(id: &str) -> bool {
    !id.is_empty() && !id.starts_with('-') && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
}

async fn in_time<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(Duration::from_secs(120), work).await.with_context(|| human!("chat.timeout"))?
}

/// Histories can be large, and the hub should not wait for the disk.
async fn in_background<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await?
}

/// The lines of a file that are JSON. One that is still being written is skipped.
pub(crate) fn lines(file: &Path) -> Result<impl Iterator<Item = Value> + use<>> {
    let file = File::open(file).with_context(|| human!("chat.unknown"))?;
    let lines = BufReader::new(file).split(b'\n').map_while(|line| line.ok());
    Ok(lines.filter_map(|line| serde_json::from_slice(&line).ok()))
}

fn home(variable: &str, folder: &str) -> Result<PathBuf> {
    let set = (!variable.is_empty()).then(|| std::env::var_os(variable)).flatten().filter(|d| !d.is_empty());
    match set {
        Some(dir) => Ok(dir.into()),
        None => Ok(std::env::home_dir().with_context(|| human!("start.no_home"))?.join(folder)),
    }
}

/// How a program stores its chats: one main file each, named after the chat, in a folder per project.
trait Layout {
    const EXTENSION: &str;
    /// Contains one folder per project.
    fn projects(&self) -> PathBuf;
    fn folder(&self, project: &str) -> PathBuf;
    /// Title and project of a chat. `None` if the file is something else.
    fn read(&self, file: &Path) -> Option<(String, String)>;
    /// What else belongs to exactly this chat.
    fn companions(&self, folder: &Path, id: &str) -> Vec<PathBuf>;
}

fn on_disk<L: Layout>(layout: &L) -> Vec<Chat> {
    let folders = fs::read_dir(layout.projects()).into_iter().flatten().flatten();
    let files = folders.filter_map(|folder| fs::read_dir(folder.path()).ok()).flatten().flatten();
    let chat = |file: PathBuf| {
        let id = file.file_stem()?.to_str()?.to_owned();
        if file.extension().is_none_or(|e| e != L::EXTENSION) || !is_id(&id) {
            return None;
        }
        let (title, project) = layout.read(&file)?;
        Some(Chat { id, title, updated_at: changed_at(&file), own: false, project, trace_of: None })
    };
    files.filter_map(|file| chat(file.path())).collect()
}

pub(crate) fn changed_at(file: &Path) -> Millis {
    let changed = fs::metadata(file).and_then(|m| m.modified()).ok();
    changed.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as Millis)
}

/// The main file of a chat. Different projects can end up in the same folder, because special characters are lost in
/// its name. So the file itself has to name the project.
fn file_of<L: Layout>(layout: &L, chat: &ChatRef) -> Result<PathBuf> {
    let file = layout.folder(&chat.project).join(format!("{}.{}", chat.id, L::EXTENSION));
    let right = layout.read(&file).is_some_and(|(_, project)| project == chat.project);
    right.then_some(file).with_context(|| human!("chat.unknown"))
}

fn remove_files<L: Layout>(layout: &L, chats: &[ChatRef]) -> Result<()> {
    let mut result = Ok(());
    for chat in chats {
        result = result.and(file_of(layout, chat).and_then(|file| {
            // The main file goes last. If something fails before, the chat stays visible and can be tried again.
            let folder = file.parent().unwrap_or(&file).to_owned();
            let mut parts = layout.companions(&folder, &chat.id).into_iter().chain([file]);
            Ok(parts.try_for_each(|part| delete(&part))?)
        }));
    }
    result
}

/// Links are removed themselves, never what they point to.
pub(crate) fn delete(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    }
}

struct Claude(PathBuf);

impl Claude {
    fn new() -> Result<Self> {
        Ok(Claude(home("CLAUDE_CONFIG_DIR", ".claude")?))
    }
}

impl Layout for Claude {
    const EXTENSION: &str = "jsonl";

    fn projects(&self) -> PathBuf {
        self.0.join("projects")
    }

    fn folder(&self, project: &str) -> PathBuf {
        let name: String = project.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        self.projects().join(name)
    }

    fn read(&self, file: &Path) -> Option<(String, String)> {
        let (head, tail) = ends(file).ok()?;
        let project = head.iter().find_map(|line| line["cwd"].as_str())?.to_owned();
        let last = |kind: &str, key: &str| {
            let lines = tail.iter().rev().chain(head.iter().rev());
            let mut titles = lines.filter(|l| l["type"] == kind).filter_map(|l| l[key].as_str());
            titles.next().map(str::to_owned)
        };
        let first = || {
            let mut said = head.iter().filter(|l| l["type"] == "user" && l["isMeta"] != true);
            said.find_map(|l| {
                let content = &l["message"]["content"];
                content.as_str().or_else(|| content.as_array()?.iter().find_map(|b| b["text"].as_str()))
            })
        };
        let title = last("custom-title", "customTitle").or_else(|| last("ai-title", "aiTitle"));
        Some((title.or_else(|| first().map(title_of)).unwrap_or_default(), project))
    }

    /// Besides the folder next to the chat: earlier versions of the files that it changed, and what its hooks set.
    fn companions(&self, folder: &Path, id: &str) -> Vec<PathBuf> {
        vec![folder.join(id), self.0.join("file-history").join(id), self.0.join("session-env").join(id)]
    }
}

struct Abacus(PathBuf);

impl Abacus {
    fn new() -> Result<Self> {
        Ok(Abacus(home("", ".abacusai")?))
    }
}

impl Layout for Abacus {
    const EXTENSION: &str = "json";

    fn projects(&self) -> PathBuf {
        self.0.join("projects")
    }

    fn folder(&self, project: &str) -> PathBuf {
        self.projects().join(project.replace(['/', '\\', ':'], "-"))
    }

    fn read(&self, file: &Path) -> Option<(String, String)> {
        let chat: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
        let project = chat["workspacePath"].as_str()?.to_owned();
        Some((chat["title"].as_str().unwrap_or_default().to_owned(), project))
    }

    fn companions(&self, folder: &Path, id: &str) -> Vec<PathBuf> {
        vec![folder.join(id), folder.join(format!("{id}.json.flock"))]
    }
}

/// First line of a message, as a title. Skips the situation report that Konklave puts in front.
pub(crate) fn title_of(text: &str) -> String {
    let mut lines = text.lines().map(str::trim);
    let line = lines.find(|l| !l.is_empty() && !is_report(l));
    crate::clip(line.unwrap_or_default(), 120)
}

/// Does a message begin with the situation report? Then Konklave sent it.
pub(crate) fn is_report(text: &str) -> bool {
    ["[Room: ", "[房间："].iter().any(|report| text.starts_with(report))
}

/// The lines at the beginning and at the end of a file. Lines that were cut are dropped.
fn ends(file: &Path) -> std::io::Result<(Vec<Value>, Vec<Value>)> {
    let mut file = File::open(file)?;
    let size = file.metadata()?.len();
    let mut read = |from: u64| -> std::io::Result<Vec<Value>> {
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(from))?;
        (&mut file).take(EXCERPT).read_to_end(&mut bytes)?;
        Ok(bytes.split(|b| *b == b'\n').filter_map(|line| serde_json::from_slice(line).ok()).collect())
    };
    let head = read(0)?;
    let tail = if size > EXCERPT { read((size - EXCERPT).max(EXCERPT))? } else { Vec::new() };
    Ok((head, tail))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Empty home folder and a project, both gone afterwards.
    struct Place(PathBuf, PathBuf);

    impl Place {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("konklave-chats-{}-{name}", std::process::id()));
            let project = root.join("my project.x");
            fs::create_dir_all(&project).unwrap();
            Place(root.join("home"), real_path(&project).unwrap())
        }

        fn write(&self, folder: &Path, name: &str, lines: &[Value]) {
            fs::create_dir_all(folder).unwrap();
            let text: Vec<_> = lines.iter().map(Value::to_string).collect();
            fs::write(folder.join(name), text.join("\n")).unwrap();
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.0.parent().unwrap());
        }
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut all: Vec<_> =
            fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }

    fn named(id: &str, project: &str) -> ChatRef {
        ChatRef { harness: "x".into(), id: id.into(), project: project.into() }
    }

    #[test]
    fn only_the_chosen_chat_of_claude_disappears() {
        let place = Place::new("claude");
        let claude = Claude(place.0.clone());
        let project = place.1.to_string_lossy().into_owned();
        let folder = claude.folder(&project);
        let said = |cwd: &str, text: &str| json!({"type": "user", "cwd": cwd, "message": {"content": text}});
        place.write(
            &folder,
            "a.jsonl",
            &[
                said(&project, "First question\nmore"),
                json!({"type": "ai-title", "aiTitle": "Old"}),
                json!({"type": "ai-title", "aiTitle": "New"}),
            ],
        );
        place.write(&folder, "b.jsonl", &[said(&project, "Only the question\nsecond line")]);
        // The same folder name, but another project.
        place.write(&folder, "foreign.jsonl", &[said("/other/project", "x")]);
        place.write(&folder.join("a"), "subagent.jsonl", &[]);
        place.write(&folder.join("memory"), "MEMORY.md", &[]);
        let versions = place.0.join("file-history");
        ["a", "b"].iter().for_each(|id| place.write(&versions.join(id), "0123@v1", &[]));

        let chats = on_disk(&claude);
        let mut titles: Vec<_> = chats.iter().map(|c| (&*c.id, &*c.title, c.project == project)).collect();
        titles.sort_unstable();
        assert_eq!(titles, [("a", "New", true), ("b", "Only the question", true), ("foreign", "x", false)]);
        assert!(chats.iter().all(|c| c.updated_at > 0));

        // One that does not belong to the project it was named with stays, and the others go anyway.
        let remove = [named("foreign", &project), named("a", &project), named("memory", &project)];
        assert!(remove_files(&claude, &remove).is_err());
        assert_eq!(names(&folder), ["b.jsonl", "foreign.jsonl", "memory"]);
        assert_eq!(names(&versions), ["b"]);
        assert!(file_of(&claude, &named("b", &project)).is_ok());
    }

    #[test]
    fn an_id_never_leaves_the_folder_or_becomes_an_option() {
        for good in ["a", "01a26d83-dc12-7cd2-8c8b-67f4c0659552", "ses_4b1x"] {
            assert!(is_id(good), "{good}");
        }
        for bad in ["", "../a", "a/b", "--all", "a.b", "a b"] {
            assert!(!is_id(bad), "{bad}");
        }
    }

    #[test]
    fn a_chat_is_only_continued_by_its_program_in_its_folder() {
        let place = Place::new("continues");
        let here = place.1.to_string_lossy().into_owned();
        let chat = |harness: &str, project: &str| ChatRef { harness: harness.into(), ..named("a", project) };
        let continued =
            |chat: &ChatRef, harness: &str| continues(chat, harness, &place.1, &place.0.join("worktrees"));
        assert!(continued(&chat("claude", &here), "claude"));
        assert!(!continued(&chat("claude", &here), "codex"));
        assert!(!continued(&chat("claude", "/"), "claude"));
        // In the folder of the human, Antigravity would not find it again.
        assert!(!continued(&chat("antigravity", &here), "antigravity"));
        fs::create_dir_all(place.0.join("antigravity/antigravity-cli/conversations")).unwrap();
        fs::write(place.0.join("antigravity/antigravity-cli/conversations/a.db"), "").unwrap();
        assert!(continued(&chat("antigravity", &here), "antigravity"));
    }

    #[test]
    fn the_situation_report_is_no_title() {
        assert_eq!(title_of("[Room: You are co.]\n\nBuild the parser\nmore"), "Build the parser");
        assert_eq!(title_of("[房间：你是 co。]\n\n你好"), "你好");
        assert_eq!(title_of("[Room: You are co.]"), "");
    }

    #[test]
    fn a_long_history_is_named_after_its_end() {
        let place = Place::new("long");
        let claude = Claude(place.0.clone());
        let project = place.1.to_string_lossy().into_owned();
        let filler = json!({"type": "assistant", "text": "x".repeat(EXCERPT as usize)});
        let title = |t: &str| json!({"type": "ai-title", "aiTitle": t});
        let start = json!({"type": "user", "cwd": project, "message": {"content": "Question"}});
        place.write(
            &claude.folder(&project),
            "a.jsonl",
            &[start, title("Beginning"), filler.clone(), filler, title("End")],
        );
        assert_eq!(on_disk(&claude)[0].title, "End");
    }

    #[test]
    fn a_chat_of_abacus_goes_with_its_lock_and_folder() {
        let place = Place::new("abacus");
        let abacus = Abacus(place.0.clone());
        let project = place.1.to_string_lossy().into_owned();
        let folder = abacus.folder(&project);
        for id in ["a", "b"] {
            place.write(&folder, &format!("{id}.json"), &[json!({"workspacePath": project, "title": id})]);
            place.write(&folder, &format!("{id}.json.flock"), &[]);
            place.write(&folder.join(id), "messages.jsonl", &[]);
        }
        remove_files(&abacus, &[named("a", &project)]).unwrap();
        let left = on_disk(&abacus);
        assert_eq!((left.len(), &*left[0].title, &*left[0].project), (1, "b", &*project));
        assert_eq!(names(&folder), ["b", "b.json", "b.json.flock"]);
    }
}
