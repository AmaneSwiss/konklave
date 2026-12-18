//! Logic of Konklave without input and output.

pub mod model;
pub mod relations;
pub mod room;
pub mod text;
pub mod tools;

pub use model::*;
pub use relations::{EVERYONE, Relation, Relations};
pub use room::{
    AgentSpec, AgentView, Effect, MAX_DEPTH, MAX_REPLIES, MAX_WAKES, Pending, Room, RoundView, Status,
};
pub use text::{Lang, PromptLang};
pub use tools::{ToolCall, Trigger};
