//! Tools that the hub offers to the models over MCP.

use crate::model::McpServer;
use crate::prompt;
use crate::text::{Lang, PromptLang};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    TurnFinished,
    TurnFailed,
    ApprovalWaiting,
    TextContains,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "name", content = "arguments", rename_all = "snake_case")]
pub enum ToolCall {
    RoomOverview {},
    ReadDialog {
        agent: String,
        #[serde(default)]
        after_seq: u64,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        include_tool_output: bool,
    },
    WatchAgent {
        agent: String,
        #[serde(default)]
        contains: Option<String>,
        #[serde(default)]
        max_seconds: Option<u64>,
    },
    SendMessage {
        agent: String,
        text: String,
        #[serde(default)]
        urgent: bool,
        #[serde(default)]
        images: Vec<String>,
    },
    AskAgent {
        agent: String,
        question: String,
        #[serde(default)]
        images: Vec<String>,
        #[serde(default)]
        wait_seconds: Option<u64>,
    },
    DelegateTask {
        agent: String,
        goal: String,
        #[serde(default)]
        context: String,
        #[serde(default)]
        images: Vec<String>,
        /// The sub-agent should change files in the project.
        #[serde(default)]
        write: bool,
        /// The sub-agent works in its own copy of the project, next to others.
        #[serde(default)]
        isolated: bool,
        #[serde(default)]
        wait_seconds: Option<u64>,
    },
    /// Takes over what a task has changed in its own copy, or drops it.
    SettleChanges {
        id: u64,
        accept: bool,
    },
    GetRequest {
        id: u64,
        #[serde(default)]
        wait_seconds: Option<u64>,
    },
    CancelRequest {
        id: u64,
    },
    Subscribe {
        agent: String,
        event: Trigger,
        #[serde(default)]
        contains: Option<String>,
        #[serde(default)]
        repeat: bool,
        #[serde(default)]
        cancel: bool,
    },
    ViewImage {
        image: String,
    },
    ShowImage {
        image: String,
        #[serde(default)]
        caption: String,
    },
    ProposeMcpServer(McpServer),
}

impl ToolCall {
    /// Images in the call: paths that the hub replaces with ids before the core sees them.
    pub fn images_mut(&mut self) -> Vec<&mut String> {
        match self {
            ToolCall::SendMessage { images, .. }
            | ToolCall::AskAgent { images, .. }
            | ToolCall::DelegateTask { images, .. } => images.iter_mut().collect(),
            ToolCall::ViewImage { image } | ToolCall::ShowImage { image, .. } => vec![image],
            _ => Vec::new(),
        }
    }

    pub fn parse(lang: PromptLang, name: &str, arguments: Value) -> Result<Self, String> {
        let arguments = if arguments.is_null() { json!({}) } else { arguments };
        serde_json::from_value(json!({ "name": name, "arguments": arguments }))
            .map_err(|e| prompt!(lang, "call.invalid", tool = name, error = e))
    }
}

/// Instead of an id: the latest image in the dialog of the caller.
pub const LAST_IMAGE: &str = "last";

