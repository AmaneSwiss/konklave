//! Reads what the programs have kept of a conversation and turns it into entries like those of a room.
//!
//! Everything in here is pure: the files and commands that deliver the text are in `chats.rs`.

use crate::vscode::path_of;
use crate::{clip, epoch_ms};
use konklave_core::{Entry, Millis, Purpose, Sender};
use serde_json::Value;
use std::collections::HashMap;

pub type History = Vec<(Millis, Entry)>;

const LONGEST_DETAIL: usize = 2000;
const LONGEST_OUTPUT: usize = 4000;

/// Collects entries in the order in which they were said.
#[derive(Default)]
pub struct Reader {
    entries: History,
    /// Tools without a result so far.
    open: HashMap<String, usize>,
}

impl Reader {
    /// `None` stands for a time that the program did not note. The entry then gets the one before it.
    fn push(&mut self, at: Option<Millis>, entry: Entry) {
        let before = self.entries.last().map_or(0, |(at, _)| *at);
        self.entries.push((at.unwrap_or(before), entry));
    }

    pub fn human(&mut self, at: Option<Millis>, text: &str) {
        let text = without_report(text).trim();
        if !text.is_empty() {
            self.push(
                at,
                Entry::Input {
                    from: Sender::Human,
                    purpose: Purpose::Message,
                    text: text.to_owned(),
                    about: None,
                    request: None,
                    injected: false,
                    images: Vec::new(),
                },
            );
        }
    }

    pub fn message(&mut self, at: Option<Millis>, text: &str) {
        if !text.trim().is_empty() {
            self.push(at, Entry::Message { text: text.trim().to_owned() });
        }
    }

    pub fn tool(&mut self, at: Option<Millis>, id: &str, name: &str, detail: &str) {
        let entry = Entry::Tool {
            id: id.to_owned(),
            name: name.to_owned(),
            detail: clip(detail, LONGEST_DETAIL),
            ok: None,
            output: String::new(),
            images: Vec::new(),
        };
        self.open.insert(id.to_owned(), self.entries.len());
        self.push(at, entry);
    }

    pub fn result(&mut self, id: &str, worked: bool, text: &str) {
        let entry = self.open.remove(id).and_then(|at| self.entries.get_mut(at));
        if let Some((_, Entry::Tool { ok, output, .. })) = entry {
            (*ok, *output) = (Some(worked), clip(text, LONGEST_OUTPUT));
        }
    }

    /// A tool whose result is missing was cut off. Nothing is running any more.
    pub fn finish(mut self) -> History {
        for at in self.open.into_values() {
            if let Entry::Tool { ok, .. } = &mut self.entries[at].1 {
                *ok = Some(false);
            }
        }
        self.entries
    }
}

/// Without the situation report that Konklave puts in front of a message.
fn without_report(text: &str) -> &str {
    if !["[Room: ", "[房间："].iter().any(|report| text.starts_with(report)) {
        return text;
    }
    text.split_once("\n\n").map_or("", |(_, rest)| rest)
}

fn str_of(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// Text of a result: the text itself, blocks with text, or whatever else it is.
fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(blocks) if blocks.iter().any(|b| b["text"].is_string()) => {
            blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n")
        }
        other => other.to_string(),
    }
}

/// What Claude Code writes into the history in the name of the human.
const NOT_SAID: [&str; 5] =
    ["<command-", "<local-command-", "<system-reminder>", "<task-notification>", "[Request interrupted by user"];

