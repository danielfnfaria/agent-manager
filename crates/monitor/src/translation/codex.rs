//! Anti-corruption layer for OpenAI Codex CLI rollout transcripts (`rollout-*.jsonl`).
//!
//! Translates Codex CLI's JSONL rollout records (`session_meta`, `turn_context`,
//! `token_usage_record`, `event_msg`, `response_item`) into the pure
//! `monitor_domain::Event` vocabulary plus lightweight subagent/turn signals for
//! `app`-side node tracking. Unknown line types and malformed lines are never
//! errors: they are counted and skipped.

use crate::summary::summarize;
use chrono::{DateTime, Utc};
use monitor_domain::{Event, MessageId, SessionId, SessionPlatform, Tokens, ToolUseId};
use serde_json::Value;
use std::collections::HashMap;

/// Session-level context known from discovery when starting a Codex rollout translator.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodexContext {
    pub session: Option<SessionId>,
    pub directory: Option<String>,
    pub is_subagent: bool,
}

/// Parsed subset of line 1 (`session_meta`) from a Codex rollout JSONL file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexSessionMeta {
    /// Own thread/rollout identifier (`payload.id`, falling back to `payload.session_id`).
    pub id: String,
    /// Root session identifier shared by the main session and all nested subagents
    /// (`payload.session_id`, falling back to `payload.id`).
    pub root_session_id: String,
    /// Working directory (`payload.cwd`).
    pub cwd: Option<String>,
    /// Git branch (`payload.git.branch`).
    pub git_branch: Option<String>,
    /// Codex CLI version (`payload.cli_version`).
    pub cli_version: Option<String>,
    /// Timestamp from the `session_meta` line.
    pub timestamp: Option<DateTime<Utc>>,
    /// True when this rollout is a spawned subagent thread rather than a user root session.
    pub is_subagent: bool,
    /// Direct parent thread ID for subagent rollouts.
    pub parent_thread_id: Option<String>,
    /// Nesting depth (`1` for direct child of root, `2` for grandchild, etc.).
    pub depth: Option<u32>,
    /// Hierarchical agent path (e.g. `"/root/mapa"`, `"/root/mapa/dominio"`).
    pub agent_path: Option<String>,
    /// Human nickname assigned by Codex (e.g. `"Euclid"`, `"Beauvoir"`).
    pub agent_nickname: Option<String>,
    /// Configured subagent role (e.g. `"explorer"`, `"worker"`), if any.
    pub agent_role: Option<String>,
    /// First ordinal belonging to the subagent's own execution (lines before this
    /// ordinal after line 0 are forked parent history).
    pub subagent_history_start_ordinal: Option<u64>,
}

/// Side-channel signals observed in a Codex rollout transcript, consumed by
/// `nodes_codex::CodexTracker` without leaking Codex format details into `domain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexSignal {
    /// Parent invoked `spawn_agent` and received its resolved agent path/id output.
    SpawnAgentResolved {
        tool_use: ToolUseId,
        timestamp: DateTime<Utc>,
        task_name: Option<String>,
        agent_path: Option<String>,
        agent_id: Option<String>,
        role: Option<String>,
        model: Option<String>,
    },
    /// Turn started (`event_msg/task_started`).
    TurnStarted,
    /// Turn completed cleanly (`event_msg/task_complete`).
    TurnCompleted,
    /// Turn aborted/interrupted (`event_msg/turn_aborted`).
    TurnAborted,
    /// Resolved model observed in `turn_context` or `token_usage_record`.
    ModelObserved(String),
}

/// Output of feeding one Codex rollout JSONL line.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CodexLineOutput {
    pub events: Vec<Event>,
    pub signals: Vec<CodexSignal>,
}

#[derive(Debug, Clone)]
struct PendingSpawnCall {
    timestamp: DateTime<Utc>,
    task_name: Option<String>,
    role: Option<String>,
    model: Option<String>,
}

/// Stateful per-file translator for Codex CLI `rollout-*.jsonl` transcripts.
#[derive(Debug, Default)]
pub struct CodexTranslator {
    context: CodexContext,
    session_started: bool,
    line_index: u64,
    skip_until_ordinal: Option<u64>,
    current_model: Option<String>,
    current_effort: Option<String>,
    saw_token_usage_record: bool,
    last_total_tokens: Option<(u64, u64, u64, u64)>,
    token_count_seq: u64,
    pending_spawns: HashMap<String, PendingSpawnCall>,
    pub unrecognized: u64,
    pub malformed: u64,
}

