//! Fold of events into the session state (D5): only what is append-only is
//! accumulated here. What comes from a rewritten file (meta, mtime) is derived in
//! [`crate::tree`] and [`crate::state`].
//!
//! Everything the fold accumulates is labeled by the event's [`Origin`]. That is
//! what allows **discarding a transcript's accumulated data** when the reader
//! signals `restarted`: the file starts over and redelivers every event, so
//! summing them again would duplicate tokens, log and activity.

use crate::agent::{AgentNode, Origin};
use crate::event::{Event, SessionColor, SessionPlatform, Tokens};
use crate::ids::{AgentId, MessageId, SessionId, ToolUseId};
use crate::log::{DEFAULT_CAP, Log, LogKind};
use crate::session::{Turn, session_busy};
use crate::tree::{Call, Resolutions, Tree};
use chrono::{DateTime, TimeDelta, Utc};
use std::collections::{HashMap, HashSet};

/// Counts of `agent-memory` MCP tool invocations observed across a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryCallCounts {
    pub brief: usize,
    pub search: usize,
    pub read: usize,
    pub write: usize,
    pub handoff: usize,
}

impl MemoryCallCounts {
    pub const ZERO: Self = Self {
        brief: 0,
        search: 0,
        read: 0,
        write: 0,
        handoff: 0,
    };

    pub const fn total(self) -> usize {
        self.brief
            .saturating_add(self.search)
            .saturating_add(self.read)
            .saturating_add(self.write)
            .saturating_add(self.handoff)
    }

    pub const fn saturating_add(self, other: Self) -> Self {
        Self {
            brief: self.brief.saturating_add(other.brief),
            search: self.search.saturating_add(other.search),
            read: self.read.saturating_add(other.read),
            write: self.write.saturating_add(other.write),
            handoff: self.handoff.saturating_add(other.handoff),
        }
    }

    fn bump(&mut self, canonical_tool: &str) {
        match canonical_tool {
            "memory_brief" => self.brief = self.brief.saturating_add(1),
            "memory_search" => self.search = self.search.saturating_add(1),
            "memory_read" | "memory_sessions" | "memory_session_read" => {
                self.read = self.read.saturating_add(1);
            }
            "memory_write" | "memory_feedback" => self.write = self.write.saturating_add(1),
            "memory_handoff" => self.handoff = self.handoff.saturating_add(1),
            _ => {}
        }
    }
}

/// Maps any raw MCP tool identifier (bare or server-prefixed) to one of the
/// canonical `agent-memory` tool names.
pub fn classify_memory_tool_name(raw_name: &str) -> Option<&'static str> {
    let trimmed = raw_name.trim().to_ascii_lowercase();
    [
        "memory_brief",
        "memory_search",
        "memory_read",
        "memory_write",
        "memory_handoff",
        "memory_feedback",
        "memory_sessions",
        "memory_session_read",
    ]
    .into_iter()
    .find(|&canonical| {
        if trimmed == canonical {
            return true;
        }
        trimmed.strip_suffix(canonical).is_some_and(|prefix| {
            prefix.ends_with("__")
                || prefix.ends_with('_')
                || prefix.ends_with(':')
                || prefix.ends_with('/')
        })
    })
}

#[derive(Debug, Clone)]
pub struct SessionState {
    session: Option<SessionId>,
    directory: Option<String>,
    git_branch: Option<String>,
    version: Option<String>,
    platform: Option<SessionPlatform>,
    model: Option<String>,
    effort: Option<String>,
    advisor: Option<String>,
    /// Color from `/color`; `None` = the user never chose one.
    session_color: Option<SessionColor>,
    /// Explicit `/rename` title (`custom-title` / `agent-name` in Claude Code).
    /// Always takes precedence over `auto_title`, even if `auto_title` arrives later.
    custom_title: Option<String>,
    /// Automatic title (`ai-title` in Claude Code, `swarm { action: "title" }` in Antigravity).
    auto_title: Option<String>,
    turn: Turn,
    /// Totals per origin; the session total is the sum.
    tokens: HashMap<Origin, Tokens>,
    /// Memory MCP tool invocations per origin; cleared per origin on transcript restart.
    memory_calls: HashMap<Origin, MemoryCallCounts>,
    /// `message.id`s already counted, per origin: consumption is per distinct
    /// message, not per line (D5: summing per line inflates the total ~2.5x).
    seen_messages: HashMap<Origin, HashSet<MessageId>>,
    unrecognized: HashMap<Origin, u64>,
    activity: HashMap<AgentId, u64>,
    /// Latest resolved model observed directly in each subagent's own transcript.
    agent_models: HashMap<AgentId, String>,
    calls: HashMap<ToolUseId, Call>,
    resolutions: Resolutions,
    log: Log,
}

impl Default for SessionState {
    fn default() -> Self {
        Self::new(DEFAULT_CAP)
    }
}