/// Descriptions for `tools/list`. They are in every context, so keep them brief.
pub fn descriptions(lang: PromptLang) -> Value {
    macro_rules! say {
        ($key:literal $(, $var:ident = $value:expr)*) => { prompt!(lang, $key $(, $var = $value)*) };
    }
    let agent = json!({"type": "string", "description": say!("tool.agent")});
    // The language hint works more reliably on the field itself than in the role text.
    let language = Lang::from(lang).name(lang);
    let words = json!({"type": "string", "description": say!("tool.language", language = language)});
    let wait = |default: u64| json!({"type": "integer", "minimum": 0, "maximum": 600, "description": say!("tool.wait", default = default)});
    let images = json!({"type": "array", "items": {"type": "string"}, "description": say!("tool.images")});
    let image = json!({"type": "string", "description": say!("tool.image")});
    let tool = |name: &str, read_only: bool, text: String, props: Value, required: &[&str]| {
        json!({
            "name": name,
            "description": text,
            "inputSchema": {"type": "object", "properties": props, "required": required},
            "annotations": {"readOnlyHint": read_only, "destructiveHint": false, "openWorldHint": false},
        })
    };
    json!([
        tool("room_overview", true, say!("tool.room_overview"), json!({}), &[]),
        tool(
            "read_dialog",
            true,
            say!("tool.read_dialog"),
            json!({"agent": agent,
                   "after_seq": {"type": "integer", "description": say!("tool.read_dialog.after_seq")},
                   "limit": {"type": "integer", "description": say!("tool.read_dialog.limit")},
                   "include_tool_output": {"type": "boolean", "description": say!("tool.read_dialog.output")}}),
            &["agent"]
        ),
        tool(
            "watch_agent",
            true,
            say!("tool.watch_agent"),
            json!({"agent": agent, "contains": {"type": "string"}, "max_seconds": wait(60)}),
            &["agent"]
        ),
        tool(
            "send_message",
            false,
            say!("tool.send_message"),
            json!({"agent": agent, "text": words, "urgent": {"type": "boolean"},
                   "images": images}),
            &["agent", "text"]
        ),
        tool(
            "ask_agent",
            false,
            say!("tool.ask_agent"),
            json!({"agent": agent, "question": words, "images": images, "wait_seconds": wait(120)}),
            &["agent", "question"]
        ),
        tool(
            "delegate_task",
            false,
            say!("tool.delegate_task"),
            json!({"agent": agent, "goal": words, "context": words, "images": images,
                   "write": {"type": "boolean", "description": say!("tool.delegate_task.write")},
                   "isolated": {"type": "boolean", "description": say!("tool.delegate_task.isolated")},
                   "wait_seconds": wait(0)}),
            &["agent", "goal"]
        ),
        tool(
            "settle_changes",
            false,
            say!("tool.settle_changes"),
            json!({"id": {"type": "integer"}, "accept": {"type": "boolean"}}),
            &["id", "accept"]
        ),
        tool(
            "get_request",
            true,
            say!("tool.get_request"),
            json!({"id": {"type": "integer"}, "wait_seconds": wait(0)}),
            &["id"]
        ),
        tool("cancel_request", false, say!("tool.cancel_request"), json!({"id": {"type": "integer"}}), &["id"]),
        tool(
            "subscribe",
            false,
            say!("tool.subscribe"),
            json!({"agent": agent,
                   "event": {"type": "string",
                             "enum": ["turn_finished", "turn_failed", "approval_waiting", "text_contains"]},
                   "contains": {"type": "string", "description": say!("tool.subscribe.contains")},
                   "repeat": {"type": "boolean"},
                   "cancel": {"type": "boolean", "description": say!("tool.subscribe.cancel")}}),
            &["agent", "event"]
        ),
        tool("view_image", true, say!("tool.view_image"), json!({"image": image}), &["image"]),
        tool(
            "show_image",
            false,
            say!("tool.show_image"),
            json!({"image": image, "caption": {"type": "string"}}),
            &["image"]
        ),
        tool(
            "propose_mcp_server",
            false,
            say!("tool.propose_mcp_server"),
            json!({"name": {"type": "string", "description": say!("tool.propose_mcp_server.name")},
                   "command": {"type": "array", "items": {"type": "string"},
                               "description": say!("tool.propose_mcp_server.command")},
                   "url": {"type": "string", "description": say!("tool.propose_mcp_server.url")},
                   "env": {"type": "object", "additionalProperties": {"type": ["string", "null"]},
                           "description": say!("tool.propose_mcp_server.env")},
                   "agents": {"type": "array", "items": {"type": "string"},
                              "description": say!("tool.propose_mcp_server.agents")}}),
            &["name"]
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_described_tool_can_be_called_with_its_required_arguments() {
        for tool in descriptions(PromptLang::Zh).as_array().unwrap() {
            let name = tool["name"].as_str().unwrap();
            let mut args = json!({});
            for key in tool["inputSchema"]["required"].as_array().unwrap() {
                args[key.as_str().unwrap()] = match key.as_str().unwrap() {
                    "id" => json!(1),
                    "accept" => json!(true),
                    "event" => json!("turn_finished"),
                    _ => json!("x"),
                };
            }
            ToolCall::parse(PromptLang::En, name, args).unwrap();
        }
    }

    #[test]
    fn missing_arguments_are_explained() {
        let lang = PromptLang::En;
        assert!(ToolCall::parse(lang, "ask_agent", json!({"agent": "x"})).unwrap_err().contains("question"));
        assert!(ToolCall::parse(lang, "room_overview", Value::Null).is_ok());
    }
}
