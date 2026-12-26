//! Earlier chats for an agent: where they come from, what is to be done with them, and the file in which a program reads
//! a chat that it does not know itself.

use anyhow::Result;
use konklave_adapters::{ChatRef, History};
use konklave_core::{AgentSpec, Entry, PromptLang, Sender, prompt};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

/// This many entries of an imported chat appear in the column. The file has all of them.
pub const SHOWN: usize = 500;

/// A chat anywhere on this computer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// Kept by a program.
    Program(ChatRef),
    /// The dialog with an agent in a room.
    Column { room: String, agent: String },
}

/// What a window wants from a room, possibly from another one than its own.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Order {
    Add { spec: Box<AgentSpec>, source: Option<Source> },
    Import { agent: String, source: Source },
}

/// The newest entries, as they may appear outside of their room, and how many older ones there are.
pub fn newest(mut history: History) -> (History, usize) {
    let older = history.len().saturating_sub(SHOWN);
    history.drain(..older);
    (history.into_iter().filter_map(|(at, entry)| Some((at, entry.taken_out()?))).collect(), older)
}

/// Writes the chat into the folder that all models of the room may read.
pub fn hand_over(shared: &Path, lang: PromptLang, title: &str, id: &str, history: &History) -> Result<PathBuf> {
    let word: String = title.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).take(40).collect();
    let word = word.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-").to_lowercase();
    let id: String = id.chars().filter(char::is_ascii_alphanumeric).collect();
    // The end of an id differs more than its beginning, which often is a time.
    let id = &id[id.len().saturating_sub(8)..];
    let name: Vec<_> = ["chat", &word, id].into_iter().filter(|part| !part.is_empty()).collect();
    let file = shared.join(format!("{}.md", name.join("-")));
    // Create a new file instead of overwriting: a model could have left a link to some other file there.
    let _ = fs::remove_file(&file);
    File::create_new(&file)?.write_all(text(lang, title, history).as_bytes())?;
    Ok(file)
}

/// Markdown with everything that was said. Of the tools only what they were to do.
fn text(lang: PromptLang, title: &str, history: &History) -> String {
    let mut parts = vec![format!("# {}", prompt!(lang, "chat.heading", title = title))];
    let mut speaker = String::new();
    for (_, entry) in history {
        let (who, text) = match entry {
            Entry::Input { from: Sender::Human, text, .. } => (prompt!(lang, "chat.human"), text.clone()),
            Entry::Input { from: Sender::Agent(name), text, .. } => {
                (prompt!(lang, "chat.agent", name = name), text.clone())
            }
            Entry::Message { text } => (prompt!(lang, "chat.model"), text.clone()),
            Entry::Tool { name, detail, .. } => {
                let detail = detail.lines().next().unwrap_or_default();
                let line = prompt!(lang, "chat.tool", name = name, detail = detail);
                (prompt!(lang, "chat.model"), format!("- {line}"))
            }
            _ => continue,
        };
        if who != speaker {
            parts.push(format!("## {who}"));
            speaker = who;
        }
        parts.push(text);
    }
    parts.join("\n\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use konklave_core::Purpose;

    fn said(from: Sender, text: &str) -> Entry {
        let text = text.to_owned();
        Entry::Input {
            from,
            purpose: Purpose::Message,
            text,
            about: None,
            request: Some(3),
            injected: false,
            images: vec!["a.png".into()],
        }
    }

    #[test]
    fn the_file_has_everything_and_names_who_spoke() {
        let dir = std::env::temp_dir().join(format!("konklave-import-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let tool = |detail: &str| Entry::Tool {
            id: "t".into(),
            name: "Bash".into(),
            detail: detail.into(),
            ok: Some(true),
            output: "long".into(),
            images: vec![],
        };
        let history = vec![
            (1, said(Sender::Human, "Build it")),
            (2, Entry::Message { text: "Yes".into() }),
            (3, tool("ls\nmore")),
            (4, said(Sender::Agent("co".into()), "Wait")),
        ];
        let file = hand_over(&dir, PromptLang::En, "The parser: a/b", "01a2-ffff-12345678", &history).unwrap();
        assert_eq!(file.file_name().unwrap(), "chat-the-parser-a-b-12345678.md");
        let expected = "# Earlier conversation: The parser: a/b\n\n## Human\n\nBuild it\n\n## Model\n\nYes\n\n\
                        - Tool Bash: ls\n\n## Message from co\n\nWait\n";
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);
        // Once more replaces it.
        hand_over(&dir, PromptLang::En, "The parser: a/b", "01a2-ffff-12345678", &history).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn outside_of_its_room_an_entry_decides_nothing() {
        let open = r#"{"kind":"approval","id":"1","title":"x","detail":"","on_behalf_of":null,"allowed":null}"#;
        let changes = r#"{"kind":"changes","request":1,"client":"a","files":[],"state":"open"}"#;
        let mut history: History =
            [open, changes].into_iter().map(|text| (1, serde_json::from_str(text).unwrap())).collect();
        history.push((2, said(Sender::Human, "x")));
        let (left, older) = newest(history);
        assert_eq!((left.len(), older), (2, 0));
        assert!(matches!(left[0].1, Entry::Approval { expired: true, .. }));
        assert!(matches!(&left[1].1, Entry::Input { request: None, images, .. } if images.is_empty()));
        let many = vec![(1, Entry::Message { text: "x".into() }); SHOWN + 2];
        assert_eq!((newest(many.clone()).0.len(), newest(many).1), (SHOWN, 2));
    }

    #[test]
    fn an_order_survives_the_way_through_the_database() {
        let chat = ChatRef { harness: "claude".into(), id: "a".into(), project: "/p".into() };
        let order = Order::Import { agent: "a".into(), source: Source::Program(chat.clone()) };
        let text = serde_json::to_string(&order).unwrap();
        let Order::Import { source, .. } = serde_json::from_str(&text).unwrap() else { panic!("{text}") };
        assert_eq!(source, Source::Program(chat));
    }
}
