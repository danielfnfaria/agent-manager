//! Identifiers as newtypes: swapping one for another is a compile error (D10).

macro_rules! newtype_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

newtype_id!(
    /// Agent identifier: the `<id>` in the `agent-<id>.jsonl` file name.
    ///
    /// Passing a `ToolUseId` where an `AgentId` is expected does not compile:
    ///
    /// ```compile_fail
    /// use monitor_domain::{AgentId, ToolUseId};
    ///
    /// fn wants_agent(_: AgentId) {}
    /// wants_agent(ToolUseId::new("toolu_1"));
    /// ```
    AgentId
);

newtype_id!(
    /// Tool call identifier (`toolUseId`).
    ToolUseId
);

newtype_id!(
    /// Session identifier.
    SessionId
);

newtype_id!(
    /// Assistant message identifier (`message.id`). Several transcript lines
    /// repeat the same `message.id` with the same consumption (D5).
    MessageId
);