impl CodexTranslator {
    pub fn new(context: CodexContext) -> Self {
        Self {
            context,
            session_started: false,
            line_index: 0,
            skip_until_ordinal: None,
            current_model: None,
            current_effort: None,
            saw_token_usage_record: false,
            last_total_tokens: None,
            token_count_seq: 0,
            pending_spawns: HashMap::new(),
            unrecognized: 0,
            malformed: 0,
        }
    }

    pub(crate) fn context_clone(&self) -> CodexContext {
        self.context.clone()
    }

    /// Feeds one raw JSONL line and returns translated domain events + side-channel signals.
    pub fn feed(&mut self, line: &str) -> CodexLineOutput {
        let idx = self.line_index;
        self.line_index = self.line_index.saturating_add(1);

        let value = match serde_json::from_str::<Value>(line) {
            Ok(v) if v.is_object() => v,
            _ => {
                self.malformed += 1;
                return CodexLineOutput::default();
            }
        };

        let Some(kind) = value.get("type").and_then(Value::as_str) else {
            self.malformed += 1;
            return CodexLineOutput::default();
        };

        // Line 0 of a subagent rollout carries its own `session_meta` with
        // `subagent_history_start_ordinal`; lines between 1 and that ordinal are
        // forked parent history and must be skipped so we never double-count parent
        // events, spawns, tokens, or synthetic fork `turn_aborted` markers.
        if idx == 0 && kind == "session_meta" {
            return self.handle_session_meta(&value, true);
        }
        if let Some(start_ordinal) = self.skip_until_ordinal {
            let line_ord = value.get("ordinal").and_then(Value::as_u64).unwrap_or(idx);
            if line_ord < start_ordinal {
                return CodexLineOutput::default();
            }
        }

        let mut out = match kind {
            "session_meta" => self.handle_session_meta(&value, false),
            "turn_context" => self.handle_turn_context(&value),
            "token_usage_record" => self.handle_token_usage_record(&value),
            "event_msg" => self.handle_event_msg(&value),
            "response_item" => self.handle_response_item(&value),
            // Known structural/internal Codex rollout lines with no direct domain event.
            "world_state"
            | "inter_agent_communication_metadata"
            | "compacted"
            | "compaction"
            | "thread_settings" => CodexLineOutput::default(),
            _ => {
                self.unrecognized += 1;
                CodexLineOutput::default()
            }
        };

        // Fallback SessionStart if a rollout began without `session_meta`.
        if !self.session_started && !self.context.is_subagent && !out.events.is_empty() {
            if let Some(ts) = parse_timestamp(&value) {
                let session = self
                    .context
                    .session
                    .clone()
                    .unwrap_or_else(|| SessionId::new("unknown"));
                out.events.insert(
                    0,
                    Event::SessionStart {
                        timestamp: ts,
                        session,
                        directory: self.context.directory.clone(),
                        git_branch: None,
                        version: None,
                        platform: Some(SessionPlatform::Codex),
                    },
                );
                self.session_started = true;
            }
        }

        out
    }

    fn handle_session_meta(&mut self, value: &Value, is_first_line: bool) -> CodexLineOutput {
        let mut out = CodexLineOutput::default();
        let Some(meta) = parse_codex_session_meta_value(value) else {
            self.malformed += 1;
            return out;
        };

        if is_first_line && (self.context.is_subagent || meta.is_subagent) {
            self.skip_until_ordinal = meta.subagent_history_start_ordinal;
            return out;
        }

        if !self.session_started && !self.context.is_subagent {
            let Some(timestamp) = meta.timestamp else {
                self.malformed += 1;
                return out;
            };
            let session = if !meta.id.is_empty() {
                SessionId::new(meta.id)
            } else {
                self.context
                    .session
                    .clone()
                    .unwrap_or_else(|| SessionId::new("unknown"))
            };
            let directory = meta.cwd.or_else(|| self.context.directory.clone());
            out.events.push(Event::SessionStart {
                timestamp,
                session,
                directory,
                git_branch: meta.git_branch,
                version: meta.cli_version,
                platform: Some(SessionPlatform::Codex),
            });
            self.session_started = true;
        }
        out
    }

