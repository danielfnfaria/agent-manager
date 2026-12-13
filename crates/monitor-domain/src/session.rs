//! Open/closed turn and busy/idle session (D5, findings 5 and 6).
//!
//! The open turn is accumulated from events; the staleness safeguard is
//! derived from the transcript mtime, which comes in as an injected value.

use crate::event::Event;
use chrono::{DateTime, TimeDelta, Utc};

/// Whether a turn is in progress. Only events change it; silence does not close a turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Turn {
    open: bool,
}

impl Turn {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&self) -> bool {
        self.open
    }

    /// A user prompt opens the turn (finding 6); an assistant turn and tool
    /// use keep it open; turn end is the only one that closes it.
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::UserPrompt { .. }
            | Event::AssistantTurn { .. }
            | Event::ToolUseStart { .. }
            | Event::SubagentStart { .. } => self.open = true,
            Event::TurnEnd { .. } => self.open = false,
            Event::SessionStart { .. }
            | Event::ToolResult { .. }
            | Event::SubagentEnd { .. }
            | Event::SessionColor { .. }
            | Event::SessionTitle { .. } => {}
        }
    }
}

/// Busy session = `turn open && (now - transcript mtime < interval)`.
/// With no known mtime there is no sign of life: idle. An mtime in the future
/// is read as "just written" (negative difference < interval).
pub fn session_busy(
    turn: &Turn,
    transcript_mtime: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    interval: TimeDelta,
) -> bool {
    turn.open() && transcript_mtime.is_some_and(|mtime| now.signed_duration_since(mtime) < interval)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::ToolUseId;
    use chrono::TimeZone;

    const INTERVAL: TimeDelta = TimeDelta::seconds(300);

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0)
            .single()
            .expect("valid date")
    }

    fn ago(seconds: i64) -> Option<DateTime<Utc>> {
        Some(now() - TimeDelta::seconds(seconds))
    }

    fn turn_after(events: &[Event]) -> Turn {
        let mut turn = Turn::new();
        for event in events {
            turn.apply(event);
        }
        turn
    }

    fn prompt() -> Event {
        Event::UserPrompt {
            timestamp: now(),
            summary: "x".into(),
        }
    }

    fn assistant() -> Event {
        Event::AssistantTurn {
            timestamp: now(),
            model: None,
            effort: None,
            advisor: None,
            message: None,
            tokens: None,
        }
    }

    fn tool_use() -> Event {
        Event::ToolUseStart {
            timestamp: now(),
            tool_use: ToolUseId::new("t"),
            name: "Bash".into(),
            argument: None,
            model: None,
            message: None,
            tokens: None,
        }
    }

    fn end() -> Event {
        Event::TurnEnd { timestamp: now() }
    }

    #[test]
    fn session_busy_table() {
        let cases = [
            (
                "prompt opens the turn (finding 6)",
                vec![prompt()],
                ago(1),
                true,
            ),
            ("assistant turn", vec![prompt(), assistant()], ago(1), true),
            ("assistant alone", vec![assistant()], ago(1), true),
            (
                "tool without result",
                vec![prompt(), assistant(), tool_use()],
                ago(1),
                true,
            ),
            (
                "90 s of silence, 5 min interval (finding 5)",
                vec![prompt(), assistant()],
                ago(90),
                true,
            ),
            (
                "turn end",
                vec![prompt(), assistant(), end()],
                ago(1),
                false,
            ),
            (
                "new prompt reopens after the end",
                vec![prompt(), end(), prompt()],
                ago(1),
                true,
            ),
            (
                "open turn, transcript cold beyond the interval",
                vec![prompt(), assistant()],
                ago(301),
                false,
            ),
            (
                "open turn, mtime in the future",
                vec![prompt()],
                ago(-30),
                true,
            ),
            ("no events", vec![], ago(1), false),
            ("no known mtime", vec![prompt()], None, false),
        ];
        for (name, events, mtime, expected) in cases {
            let turn = turn_after(&events);
            assert_eq!(
                session_busy(&turn, mtime, now(), INTERVAL),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn session_busy_tool_result_does_not_close() {
        let result = Event::ToolResult {
            timestamp: now(),
            tool_use: ToolUseId::new("t"),
            summary: "ok".into(),
        };
        let turn = turn_after(&[prompt(), tool_use(), result]);
        assert!(session_busy(&turn, ago(1), now(), INTERVAL));
    }
}