/// Lines of a `.jsonl` file of Claude Code. `describe` names the essence of a tool call.
pub fn claude(lines: impl Iterator<Item = Value>, describe: impl Fn(&Value) -> String) -> History {
    let mut reader = Reader::default();
    for line in lines {
        // Side chains belong to sub-agents, and summaries repeat what is already there.
        let skipped = ["isSidechain", "isMeta", "isCompactSummary"].iter().any(|key| line[key] == true);
        let kind = str_of(&line["type"]);
        if skipped || !["user", "assistant"].contains(&kind) {
            continue;
        }
        let at = line["timestamp"].as_str().and_then(epoch_ms);
        let content = &line["message"]["content"];
        let said = |reader: &mut Reader, text: &str| match kind {
            "assistant" => reader.message(at, text),
            _ if NOT_SAID.iter().any(|start| text.trim_start().starts_with(start)) => {}
            _ => reader.human(at, text),
        };
        if let Some(text) = content.as_str() {
            said(&mut reader, text);
        }
        for block in content.as_array().into_iter().flatten() {
            match str_of(&block["type"]) {
                "text" => said(&mut reader, str_of(&block["text"])),
                "tool_use" => {
                    let detail = describe(&block["input"]);
                    reader.tool(at, str_of(&block["id"]), str_of(&block["name"]), &detail);
                }
                "tool_result" => {
                    let worked = block["is_error"] != true;
                    reader.result(str_of(&block["tool_use_id"]), worked, &text_of(&block["content"]));
                }
                _ => {}
            }
        }
    }
    reader.finish()
}

/// Lines of a `messages.jsonl` of the Abacus CLI.
pub fn abacus(lines: impl Iterator<Item = Value>, describe: impl Fn(&Value) -> String) -> History {
    let mut reader = Reader::default();
    for line in lines {
        let at = line["metadata"]["at"].as_str().and_then(epoch_ms);
        for part in line["parts"].as_array().into_iter().flatten() {
            let kind = str_of(&part["type"]);
            match kind {
                "text" if line["role"] == "user" => reader.human(at, str_of(&part["text"])),
                "text" => reader.message(at, str_of(&part["text"])),
                _ => {
                    // Built-in tools carry their name in the type, those of MCP servers next to it.
                    let name = kind.strip_prefix("tool-").or(part["toolName"].as_str());
                    if let Some(name) = name {
                        let id = str_of(&part["toolCallId"]);
                        reader.tool(at, id, name, &describe(&part["input"]));
                        let error = &part["errorText"];
                        let output = if error.is_null() { &part["output"] } else { error };
                        if !output.is_null() {
                            reader.result(id, error.is_null(), &text_of(output));
                        }
                    }
                }
            }
        }
    }
    reader.finish()
}