    fn handle_turn_context(&mut self, value: &Value) -> CodexLineOutput {
        let mut out = CodexLineOutput::default();
        let Some(payload) = value.get("payload").and_then(Value::as_object) else {
            self.malformed += 1;
            return out;
        };
        if let Some(model) = non_empty_str(payload.get("model")) {
            self.current_model = Some(model.to_owned());
            out.signals
                .push(CodexSignal::ModelObserved(model.to_owned()));
        }
        if let Some(effort) = non_empty_str(payload.get("effort"))
            .or_else(|| non_empty_str(payload.get("reasoning_effort")))
            .or_else(|| {
                payload
                    .get("collaboration_mode")
                    .and_then(|c| c.get("settings"))
                    .and_then(|s| non_empty_str(s.get("reasoning_effort")))
            })
        {
            self.current_effort = Some(effort.to_owned());
        }
        if let Some(ts) = parse_timestamp(value) {
            if self.current_model.is_some() || self.current_effort.is_some() {
                out.events.push(Event::AssistantTurn {
                    timestamp: ts,
                    model: self.current_model.clone(),
                    effort: self.current_effort.clone(),
                    advisor: None,
                    message: None,
                    tokens: None,
                });
            }
        }
        out
    }

    fn handle_token_usage_record(&mut self, value: &Value) -> CodexLineOutput {
        let mut out = CodexLineOutput::default();
        let Some(timestamp) = parse_timestamp(value) else {
            self.malformed += 1;
            return out;
        };
        let Some(payload) = value.get("payload").and_then(Value::as_object) else {
            self.malformed += 1;
            return out;
        };
        self.saw_token_usage_record = true;

        let model = non_empty_str(payload.get("model"))
            .map(str::to_owned)
            .or_else(|| self.current_model.clone());
        if let Some(ref m) = model {
            self.current_model = Some(m.clone());
            out.signals.push(CodexSignal::ModelObserved(m.clone()));
        }

        let tokens = payload.get("usage").and_then(parse_codex_tokens);
        let message = non_empty_str(payload.get("response_id")).map(MessageId::new);

        if tokens.is_some() || model.is_some() {
            out.events.push(Event::AssistantTurn {
                timestamp,
                model,
                effort: self.current_effort.clone(),
                advisor: None,
                message,
                tokens,
            });
        }
        out
    }

    fn handle_event_msg(&mut self, value: &Value) -> CodexLineOutput {
        let mut out = CodexLineOutput::default();
        let Some(timestamp) = parse_timestamp(value) else {
            self.malformed += 1;
            return out;
        };
        let Some(payload) = value.get("payload").and_then(Value::as_object) else {
            self.malformed += 1;
            return out;
        };
        let Some(ev_type) = payload.get("type").and_then(Value::as_str) else {
            self.malformed += 1;
            return out;
        };

        match ev_type {
            "task_started" => {
                out.signals.push(CodexSignal::TurnStarted);
            }
            "task_complete" => {
                out.events.push(Event::TurnEnd { timestamp });
                out.signals.push(CodexSignal::TurnCompleted);
            }
            "turn_aborted" => {
                out.events.push(Event::TurnEnd { timestamp });
                out.signals.push(CodexSignal::TurnAborted);
            }
            "user_message" => {
                if let Some(msg) = non_empty_str(payload.get("message")) {
                    out.events.push(Event::UserPrompt {
                        timestamp,
                        summary: summarize(msg),
                    });
                }
            }
            "item_completed" => {
                if let Some(item) = payload.get("item").and_then(Value::as_object) {
                    if item.get("type").and_then(Value::as_str) == Some("UserMessage") {
                        if let Some(text) = extract_content_text(item.get("content")) {
                            out.events.push(Event::UserPrompt {
                                timestamp,
                                summary: summarize(&text),
                            });
                        }
                    }
                }
            }
            "token_count" => {
                // Fallback for older Codex rollouts that do not emit `token_usage_record`.
                if !self.saw_token_usage_record {
                    if let Some(info) = payload.get("info").and_then(Value::as_object) {
                        if let Some(delta) = self.extract_token_count_delta(info) {
                            self.token_count_seq += 1;
                            out.events.push(Event::AssistantTurn {
                                timestamp,
                                model: self.current_model.clone(),
                                effort: self.current_effort.clone(),
                                advisor: None,
                                message: Some(MessageId::new(format!(
                                    "codex-tc-{}",
                                    self.token_count_seq
                                ))),
                                tokens: Some(delta),
                            });
                        }
                    }
                }
            }
            "thread_settings_applied" => {
                if let Some(settings) = payload.get("thread_settings").and_then(Value::as_object) {
                    if let Some(model) = non_empty_str(settings.get("model")) {
                        self.current_model = Some(model.to_owned());
                        out.signals
                            .push(CodexSignal::ModelObserved(model.to_owned()));
                    }
                    if let Some(effort) = non_empty_str(settings.get("reasoning_effort")) {
                        self.current_effort = Some(effort.to_owned());
                    }
                }
            }
            // Known Codex event_msg variants that carry no separate domain event.
            "agent_message"
            | "agent_reasoning"
            | "agent_reasoning_raw_content"
            | "context_compacted"
            | "exec_command_begin"
            | "exec_command_end"
            | "patch_apply_begin"
            | "patch_apply_end"
            | "mcp_tool_call_begin"
            | "mcp_tool_call_end"
            | "collab_agent_spawn_begin"
            | "collab_agent_spawn_end"
            | "collab_waiting_begin"
            | "collab_waiting_end"
            | "collab_agent_interaction_begin"
            | "collab_agent_interaction_end"
            | "collab_close_begin"
            | "collab_close_end"
            | "thread_rolled_back"
            | "entered_review_mode"
            | "exited_review_mode"
            | "warning"
            | "error" => {}
            _ => {
                self.unrecognized += 1;
            }
        }
        out
    }

