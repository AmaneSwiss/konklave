//! The conversations that a program keeps of a project, and removing single ones on request of the human.
//!
//! Codex does both itself. Claude Code and the Abacus CLI have no command for it, so their files are read and
//! removed here. That is the only place where Konklave touches files of the programs.

use crate::platform::real_path;
use crate::{acp, codex, sim, unknown};
use anyhow::{Context, Result, bail};
use konklave_core::{Millis, human};
use serde::Serialize;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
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
}

/// Removes the given chats and returns those that are left, the newest first, with the first error.
///
/// `copies`: folder that holds the own copies of the project, as in [`Launch`](crate::Launch).
pub async fn chats(
    harness: &str,
    cwd: &Path,
    copies: &Path,
    remove: &[String],
) -> Result<(Vec<Chat>, Option<String>)> {
    let work = async {
        match harness {
            "codex" => codex::chats(cwd, remove).await,
            "antigravity" => acp::chats(acp::Agent::Antigravity, cwd, copies, remove).await,
            "opencode" => acp::chats(acp::Agent::Opencode, cwd, copies, remove).await,
            "sim" => Ok((sim::chats(remove), None)),
            "claude" => on_disk(&Claude(home("CLAUDE_CONFIG_DIR", ".claude")?), cwd, remove),
            "abacus" => on_disk(&Abacus(home("", ".abacusai")?), cwd, remove),
            other => bail!(unknown(other)),
        }
    };
    let (mut chats, error) =
        tokio::time::timeout(Duration::from_secs(60), work).await.with_context(|| human!("chat.timeout"))??;
    chats.sort_by_key(|chat| std::cmp::Reverse(chat.updated_at));
    Ok((chats, error))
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
    fn folder(&self, project: &str) -> PathBuf;
    /// Title and project of a chat. `None` if the file is something else.
    fn read(&self, file: &Path) -> Option<(String, String)>;
    /// What else belongs to exactly this chat.
    fn companions(&self, folder: &Path, id: &str) -> Vec<PathBuf>;
}

fn on_disk<L: Layout>(layout: &L, cwd: &Path, remove: &[String]) -> Result<(Vec<Chat>, Option<String>)> {
    let project = real_path(cwd)?.to_string_lossy().into_owned();
    let folder = layout.folder(&project);
    let mut chats = Vec::new();
    let mut error = None;
    let Ok(entries) = fs::read_dir(&folder) else { return Ok((chats, None)) };
    for file in entries.filter_map(|e| Some(e.ok()?.path())) {
        let id = file.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        if file.extension().is_none_or(|e| e != L::EXTENSION) || id.is_empty() {
            continue;
        }
        // Different projects can end up in the same folder, because special characters are lost in its name.
        let Some((title, _)) = layout.read(&file).filter(|(_, of)| *of == project) else { continue };
        if remove.iter().any(|r| r == id) {
            // The main file goes last. If something fails before, the chat stays visible and can be tried again.
            let mut parts = layout.companions(&folder, id).into_iter().chain([file.clone()]);
            match parts.try_for_each(|part| delete(&part)) {
                Ok(()) => continue,
                Err(e) => drop(error.get_or_insert(e.to_string())),
            }
        }
        let changed = fs::metadata(&file).and_then(|m| m.modified()).ok();
        let updated_at =
            changed.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as Millis);
        chats.push(Chat { id: id.to_owned(), title, updated_at, own: false });
    }
    Ok((chats, error))
}

/// Links are removed themselves, never what they point to.
fn delete(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    }
}

struct Claude(PathBuf);

impl Layout for Claude {
    const EXTENSION: &str = "jsonl";

    fn folder(&self, project: &str) -> PathBuf {
        let name: String = project.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        self.0.join("projects").join(name)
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

    fn companions(&self, folder: &Path, id: &str) -> Vec<PathBuf> {
        vec![folder.join(id)]
    }
}

struct Abacus(PathBuf);

impl Layout for Abacus {
    const EXTENSION: &str = "json";

    fn folder(&self, project: &str) -> PathBuf {
        self.0.join("projects").join(project.replace(['/', '\\', ':'], "-"))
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
    let line = lines.find(|l| !l.is_empty() && !["[Room: ", "[房间："].iter().any(|report| l.starts_with(report)));
    crate::clip(line.unwrap_or_default(), 120)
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

        let (chats, error) = on_disk(&claude, &place.1, &[]).unwrap();
        let mut titles: Vec<_> = chats.iter().map(|c| (&*c.id, &*c.title)).collect();
        titles.sort_unstable();
        assert_eq!((titles, error), (vec![("a", "New"), ("b", "Only the question")], None));
        assert!(chats.iter().all(|c| c.updated_at > 0));

        let remove = ["a", "foreign", "memory", "../a", ""].map(str::to_owned);
        let (left, error) = on_disk(&claude, &place.1, &remove).unwrap();
        assert_eq!((left.len(), &*left[0].id, error), (1, "b", None));
        assert_eq!(names(&folder), ["b.jsonl", "foreign.jsonl", "memory"]);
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
        assert_eq!(on_disk(&claude, &place.1, &[]).unwrap().0[0].title, "End");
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
        let (left, _) = on_disk(&abacus, &place.1, &["a".into()]).unwrap();
        assert_eq!(left[0].title, "b");
        assert_eq!(names(&folder), ["b", "b.json", "b.json.flock"]);
        assert_eq!(on_disk(&abacus, &place.0.parent().unwrap().join("my project.x"), &[]).unwrap().0.len(), 1);
    }
}