/// What `opencode export` prints. Version 2 names the kind of a message in `type`, version 1 its sender in `info`.
pub fn opencode(export: &Value) -> History {
    let mut reader = Reader::default();
    for message in export["messages"].as_array().into_iter().flatten() {
        if message["type"].is_string() {
            opencode_v2(&mut reader, message);
            continue;
        }
        let at = message["info"]["time"]["created"].as_u64();
        for part in message["parts"].as_array().into_iter().flatten() {
            match str_of(&part["type"]) {
                // What opencode itself adds for the model, for example the content of an attached file.
                "text" if part["synthetic"] == true => {}
                "text" if message["info"]["role"] == "user" => reader.human(at, str_of(&part["text"])),
                "text" => reader.message(part["time"]["start"].as_u64().or(at), str_of(&part["text"])),
                "tool" => {
                    let (id, state) = (str_of(&part["callID"]), &part["state"]);
                    let input = &state["input"];
                    let detail = input["command"].as_str().map_or_else(|| input.to_string(), str::to_owned);
                    reader.tool(state["time"]["start"].as_u64().or(at), id, str_of(&part["tool"]), &detail);
                    match str_of(&state["status"]) {
                        "completed" => reader.result(id, true, &text_of(&state["output"])),
                        "error" => reader.result(id, false, &text_of(&state["error"])),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
    reader.finish()
}

/// Everything but `user` and `assistant` is what opencode itself notes or adds for the model.
fn opencode_v2(reader: &mut Reader, message: &Value) {
    let at = message["time"]["created"].as_u64();
    if message["type"] == "user" {
        return reader.human(at, str_of(&message["text"]));
    }
    let parts = message["content"].as_array().filter(|_| message["type"] == "assistant");
    for part in parts.into_iter().flatten() {
        let begun = part["time"]["created"].as_u64().or(at);
        match str_of(&part["type"]) {
            "text" => reader.message(begun, str_of(&part["text"])),
            "tool" => {
                let (id, state) = (str_of(&part["id"]), &part["state"]);
                let input = &state["input"];
                let detail = input["command"].as_str().map_or_else(|| input.to_string(), str::to_owned);
                reader.tool(begun, id, str_of(&part["name"]), &detail);
                match str_of(&state["status"]) {
                    "completed" => reader.result(id, true, &text_of(&state["content"])),
                    "error" => reader.result(id, false, str_of(&state["error"]["message"])),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// Lines of a `transcript_full.jsonl` of Antigravity.
pub fn antigravity(lines: impl Iterator<Item = Value>) -> History {
    let mut reader = Reader::default();
    // Results have no id. They follow their calls, in the same order.
    let (mut calls, mut next) = (0, 0);
    for line in lines {
        let (at, text) = (line["created_at"].as_str().and_then(epoch_ms), str_of(&line["content"]));
        match str_of(&line["type"]) {
            // Around the request of the human there is more, which Antigravity adds for the model.
            "USER_INPUT" => {
                let request =
                    text.split_once("<USER_REQUEST>").and_then(|(_, rest)| rest.split_once("</USER_REQUEST>"));
                reader.human(at, request.map_or(text, |(request, _)| request.trim()));
            }
            "PLANNER_RESPONSE" => {
                reader.message(at, text);
                next = calls;
                for call in line["tool_calls"].as_array().into_iter().flatten() {
                    reader.tool(at, &calls.to_string(), str_of(&call["name"]), &call["args"].to_string());
                    calls += 1;
                }
            }
            "GENERIC" => {
                let failed = line["status"] == "ERROR";
                let text = if failed && text.is_empty() { text_of(&line["error"]) } else { text.to_owned() };
                reader.result(&next.to_string(), !failed, &text);
                next += 1;
            }
            _ => {}
        }
    }
    reader.finish()
}

/// A chat of VS Code in the form that it has there in memory.
pub fn vscode(chat: &Value) -> History {
    let mut reader = Reader::default();
    for request in chat["requests"].as_array().into_iter().flatten() {
        let asked = request["timestamp"].as_u64();
        reader.human(asked, str_of(&request["message"]["text"]));
        let answered = request["responseTimestamp"].as_u64().or(asked);
        // An answer is cut wherever something stands between the words.
        let mut text = String::new();
        let flush = |reader: &mut Reader, text: &mut String| reader.message(answered, &std::mem::take(text));
        for (at, part) in request["response"].as_array().into_iter().flatten().enumerate() {
            match str_of(&part["kind"]) {
                // The rest of a code block whose content became a change to a file.
                "" if part["value"].as_str().is_some_and(|value| value.trim() == "```") => {}
                "" => text.push_str(str_of(&part["value"])),
                "inlineReference" => text.push_str(&reference(part)),
                "toolInvocationSerialized" => {
                    let detail = vscode_detail(part);
                    if detail.is_empty() {
                        continue;
                    }
                    flush(&mut reader, &mut text);
                    let (id, begun) = (str_of(&part["toolCallId"]), part["startedAt"].as_u64().or(answered));
                    reader.tool(begun, id, str_of(&part["toolId"]), &detail);
                    if part["isComplete"] == true {
                        let output = &part["toolSpecificData"]["terminalCommandOutput"]["text"];
                        reader.result(id, part["resultError"] != true, str_of(output));
                    }
                }
                "textEditGroup" => {
                    flush(&mut reader, &mut text);
                    let id = format!("edit-{at}");
                    reader.tool(answered, &id, "edit", str_of(&part["uri"]["fsPath"]));
                    reader.result(&id, true, "");
                }
                _ => {}
            }
        }
        flush(&mut reader, &mut text);
    }
    reader.finish()
}

/// A file or a name in the program, to which the window of VS Code links.
fn reference(part: &Value) -> String {
    let target = &part["inlineReference"];
    let path = [&target["path"], &target["uri"]["path"]].into_iter().find_map(|path| path.as_str());
    let name = [&part["name"], &target["name"]].into_iter().find_map(|name| name.as_str());
    let name = name.or_else(|| path?.rsplit('/').next()).unwrap_or_default();
    if name.is_empty() { String::new() } else { format!("`{name}`") }
}

/// The command, otherwise the sentence that VS Code shows for the tool. Links in it have no words, only an address.
fn vscode_detail(part: &Value) -> String {
    if let Some(command) = part["toolSpecificData"]["commandLine"]["original"].as_str() {
        return command.to_owned();
    }
    let said = |text: &Value| {
        text.as_str().or_else(|| text["value"].as_str()).filter(|t| !t.is_empty()).map(str::to_owned)
    };
    let text = said(&part["pastTenseMessage"]).or_else(|| said(&part["invocationMessage"])).unwrap_or_default();
    let mut pieces = text.split("[](");
    let mut detail = pieces.next().unwrap_or_default().to_owned();
    for piece in pieces {
        let (address, rest) = piece.split_once(')').unwrap_or((piece, ""));
        detail.push_str(&path_of(address));
        detail.push_str(rest);
    }
    detail
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// One short line per entry.
    fn told(history: &History) -> Vec<String> {
        let line = |(at, entry): &(Millis, Entry)| match entry {
            Entry::Input { text, .. } => format!("{at} human {text}"),
            Entry::Message { text } => format!("{at} model {text}"),
            Entry::Tool { name, detail, ok, output, .. } => format!("{at} {name}({detail}) {ok:?} {output}"),
            other => format!("{other:?}"),
        };
        history.iter().map(line).collect()
    }

    #[test]
    fn a_chat_of_claude_keeps_only_what_was_said_and_done() {
        let time = "1970-01-01T00:00:01.5Z";
        let line =
            |kind: &str, content: Value| json!({"type": kind, "timestamp": time, "message": {"content": content}});
        let mut side = line("assistant", json!([{"type": "text", "text": "sub-agent"}]));
        side["isSidechain"] = json!(true);
        let lines = [
            line("user", json!("[Room: You are co.]\n\nBuild it\n\nnow")),
            line("user", json!("<command-name>/model</command-name>")),
            side,
            line("assistant", json!([{"type": "thinking", "thinking": "hm"}, {"type": "text", "text": "Yes."}])),
            line(
                "assistant",
                json!([{"type": "tool_use", "id": "t", "name": "Bash", "input": {"command": "ls"}}]),
            ),
            line(
                "user",
                json!([{"type": "tool_result", "tool_use_id": "t", "content": [{"type": "text", "text": "a.txt"}]}]),
            ),
            line(
                "assistant",
                json!([{"type": "tool_use", "id": "cut", "name": "Read", "input": {"command": "x"}}]),
            ),
            json!({"type": "ai-title", "aiTitle": "Parser"}),
        ];
        let history = claude(lines.into_iter(), |input| str_of(&input["command"]).to_owned());
        assert_eq!(
            told(&history),
            [
                "1000 human Build it\n\nnow",
                "1000 model Yes.",
                "1000 Bash(ls) Some(true) a.txt",
                "1000 Read(x) Some(false) "
            ]
        );
    }

    #[test]
    fn a_chat_of_abacus_names_both_kinds_of_tools() {
        let at = json!({"at": "1970-01-01T00:00:02.000Z"});
        let lines = [
            json!({"role": "user", "metadata": at, "parts": [{"type": "text", "text": "Look"}]}),
            json!({"role": "assistant", "metadata": at, "parts": [
                {"type": "step-start"}, {"type": "reasoning", "text": "hm"},
                {"type": "tool-grep", "toolCallId": "1", "input": {"q": "x"}, "output": {"hits": 2}},
                {"type": "dynamic-tool", "toolName": "konklave.ask", "toolCallId": "2", "input": {}, "errorText": "no"},
                {"type": "text", "text": "Done"}]}),
        ];
        let history = abacus(lines.into_iter(), Value::to_string);
        assert_eq!(
            told(&history),
            [
                "2000 human Look",
                "2000 grep({\"q\":\"x\"}) Some(true) {\"hits\":2}",
                "2000 konklave.ask({}) Some(false) no",
                "2000 model Done"
            ]
        );
    }

    #[test]
    fn a_chat_of_opencode_leaves_out_what_it_added_itself() {
        let export = json!({"messages": [
            {"info": {"role": "user", "time": {"created": 5}}, "parts": [
                {"type": "text", "text": "Go"}, {"type": "text", "text": "file", "synthetic": true}]},
            {"info": {"role": "assistant", "time": {"created": 6}}, "parts": [
                {"type": "tool", "tool": "bash", "callID": "c",
                 "state": {"status": "completed", "input": {"command": "ls"}, "output": "a", "time": {"start": 7}}},
                {"type": "text", "text": "Ok", "time": {"start": 8}}]}]});
        assert_eq!(told(&opencode(&export)), ["5 human Go", "7 bash(ls) Some(true) a", "8 model Ok"]);
    }

    #[test]
    fn a_chat_of_opencode_2_reads_the_same() {
        let export = json!({"messages": [
            {"type": "user", "text": "Go", "time": {"created": 5}},
            {"type": "assistant", "time": {"created": 6}, "content": [
                {"type": "reasoning", "text": "Hm"},
                {"type": "tool", "id": "c", "name": "shell", "time": {"created": 7},
                 "state": {"status": "completed", "input": {"command": "ls"}, "content": [{"type": "text", "text": "a"}]}},
                {"type": "tool", "id": "d", "name": "write", "time": {"created": 8},
                 "state": {"status": "error", "input": {"path": "b"}, "error": {"message": "declined"}}},
                {"type": "text", "text": "Ok"}]},
            {"type": "synthetic", "text": "<background-result>", "time": {"created": 9}},
            {"type": "idle", "time": {"created": 9}}]});
        assert_eq!(
            told(&opencode(&export)),
            [
                "5 human Go",
                "7 shell(ls) Some(true) a",
                "8 write({\"path\":\"b\"}) Some(false) declined",
                "6 model Ok"
            ]
        );
    }

    #[test]
    fn a_chat_of_vs_code_keeps_words_together_and_names_changed_files() {
        let tool = |id: &str, more: Value| {
            let mut tool = json!({"kind": "toolInvocationSerialized", "toolCallId": id, "toolId": id, "startedAt": 7,
                                  "isComplete": true});
            tool.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            tool
        };
        let response = json!([
            {"kind": "thinking", "value": "Hm"},
            {"value": "See "}, {"kind": "inlineReference", "inlineReference": {"path": "/a/b.rs"}}, {"value": "."},
            tool("read", json!({"pastTenseMessage": {"value": "Read [](file:///a/b.rs), all"}})),
            tool("hidden", json!({"invocationMessage": ""})),
            tool("run", json!({"resultError": true, "toolSpecificData": {"commandLine": {"original": "ls"}}})),
            {"value": "\n```\n"}, {"kind": "codeblockUri"},
            {"kind": "textEditGroup", "uri": {"fsPath": "/a/c.rs"}},
            {"value": "\n```\n"}, {"value": "Done"}]);
        let chat = json!({"requests": [{"timestamp": 5, "responseTimestamp": 6, "message": {"text": "Go"},
                                        "response": response}]});
        let file = path_of("file:///a/b.rs");
        assert_eq!(
            told(&vscode(&chat)),
            [
                "5 human Go",
                "6 model See `b.rs`.",
                &*format!("7 read(Read {file}, all) Some(true) "),
                "7 run(ls) Some(false) ",
                "6 edit(/a/c.rs) Some(true) ",
                "6 model Done"
            ]
        );
    }

    #[test]
    fn results_of_antigravity_find_their_calls() {
        let call = |name: &str| json!({"name": name, "args": {}});
        let lines = [
            json!({"type": "USER_INPUT", "created_at": "1970-01-01T00:00:01Z",
                   "content": "<USER_REQUEST>\nHello\n</USER_REQUEST>\n<ADDITIONAL_METADATA>x</ADDITIONAL_METADATA>"}),
            json!({"type": "PLANNER_RESPONSE", "tool_calls": [call("a"), call("b")]}),
            json!({"type": "GENERIC", "status": "DONE", "content": "first"}),
            // The second call was never answered. The next answer belongs to the next call.
            json!({"type": "PLANNER_RESPONSE", "tool_calls": [call("c")]}),
            json!({"type": "GENERIC", "status": "ERROR", "error": "broken"}),
            json!({"type": "PLANNER_RESPONSE", "content": "Bye"}),
        ];
        assert_eq!(
            told(&antigravity(lines.into_iter())),
            [
                "1000 human Hello",
                "1000 a({}) Some(true) first",
                "1000 b({}) Some(false) ",
                "1000 c({}) Some(false) broken",
                "1000 model Bye"
            ]
        );
    }
}