    fn extract_token_count_delta(
        &mut self,
        info: &serde_json::Map<String, Value>,
    ) -> Option<Tokens> {
        if let Some(total) = info.get("total_token_usage").and_then(parse_codex_tokens) {
            let cur = (
                total.input,
                total.output,
                total.cache_read,
                total.cache_creation,
            );
            let prev = self.last_total_tokens.unwrap_or((0, 0, 0, 0));
            if cur == prev {
                return None;
            }
            self.last_total_tokens = Some(cur);
            let delta = Tokens {
                input: cur.0.saturating_sub(prev.0),
                output: cur.1.saturating_sub(prev.1),
                cache_read: cur.2.saturating_sub(prev.2),
                cache_creation: cur.3.saturating_sub(prev.3),
            };
            return (delta.total() > 0).then_some(delta);
        }
        info.get("last_token_usage")
            .and_then(parse_codex_tokens)
            .filter(|t| t.total() > 0)
    }

    fn handle_response_item(&mut self, value: &Value) -> CodexLineOutput {
        let mut out = CodexLineOutput::default();
        let Some(timestamp) = parse_timestamp(value) else {
            self.malformed += 1;
            return out;
        };
        let Some(payload) = value.get("payload").and_then(Value::as_object) else {
            self.malformed += 1;
            return out;
        };
        let Some(item_type) = payload.get("type").and_then(Value::as_str) else {
            self.malformed += 1;
            return out;
        };

        match item_type {
            "function_call" | "custom_tool_call" => {
                let Some(raw_name) = non_empty_str(payload.get("name")) else {
                    self.malformed += 1;
                    return out;
                };
                let Some(call_id) = non_empty_str(payload.get("call_id")) else {
                    self.malformed += 1;
                    return out;
                };
                let namespace = non_empty_str(payload.get("namespace"));
                let raw_args = payload
                    .get("arguments")
                    .or_else(|| payload.get("input"))
                    .and_then(Value::as_str);

                if raw_name == "spawn_agent" {
                    let parsed_args = raw_args.and_then(|s| serde_json::from_str::<Value>(s).ok());
                    let task_name = parsed_args
                        .as_ref()
                        .and_then(|a| non_empty_str(a.get("task_name")))
                        .map(str::to_owned);
                    let role = parsed_args
                        .as_ref()
                        .and_then(|a| {
                            non_empty_str(a.get("agent_type"))
                                .or_else(|| non_empty_str(a.get("role")))
                        })
                        .map(str::to_owned);
                    let req_model = parsed_args
                        .as_ref()
                        .and_then(|a| non_empty_str(a.get("model")))
                        .map(str::to_owned);
                    let plain_desc = parsed_args
                        .as_ref()
                        .and_then(|a| {
                            non_empty_str(a.get("description")).or_else(|| {
                                non_empty_str(a.get("message"))
                                    .filter(|m| !looks_like_encrypted_payload(m))
                            })
                        })
                        .map(summarize);
                    let description = task_name.clone().or(plain_desc);

                    self.pending_spawns.insert(
                        call_id.to_owned(),
                        PendingSpawnCall {
                            timestamp,
                            task_name: task_name.clone(),
                            role: role.clone(),
                            model: req_model.clone(),
                        },
                    );
                    out.events.push(Event::SubagentStart {
                        timestamp,
                        tool_use: ToolUseId::new(call_id),
                        kind: role.or(task_name),
                        description,
                        model: req_model,
                        message: None,
                        tokens: None,
                    });
                    return out;
                }

                let tool_name = qualify_codex_tool_name(namespace, raw_name);
                let argument = extract_tool_argument_preview(raw_name, raw_args);

                out.events.push(Event::ToolUseStart {
                    timestamp,
                    tool_use: ToolUseId::new(call_id),
                    name: tool_name,
                    argument,
                    model: self.current_model.clone(),
                    message: None,
                    tokens: None,
                });
            }
            "function_call_output" | "custom_tool_call_output" => {
                let Some(call_id) = non_empty_str(payload.get("call_id")) else {
                    self.malformed += 1;
                    return out;
                };
                let output_str = extract_tool_output_text(payload.get("output"));

                if let Some(pending) = self.pending_spawns.remove(call_id) {
                    let parsed_out = serde_json::from_str::<Value>(&output_str).ok();
                    let agent_path = parsed_out
                        .as_ref()
                        .and_then(|v| {
                            non_empty_str(v.get("task_name"))
                                .or_else(|| non_empty_str(v.get("agent_path")))
                        })
                        .map(str::to_owned);
                    let agent_id = parsed_out
                        .as_ref()
                        .and_then(|v| {
                            non_empty_str(v.get("agent_id"))
                                .or_else(|| non_empty_str(v.get("thread_id")))
                                .or_else(|| non_empty_str(v.get("id")))
                        })
                        .map(str::to_owned);
                    out.signals.push(CodexSignal::SpawnAgentResolved {
                        tool_use: ToolUseId::new(call_id),
                        timestamp: pending.timestamp,
                        task_name: pending.task_name,
                        agent_path,
                        agent_id,
                        role: pending.role,
                        model: pending.model,
                    });
                }

                out.events.push(Event::ToolResult {
                    timestamp,
                    tool_use: ToolUseId::new(call_id),
                    summary: summarize(&output_str),
                });
            }
            "message" => {
                if payload.get("role").and_then(Value::as_str) == Some("assistant") {
                    out.events.push(Event::AssistantTurn {
                        timestamp,
                        model: self.current_model.clone(),
                        effort: self.current_effort.clone(),
                        advisor: None,
                        message: None,
                        tokens: None,
                    });
                }
            }
            "reasoning" | "additional_tools" | "agent_message" | "web_search_call"
            | "local_shell_call" | "compaction" | "ghost_snapshot" => {}
            _ => {
                self.unrecognized += 1;
            }
        }
        out
    }
}

