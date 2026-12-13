//! Agent node: raw observations only; the state is derived (D4).

use crate::ids::{AgentId, ToolUseId};
use chrono::{DateTime, Utc};

/// Agent state. Four values, never an `Option<bool>` going around (D10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentState {
    Running,
    Completed,
    Interrupted,
    Unknown,
}

/// Snapshot of `meta.json`. Every field is an `Option`: absent is absent,
/// never a default dressed up as real.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentMeta {
    pub kind: Option<String>,
    pub description: Option<String>,
    pub tool_use_id: Option<ToolUseId>,
    pub depth: Option<u32>,
    pub parent: Option<AgentId>,
    pub model: Option<String>,
    /// The meta's `finished` key; it goes away when the agent is resumed.
    pub finished: Option<bool>,
    /// The meta's `stoppedByUser` key.
    pub stopped_by_user: Option<bool>,
}

/// Node of the agent tree. There is no progress field: no UI can make up a
/// number that the source does not provide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentNode {
    /// Key: the `<id>` in the `agent-<id>.jsonl` file name.
    pub id: AgentId,
    /// `None` while the meta has not been written yet.
    pub meta: Option<AgentMeta>,
    pub meta_mtime: Option<DateTime<Utc>>,
    pub transcript_mtime: Option<DateTime<Utc>>,
}

/// Which transcript an event came from: the main session's or an agent's.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Origin {
    Main,
    Subagent(AgentId),
}
