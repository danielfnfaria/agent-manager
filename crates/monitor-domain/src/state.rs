//! Derived agent state (D4): pure function, no memory.
//!
//! The node holds only raw observations; the state is recomputed every round.
//! That is why "resumed agent stuck in completed" (finding 2) is inexpressible.

use crate::agent::{AgentNode, AgentState};
use chrono::{DateTime, TimeDelta, Utc};

/// State of an agent. `now` and `interval` are injected values.
///
/// - `stoppedByUser` => interrupted; `finished: true` => completed;
/// - otherwise, sign of life = `max(transcript mtime, meta mtime)`:
///   within the interval => running (the `finished` key only appears on
///   completion, finding 1); outside it, or with no signal at all => unknown.
///
/// A sign of life in the future (skewed clock, NFS) is read as "just written",
/// hence alive. There is no `unwrap`: the negative difference is already the case.
pub fn state(node: &AgentNode, now: DateTime<Utc>, interval: TimeDelta) -> AgentState {
    let meta = node.meta.as_ref();
    if meta.and_then(|m| m.stopped_by_user) == Some(true) {
        return AgentState::Interrupted;
    }
    if meta.and_then(|m| m.finished) == Some(true) {
        return AgentState::Completed;
    }
    match node.transcript_mtime.max(node.meta_mtime) {
        Some(alive) if now.signed_duration_since(alive) < interval => AgentState::Running,
        _ => AgentState::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentMeta;
    use crate::ids::AgentId;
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

    fn meta(finished: Option<bool>, stopped: Option<bool>) -> Option<AgentMeta> {
        Some(AgentMeta {
            kind: None,
            description: None,
            tool_use_id: None,
            depth: None,
            parent: None,
            model: None,
            finished,
            stopped_by_user: stopped,
        })
    }

    fn node(
        meta: Option<AgentMeta>,
        meta_mtime: Option<DateTime<Utc>>,
        transcript_mtime: Option<DateTime<Utc>>,
    ) -> AgentNode {
        AgentNode {
            id: AgentId::new("a1"),
            meta,
            meta_mtime,
            transcript_mtime,
        }
    }

    #[test]
    fn agent_state_table() {
        use AgentState::*;
        let cases = [
            (
                "interrupted",
                node(meta(None, Some(true)), ago(10), ago(10)),
                Interrupted,
            ),
            (
                "interrupted wins over completed",
                node(meta(Some(true), Some(true)), ago(10), ago(10)),
                Interrupted,
            ),
            (
                "completed",
                node(meta(Some(true), None), ago(10), ago(10)),
                Completed,
            ),
            (
                "completed even when cold",
                node(meta(Some(true), None), ago(9_000), ago(9_000)),
                Completed,
            ),
            (
                "no finished, hot transcript (finding 1)",
                node(meta(None, None), ago(9_000), ago(3)),
                Running,
            ),
            (
                "no finished, both cold",
                node(meta(None, None), ago(600), ago(900)),
                Unknown,
            ),
            (
                "finished false is not completion",
                node(meta(Some(false), None), ago(600), ago(600)),
                Unknown,
            ),
            (
                "transcript mtime in the future",
                node(meta(None, None), ago(9_000), ago(-60)),
                Running,
            ),
            (
                "meta mtime in the future",
                node(meta(None, None), ago(-60), ago(9_000)),
                Running,
            ),
            (
                "hot meta, cold transcript: resumed (finding 2)",
                node(meta(None, None), ago(5), ago(9_000)),
                Running,
            ),
            (
                "meta not written yet, hot transcript",
                node(None, None, ago(5)),
                Running,
            ),
            (
                "meta not written yet, cold transcript",
                node(None, None, ago(900)),
                Unknown,
            ),
            ("no signal at all", node(None, None, None), Unknown),
            (
                "exactly at the interval is already cold",
                node(meta(None, None), None, ago(300)),
                Unknown,
            ),
        ];
        for (name, node, expected) in cases {
            assert_eq!(state(&node, now(), INTERVAL), expected, "{name}");
        }
    }

    #[test]
    fn resumed_agent_goes_back_to_running_without_memory() {
        let completed = node(meta(Some(true), None), ago(10), ago(9_000));
        assert_eq!(state(&completed, now(), INTERVAL), AgentState::Completed);
        let resumed = node(meta(None, None), ago(2), ago(9_000));
        assert_eq!(state(&resumed, now(), INTERVAL), AgentState::Running);
    }
}