impl SessionState {
    pub fn new(log_cap: usize) -> Self {
        Self {
            session: None,
            directory: None,
            git_branch: None,
            version: None,
            platform: None,
            model: None,
            effort: None,
            advisor: None,
            session_color: None,
            custom_title: None,
            auto_title: None,
            turn: Turn::new(),
            tokens: HashMap::new(),
            memory_calls: HashMap::new(),
            seen_messages: HashMap::new(),
            unrecognized: HashMap::new(),
            activity: HashMap::new(),
            agent_models: HashMap::new(),
            calls: HashMap::new(),
            resolutions: Resolutions::default(),
            log: Log::with_cap(log_cap),
        }
    }

    pub fn session(&self) -> Option<&SessionId> {
        self.session.as_ref()
    }
    pub fn directory(&self) -> Option<&str> {
        self.directory.as_deref()
    }
    pub fn git_branch(&self) -> Option<&str> {
        self.git_branch.as_deref()
    }
    /// Tool version, when the transcript records it.
    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }
    /// Platform that produced the observed session, when known.
    pub fn platform(&self) -> Option<SessionPlatform> {
        self.platform
    }
    /// Model of the main session's most recent turn.
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }
    pub fn effort(&self) -> Option<&str> {
        self.effort.as_deref()
    }
    pub fn advisor(&self) -> Option<&str> {
        self.advisor.as_deref()
    }
    /// Session color chosen with `/color`; `None` if never chosen.
    pub fn session_color(&self) -> Option<&SessionColor> {
        self.session_color.as_ref()
    }
    /// Effective session or swarm title recorded in the transcript; `None` if never set.
    /// Explicit `/rename` titles (`custom-title` / `agent-name`) always beat automatic titles
    /// (`ai-title` / `swarm title`).
    pub fn session_title(&self) -> Option<&str> {
        self.custom_title.as_deref().or(self.auto_title.as_deref())
    }
    pub fn turn(&self) -> &Turn {
        &self.turn
    }
    pub fn log(&self) -> &Log {
        &self.log
    }
    pub fn calls(&self) -> &HashMap<ToolUseId, Call> {
        &self.calls
    }
    pub fn resolutions(&self) -> &Resolutions {
        &self.resolutions
    }
    pub fn activity(&self) -> &HashMap<AgentId, u64> {
        &self.activity
    }
    pub fn agent_models(&self) -> &HashMap<AgentId, String> {
        &self.agent_models
    }

    /// Session token totals: sum of the origins, each `message.id` once.
    pub fn tokens(&self) -> Tokens {
        self.tokens
            .values()
            .fold(Tokens::ZERO, |total, t| total.saturating_add(*t))
    }

    /// Total `agent-memory` MCP tool invocations observed across main and subagent transcripts.
    pub fn memory_calls(&self) -> MemoryCallCounts {
        self.memory_calls
            .values()
            .fold(MemoryCallCounts::ZERO, |acc, c| acc.saturating_add(*c))
    }

    pub fn tokens_for_origin(&self, origin: &Origin) -> Tokens {
        self.tokens.get(origin).copied().unwrap_or(Tokens::ZERO)
    }

    /// Unrecognized lines, summed across the transcripts.
    pub fn unrecognized(&self) -> u64 {
        self.unrecognized.values().sum()
    }

    /// The counter lives in each reader's translator (and resets with it); here
    /// we only record the current value, without accumulating on top.
    pub fn set_unrecognized(&mut self, origin: &Origin, total: u64) {
        self.unrecognized.insert(origin.clone(), total);
    }

    /// Forgets everything that came from `origin`: the transcript started over
    /// and will redeliver the events from the beginning (`Round::restarted`).
    /// For the main session, this includes what it defines by itself
    /// (identifier, model, turn...).
    pub fn discard_origin(&mut self, origin: &Origin) {
        self.tokens.remove(origin);
        self.memory_calls.remove(origin);
        self.seen_messages.remove(origin);
        self.unrecognized.remove(origin);
        self.calls.retain(|_, c| &c.origin != origin);
        self.resolutions.discard_origin(origin);
        self.log.discard_origin(origin);
        match origin {
            Origin::Main => {
                self.session = None;
                self.directory = None;
                self.git_branch = None;
                self.version = None;
                self.platform = None;
                self.model = None;
                self.effort = None;
                self.advisor = None;
                self.session_color = None;
                self.custom_title = None;
                self.auto_title = None;
                self.turn = Turn::new();
            }
            Origin::Subagent(id) => {
                self.activity.remove(id);
                self.agent_models.remove(id);
            }
        }
    }

    /// Applies an event coming from `origin`.
    ///
    /// Only the main session defines identifier, directory, model, effort and
    /// turn: a subagent's prompt and assistant neither open nor close the
    /// session's turn. Tokens and log add up all origins.
    pub fn apply(&mut self, origin: &Origin, event: &Event) {
        let main = *origin == Origin::Main;
        if let Origin::Subagent(id) = origin {
            if !matches!(event, Event::SessionStart { .. }) {
                *self.activity.entry(id.clone()).or_insert(0) += 1;
            }
        }
        if main {
            self.turn.apply(event);
        }
        match event {
            Event::SessionStart { .. }
            | Event::SessionColor { .. }
            | Event::SessionTitle { .. } => self.apply_session_metadata(main, event),
            Event::UserPrompt { .. } | Event::AssistantTurn { .. } | Event::TurnEnd { .. } => {
                self.apply_turn_event(origin, event);
            }
            Event::ToolUseStart { .. } | Event::ToolResult { .. } => {
                self.apply_tool_event(origin, event);
            }
            Event::SubagentStart { .. } | Event::SubagentEnd { .. } => {
                self.apply_subagent_event(origin, event);
            }
        }
    }

    fn record_model(&mut self, origin: &Origin, model: Option<&str>) {
        let real_model = model
            .map(str::trim)
            .filter(|m| !(m.is_empty() || m.starts_with('<') && m.ends_with('>')));
        let Some(m) = real_model else {
            return;
        };
        match origin {
            Origin::Main => self.model = Some(m.to_owned()),
            Origin::Subagent(id) => {
                self.agent_models.insert(id.clone(), m.to_owned());
            }
        }
    }

    fn apply_session_metadata(&mut self, main: bool, event: &Event) {
        match event {
            Event::SessionStart {
                session,
                directory,
                git_branch,
                version,
                platform,
                ..
            } => {
                if main {
                    self.session = Some(session.clone());
                    self.directory = directory.clone();
                    self.git_branch = git_branch.clone();
                    self.version = version.clone();
                    self.platform = *platform;
                }
            }
            Event::SessionColor { session, color } => {
                // LAST-WINS: the last line wins. Claude Code rewrites the
                // `agent-color` line dozens of times (143 identical ones in one
                // session) and here the repetition is harmless. Do NOT dedupe or
                // sum: unlike tokens (repeated `message.id` inflated 2.5x), there
                // is no count to inflate.
                // Only the observed session's line counts; with no known session
                // (still no `SessionStart`) there is no way to check, so ignore.
                if main && self.session.as_ref() == Some(session) {
                    self.session_color = Some(color.clone());
                }
            }
            Event::SessionTitle {
                session,
                title,
                explicit,
            } => {
                if main && !title.is_empty() && self.session.as_ref() == Some(session) {
                    if *explicit {
                        self.custom_title = Some(title.clone());
                    } else {
                        self.auto_title = Some(title.clone());
                    }
                }
            }
            _ => {}
        }
    }

    fn apply_turn_event(&mut self, origin: &Origin, event: &Event) {
        match event {
            Event::UserPrompt { timestamp, summary } => {
                self.log
                    .insert(*timestamp, origin.clone(), LogKind::Prompt, summary);
            }
            Event::AssistantTurn {
                timestamp,
                model,
                effort,
                advisor,
                message,
                tokens,
            } => {
                self.record_model(origin, model.as_deref());
                if *origin == Origin::Main {
                    self.effort = effort.clone();
                    self.advisor = advisor.clone();
                }
                self.count(origin, message.as_ref(), tokens.as_ref());
                let text = match model {
                    Some(m) => format!("assistant ({m})"),
                    None => "assistant".to_owned(),
                };
                self.log
                    .insert(*timestamp, origin.clone(), LogKind::Assistant, &text);
            }
            Event::TurnEnd { timestamp } => {
                self.log
                    .insert(*timestamp, origin.clone(), LogKind::TurnEnd, "turn end");
            }
            _ => {}
        }
    }

    fn apply_tool_event(&mut self, origin: &Origin, event: &Event) {
        match event {
            Event::ToolUseStart {
                timestamp,
                name,
                argument,
                model,
                message,
                tokens,
                ..
            } => {
                self.record_model(origin, model.as_deref());
                self.count(origin, message.as_ref(), tokens.as_ref());
                if let Some(canonical) = classify_memory_tool_name(name).or_else(|| {
                    if name.to_ascii_lowercase().contains("mcp") {
                        argument.as_deref().and_then(classify_memory_tool_name)
                    } else {
                        None
                    }
                }) {
                    self.memory_calls
                        .entry(origin.clone())
                        .or_default()
                        .bump(canonical);
                }
                // Tool name and, when there is one, the argument preview.
                let text = match argument {
                    Some(a) => format!("{name} {a}"),
                    None => name.clone(),
                };
                self.log
                    .insert(*timestamp, origin.clone(), LogKind::Tool, &text);
            }
            Event::ToolResult {
                timestamp, summary, ..
            } => {
                self.log
                    .insert(*timestamp, origin.clone(), LogKind::Result, summary);
            }
            _ => {}
        }
    }

    fn apply_subagent_event(&mut self, origin: &Origin, event: &Event) {
        match event {
            Event::SubagentStart {
                timestamp,
                tool_use,
                kind,
                description,
                model,
                message,
                tokens,
            } => {
                self.count(origin, message.as_ref(), tokens.as_ref());
                // Only records the call: the node comes from disk and never from here (D3).
                self.calls.insert(
                    tool_use.clone(),
                    Call {
                        origin: origin.clone(),
                        timestamp: *timestamp,
                        kind: kind.clone(),
                        description: description.clone(),
                        model: model.clone(),
                    },
                );
                let text = format!(
                    "subagent {}",
                    description
                        .as_deref()
                        .or(kind.as_deref())
                        .unwrap_or("no description")
                );
                self.log
                    .insert(*timestamp, origin.clone(), LogKind::Agent, &text);
            }
            Event::SubagentEnd {
                timestamp,
                tool_use,
                agent,
                interrupted,
            } => {
                self.resolutions.record(
                    origin.clone(),
                    *timestamp,
                    tool_use.as_ref(),
                    agent.as_ref(),
                    *interrupted,
                );
                let text = if *interrupted {
                    "subagent stopped"
                } else {
                    "subagent done"
                };
                self.log
                    .insert(*timestamp, origin.clone(), LogKind::AgentEnd, text);
            }
            _ => {}
        }
    }

    /// Sums a message's consumption **only once**: the same `message.id`
    /// appears on several lines with the same `usage`. Without a `message.id`
    /// there is no way to deduplicate, and the line counts.
    fn count(&mut self, origin: &Origin, message: Option<&MessageId>, tokens: Option<&Tokens>) {
        let Some(tokens) = tokens else { return };
        if let Some(id) = message {
            if !self
                .seen_messages
                .entry(origin.clone())
                .or_default()
                .insert(id.clone())
            {
                return;
            }
        }
        let total = self.tokens.entry(origin.clone()).or_insert(Tokens::ZERO);
        *total = total.saturating_add(*tokens);
    }

    /// Busy session: open turn (accumulated) and recent transcript (derived).
    pub fn busy(
        &self,
        transcript_mtime: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
        interval: TimeDelta,
    ) -> bool {
        session_busy(&self.turn, transcript_mtime, now, interval)
    }

    /// Agent tree derived this round from the nodes on disk.
    pub fn tree(&self, nodes: &[AgentNode], now: DateTime<Utc>, interval: TimeDelta) -> Tree {
        Tree::build_with_resolutions(
            nodes,
            &self.calls,
            &self.resolutions,
            &self.agent_models,
            &self.activity,
            now,
            interval,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn t(s: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0)
            .single()
            .unwrap_or(DateTime::UNIX_EPOCH)
            + TimeDelta::seconds(s)
    }

    fn turn(s: i64, message: &str, output: u64) -> Event {
        Event::AssistantTurn {
            timestamp: t(s),
            model: Some("m".into()),
            effort: Some("high".into()),
            advisor: None,
            message: Some(MessageId::new(message)),
            tokens: Some(Tokens {
                input: 1,
                output,
                cache_read: 0,
                cache_creation: 0,
            }),
        }
    }

    #[test]
    fn same_message_on_several_lines_counts_once() {
        let mut state = SessionState::default();
        for s in 0..3 {
            state.apply(&Origin::Main, &turn(s, "msg_1", 10));
        }
        state.apply(&Origin::Main, &turn(5, "msg_2", 7));
        assert_eq!(
            state.tokens(),
            Tokens {
                input: 2,
                output: 17,
                cache_read: 0,
                cache_creation: 0
            }
        );
    }

    #[test]
    fn subagent_neither_opens_turn_nor_sets_session_model() {
        let mut state = SessionState::default();
        let sub = Origin::Subagent(AgentId::new("a1"));
        state.apply(&sub, &turn(0, "msg_a", 3));
        assert!(!state.turn().open());
        assert_eq!(state.model(), None);
        assert_eq!(state.tokens().output, 3, "but the consumption counts");
        assert_eq!(state.activity().get(&AgentId::new("a1")), Some(&1));
    }

    #[test]
    fn discard_origin_resets_its_accumulated_data_and_only_its() {
        let mut state = SessionState::default();
        let sub = Origin::Subagent(AgentId::new("a1"));
        state.apply(&Origin::Main, &turn(0, "msg_p", 5));
        state.apply(&sub, &turn(1, "msg_a", 3));
        state.discard_origin(&Origin::Main);
        assert_eq!(state.tokens().output, 3);
        assert_eq!(state.model(), None);
        assert_eq!(state.log().len(), 1);
        // Redelivery: counted again, without duplicating.
        state.apply(&Origin::Main, &turn(0, "msg_p", 5));
        assert_eq!(state.tokens().output, 8);
    }

    fn start(id: &str) -> Event {
        Event::SessionStart {
            timestamp: t(0),
            session: SessionId::new(id),
            directory: None,
            git_branch: None,
            version: None,
            platform: Some(SessionPlatform::ClaudeCode),
        }
    }

    fn color(id: &str, name: &str) -> Event {
        Event::SessionColor {
            session: SessionId::new(id),
            color: SessionColor::from_name(name),
        }
    }

    #[test]
    fn from_name_table() {
        use SessionColor::*;
        let cases = [
            ("red", Red),
            ("blue", Blue),
            ("green", Green),
            ("yellow", Yellow),
            ("purple", Purple),
            ("orange", Orange),
            ("pink", Pink),
            ("cyan", Cyan),
            ("default", Default),
            ("chartreuse", Unknown("chartreuse".into())),
            ("Pink", Unknown("Pink".into())),
            ("", Unknown(String::new())),
        ];
        for (name, expected) in cases {
            assert_eq!(SessionColor::from_name(name), expected, "{name:?}");
        }
    }

    #[test]
    fn session_color_starts_with_no_choice() {
        assert_eq!(SessionState::default().session_color(), None);
    }

    #[test]
    fn session_color_last_wins_and_repetition_is_harmless() {
        let mut e = SessionState::default();
        e.apply(&Origin::Main, &start("s1"));
        for _ in 0..143 {
            e.apply(&Origin::Main, &color("s1", "pink"));
        }
        assert_eq!(e.session_color(), Some(&SessionColor::Pink));
        e.apply(&Origin::Main, &color("s1", "cyan"));
        e.apply(&Origin::Main, &color("s1", "default"));
        assert_eq!(e.session_color(), Some(&SessionColor::Default));
        e.apply(&Origin::Main, &color("s1", "red"));
        assert_eq!(e.session_color(), Some(&SessionColor::Red));
    }

    #[test]
    fn unknown_session_color_stays_visible() {
        let mut e = SessionState::default();
        e.apply(&Origin::Main, &start("s1"));
        e.apply(&Origin::Main, &color("s1", "chartreuse"));
        assert_eq!(
            e.session_color(),
            Some(&SessionColor::Unknown("chartreuse".into()))
        );
    }

    #[test]
    fn color_from_another_session_is_ignored() {
        let mut e = SessionState::default();
        e.apply(&Origin::Main, &start("s1"));
        e.apply(&Origin::Main, &color("s1", "green"));
        e.apply(&Origin::Main, &color("other", "red"));
        assert_eq!(e.session_color(), Some(&SessionColor::Green));
        let mut empty = SessionState::default();
        empty.apply(&Origin::Main, &start("s1"));
        empty.apply(&Origin::Main, &color("other", "red"));
        assert_eq!(empty.session_color(), None);
    }

    #[test]
    fn session_color_disappears_when_the_main_origin_is_discarded() {
        let mut e = SessionState::default();
        e.apply(&Origin::Main, &start("s1"));
        e.apply(&Origin::Main, &color("s1", "blue"));
        e.discard_origin(&Origin::Main);
        assert_eq!(e.session_color(), None);
    }

    #[test]
    fn session_color_does_not_open_turn() {
        let mut e = SessionState::default();
        e.apply(&Origin::Main, &start("s1"));
        e.apply(&Origin::Main, &color("s1", "blue"));
        assert!(!e.turn().open());
    }

    #[test]
    fn platform_is_set_by_main_and_cleared_on_discard() {
        let mut e = SessionState::default();
        assert_eq!(e.platform(), None);
        let agy = Event::SessionStart {
            timestamp: t(0),
            session: SessionId::new("s1"),
            directory: Some("/proj".into()),
            git_branch: None,
            version: None,
            platform: Some(SessionPlatform::Antigravity),
        };
        e.apply(&Origin::Subagent(AgentId::new("a1")), &agy);
        assert_eq!(e.platform(), None, "subagent does not set session platform");
        e.apply(&Origin::Main, &agy);
        assert_eq!(e.platform(), Some(SessionPlatform::Antigravity));
        e.discard_origin(&Origin::Main);
        assert_eq!(e.platform(), None);
    }

    #[test]
    fn subagent_end_resolves_agent_without_finished_meta_both_hot_and_cold() {
        use crate::agent::{AgentMeta, AgentState};

        let mut e = SessionState::default();
        e.apply(&Origin::Main, &start("s1"));
        // Resolved by AgentId + ToolUseId (completed).
        e.apply(
            &Origin::Main,
            &Event::SubagentEnd {
                timestamp: t(100),
                tool_use: Some(ToolUseId::new("toolu_sync")),
                agent: Some(AgentId::new("sync_done")),
                interrupted: false,
            },
        );
        // Resolved by AgentId only (async <task-notification> failed/interrupted).
        e.apply(
            &Origin::Main,
            &Event::SubagentEnd {
                timestamp: t(120),
                tool_use: None,
                agent: Some(AgentId::new("async_fail")),
                interrupted: true,
            },
        );
        // Resolved by ToolUseId only.
        e.apply(
            &Origin::Main,
            &Event::SubagentEnd {
                timestamp: t(110),
                tool_use: Some(ToolUseId::new("toolu_only")),
                agent: None,
                interrupted: false,
            },
        );

        let make_node = |id: &str, tool: Option<&str>, mtime: DateTime<Utc>| AgentNode {
            id: AgentId::new(id),
            meta: Some(AgentMeta {
                kind: Some("Explore".into()),
                description: None,
                tool_use_id: tool.map(ToolUseId::new),
                depth: None,
                parent: None,
                model: None,
                finished: None,
                stopped_by_user: None,
            }),
            meta_mtime: Some(mtime),
            transcript_mtime: Some(mtime),
        };

        let nodes = vec![
            // Finished right at t(100), plus tiny 1s flush jitter within tolerance.
            make_node("sync_done", Some("toolu_sync"), t(101)),
            make_node("async_fail", None, t(119)),
            make_node("by_tool_only", Some("toolu_only"), t(109)),
            make_node("still_running", None, t(125)),
        ];

        // While hot (now = t(130), interval = 300s): ended agents are already resolved.
        let hot_tree = e.tree(&nodes, t(130), TimeDelta::seconds(300));
        assert_eq!(
            hot_tree.agent(&AgentId::new("sync_done")).map(|a| a.state),
            Some(AgentState::Completed)
        );
        assert_eq!(
            hot_tree.agent(&AgentId::new("async_fail")).map(|a| a.state),
            Some(AgentState::Interrupted)
        );
        assert_eq!(
            hot_tree
                .agent(&AgentId::new("by_tool_only"))
                .map(|a| a.state),
            Some(AgentState::Completed)
        );
        assert_eq!(
            hot_tree
                .agent(&AgentId::new("still_running"))
                .map(|a| a.state),
            Some(AgentState::Running)
        );

        // Long after 5 min (now = t(10_000)): ended agents stay Completed/Interrupted, NOT Unknown!
        let cold_tree = e.tree(&nodes, t(10_000), TimeDelta::seconds(300));
        assert_eq!(
            cold_tree.agent(&AgentId::new("sync_done")).map(|a| a.state),
            Some(AgentState::Completed)
        );
        assert_eq!(
            cold_tree
                .agent(&AgentId::new("async_fail"))
                .map(|a| a.state),
            Some(AgentState::Interrupted)
        );
        assert_eq!(
            cold_tree
                .agent(&AgentId::new("by_tool_only"))
                .map(|a| a.state),
            Some(AgentState::Completed)
        );
        assert_eq!(
            cold_tree
                .agent(&AgentId::new("still_running"))
                .map(|a| a.state),
            Some(AgentState::Unknown)
        );

        // Log distinguishes completed vs interrupted.
        let log_texts: Vec<&str> = e.log().entries().map(|entry| entry.text.as_str()).collect();
        assert!(log_texts.contains(&"subagent done"));
        assert!(log_texts.contains(&"subagent stopped"));
    }

    #[test]
    fn resumed_subagent_returns_to_running_after_earlier_subagent_end() {
        use crate::agent::{AgentMeta, AgentState};

        let mut e = SessionState::default();
        e.apply(&Origin::Main, &start("s1"));
        e.apply(
            &Origin::Main,
            &Event::SubagentEnd {
                timestamp: t(100),
                tool_use: Some(ToolUseId::new("toolu_1")),
                agent: Some(AgentId::new("a1")),
                interrupted: false,
            },
        );

        // Agent gets resumed at t(150): transcript_mtime > t(100) + RESOLUTION_TOLERANCE.
        let resumed = vec![AgentNode {
            id: AgentId::new("a1"),
            meta: Some(AgentMeta {
                kind: Some("Explore".into()),
                description: None,
                tool_use_id: Some(ToolUseId::new("toolu_1")),
                depth: None,
                parent: None,
                model: None,
                finished: None,
                stopped_by_user: None,
            }),
            meta_mtime: Some(t(95)),
            transcript_mtime: Some(t(150)),
        }];
        let tree = e.tree(&resumed, t(160), TimeDelta::seconds(300));
        assert_eq!(
            tree.agent(&AgentId::new("a1")).map(|a| a.state),
            Some(AgentState::Running),
            "Pitfall #2: resumed subagent must return to Running despite earlier SubagentEnd"
        );

        // When the resumed subagent finishes a second time at t(200), the newer resolution wins.
        e.apply(
            &Origin::Main,
            &Event::SubagentEnd {
                timestamp: t(200),
                tool_use: None,
                agent: Some(AgentId::new("a1")),
                interrupted: false,
            },
        );
        let tree_after = e.tree(&resumed, t(1_000), TimeDelta::seconds(300));
        assert_eq!(
            tree_after.agent(&AgentId::new("a1")).map(|a| a.state),
            Some(AgentState::Completed)
        );
    }

    #[test]
    fn discard_origin_clears_only_that_origins_subagent_resolutions() {
        use crate::agent::AgentState;

        let mut e = SessionState::default();
        e.apply(&Origin::Main, &start("s1"));
        e.apply(
            &Origin::Main,
            &Event::SubagentEnd {
                timestamp: t(100),
                tool_use: None,
                agent: Some(AgentId::new("from_main")),
                interrupted: false,
            },
        );
        e.apply(
            &Origin::Subagent(AgentId::new("parent_sub")),
            &Event::SubagentEnd {
                timestamp: t(100),
                tool_use: None,
                agent: Some(AgentId::new("from_sub")),
                interrupted: false,
            },
        );

        e.discard_origin(&Origin::Main);

        let nodes = vec![
            AgentNode {
                id: AgentId::new("from_main"),
                meta: None,
                meta_mtime: None,
                transcript_mtime: Some(t(90)),
            },
            AgentNode {
                id: AgentId::new("from_sub"),
                meta: None,
                meta_mtime: None,
                transcript_mtime: Some(t(90)),
            },
        ];
        let tree = e.tree(&nodes, t(1_000), TimeDelta::seconds(300));
        assert_eq!(
            tree.agent(&AgentId::new("from_main")).map(|a| a.state),
            Some(AgentState::Unknown),
            "resolution from discarded Main origin must be forgotten"
        );
        assert_eq!(
            tree.agent(&AgentId::new("from_sub")).map(|a| a.state),
            Some(AgentState::Completed),
            "resolution from untouched subagent origin must remain"
        );
    }

    #[test]
    fn subagent_transcript_model_overrides_bare_spawn_alias_and_ignores_synthetic() {
        use crate::agent::AgentMeta;

        let mut e = SessionState::default();
        e.apply(&Origin::Main, &start("s1"));
        e.apply(
            &Origin::Main,
            &Event::SubagentStart {
                timestamp: t(1),
                tool_use: ToolUseId::new("toolu_exec"),
                kind: Some("executor".into()),
                description: Some("PR1".into()),
                model: Some("opus".into()),
                message: None,
                tokens: None,
            },
        );
        // Subagent emits a ToolUseStart with its real resolved API model, plus a synthetic line.
        e.apply(
            &Origin::Subagent(AgentId::new("exec1")),
            &Event::ToolUseStart {
                timestamp: t(2),
                tool_use: ToolUseId::new("toolu_read"),
                name: "Read".into(),
                argument: None,
                model: Some("claude-opus-5-5".into()),
                message: None,
                tokens: None,
            },
        );
        e.apply(
            &Origin::Subagent(AgentId::new("exec1")),
            &Event::AssistantTurn {
                timestamp: t(3),
                model: Some("<synthetic>".into()),
                effort: None,
                advisor: None,
                message: None,
                tokens: None,
            },
        );

        let nodes = vec![
            // Meta has bare alias `"opus"` -> subagent transcript model `"claude-opus-5-5"` wins!
            AgentNode {
                id: AgentId::new("exec1"),
                meta: Some(AgentMeta {
                    kind: Some("executor".into()),
                    description: Some("PR1".into()),
                    tool_use_id: Some(ToolUseId::new("toolu_exec")),
                    depth: None,
                    parent: None,
                    model: Some("opus".into()),
                    finished: None,
                    stopped_by_user: None,
                }),
                meta_mtime: Some(t(2)),
                transcript_mtime: Some(t(3)),
            },
            // Concrete meta model (e.g. Antigravity SwarmModelSwitch) is preserved!
            AgentNode {
                id: AgentId::new("switched"),
                meta: Some(AgentMeta {
                    kind: Some("swarm".into()),
                    description: Some("worker".into()),
                    tool_use_id: None,
                    depth: None,
                    parent: None,
                    model: Some("gemini-4-hydrogen-high".into()),
                    finished: None,
                    stopped_by_user: None,
                }),
                meta_mtime: Some(t(2)),
                transcript_mtime: Some(t(3)),
            },
        ];
        e.apply(
            &Origin::Subagent(AgentId::new("switched")),
            &Event::AssistantTurn {
                timestamp: t(1),
                model: Some("gemini-4-neon-high".into()),
                effort: None,
                advisor: None,
                message: None,
                tokens: None,
            },
        );

        let tree = e.tree(&nodes, t(10), TimeDelta::seconds(300));
        assert_eq!(
            tree.agent(&AgentId::new("exec1"))
                .and_then(|a| a.model.as_deref()),
            Some("claude-opus-5-5")
        );
        assert_eq!(
            tree.agent(&AgentId::new("switched"))
                .and_then(|a| a.model.as_deref()),
            Some("gemini-4-hydrogen-high")
        );

        // Discarding the subagent origin clears its observed transcript model and falls back to alias.
        e.discard_origin(&Origin::Subagent(AgentId::new("exec1")));
        let tree_after = e.tree(&nodes, t(10), TimeDelta::seconds(300));
        assert_eq!(
            tree_after
                .agent(&AgentId::new("exec1"))
                .and_then(|a| a.model.as_deref()),
            Some("opus")
        );
    }

    #[test]
    fn session_title_explicit_beats_auto_even_when_auto_arrives_later() {
        let mut e = SessionState::new(10);
        e.apply(
            &Origin::Main,
            &Event::SessionStart {
                timestamp: t(0),
                session: SessionId::new("s1"),
                directory: None,
                git_branch: None,
                version: None,
                platform: Some(SessionPlatform::ClaudeCode),
            },
        );
        assert_eq!(e.session_title(), None);

        // Automatic titles follow last-wins while no explicit title exists.
        e.apply(
            &Origin::Main,
            &Event::SessionTitle {
                session: SessionId::new("s1"),
                title: "Auto 1".into(),
                explicit: false,
            },
        );
        assert_eq!(e.session_title(), Some("Auto 1"));
        e.apply(
            &Origin::Main,
            &Event::SessionTitle {
                session: SessionId::new("s1"),
                title: "Auto 2".into(),
                explicit: false,
            },
        );
        assert_eq!(e.session_title(), Some("Auto 2"));

        // Explicit `/rename` overrides automatic title.
        e.apply(
            &Origin::Main,
            &Event::SessionTitle {
                session: SessionId::new("s1"),
                title: "Explicit 1".into(),
                explicit: true,
            },
        );
        assert_eq!(e.session_title(), Some("Explicit 1"));

        // Subsequent automatic title (re-emitted on later turns in Claude Code) MUST NOT override explicit title.
        e.apply(
            &Origin::Main,
            &Event::SessionTitle {
                session: SessionId::new("s1"),
                title: "Auto 3".into(),
                explicit: false,
            },
        );
        assert_eq!(e.session_title(), Some("Explicit 1"));

        // Subsequent explicit title updates via last-wins.
        e.apply(
            &Origin::Main,
            &Event::SessionTitle {
                session: SessionId::new("s1"),
                title: "Explicit 2".into(),
                explicit: true,
            },
        );
        assert_eq!(e.session_title(), Some("Explicit 2"));

        // Wrong session id and subagent origin are ignored.
        e.apply(
            &Origin::Main,
            &Event::SessionTitle {
                session: SessionId::new("other"),
                title: "Foreign".into(),
                explicit: true,
            },
        );
        e.apply(
            &Origin::Subagent(AgentId::new("sub")),
            &Event::SessionTitle {
                session: SessionId::new("s1"),
                title: "From Subagent".into(),
                explicit: true,
            },
        );
        assert_eq!(e.session_title(), Some("Explicit 2"));

        // Discarding main resets both custom and auto titles.
        e.discard_origin(&Origin::Main);
        assert_eq!(e.session_title(), None);
    }

    #[test]
    fn memory_calls_track_direct_prefixed_and_mcp_dispatcher_tools_and_reset_on_discard() {
        let mut e = SessionState::default();
        let sub = Origin::Subagent(AgentId::new("a1"));
        let tool = |name: &str, arg: Option<&str>| Event::ToolUseStart {
            timestamp: t(1),
            tool_use: ToolUseId::new("tu"),
            name: name.to_owned(),
            argument: arg.map(str::to_owned),
            model: None,
            message: None,
            tokens: None,
        };

        e.apply(
            &Origin::Main,
            &tool("mcp__agent-memory__memory_brief", None),
        );
        e.apply(&Origin::Main, &tool("call_mcp_tool", Some("memory_search")));
        e.apply(&Origin::Main, &tool("agent-memory:memory_read", None));
        e.apply(&Origin::Main, &tool("Bash", Some("memory_write"))); // non-MCP tool: ignored
        e.apply(&sub, &tool("memory_write", None));
        e.apply(&sub, &tool("agent-memory/memory_handoff", None));

        let counts = e.memory_calls();
        assert_eq!(counts.brief, 1);
        assert_eq!(counts.search, 1);
        assert_eq!(counts.read, 1);
        assert_eq!(counts.write, 1);
        assert_eq!(counts.handoff, 1);
        assert_eq!(counts.total(), 5);

        e.discard_origin(&Origin::Main);
        let after_discard = e.memory_calls();
        assert_eq!(after_discard.brief, 0);
        assert_eq!(after_discard.search, 0);
        assert_eq!(after_discard.read, 0);
        assert_eq!(after_discard.write, 1);
        assert_eq!(after_discard.handoff, 1);
        assert_eq!(after_discard.total(), 2);
    }
}
