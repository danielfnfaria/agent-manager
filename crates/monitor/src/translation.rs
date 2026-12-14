//! Anti-corruption layer (D9): raw transcript line -> `Event`.
//!
//! The only place that knows transcript internal formats and `serde_json`.
//! Unknown line types, malformed JSON and truncated lines **are not errors**:
//! they are expected input, and become a counter.

pub mod antigravity;
pub mod codex;

use crate::summary::summarize;
use crate::translation::antigravity::{
    AntigravityContext, AntigravitySignal, AntigravityTranslator,
};
use crate::translation::codex::{CodexContext, CodexSignal, CodexTranslator};
use chrono::{DateTime, Utc};
use monitor_domain::{
    AgentId, Event, MessageId, SessionColor, SessionId, SessionPlatform, Tokens, ToolUseId,
};
use serde_json::Value;

/// Which session transcript format is being read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SourceKind {
    #[default]
    Claude,
    Antigravity,
    OpenCode,
    Codex,
}

/// Format-dispatched stateful translator used by [`crate::reader::IncrementalReader`].
#[derive(Debug)]
pub enum FormatTranslator {
    Claude(Translator),
    Antigravity(AntigravityTranslator),
    Codex(CodexTranslator),
}

impl FormatTranslator {
    pub fn claude() -> Self {
        Self::Claude(Translator::new())
    }

    pub fn antigravity(context: AntigravityContext) -> Self {
        Self::Antigravity(AntigravityTranslator::new(context))
    }

    pub fn codex(context: CodexContext) -> Self {
        Self::Codex(CodexTranslator::new(context))
    }

    pub fn fresh_same_kind(&self) -> Self {
        match self {
            Self::Claude(_) => Self::Claude(Translator::new()),
            Self::Antigravity(t) => Self::Antigravity(AntigravityTranslator::new(
                // Recreate with the same session context on file restart.
                t.context_clone(),
            )),
            Self::Codex(t) => Self::Codex(CodexTranslator::new(t.context_clone())),
        }
    }

    pub fn unrecognized(&self) -> u64 {
        match self {
            Self::Claude(t) => t.unrecognized,
            Self::Antigravity(t) => t.unrecognized,
            Self::Codex(t) => t.unrecognized,
        }
    }

    pub fn malformed(&self) -> u64 {
        match self {
            Self::Claude(t) => t.malformed,
            Self::Antigravity(t) => t.malformed,
            Self::Codex(t) => t.malformed,
        }
    }

    pub fn feed(&mut self, line: &str) -> (Vec<Event>, Vec<AntigravitySignal>, Vec<CodexSignal>) {
        match self {
            Self::Claude(t) => (t.feed(line), Vec::new(), Vec::new()),
            Self::Antigravity(t) => {
                let out = t.feed(line);
                (out.events, out.signals, Vec::new())
            }
            Self::Codex(t) => {
                let out = t.feed(line);
                (out.events, Vec::new(), out.signals)
            }
        }
    }
}

/// Result of translating one line. No variant is an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Translation {
    Recognized(Event),
    /// A type the observer does not translate (includes `isMeta: true`); counted.
    UnknownType,
    /// Invalid JSON, truncated line, or a known type without the expected fields.
    Malformed,
}

/// Translates one line, statelessly. Covers seven of the eight variants; the
/// `SessionStart` does not come from a line of its own and comes from the [`Translator`].
pub fn translate_line(line: &str) -> Translation {
    match serde_json::from_str::<Value>(line) {
        Ok(value) => translate_value(&value),
        Err(_) => Translation::Malformed,
    }
}

/// Translator for one file: applies [`translate_line`], counts what it does not
/// translate and emits the `SessionStart` exactly once, from the first recognized line.
#[derive(Debug, Default)]
pub struct Translator {
    session_started: bool,
    pub unrecognized: u64,
    pub malformed: u64,
}