/// Parses a single JSONL line as a Codex `session_meta` header. Returns `None` if
/// the line is not valid JSON or not `type == "session_meta"`.
pub fn parse_codex_session_meta_line(line: &str) -> Option<CodexSessionMeta> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    parse_codex_session_meta_value(&value)
}

fn parse_codex_session_meta_value(value: &Value) -> Option<CodexSessionMeta> {
    if value.get("type").and_then(Value::as_str) != Some("session_meta") {
        return None;
    }
    let payload = value.get("payload").and_then(Value::as_object)?;

    let id = non_empty_str(payload.get("id"))
        .or_else(|| non_empty_str(payload.get("session_id")))?
        .to_owned();
    let root_session_id = non_empty_str(payload.get("session_id"))
        .unwrap_or(&id)
        .to_owned();
    let cwd = non_empty_str(payload.get("cwd")).map(str::to_owned);
    let git_branch = payload
        .get("git")
        .and_then(|g| non_empty_str(g.get("branch")))
        .map(str::to_owned);
    let cli_version = non_empty_str(payload.get("cli_version")).map(str::to_owned);
    let timestamp = parse_timestamp(value)
        .or_else(|| non_empty_str(payload.get("timestamp")).and_then(parse_rfc3339));

    let thread_spawn = payload
        .get("source")
        .and_then(|s| s.get("subagent"))
        .and_then(|sa| sa.get("thread_spawn"))
        .and_then(Value::as_object);

    let is_subagent = payload.get("thread_source").and_then(Value::as_str) == Some("subagent")
        || payload
            .get("source")
            .and_then(Value::as_object)
            .is_some_and(|s| s.contains_key("subagent"));

    let parent_thread_id = non_empty_str(payload.get("parent_thread_id"))
        .or_else(|| thread_spawn.and_then(|ts| non_empty_str(ts.get("parent_thread_id"))))
        .map(str::to_owned);

    let depth = thread_spawn
        .and_then(|ts| ts.get("depth"))
        .and_then(Value::as_u64)
        .and_then(|d| u32::try_from(d).ok())
        .or_else(|| {
            payload
                .get("depth")
                .and_then(Value::as_u64)
                .and_then(|d| u32::try_from(d).ok())
        });

    let agent_path = non_empty_str(payload.get("agent_path"))
        .or_else(|| thread_spawn.and_then(|ts| non_empty_str(ts.get("agent_path"))))
        .map(str::to_owned);

    let agent_nickname = non_empty_str(payload.get("agent_nickname"))
        .or_else(|| thread_spawn.and_then(|ts| non_empty_str(ts.get("agent_nickname"))))
        .map(str::to_owned);

    let agent_role = non_empty_str(payload.get("agent_role"))
        .or_else(|| thread_spawn.and_then(|ts| non_empty_str(ts.get("agent_role"))))
        .map(str::to_owned);

    let subagent_history_start_ordinal = payload
        .get("subagent_history_start_ordinal")
        .and_then(Value::as_u64);

    Some(CodexSessionMeta {
        id,
        root_session_id,
        cwd,
        git_branch,
        cli_version,
        timestamp,
        is_subagent,
        parent_thread_id,
        depth,
        agent_path,
        agent_nickname,
        agent_role,
        subagent_history_start_ordinal,
    })
}

