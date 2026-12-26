//! Logic of Konklave without input and output.

pub mod model;
pub mod relations;
pub mod roles;
pub mod room;
pub mod text;
pub mod time;
pub mod tools;

pub use model::*;
pub use relations::{EVERYONE, Relation, Relations};
pub use roles::{Role, RoleView, Roles};
pub use room::{
    Advisor, AgentSpec, AgentView, COLORS, ClaimView, Effect, Excerpt, Exhausted, MAX_DEPTH, MAX_HELPERS,
    MAX_REPLIES, MAX_WAKES, MailView, Pending, Posting, Program, RequestView, Room, RoundView, Status, TimerView,
};
pub use text::{Lang, PromptLang};
pub use time::{format_instant, parse_instant};
pub use tools::{Priority, Report, ToolCall, Trigger};