impl Translator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the line's events (empty if not recognized).
    pub fn feed(&mut self, line: &str) -> Vec<Event> {
        let value = match serde_json::from_str::<Value>(line) {
            Ok(value) => value,
            Err(_) => {
                self.malformed += 1;
                return Vec::new();
            }
        };
        match translate_value(&value) {
            Translation::Recognized(event) => {
                let mut events = Vec::with_capacity(2);
                if !self.session_started {
                    if let Some(start) = session_start(&value) {
                        events.push(start);
                        self.session_started = true;
                    }
                }
                events.push(event);
                events
            }
            Translation::UnknownType => {
                self.unrecognized += 1;
                Vec::new()
            }
            Translation::Malformed => {
                self.malformed += 1;
                Vec::new()
            }
        }
    }
}

fn translate_value(value: &Value) -> Translation {
    let Some(kind) = value.get("type").and_then(Value::as_str) else {
        return Translation::Malformed;
    };
    match kind {
        "user" => translate_user(value),
        "assistant" => translate_assistant(value),
        "system" => translate_system(value),
        "agent-color" => translate_color(value),
        "custom-title" => translate_title(value, "customTitle", true),
        "agent-name" => translate_title(value, "agentName", true),
        "ai-title" => translate_title(value, "aiTitle", false),
        "queue-operation" => translate_queue_operation(value),
        _ => Translation::UnknownType,
    }
}

/// `agent-color` line (the `/color` choice). Without a textual `agentColor` or
/// `sessionId` it stays counted as unrecognized, as before we knew about it.
fn translate_color(value: &Value) -> Translation {
    match (
        optional_text(value, "sessionId"),
        value.get("agentColor").and_then(Value::as_str),
    ) {
        (Some(session), Some(name)) => Translation::Recognized(Event::SessionColor {
            session: SessionId::new(session),
            color: SessionColor::from_name(name),
        }),
        _ => Translation::UnknownType,
    }
}

/// Session title line (`custom-title` / `agent-name` for explicit `/rename`,
/// `ai-title` for automatic title). Without a non-empty textual title field and
/// `sessionId` it stays counted as unrecognized.
fn translate_title(value: &Value, field: &str, explicit: bool) -> Translation {
    match (
        optional_text(value, "sessionId"),
        value
            .get(field)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(session), Some(title)) => Translation::Recognized(Event::SessionTitle {
            session: SessionId::new(session),
            title: title.to_owned(),
            explicit,
        }),
        _ => Translation::UnknownType,
    }
}

/// Classifies a Claude Code subagent terminal status into `Some(interrupted)`.
///
/// Non-terminal or unknown statuses (such as `"async_launched"`, `"teammate_spawned"`,
/// `"running"`, or redacted `"<elided>"`) return `None`.
fn classify_terminal_status(status: &str) -> Option<bool> {
    match status.trim().to_ascii_lowercase().as_str() {
        "completed" => Some(false),
        "failed" | "error" | "cancelled" | "canceled" | "aborted" | "stopped" | "killed"
        | "interrupted" => Some(true),
        _ => None,
    }
}

/// Extracts the trimmed non-empty text inside `<tag>...</tag>` from `block`.
fn extract_xml_tag<'a>(block: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = block.find(&open)? + open.len();
    let rest = &block[start..];
    let end = rest.find(&close)?;
    let value = rest[..end].trim();
    if value.is_empty() { None } else { Some(value) }
}

/// Parses a Claude Code `<task-notification>` payload emitted when a background
/// subagent finishes or stops.
///
/// Requires the payload to start with `<task-notification>` (after optional
/// leading whitespace), carry a recognized terminal `<status>`, and identify
/// the subagent via `<task-id>` and/or `<tool-use-id>`. Only searches the
/// notification header (before `<result>`) so free-form output inside `<result>`
/// cannot spoof metadata tags.
fn parse_task_notification(text: &str) -> Option<(Option<AgentId>, Option<ToolUseId>, bool)> {
    const OPEN: &str = "<task-notification>";
    const CLOSE: &str = "</task-notification>";
    let trimmed = text.trim_start();
    let after_open = trimmed.strip_prefix(OPEN)?;
    let block = match after_open.find(CLOSE) {
        Some(end) => &after_open[..end],
        None => after_open,
    };
    let header = match block.find("<result>") {
        Some(idx) => &block[..idx],
        None => block,
    };
    let status = extract_xml_tag(header, "status")?;
    let interrupted = classify_terminal_status(status)?;
    let agent = extract_xml_tag(header, "task-id").map(AgentId::new);
    let tool_use = extract_xml_tag(header, "tool-use-id").map(ToolUseId::new);
    if agent.is_none() && tool_use.is_none() {
        return None;
    }
    Some((agent, tool_use, interrupted))
}