/// Extracts the session UUID from a Codex rollout filename like
/// `rollout-2026-12-14T10-48-46-01a274d0-215b-7cf2-9953-ab5e51416082.jsonl`.
pub fn parse_codex_rollout_filename_id(file_name: &str) -> Option<String> {
    let stem = file_name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    // Standard format: `YYYY-MM-DDTHH-MM-SS-<id>` (19-char timestamp + `-`).
    if stem.len() > 20
        && stem.as_bytes().get(4) == Some(&b'-')
        && stem.as_bytes().get(7) == Some(&b'-')
        && stem.as_bytes().get(10) == Some(&b'T')
        && stem.as_bytes().get(19) == Some(&b'-')
    {
        let id = &stem[20..];
        if !id.is_empty() {
            return Some(id.to_owned());
        }
    }
    (!stem.is_empty()).then(|| stem.to_owned())
}

/// Qualifies a Codex tool name with its namespace when useful (notably MCP tools,
/// so `namespace: "mcp__agent-memory", name: "memory_brief"` becomes
/// `mcp__agent-memory__memory_brief` and matches memory-call telemetry).
pub(crate) fn qualify_codex_tool_name(namespace: Option<&str>, name: &str) -> String {
    let Some(ns) = namespace.filter(|s| !s.is_empty()) else {
        return name.to_owned();
    };
    if name.starts_with(ns) {
        return name.to_owned();
    }
    if ns.starts_with("mcp") || ns.contains("memory") {
        format!("{ns}__{name}")
    } else {
        name.to_owned()
    }
}

