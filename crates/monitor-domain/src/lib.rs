//! Pure domain: types, event vocabulary and rules. Touches neither disk nor clock.
#![deny(clippy::unwrap_used)]
#![deny(clippy::disallowed_types, clippy::disallowed_methods)]

pub mod agent;
pub mod event;
pub mod fold;
pub mod ids;
pub mod log;
pub mod session;
pub mod state;
pub mod tree;

pub use agent::{AgentMeta, AgentNode, AgentState, Origin};
pub use event::{Event, SessionColor, SessionPlatform, Tokens};
pub use fold::{MemoryCallCounts, SessionState, classify_memory_tool_name};
pub use ids::{AgentId, MessageId, SessionId, ToolUseId};
pub use log::{Log, LogEntry, LogKind};
pub use session::{Turn, session_busy};
pub use state::state;
pub use tree::{AgentView, Call, Counts, LivePath, Parent, Resolutions, SubagentResolution, Tree};