/// `queue-operation` line (Claude Code background subagent completion queue).
///
/// Only `operation: "enqueue"` carrying a valid `<task-notification>` with a
/// terminal `<status>` and `<task-id>`/`<tool-use-id>` is translated into
/// `Event::SubagentEnd`. Other queue operations (and redacted/non-notification
/// payloads) remain `Translation::UnknownType`.
fn translate_queue_operation(value: &Value) -> Translation {
    if value.get("operation").and_then(Value::as_str) != Some("enqueue") {
        return Translation::UnknownType;
    }
    let (Some(timestamp), Some(text)) = (
        timestamp_of(value),
        value.get("content").and_then(content_text),
    ) else {
        return Translation::UnknownType;
    };
    let Some((agent, tool_use, interrupted)) = parse_task_notification(&text) else {
        return Translation::UnknownType;
    };
    Translation::Recognized(Event::SubagentEnd {
        timestamp,
        tool_use,
        agent,
        interrupted,
    })
}

/// Instant of the line. Requires a timezone (RFC 3339): a timestamp without a
/// timezone is a malformed line, never a value compared by mistake (finding 4).
fn timestamp_of(value: &Value) -> Option<DateTime<Utc>> {
    let text = value.get("timestamp")?.as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

fn optional_text(value: &Value, key: &str) -> Option<String> {
    value.get(key)?.as_str().map(str::to_owned)
}

fn session_start(value: &Value) -> Option<Event> {
    Some(Event::SessionStart {
        timestamp: timestamp_of(value)?,
        session: SessionId::new(value.get("sessionId")?.as_str()?),
        directory: optional_text(value, "cwd"),
        git_branch: optional_text(value, "gitBranch"),
        version: optional_text(value, "version"),
        platform: Some(SessionPlatform::ClaudeCode),
    })
}

/// Joins the text of a `content` that is a string or a list of `text` blocks.
fn content_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => {
            let parts: Vec<&str> = blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join(" "))
            }
        }
        _ => None,
    }
}

