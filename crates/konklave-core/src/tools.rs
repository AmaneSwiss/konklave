//! Tools that the hub offers to the models over MCP.

use crate::model::{DecisionOption, McpServer};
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

/// What a worker tells the client of its request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Report {
    /// How far it is. The work goes on.
    #[default]
    Progress,
    /// It cannot go on without the client.
    Blocker,
    /// It needs an answer, and works on what does not depend on it.
    Question,
}

/// Who gets a resource first among those waiting. Equal ones are served in the order they asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
}

fn yes() -> bool {
    true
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
    /// Tells the client of a request how the work on it is going. The client is never named by the caller.
    ReportProgress {
        text: String,
        #[serde(default)]
        kind: Report,
        /// Without it: the request of the running turn.
        #[serde(default)]
        id: Option<u64>,
        #[serde(default)]
        urgent: bool,
        #[serde(default)]
        images: Vec<String>,
    },
    /// Lets one of the caller's own requests rest, or continues it with `resume`.
    PauseRequest {
        id: u64,
        #[serde(default)]
        resume: bool,
        #[serde(default)]
        reason: String,
    },
    /// Asks for a resource of the shared machine, and waits in line if it is taken.
    ClaimResource {
        resource: String,
        #[serde(default)]
        purpose: String,
        #[serde(default)]
        priority: Priority,
        /// Nothing else heavy runs next to it, whatever its resource.
        #[serde(default = "yes")]
        heavy: bool,
        /// After this time without a renewal, the claim counts as abandoned.
        #[serde(default)]
        minutes: Option<u64>,
    },
    ReleaseResource {
        id: u64,
    },
    ResourceStatus {},
    /// Has the caller woken at a time, or cancels such a wake-up.
    WakeMe {
        #[serde(default)]
        in_seconds: Option<u64>,
        /// With an explicit offset or `Z`.
        #[serde(default)]
        at: Option<String>,
        #[serde(default)]
        note: String,
        #[serde(default)]
        cancel: Option<u64>,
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
    /// Asks for a decision that neither the caller nor its role can make.
    RequestDecision {
        question: String,
        why: String,
        options: Vec<DecisionOption>,
        /// Number of the option the caller would take, counted from 1.
        recommended: usize,
        /// The role that this belongs to.
        #[serde(default)]
        role: Option<String>,
        #[serde(default)]
        blocking: bool,
    },
    /// Makes a decision the caller was asked for.
    Decide {
        id: u64,
        /// Counted from 1.
        #[serde(default)]
        option: Option<usize>,
        #[serde(default)]
        comment: String,
        #[serde(default)]
        pass_on: bool,
        /// Takes back an own question.
        #[serde(default)]
        withdraw: bool,
    },
}

impl ToolCall {
    /// Images in the call: paths that the hub replaces with ids before the core sees them.
    pub fn images_mut(&mut self) -> Vec<&mut String> {
        match self {
            ToolCall::SendMessage { images, .. }
            | ToolCall::AskAgent { images, .. }
            | ToolCall::DelegateTask { images, .. }
            | ToolCall::ReportProgress { images, .. } => images.iter_mut().collect(),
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
            "report_progress",
            false,
            say!("tool.report_progress"),
            json!({"text": words,
                   "kind": {"type": "string", "enum": ["progress", "blocker", "question"],
                            "description": say!("tool.report_progress.kind")},
                   "id": {"type": "integer", "description": say!("tool.report_progress.id")},
                   "urgent": {"type": "boolean"},
                   "images": images}),
            &["text"]
        ),
        tool(
            "pause_request",
            false,
            say!("tool.pause_request"),
            json!({"id": {"type": "integer"},
                   "resume": {"type": "boolean", "description": say!("tool.pause_request.resume")},
                   "reason": words}),
            &["id"]
        ),
        tool(
            "claim_resource",
            false,
            say!("tool.claim_resource"),
            json!({"resource": {"type": "string", "description": say!("tool.claim_resource.resource")},
                   "purpose": {"type": "string", "description": say!("tool.claim_resource.purpose")},
                   "priority": {"type": "string", "enum": ["low", "normal", "high"]},
                   "heavy": {"type": "boolean", "description": say!("tool.claim_resource.heavy")},
                   "minutes": {"type": "integer", "minimum": 1, "maximum": 720,
                               "description": say!("tool.claim_resource.minutes")}}),
            &["resource"]
        ),
        tool(
            "release_resource",
            false,
            say!("tool.release_resource"),
            json!({"id": {"type": "integer"}}),
            &["id"]
        ),
        tool("resource_status", true, say!("tool.resource_status"), json!({}), &[]),
        tool(
            "wake_me",
            false,
            say!("tool.wake_me"),
            json!({"in_seconds": {"type": "integer", "minimum": 10, "maximum": 604_800},
                   "at": {"type": "string", "description": say!("tool.wake_me.at")},
                   "note": {"type": "string", "description": say!("tool.wake_me.note")},
                   "cancel": {"type": "integer", "description": say!("tool.wake_me.cancel")}}),
            &[]
        ),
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
        tool(
            "request_decision",
            false,
            say!("tool.request_decision"),
            json!({"question": words,
                   "why": {"type": "string", "description": say!("tool.request_decision.why")},
                   "options": {"type": "array", "minItems": 2, "maxItems": 6,
                               "description": say!("tool.request_decision.options"),
                               "items": {"type": "object", "required": ["label"],
                                         "properties": {"label": {"type": "string"}, "description": {"type": "string"}}}},
                   "recommended": {"type": "integer", "minimum": 1,
                                   "description": say!("tool.request_decision.recommended")},
                   "role": {"type": "string", "description": say!("tool.request_decision.role")},
                   "blocking": {"type": "boolean", "description": say!("tool.request_decision.blocking")}}),
            &["question", "why", "options", "recommended"]
        ),
        tool(
            "decide",
            false,
            say!("tool.decide"),
            json!({"id": {"type": "integer"},
                   "option": {"type": "integer", "minimum": 1, "description": say!("tool.decide.option")},
                   "comment": {"type": "string", "description": say!("tool.decide.comment")},
                   "pass_on": {"type": "boolean", "description": say!("tool.decide.pass_on")},
                   "withdraw": {"type": "boolean", "description": say!("tool.decide.withdraw")}}),
            &["id"]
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
                    "id" | "recommended" => json!(1),
                    "options" => json!([{"label": "x"}, {"label": "y", "description": "z"}]),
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

    #[test]
    fn a_claim_is_heavy_and_of_normal_priority_unless_said_otherwise() {
        let call = ToolCall::parse(PromptLang::En, "claim_resource", json!({"resource": "cpu"})).unwrap();
        assert!(matches!(call, ToolCall::ClaimResource { heavy: true, priority: Priority::Normal, .. }));
        assert!(Priority::High > Priority::Normal && Priority::Normal > Priority::Low);
    }
}