fn parse_codex_tokens(value: &Value) -> Option<Tokens> {
    let obj = value.as_object()?;
    let input_total = obj.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let cached = obj
        .get("cached_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write = obj
        .get("cache_write_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = obj
        .get("output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    // In OpenAI Responses API, `input_tokens` already includes `cached_input_tokens`.
    // Subtract cache buckets so `Tokens::total()` matches `total_tokens` honestly.
    let uncached_input = input_total
        .saturating_sub(cached)
        .saturating_sub(cache_write);
    let tokens = Tokens {
        input: uncached_input,
        output,
        cache_read: cached,
        cache_creation: cache_write,
    };
    (tokens.total() > 0).then_some(tokens)
}

fn parse_timestamp(value: &Value) -> Option<DateTime<Utc>> {
    non_empty_str(value.get("timestamp")).and_then(parse_rfc3339)
}

fn parse_rfc3339(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn non_empty_str(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn extract_content_text(content: Option<&Value>) -> Option<String> {
    let items = content?.as_array()?;
    let mut parts = Vec::new();
    for item in items {
        if let Some(text) = non_empty_str(item.get("text")) {
            parts.push(text);
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

fn extract_tool_output_text(output: Option<&Value>) -> String {
    match output {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => {
            let mut parts = Vec::new();
            for item in items {
                if let Some(t) = non_empty_str(item.get("text")) {
                    parts.push(t.to_owned());
                }
            }
            parts.join(" ")
        }
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn extract_tool_argument_preview(tool_name: &str, raw_args: Option<&str>) -> Option<String> {
    let raw = raw_args?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) {
        for key in [
            "cmd",
            "command",
            "file_path",
            "path",
            "query",
            "page_ref",
            "task_name",
            "target",
            "url",
            "pattern",
            "title",
        ] {
            if let Some(val) = map.get(key) {
                if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    if !looks_like_encrypted_payload(s) {
                        return Some(summarize(s));
                    }
                } else if let Some(arr) = val.as_array() {
                    let joined: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
                    if !joined.is_empty() {
                        return Some(summarize(&joined.join(" ")));
                    }
                }
            }
        }
        if let Some(ms) = map.get("duration_ms").and_then(Value::as_u64) {
            return Some(format!("{ms}ms"));
        }
        return None;
    }
    // Custom tools like `apply_patch` pass plain text patch input.
    if tool_name == "apply_patch" {
        for line in raw.lines() {
            let trimmed = line.trim();
            if let Some(path) = trimmed
                .strip_prefix("*** Update File: ")
                .or_else(|| trimmed.strip_prefix("*** Add File: "))
                .or_else(|| trimmed.strip_prefix("*** Delete File: "))
            {
                return Some(summarize(path));
            }
        }
    }
    if looks_like_encrypted_payload(raw) {
        None
    } else {
        Some(summarize(raw))
    }
}

fn looks_like_encrypted_payload(s: &str) -> bool {
    s.starts_with("gAAAAAB") && s.len() > 40 && !s.contains(' ')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_codex_main_session_meta_turns_tokens_and_tools() {
        let mut t = CodexTranslator::new(CodexContext::default());

        let meta = r#"{"timestamp":"2026-12-14T13:48:46.834Z","ordinal":0,"type":"session_meta","payload":{"id":"01a274d0-215b-7cf2-9953-ab5e51416082","session_id":"01a274d0-215b-7cf2-9953-ab5e51416082","cwd":"/repo/demo","cli_version":"0.177.4","source":"cli","thread_source":"user","git":{"branch":"main"}}}"#;
        let out = t.feed(meta);
        assert_eq!(out.events.len(), 1);
        match &out.events[0] {
            Event::SessionStart {
                session,
                directory,
                git_branch,
                version,
                platform,
                ..
            } => {
                assert_eq!(session.as_str(), "01a274d0-215b-7cf2-9953-ab5e51416082");
                assert_eq!(directory.as_deref(), Some("/repo/demo"));
                assert_eq!(git_branch.as_deref(), Some("main"));
                assert_eq!(version.as_deref(), Some("0.177.4"));
                assert_eq!(*platform, Some(SessionPlatform::Codex));
            }
            other => panic!("unexpected event: {other:?}"),
        }

        let tc = r#"{"timestamp":"2026-12-14T13:49:49.252Z","ordinal":1,"type":"turn_context","payload":{"turn_id":"t1","model":"gpt-6.3-astra","effort":"high","cwd":"/repo/demo"}}"#;
        let out = t.feed(tc);
        assert!(
            out.signals
                .contains(&CodexSignal::ModelObserved("gpt-6.3-astra".into()))
        );
        assert!(matches!(
            out.events.first(),
            Some(Event::AssistantTurn {
                model: Some(m),
                effort: Some(e),
                tokens: None,
                ..
            }) if m == "gpt-6.3-astra" && e == "high"
        ));

        let prompt = r#"{"timestamp":"2026-12-14T13:49:49.255Z","ordinal":2,"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"Audit the parser"}]}}}"#;
        let out = t.feed(prompt);
        assert!(matches!(
            out.events.first(),
            Some(Event::UserPrompt { summary, .. }) if summary == "Audit the parser"
        ));

        let tok = r#"{"timestamp":"2026-12-14T13:49:52.914Z","ordinal":3,"type":"token_usage_record","payload":{"model":"gpt-6.3-astra","response_id":"resp_1","usage":{"input_tokens":12799,"cached_input_tokens":9472,"cache_write_input_tokens":0,"output_tokens":115,"total_tokens":12914}}}"#;
        let out = t.feed(tok);
        match out.events.first() {
            Some(Event::AssistantTurn {
                message: Some(mid),
                tokens: Some(toks),
                ..
            }) => {
                assert_eq!(mid.as_str(), "resp_1");
                assert_eq!(toks.input, 12799 - 9472);
                assert_eq!(toks.cache_read, 9472);
                assert_eq!(toks.output, 115);
                assert_eq!(toks.total(), 12914);
            }
            other => panic!("unexpected token event: {other:?}"),
        }

        // Subsequent `event_msg/token_count` must not double-count once `token_usage_record` was seen.
        let tc_dup = r#"{"timestamp":"2026-12-14T13:49:52.920Z","ordinal":4,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12799,"cached_input_tokens":9472,"output_tokens":115,"total_tokens":12914}}}}"#;
        assert!(t.feed(tc_dup).events.is_empty());

        let done = r#"{"timestamp":"2026-12-14T13:49:59.000Z","ordinal":5,"type":"event_msg","payload":{"type":"task_complete","turn_id":"t1"}}"#;
        let out = t.feed(done);
        assert!(matches!(out.events.first(), Some(Event::TurnEnd { .. })));
        assert!(out.signals.contains(&CodexSignal::TurnCompleted));
    }

    #[test]
    fn skips_subagent_forked_history_prefix_using_start_ordinal() {
        let mut t = CodexTranslator::new(CodexContext {
            session: Some(SessionId::new("child-1")),
            directory: None,
            is_subagent: true,
        });

        // Line 0: subagent's own session_meta declaring history starts at ordinal 3.
        let sub_meta = r#"{"timestamp":"2026-12-14T13:49:52.942Z","ordinal":0,"type":"session_meta","payload":{"id":"child-1","session_id":"root-1","parent_thread_id":"root-1","thread_source":"subagent","agent_path":"/root/mapa","agent_nickname":"Euclid","subagent_history_start_ordinal":3}}"#;
        assert!(t.feed(sub_meta).events.is_empty());

        // Ordinal 1 & 2: parent's forked history (including synthetic turn_aborted) must be skipped.
        let parent_meta = r#"{"timestamp":"2026-12-14T13:48:46.834Z","ordinal":1,"type":"session_meta","payload":{"id":"root-1","session_id":"root-1","source":"cli","thread_source":"user"}}"#;
        assert!(t.feed(parent_meta).events.is_empty());
        let parent_abort = r#"{"timestamp":"2026-12-14T13:49:52.900Z","ordinal":2,"type":"event_msg","payload":{"type":"turn_aborted","reason":"interrupted"}}"#;
        let skipped = t.feed(parent_abort);
        assert!(skipped.events.is_empty());
        assert!(skipped.signals.is_empty());

        // Ordinal 3: subagent's own task_started is processed!
        let own_start = r#"{"timestamp":"2026-12-14T13:49:53.000Z","ordinal":3,"type":"event_msg","payload":{"type":"task_started","turn_id":"t2"}}"#;
        let started = t.feed(own_start);
        assert!(started.signals.contains(&CodexSignal::TurnStarted));
    }

    #[test]
    fn translates_spawn_agent_and_mcp_memory_tool_calls() {
        let mut t = CodexTranslator::new(CodexContext::default());
        let spawn = r#"{"timestamp":"2026-12-14T13:49:52.910Z","type":"response_item","payload":{"type":"function_call","name":"spawn_agent","namespace":"collaboration","call_id":"call_1","arguments":"{\"task_name\":\"mapa\",\"message\":\"gAAAAABrH_QAf10qvN5-pwpBHdKjg7kEUtRS3JBQhXhJCcKbrOXeJlXc8L9zRrrtPcFy3SypNoZo\"}"}}"#;
        let out = t.feed(spawn);
        assert!(out.events.iter().any(|e| matches!(
            e,
            Event::SubagentStart {
                tool_use,
                description: Some(d),
                ..
            } if tool_use.as_str() == "call_1" && d == "mapa"
        )));

        let spawn_out = r#"{"timestamp":"2026-12-14T13:49:52.964Z","type":"response_item","payload":{"type":"function_call_output","call_id":"call_1","output":"{\"task_name\":\"/root/mapa\"}"}}"#;
        let out = t.feed(spawn_out);
        assert!(out.signals.iter().any(|s| matches!(
            s,
            CodexSignal::SpawnAgentResolved {
                tool_use,
                agent_path: Some(p),
                ..
            } if tool_use.as_str() == "call_1" && p == "/root/mapa"
        )));

        let mcp_call = r#"{"timestamp":"2026-12-14T13:49:53.100Z","type":"response_item","payload":{"type":"function_call","name":"memory_brief","namespace":"mcp__agent-memory","call_id":"call_2","arguments":"{\"project_dir\":\"/repo\"}"}}"#;
        let out = t.feed(mcp_call);
        assert!(out.events.iter().any(|e| matches!(
            e,
            Event::ToolUseStart { name, .. } if name == "mcp__agent-memory__memory_brief"
        )));
    }

    #[test]
    fn parses_rollout_filename_id() {
        assert_eq!(
            parse_codex_rollout_filename_id(
                "rollout-2026-12-14T10-48-46-01a274d0-215b-7cf2-9953-ab5e51416082.jsonl"
            )
            .as_deref(),
            Some("01a274d0-215b-7cf2-9953-ab5e51416082")
        );
        assert_eq!(parse_codex_rollout_filename_id("other.jsonl"), None);
    }
}