fn translate_user(value: &Value) -> Translation {
    // System reminder, not a user prompt.
    if value.get("isMeta").and_then(Value::as_bool) == Some(true) {
        return Translation::UnknownType;
    }
    let (Some(timestamp), Some(content)) = (
        timestamp_of(value),
        value.get("message").and_then(|m| m.get("content")),
    ) else {
        return Translation::Malformed;
    };
    if let Value::String(text) = content {
        if let Some((agent, tool_use, interrupted)) = parse_task_notification(text) {
            return Translation::Recognized(Event::SubagentEnd {
                timestamp,
                tool_use,
                agent,
                interrupted,
            });
        }
        return Translation::Recognized(Event::UserPrompt {
            timestamp,
            summary: summarize(text),
        });
    }
    let Some(blocks) = content.as_array() else {
        return Translation::Malformed;
    };
    let result = blocks
        .iter()
        .find(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"));
    if let Some(block) = result {
        let Some(id) = block.get("tool_use_id").and_then(Value::as_str) else {
            return Translation::Malformed;
        };
        let tool_use = ToolUseId::new(id);
        // A synchronous subagent returns a `tool_result` whose `toolUseResult`
        // identifies `agentId` with a terminal status (or error/interruption).
        // Async launches (`isAsync: true` or `status: "async_launched"`) are
        // launch acknowledgements and stay `ToolResult`.
        if let Some(r) = value.get("toolUseResult") {
            let is_async_launch = r.get("isAsync").and_then(Value::as_bool) == Some(true)
                || r.get("status").and_then(Value::as_str) == Some("async_launched");
            let agent_id = r
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if !is_async_launch {
                if let Some(agent_id) = agent_id {
                    let is_err = block.get("is_error").and_then(Value::as_bool) == Some(true)
                        || r.get("interrupted").and_then(Value::as_bool) == Some(true);
                    let status = r
                        .get("status")
                        .and_then(Value::as_str)
                        .and_then(classify_terminal_status);
                    let terminal = match status {
                        Some(interrupted) => Some(interrupted || is_err),
                        None if is_err => Some(true),
                        None => None,
                    };
                    if let Some(interrupted) = terminal {
                        return Translation::Recognized(Event::SubagentEnd {
                            timestamp,
                            tool_use: Some(tool_use),
                            agent: Some(AgentId::new(agent_id)),
                            interrupted,
                        });
                    }
                }
            }
        }
        let body = block
            .get("content")
            .and_then(content_text)
            .unwrap_or_default();
        return Translation::Recognized(Event::ToolResult {
            timestamp,
            tool_use,
            summary: summarize(&body),
        });
    }
    match content_text(content) {
        Some(text) => {
            if let Some((agent, tool_use, interrupted)) = parse_task_notification(&text) {
                return Translation::Recognized(Event::SubagentEnd {
                    timestamp,
                    tool_use,
                    agent,
                    interrupted,
                });
            }
            Translation::Recognized(Event::UserPrompt {
                timestamp,
                summary: summarize(&text),
            })
        }
        None => Translation::UnknownType,
    }
}

/// Filters out empty strings and synthetic markers (such as `"<synthetic>"`).
fn real_model(value: Option<String>) -> Option<String> {
    value.and_then(|m| {
        let trimmed = m.trim();
        if trimmed.is_empty() || (trimmed.starts_with('<') && trimmed.ends_with('>')) {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

fn translate_assistant(value: &Value) -> Translation {
    let (Some(timestamp), Some(message)) = (timestamp_of(value), value.get("message")) else {
        return Translation::Malformed;
    };
    let Some(blocks) = message.get("content").and_then(Value::as_array) else {
        return Translation::Malformed;
    };
    let msg_model = real_model(
        optional_text(message, "model").or_else(|| optional_text(value, "requestedModel")),
    );
    // Each line records one block; if there is a tool use, it defines the event.
    let use_block = blocks
        .iter()
        .find(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"));
    if let Some(block) = use_block {
        let (Some(id), Some(name)) = (
            block.get("id").and_then(Value::as_str),
            block.get("name").and_then(Value::as_str),
        ) else {
            return Translation::Malformed;
        };
        let tool_use = ToolUseId::new(id);
        let message_id = message_id(message);
        let usage = message.get("usage").and_then(tokens);
        if name == "Agent" {
            let input = block.get("input");
            let field = |key: &str| input.and_then(|e| optional_text(e, key));
            return Translation::Recognized(Event::SubagentStart {
                timestamp,
                tool_use,
                kind: field("subagent_type"),
                description: field("description"),
                model: field("model"),
                message: message_id,
                tokens: usage,
            });
        }
        return Translation::Recognized(Event::ToolUseStart {
            timestamp,
            tool_use,
            name: name.to_owned(),
            argument: block.get("input").and_then(tool_argument),
            model: msg_model,
            message: message_id,
            tokens: usage,
        });
    }
    // The turn's effort takes precedence over the session's effort.
    let effort = optional_text(value, "perTurnEffort").or_else(|| optional_text(value, "effort"));
    Translation::Recognized(Event::AssistantTurn {
        timestamp,
        model: msg_model,
        effort,
        advisor: real_model(optional_text(value, "advisorModel")),
        message: message_id(message),
        tokens: message.get("usage").and_then(tokens),
    })
}

/// Input fields that best say "what the tool does", in order.
const ARGUMENT_FIELDS: [&str; 8] = [
    "command",
    "file_path",
    "path",
    "pattern",
    "url",
    "query",
    "description",
    "prompt",
];

/// One-line preview of the main argument: the first known field that is text,
/// summarized (the full body never goes past here, finding 9).
fn tool_argument(input: &Value) -> Option<String> {
    ARGUMENT_FIELDS
        .iter()
        .find_map(|c| input.get(*c).and_then(Value::as_str))
        .map(summarize)
        .filter(|r| !r.is_empty())
}

fn message_id(message: &Value) -> Option<MessageId> {
    optional_text(message, "id").map(MessageId::new)
}

/// Input and output are mandatory; the cache counters, when absent, mean there
/// was no cache use in that turn.
fn tokens(usage: &Value) -> Option<Tokens> {
    let counter = |key: &str| usage.get(key).and_then(Value::as_u64);
    Some(Tokens {
        input: counter("input_tokens")?,
        output: counter("output_tokens")?,
        cache_read: counter("cache_read_input_tokens").unwrap_or(0),
        cache_creation: counter("cache_creation_input_tokens").unwrap_or(0),
    })
}

/// The only `system` line translated is the turn duration one, which marks the
/// end of the turn; the others are ignored and counted.
fn translate_system(value: &Value) -> Translation {
    if value.get("subtype").and_then(Value::as_str) != Some("turn_duration") {
        return Translation::UnknownType;
    }
    match timestamp_of(value) {
        Some(timestamp) => Translation::Recognized(Event::TurnEnd { timestamp }),
        None => Translation::Malformed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    fn t(s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 20, 18, 0, s)
            .single()
            .expect("valid date")
    }

    fn ts(s: u32) -> String {
        format!("2026-11-20T18:00:{s:02}Z")
    }

    #[test]
    fn table_one_case_per_vocabulary_type() {
        let cases: Vec<(&str, Value, Event)> = vec![
            (
                "user prompt",
                json!({"type":"user","timestamp":ts(1),"message":{"role":"user","content":"do x"}}),
                Event::UserPrompt {
                    timestamp: t(1),
                    summary: "do x".into(),
                },
            ),
            (
                "assistant turn",
                json!({"type":"assistant","timestamp":ts(2),"effort":"high","perTurnEffort":"medium",
                  "advisorModel":"adv","message":{"model":"m","content":[{"type":"text","text":"hi"}],
                  "usage":{"input_tokens":1,"output_tokens":2,"cache_read_input_tokens":3,"cache_creation_input_tokens":4}}}),
                Event::AssistantTurn {
                    timestamp: t(2),
                    model: Some("m".into()),
                    effort: Some("medium".into()),
                    advisor: Some("adv".into()),
                    message: None,
                    tokens: Some(Tokens {
                        input: 1,
                        output: 2,
                        cache_read: 3,
                        cache_creation: 4,
                    }),
                },
            ),
            (
                "tool use start",
                json!({"type":"assistant","timestamp":ts(3),"message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{}}]}}),
                Event::ToolUseStart {
                    timestamp: t(3),
                    tool_use: ToolUseId::new("toolu_1"),
                    name: "Bash".into(),
                    argument: None,
                    model: None,
                    message: None,
                    tokens: None,
                },
            ),
            (
                "tool result",
                json!({"type":"user","timestamp":ts(4),"message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"output\nwith lines"}]}}),
                Event::ToolResult {
                    timestamp: t(4),
                    tool_use: ToolUseId::new("toolu_1"),
                    summary: "output with lines".into(),
                },
            ),
            (
                "sub-agent start",
                json!({"type":"assistant","timestamp":ts(5),"message":{"content":[{"type":"tool_use","id":"toolu_2","name":"Agent",
                  "input":{"subagent_type":"executor","description":"task"}}]}}),
                Event::SubagentStart {
                    timestamp: t(5),
                    tool_use: ToolUseId::new("toolu_2"),
                    kind: Some("executor".into()),
                    description: Some("task".into()),
                    model: None,
                    message: None,
                    tokens: None,
                },
            ),
            (
                "sub-agent end",
                json!({"type":"user","timestamp":ts(6),"toolUseResult":{"agentId":"a1","status":"completed"},
                  "message":{"content":[{"type":"tool_result","tool_use_id":"toolu_2","content":"done"}]}}),
                Event::SubagentEnd {
                    timestamp: t(6),
                    tool_use: Some(ToolUseId::new("toolu_2")),
                    agent: Some(AgentId::new("a1")),
                    interrupted: false,
                },
            ),
            (
                "turn end",
                json!({"type":"system","subtype":"turn_duration","timestamp":ts(7),"durationMs":10}),
                Event::TurnEnd { timestamp: t(7) },
            ),
        ];
        for (name, line, expected) in cases {
            assert_eq!(
                translate_line(&line.to_string()),
                Translation::Recognized(expected),
                "{name}"
            );
        }
    }

    #[test]
    fn session_start_comes_out_once_from_the_first_recognized_line() {
        let mut translator = Translator::new();
        let line =
            json!({"type":"user","timestamp":ts(1),"sessionId":"s1","cwd":"/x","gitBranch":"main",
            "message":{"content":"hi"}})
            .to_string();
        let events = translator.feed(&line);
        assert_eq!(
            events[0],
            Event::SessionStart {
                timestamp: t(1),
                session: SessionId::new("s1"),
                directory: Some("/x".into()),
                git_branch: Some("main".into()),
                version: None,
                platform: Some(SessionPlatform::ClaudeCode),
            }
        );
        assert_eq!(events.len(), 2);
        assert_eq!(translator.feed(&line).len(), 1);
    }

    #[test]
    fn turn_without_effort_nor_advisor_nor_usage() {
        let line = json!({"type":"assistant","timestamp":ts(1),"message":{"content":[{"type":"text","text":"x"}]}});
        assert_eq!(
            translate_line(&line.to_string()),
            Translation::Recognized(Event::AssistantTurn {
                timestamp: t(1),
                model: None,
                effort: None,
                advisor: None,
                message: None,
                tokens: None
            })
        );
    }

    #[test]
    fn bad_inputs_are_neither_error_nor_panic() {
        let no_timezone =
            json!({"type":"user","timestamp":"2026-11-20T18:00:01","message":{"content":"x"}});
        let cases = [
            ("{\"type\": \"user\", \"mess", Translation::Malformed),
            ("", Translation::Malformed),
            ("[1,2]", Translation::Malformed),
            ("{\"no\":\"type\"}", Translation::Malformed),
            ("{\"type\":\"user\"}", Translation::Malformed),
            (
                "{\"type\":\"assistant\",\"timestamp\":\"2026-11-20T18:00:01Z\"}",
                Translation::Malformed,
            ),
            (&no_timezone.to_string(), Translation::Malformed),
            ("{\"type\":\"new-thing\"}", Translation::UnknownType),
            (
                "{\"type\":\"mode\",\"mode\":\"normal\"}",
                Translation::UnknownType,
            ),
            (
                "{\"type\":\"system\",\"subtype\":\"other\",\"timestamp\":\"2026-11-20T18:00:01Z\"}",
                Translation::UnknownType,
            ),
        ];
        for (line, expected) in cases {
            assert_eq!(translate_line(line), expected, "{line}");
        }
    }

    #[test]
    fn meta_line_does_not_become_prompt() {
        let line =
            json!({"type":"user","isMeta":true,"timestamp":ts(1),"message":{"content":"reminder"}});
        assert_eq!(translate_line(&line.to_string()), Translation::UnknownType);
    }

    #[test]
    fn prompt_and_result_enter_as_a_one_line_summary() {
        let body = "x".repeat(5_000);
        let line = json!({"type":"user","timestamp":ts(1),"message":{"content":body}}).to_string();
        let Translation::Recognized(Event::UserPrompt { summary, .. }) = translate_line(&line)
        else {
            panic!("expected prompt");
        };
        assert!(!summary.contains('\n'));
        assert!(summary.chars().count() < 200);
        assert!(summary.contains("omitted"));
        assert!(!line.is_empty() && !summary.contains(&body));
        let line = json!({"type":"user","timestamp":ts(1),"message":{"content":[
            {"type":"tool_result","tool_use_id":"t","content":body}]}})
        .to_string();
        let Translation::Recognized(Event::ToolResult { summary, .. }) = translate_line(&line)
        else {
            panic!("expected result");
        };
        assert!(summary.contains("4920 characters omitted"));
    }

    const PINK_COLOR: &str = r#"{"type":"agent-color","agentColor":"pink","sessionId":"1b15e702-1485-4833-866a-9709e963e939"}"#;

    #[test]
    fn agent_color_is_recognized() {
        assert_eq!(
            translate_line(PINK_COLOR),
            Translation::Recognized(Event::SessionColor {
                session: SessionId::new("1b15e702-1485-4833-866a-9709e963e939"),
                color: SessionColor::Pink,
            })
        );
        let unknown = r#"{"type":"agent-color","agentColor":"chartreuse","sessionId":"s"}"#;
        assert_eq!(
            translate_line(unknown),
            Translation::Recognized(Event::SessionColor {
                session: SessionId::new("s"),
                color: SessionColor::Unknown("chartreuse".into()),
            })
        );
    }

    #[test]
    fn agent_color_stops_counting_as_unrecognized() {
        let input = [
            PINK_COLOR,
            PINK_COLOR,
            r#"{"type":"new-thing"}"#,
            PINK_COLOR,
            r#"{"type":"mode","mode":"normal"}"#,
        ]
        .join("\n");
        let mut translator = Translator::new();
        let mut events = 0;
        for line in input.lines() {
            events += translator.feed(line).len();
        }
        // Before the change: 5 unrecognized and no events. Now: only the 2.
        assert_eq!(translator.unrecognized, 2);
        assert_eq!(translator.malformed, 0);
        assert_eq!(events, 3);
    }

    #[test]
    fn malformed_agent_color_stays_unrecognized_without_panic() {
        let cases = [
            r#"{"type":"agent-color","sessionId":"s"}"#,
            r#"{"type":"agent-color","agentColor":"pink"}"#,
            r#"{"type":"agent-color","agentColor":7,"sessionId":"s"}"#,
            r#"{"type":"agent-color","agentColor":"pink","sessionId":null}"#,
            r#"{"type":"agent-color","agentColor":null,"sessionId":"s"}"#,
            r#"{"type":"agent-color"}"#,
        ];
        for line in cases {
            assert_eq!(translate_line(line), Translation::UnknownType, "{line}");
            let mut t = Translator::new();
            assert!(t.feed(line).is_empty());
            assert_eq!((t.unrecognized, t.malformed), (1, 0), "{line}");
        }
    }

    #[test]
    fn sync_subagent_tool_result_distinguishes_terminal_states_and_async_launch() {
        // Failed / interrupted / errored synchronous subagent results become SubagentEnd { interrupted: true }.
        let failed = json!({
            "type": "user",
            "timestamp": ts(10),
            "toolUseResult": {"agentId": "a_fail", "status": "failed"},
            "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_f", "content": "boom"}]}
        });
        assert_eq!(
            translate_line(&failed.to_string()),
            Translation::Recognized(Event::SubagentEnd {
                timestamp: t(10),
                tool_use: Some(ToolUseId::new("toolu_f")),
                agent: Some(AgentId::new("a_fail")),
                interrupted: true,
            })
        );

        let interrupted = json!({
            "type": "user",
            "timestamp": ts(11),
            "toolUseResult": {"agentId": "a_int", "interrupted": true},
            "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_i", "content": "stopped"}]}
        });
        assert_eq!(
            translate_line(&interrupted.to_string()),
            Translation::Recognized(Event::SubagentEnd {
                timestamp: t(11),
                tool_use: Some(ToolUseId::new("toolu_i")),
                agent: Some(AgentId::new("a_int")),
                interrupted: true,
            })
        );

        let block_error = json!({
            "type": "user",
            "timestamp": ts(12),
            "toolUseResult": {"agentId": "a_err"},
            "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_e", "is_error": true, "content": "err"}]}
        });
        assert_eq!(
            translate_line(&block_error.to_string()),
            Translation::Recognized(Event::SubagentEnd {
                timestamp: t(12),
                tool_use: Some(ToolUseId::new("toolu_e")),
                agent: Some(AgentId::new("a_err")),
                interrupted: true,
            })
        );

        // Async launch acknowledgement MUST remain ToolResult (not SubagentEnd).
        let async_launch = json!({
            "type": "user",
            "timestamp": ts(13),
            "toolUseResult": {"isAsync": true, "status": "async_launched", "agentId": "a_bg"},
            "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_bg", "content": "launched"}]}
        });
        assert_eq!(
            translate_line(&async_launch.to_string()),
            Translation::Recognized(Event::ToolResult {
                timestamp: t(13),
                tool_use: ToolUseId::new("toolu_bg"),
                summary: "launched".into(),
            })
        );

        // Teammate spawn acknowledgement MUST remain ToolResult.
        let teammate_spawn = json!({
            "type": "user",
            "timestamp": ts(14),
            "toolUseResult": {"status": "teammate_spawned", "agentId": "a_team"},
            "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_team", "content": "spawned"}]}
        });
        assert_eq!(
            translate_line(&teammate_spawn.to_string()),
            Translation::Recognized(Event::ToolResult {
                timestamp: t(14),
                tool_use: ToolUseId::new("toolu_team"),
                summary: "spawned".into(),
            })
        );
    }

    #[test]
    fn task_notification_in_queue_operation_and_user_translates_to_subagent_end() {
        let notif_completed = "<task-notification>\n<task-id>a1234567890</task-id>\n<tool-use-id>toolu_bg1</tool-use-id>\n<status>completed</status>\n<summary>Agent done</summary>\n<result>Mentions <status>failed</status> and <task-id>spoof</task-id></result>\n</task-notification>";
        let queue_line = json!({
            "type": "queue-operation",
            "operation": "enqueue",
            "timestamp": ts(20),
            "sessionId": "s1",
            "content": notif_completed
        });
        assert_eq!(
            translate_line(&queue_line.to_string()),
            Translation::Recognized(Event::SubagentEnd {
                timestamp: t(20),
                tool_use: Some(ToolUseId::new("toolu_bg1")),
                agent: Some(AgentId::new("a1234567890")),
                interrupted: false,
            })
        );

        let notif_failed = "<task-notification>\n<task-id>a_killed</task-id>\n<status>killed</status>\n</task-notification>";
        let user_str = json!({
            "type": "user",
            "timestamp": ts(21),
            "message": {"role": "user", "content": notif_failed}
        });
        assert_eq!(
            translate_line(&user_str.to_string()),
            Translation::Recognized(Event::SubagentEnd {
                timestamp: t(21),
                tool_use: None,
                agent: Some(AgentId::new("a_killed")),
                interrupted: true,
            })
        );

        let user_blocks = json!({
            "type": "user",
            "timestamp": ts(22),
            "message": {"role": "user", "content": [{"type": "text", "text": notif_completed}]}
        });
        assert_eq!(
            translate_line(&user_blocks.to_string()),
            Translation::Recognized(Event::SubagentEnd {
                timestamp: t(22),
                tool_use: Some(ToolUseId::new("toolu_bg1")),
                agent: Some(AgentId::new("a1234567890")),
                interrupted: false,
            })
        );

        // Redacted or non-enqueue queue-operations stay UnknownType.
        let redacted_queue = json!({
            "type": "queue-operation",
            "operation": "enqueue",
            "timestamp": ts(23),
            "sessionId": "s1",
            "content": "<elided>"
        });
        assert_eq!(
            translate_line(&redacted_queue.to_string()),
            Translation::UnknownType
        );
        let dequeue = json!({
            "type": "queue-operation",
            "operation": "dequeue",
            "timestamp": ts(24),
            "sessionId": "s1",
            "content": notif_completed
        });
        assert_eq!(
            translate_line(&dequeue.to_string()),
            Translation::UnknownType
        );

        // A user prompt merely quoting `<task-notification>` mid-sentence stays a UserPrompt.
        let quoted = json!({
            "type": "user",
            "timestamp": ts(25),
            "message": {"role": "user", "content": format!("Why did I see {notif_failed}?")}
        });
        assert!(matches!(
            translate_line(&quoted.to_string()),
            Translation::Recognized(Event::UserPrompt { .. })
        ));
    }
}
