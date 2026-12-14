//! Vocabulary of eight events (D9). No `serde_json` type here:
//! the translation of the raw line lives in `app/`.

use crate::ids::{AgentId, MessageId, SessionId, ToolUseId};
use chrono::{DateTime, Utc};

/// Token count of an assistant turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
}

impl Tokens {
    pub const ZERO: Tokens = Tokens {
        input: 0,
        output: 0,
        cache_read: 0,
        cache_creation: 0,
    };

    /// Saturating sum: the total never wraps around.
    pub fn saturating_add(self, other: Tokens) -> Tokens {
        Tokens {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cache_read: self.cache_read.saturating_add(other.cache_read),
            cache_creation: self.cache_creation.saturating_add(other.cache_creation),
        }
    }

    /// Combined token total across input, output, and cache buckets (saturating).
    pub const fn total(self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_creation)
    }
}

/// Session color chosen with `/color`. Holds the **name**, never the RGB value:
/// the mapping to a color lives in `app` (`domain` does not know ratatui).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionColor {
    Red,
    Blue,
    Green,
    Yellow,
    Purple,
    Orange,
    Pink,
    Cyan,
    /// `default`: explicit user reset, different from never having chosen
    /// (which is the absence of `SessionColor` in the state).
    Default,
    /// A name we do not know, preserved as it came; never becomes another color.
    Unknown(String),
}

impl SessionColor {
    /// The accepted names, in the order of the known variants. It is the **only**
    /// list: whoever offers the names (the panel's console) and whoever recognizes them
    /// ([`SessionColor::from_name`]) read the same place.
    pub const NAMES: [&str; 9] = [
        "red", "blue", "green", "yellow", "purple", "orange", "pink", "cyan", "default",
    ];

    /// Color for a name (as `/color` writes it). A name outside the list is
    /// [`SessionColor::Unknown`], never a default dressed up as real.
    pub fn from_name(name: &str) -> Self {
        match name {
            "red" => Self::Red,
            "blue" => Self::Blue,
            "green" => Self::Green,
            "yellow" => Self::Yellow,
            "purple" => Self::Purple,
            "orange" => Self::Orange,
            "pink" => Self::Pink,
            "cyan" => Self::Cyan,
            "default" => Self::Default,
            other => Self::Unknown(other.to_owned()),
        }
    }

    /// Name for display: the same one `/color` writes. An unknown name comes back
    /// as it came, so the screen never invents a color that was not chosen.
    pub fn name(&self) -> &str {
        match self {
            Self::Red => "red",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Yellow => "yellow",
            Self::Purple => "purple",
            Self::Orange => "orange",
            Self::Pink => "pink",
            Self::Cyan => "cyan",
            Self::Default => "default",
            Self::Unknown(name) => name,
        }
    }
}

/// Platform that produced the observed session transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionPlatform {
    ClaudeCode,
    Antigravity,
    OpenCode,
    Codex,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    SessionStart {
        timestamp: DateTime<Utc>,
        session: SessionId,
        directory: Option<String>,
        git_branch: Option<String>,
        /// Version of the tool that wrote the transcript; absent is `None`.
        version: Option<String>,
        /// Platform that wrote the transcript; absent is `None`.
        platform: Option<SessionPlatform>,
    },
    UserPrompt {
        timestamp: DateTime<Utc>,
        /// One-line summary; never the full body (finding 9).
        summary: String,
    },
    AssistantTurn {
        timestamp: DateTime<Utc>,
        model: Option<String>,
        effort: Option<String>,
        advisor: Option<String>,
        /// `message.id`: the token deduplication key (D5).
        message: Option<MessageId>,
        tokens: Option<Tokens>,
    },
    ToolUseStart {
        timestamp: DateTime<Utc>,
        tool_use: ToolUseId,
        name: String,
        /// One-line preview of the tool's main argument (command, path,
        /// pattern...), already summarized; `None` when there is none.
        argument: Option<String>,
        /// Resolved model reported on the assistant line carrying this tool use.
        model: Option<String>,
        /// The line with `tool_use` also carries the message's `usage`; without
        /// this, messages with only tool use would be left out of the total.
        message: Option<MessageId>,
        tokens: Option<Tokens>,
    },
    ToolResult {
        timestamp: DateTime<Utc>,
        tool_use: ToolUseId,
        summary: String,
    },
    SubagentStart {
        timestamp: DateTime<Utc>,
        tool_use: ToolUseId,
        kind: Option<String>,
        description: Option<String>,
        model: Option<String>,
        message: Option<MessageId>,
        tokens: Option<Tokens>,
    },
    SubagentEnd {
        timestamp: DateTime<Utc>,
        tool_use: Option<ToolUseId>,
        agent: Option<AgentId>,
        interrupted: bool,
    },
    TurnEnd {
        timestamp: DateTime<Utc>,
    },
    /// `agent-color` line: has no `timestamp` (the line carries no timestamp).
    SessionColor {
        session: SessionId,
        color: SessionColor,
    },
    /// Session or swarm title:
    /// - `explicit: true` for explicit `/rename` titles (`custom-title` / `agent-name` in Claude Code)
    /// - `explicit: false` for automatic titles (`ai-title` in Claude Code, `swarm { action: "title" }` in Antigravity)
    SessionTitle {
        session: SessionId,
        title: String,
        explicit: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn assistant_turn_without_effort_or_advisor() {
        let timestamp = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let event = Event::AssistantTurn {
            timestamp,
            model: Some("m".into()),
            effort: None,
            advisor: None,
            message: None,
            tokens: None,
        };
        match event {
            Event::AssistantTurn {
                effort, advisor, ..
            } => {
                assert_eq!(effort, None);
                assert_eq!(advisor, None);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    /// Ties the two sides of the list: every name in `NAMES` is recognized and comes
    /// back by the same name, and every known variant has its name in `NAMES`.
    /// Without this, a color added to the enum and forgotten in `NAMES` would
    /// pass in silence.
    #[test]
    fn names_and_from_name_say_the_same_thing() {
        for name in SessionColor::NAMES {
            let color = SessionColor::from_name(name);
            assert!(
                !matches!(color, SessionColor::Unknown(_)),
                "{name} is in NAMES and is not recognized"
            );
            assert_eq!(color.name(), name, "round trip of {name}");
        }
        let known = [
            SessionColor::Red,
            SessionColor::Blue,
            SessionColor::Green,
            SessionColor::Yellow,
            SessionColor::Purple,
            SessionColor::Orange,
            SessionColor::Pink,
            SessionColor::Cyan,
            SessionColor::Default,
        ];
        for color in &known {
            // Exhaustive match: a variant added to the enum does not compile until it
            // is listed here, and the comparison below then requires it in `NAMES`.
            match color {
                SessionColor::Red
                | SessionColor::Blue
                | SessionColor::Green
                | SessionColor::Yellow
                | SessionColor::Purple
                | SessionColor::Orange
                | SessionColor::Pink
                | SessionColor::Cyan
                | SessionColor::Default => {}
                SessionColor::Unknown(name) => panic!("{name} is not a known color"),
            }
        }
        assert_eq!(
            known.iter().map(SessionColor::name).collect::<Vec<_>>(),
            SessionColor::NAMES.to_vec(),
            "every known variant is in NAMES, in the order of the enum"
        );
        assert_eq!(
            SessionColor::Unknown("chartreuse".into()).name(),
            "chartreuse",
            "an unknown name comes back as it came"
        );
    }
}
