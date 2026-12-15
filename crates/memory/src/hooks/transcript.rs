//! Read-only JSONL transcript tail parser for passive checkpoint capture and
//! `memory_session_read` fallback enrichment.

use super::checkpoint::{
    MAX_DETECTED_PREFERENCES, MAX_SESSION_TURNS, MAX_TOUCHED_FILES, MAX_TURN_ASSISTANT_CHARS,
    MAX_TURN_FILES, MAX_TURN_PROMPT_CHARS, MAX_TURN_TOOLS, SessionTurn,
};
use super::prompt::detect_durable_preference;
use super::redact::redact_sensitive;
use super::{
    clean_snippet, clean_snippet_280, clean_snippet_400, clean_turn_text,
    extract_user_request_tag_or_plain, is_memory_self_tool, push_unique_bounded,
    summarize_tool_input,
};
use crate::model::truncate_chars;
use serde_json::Value;
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// Maximum tail bytes read from a transcript file during passive capture or fallback reads.
const MAX_TRANSCRIPT_TAIL_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Default)]
pub(crate) struct ExtractedTurnContext {
    pub(crate) last_user_prompt: Option<String>,
    pub(crate) last_assistant_summary: Option<String>,
    pub(crate) touched_files: Vec<String>,
    pub(crate) detected_preferences: Vec<String>,
    pub(crate) turns: Vec<SessionTurn>,
}

/// Read-only parser over the tail of a Claude Code, Antigravity, or Codex JSONL transcript.
pub(crate) fn extract_turn_context_from_transcript(
    path: &Path,
    project_dir: &Path,
) -> ExtractedTurnContext {
    let Ok(tail) = read_tail_utf8(path, MAX_TRANSCRIPT_TAIL_BYTES) else {
        return ExtractedTurnContext::default();
    };

    let mut ctx = ExtractedTurnContext::default();
    let mut seen_files: HashSet<String> = HashSet::new();

    for line in tail.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.starts_with('{') {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        process_transcript_entry(&v, project_dir, &mut seen_files, &mut ctx);
    }

    // Keep the most recently touched files up to MAX_TOUCHED_FILES.
    if ctx.touched_files.len() > MAX_TOUCHED_FILES {
        let start = ctx.touched_files.len() - MAX_TOUCHED_FILES;
        ctx.touched_files = ctx.touched_files.split_off(start);
    }

    // Keep the most recent turns up to MAX_SESSION_TURNS.
    if ctx.turns.len() > MAX_SESSION_TURNS {
        let start = ctx.turns.len() - MAX_SESSION_TURNS;
        ctx.turns = ctx.turns.split_off(start);
    }

    ctx
}

fn process_transcript_entry(
    v: &Value,
    project_dir: &Path,
    seen_files: &mut HashSet<String>,
    ctx: &mut ExtractedTurnContext,
) {
    let Some(ty) = v.get("type").and_then(Value::as_str) else {
        return;
    };
    let ts = extract_entry_timestamp(v);

    match ty {
        // 1. Claude Code JSONL shape (`type: "user" | "assistant"`).
        "user" => {
            if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
                return;
            }
            if let Some(text) = extract_claude_message_text(v) {
                record_user_prompt_and_preference(&text, ts.as_deref(), ctx);
            }
        }
        "assistant" => {
            if let Some(text) = extract_claude_message_text(v) {
                record_assistant_text(&text, ts.as_deref(), ctx);
            }
            extract_claude_tools_and_files(v, project_dir, ts.as_deref(), seen_files, ctx);
        }
        // 2. Antigravity JSONL shape (`USER_INPUT`, `PLANNER_RESPONSE`, edit tools).
        "USER_INPUT" => {
            let raw = v
                .get("content")
                .and_then(Value::as_str)
                .or_else(|| v.get("userResponse").and_then(Value::as_str));
            if let Some(text) = raw.and_then(extract_user_request_tag_or_plain) {
                record_user_prompt_and_preference(&text, ts.as_deref(), ctx);
            }
        }
        "PLANNER_RESPONSE" => {
            let raw = v
                .get("response")
                .and_then(Value::as_str)
                .or_else(|| v.get("content").and_then(Value::as_str))
                .or_else(|| {
                    v.get("plannerResponse")
                        .and_then(|p| p.get("response"))
                        .and_then(Value::as_str)
                });
            if let Some(text) = raw {
                record_assistant_text(text, ts.as_deref(), ctx);
            }
            extract_agy_tools_and_files(v, project_dir, ts.as_deref(), seen_files, ctx);
        }
        // 3. Codex CLI JSONL shape (`event_msg`, `response_item`).
        "event_msg" => process_codex_event_msg(v, ts.as_deref(), ctx),
        "response_item" => {
            process_codex_response_item(v, project_dir, ts.as_deref(), seen_files, ctx);
        }
        _ => {
            // Generic Antigravity tool step (`edit_file`, `write_file`, etc.).
            extract_agy_tools_and_files(v, project_dir, ts.as_deref(), seen_files, ctx);
        }
    }
}

fn extract_entry_timestamp(v: &Value) -> Option<String> {
    v.get("timestamp")
        .or_else(|| v.get("created_at"))
        .or_else(|| v.get("ts"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn process_codex_event_msg(v: &Value, ts: Option<&str>, ctx: &mut ExtractedTurnContext) {
    let Some(pl) = v.get("payload").and_then(Value::as_object) else {
        return;
    };
    match pl.get("type").and_then(Value::as_str) {
        Some("user_message") => {
            if let Some(text) = pl.get("message").and_then(Value::as_str) {
                record_user_prompt_and_preference(text, ts, ctx);
            }
        }
        Some("task_complete") => {
            if let Some(text) = pl.get("last_agent_message").and_then(Value::as_str) {
                record_assistant_text(text, ts, ctx);
            }
        }
        Some("item_completed") => process_codex_item_completed(pl, ts, ctx),
        _ => {}
    }
}

fn process_codex_item_completed(
    pl: &serde_json::Map<String, Value>,
    ts: Option<&str>,
    ctx: &mut ExtractedTurnContext,
) {
    let Some(item) = pl.get("item").and_then(Value::as_object) else {
        return;
    };
    let itype = item.get("type").and_then(Value::as_str);
    let text = item.get("content").and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    });
    match (itype, text.as_deref()) {
        (Some("UserMessage"), Some(t)) => record_user_prompt_and_preference(t, ts, ctx),
        (Some("AgentMessage"), Some(t)) => record_assistant_text(t, ts, ctx),
        _ => {}
    }
}

fn process_codex_response_item(
    v: &Value,
    project_dir: &Path,
    ts: Option<&str>,
    seen_files: &mut HashSet<String>,
    ctx: &mut ExtractedTurnContext,
) {
    let Some(pl) = v.get("payload").and_then(Value::as_object) else {
        return;
    };
    match pl.get("type").and_then(Value::as_str) {
        Some("custom_tool_call")
            if pl.get("name").and_then(Value::as_str) == Some("apply_patch") =>
        {
            if let Some(patch) = pl.get("input").and_then(Value::as_str) {
                let mut turn_files = Vec::new();
                let mut turn_seen = HashSet::new();
                for patch_line in patch.lines() {
                    let t = patch_line.trim();
                    if let Some(raw_path) = t
                        .strip_prefix("*** Update File: ")
                        .or_else(|| t.strip_prefix("*** Add File: "))
                        .or_else(|| t.strip_prefix("*** Delete File: "))
                    {
                        record_touched_file(
                            raw_path,
                            project_dir,
                            seen_files,
                            &mut ctx.touched_files,
                        );
                        record_touched_file(raw_path, project_dir, &mut turn_seen, &mut turn_files);
                    }
                }
                if !turn_files.is_empty() {
                    let turn = ensure_active_turn(&mut ctx.turns, ts);
                    for f in turn_files {
                        push_turn_file(turn, f);
                    }
                    push_turn_tool(turn, "apply_patch".to_owned());
                }
            }
        }
        Some("function_call") => {
            if let Some(name) = pl.get("name").and_then(Value::as_str) {
                let args = pl.get("arguments");
                if !is_memory_self_tool(name, args) {
                    let mut turn_files = Vec::new();
                    if is_edit_tool_name(name) {
                        if let Some(a) = args {
                            let mut turn_seen = HashSet::new();
                            extract_path_from_args_value(
                                a,
                                project_dir,
                                seen_files,
                                &mut ctx.touched_files,
                            );
                            extract_path_from_args_value(
                                a,
                                project_dir,
                                &mut turn_seen,
                                &mut turn_files,
                            );
                        }
                    }
                    let turn = ensure_active_turn(&mut ctx.turns, ts);
                    let tool_label = format_tool_call_summary(name, args);
                    push_turn_tool(turn, tool_label);
                    for f in turn_files {
                        push_turn_file(turn, f);
                    }
                }
            }
        }
        _ => {}
    }
}

fn record_user_prompt_and_preference(text: &str, ts: Option<&str>, ctx: &mut ExtractedTurnContext) {
    if let Some(pref) = detect_durable_preference(text) {
        push_unique_bounded(
            &mut ctx.detected_preferences,
            redact_sensitive(&pref),
            MAX_DETECTED_PREFERENCES,
        );
    }
    if let Some(clean) = clean_snippet_280(text) {
        ctx.last_user_prompt = Some(redact_sensitive(&clean));
    }
    if let Some(full) = clean_turn_text(text, MAX_TURN_PROMPT_CHARS) {
        let redacted = redact_sensitive(&full);
        // Avoid pushing a duplicate consecutive open turn with the identical prompt.
        let duplicate = ctx.turns.last().is_some_and(|last| {
            last.assistant_summary.is_none() && last.user_prompt.as_deref() == Some(&redacted)
        });
        if !duplicate {
            ctx.turns.push(SessionTurn {
                ts: ts.unwrap_or("").to_owned(),
                status: "open".to_owned(),
                user_prompt: Some(redacted),
                assistant_summary: None,
                touched_files: Vec::new(),
                tools: Vec::new(),
            });
        }
    }
}

fn record_assistant_text(text: &str, ts: Option<&str>, ctx: &mut ExtractedTurnContext) {
    if let Some(clean) = clean_snippet_400(text) {
        ctx.last_assistant_summary = Some(redact_sensitive(&clean));
    }
    if let Some(full) = clean_turn_text(text, MAX_TURN_ASSISTANT_CHARS) {
        let redacted = redact_sensitive(&full);
        let turn = ensure_active_turn(&mut ctx.turns, ts);
        if turn.ts.is_empty() {
            if let Some(t) = ts {
                turn.ts = t.to_owned();
            }
        }
        match &mut turn.assistant_summary {
            Some(existing) if existing != &redacted => {
                // Keep latest substantial text or combine up to MAX_TURN_ASSISTANT_CHARS.
                let combined = format!("{existing}\n\n{redacted}");
                *existing = truncate_chars(&combined, MAX_TURN_ASSISTANT_CHARS);
            }
            None => {
                turn.assistant_summary = Some(redacted);
            }
            _ => {}
        }
        turn.status = "completed".to_owned();
    }
}

fn ensure_active_turn<'a>(
    turns: &'a mut Vec<SessionTurn>,
    ts: Option<&str>,
) -> &'a mut SessionTurn {
    if turns.is_empty() {
        turns.push(SessionTurn {
            ts: ts.unwrap_or("").to_owned(),
            status: "open".to_owned(),
            user_prompt: None,
            assistant_summary: None,
            touched_files: Vec::new(),
            tools: Vec::new(),
        });
    }
    let idx = turns.len() - 1;
    &mut turns[idx]
}

fn push_turn_file(turn: &mut SessionTurn, file: String) {
    if !turn.touched_files.iter().any(|existing| existing == &file) {
        turn.touched_files.push(file);
        if turn.touched_files.len() > MAX_TURN_FILES {
            let start = turn.touched_files.len() - MAX_TURN_FILES;
            turn.touched_files = turn.touched_files.split_off(start);
        }
    }
}

fn push_turn_tool(turn: &mut SessionTurn, tool: String) {
    let clean = redact_sensitive(&tool);
    let Some(bounded) = clean_snippet(&clean, 140) else {
        return;
    };
    if turn.tools.last().map(String::as_str) != Some(bounded.as_str()) {
        turn.tools.push(bounded);
        if turn.tools.len() > MAX_TURN_TOOLS {
            let start = turn.tools.len() - MAX_TURN_TOOLS;
            turn.tools = turn.tools.split_off(start);
        }
    }
}

fn format_tool_call_summary(name: &str, args: Option<&Value>) -> String {
    let parsed_owned;
    let effective_args = match args {
        Some(Value::String(s)) => {
            if let Ok(v) = serde_json::from_str::<Value>(s) {
                parsed_owned = v;
                Some(&parsed_owned)
            } else {
                args
            }
        }
        other => other,
    };
    let tool = truncate_chars(name, 48);
    match effective_args
        .and_then(summarize_tool_input)
        .map(|s| redact_sensitive(&s))
        .and_then(|s| clean_snippet(&s, 80))
    {
        Some(inp) => format!("{tool}({inp})"),
        None => tool,
    }
}

fn extract_claude_message_text(entry: &Value) -> Option<String> {
    let content = entry.get("message")?.get("content")?;
    if let Some(s) = content.as_str() {
        return Some(s.to_owned());
    }
    let arr = content.as_array()?;
    let mut parts = Vec::new();
    for block in arr {
        if block.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                let t = text.trim();
                if !t.is_empty() {
                    parts.push(t);
                }
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn extract_claude_tools_and_files(
    entry: &Value,
    project_dir: &Path,
    ts: Option<&str>,
    seen: &mut HashSet<String>,
    ctx: &mut ExtractedTurnContext,
) {
    let Some(arr) = entry
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for block in arr {
        if block.get("type").and_then(Value::as_str) != Some("tool_use") {
            continue;
        }
        let Some(name) = block.get("name").and_then(Value::as_str) else {
            continue;
        };
        let input = block.get("input");
        if is_memory_self_tool(name, input) {
            continue;
        }
        let mut turn_files = Vec::new();
        if matches!(name, "Edit" | "Write" | "MultiEdit" | "NotebookEdit") {
            if let Some(raw_path) = input
                .and_then(|i| {
                    i.get("file_path")
                        .or_else(|| i.get("notebook_path"))
                        .or_else(|| i.get("path"))
                })
                .and_then(Value::as_str)
            {
                let mut turn_seen = HashSet::new();
                record_touched_file(raw_path, project_dir, seen, &mut ctx.touched_files);
                record_touched_file(raw_path, project_dir, &mut turn_seen, &mut turn_files);
            }
        }
        let turn = ensure_active_turn(&mut ctx.turns, ts);
        push_turn_tool(turn, format_tool_call_summary(name, input));
        for f in turn_files {
            push_turn_file(turn, f);
        }
    }
}

fn extract_agy_tools_and_files(
    entry: &Value,
    project_dir: &Path,
    ts: Option<&str>,
    seen: &mut HashSet<String>,
    ctx: &mut ExtractedTurnContext,
) {
    // Handle `tool_calls` (actual Antigravity transcript.jsonl) or `toolCalls` arrays.
    let calls = entry
        .get("tool_calls")
        .and_then(Value::as_array)
        .or_else(|| entry.get("toolCalls").and_then(Value::as_array))
        .or_else(|| {
            entry
                .get("plannerResponse")
                .and_then(|p| p.get("toolCalls").or_else(|| p.get("tool_calls")))
                .and_then(Value::as_array)
        });
    if let Some(arr) = calls {
        for call in arr {
            let name = call.get("name").and_then(Value::as_str).unwrap_or("");
            if name.is_empty() {
                continue;
            }
            let args = call
                .get("args")
                .or_else(|| call.get("arguments"))
                .or_else(|| call.get("argumentsJson"));
            if is_memory_self_tool(name, args) {
                continue;
            }
            let mut turn_files = Vec::new();
            if is_edit_tool_name(name) {
                if let Some(a) = args {
                    let mut turn_seen = HashSet::new();
                    extract_path_from_args_value(a, project_dir, seen, &mut ctx.touched_files);
                    extract_path_from_args_value(a, project_dir, &mut turn_seen, &mut turn_files);
                }
            }
            let turn = ensure_active_turn(&mut ctx.turns, ts);
            push_turn_tool(turn, format_tool_call_summary(name, args));
            for f in turn_files {
                push_turn_file(turn, f);
            }
        }
    }

    if let Some(name) = entry.get("toolName").and_then(Value::as_str) {
        let args = entry.get("args").or_else(|| entry.get("input"));
        if !is_memory_self_tool(name, args) {
            let mut turn_files = Vec::new();
            if is_edit_tool_name(name) {
                if let Some(a) = args {
                    let mut turn_seen = HashSet::new();
                    extract_path_from_args_value(a, project_dir, seen, &mut ctx.touched_files);
                    extract_path_from_args_value(a, project_dir, &mut turn_seen, &mut turn_files);
                }
            }
            let turn = ensure_active_turn(&mut ctx.turns, ts);
            push_turn_tool(turn, format_tool_call_summary(name, args));
            for f in turn_files {
                push_turn_file(turn, f);
            }
        }
    }
}

pub(crate) fn is_edit_tool_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "edit_file"
            | "write_file"
            | "write_to_file"
            | "replace_file_content"
            | "multi_replace_file_content"
    )
}

pub(crate) fn extract_path_from_args_value(
    args: &Value,
    project_dir: &Path,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    let parsed_owned;
    let obj = if let Some(s) = args.as_str() {
        let Ok(v) = serde_json::from_str::<Value>(s) else {
            return;
        };
        parsed_owned = v;
        &parsed_owned
    } else {
        args
    };
    if let Some(raw_path) = obj
        .get("Path")
        .or_else(|| obj.get("TargetFile"))
        .or_else(|| obj.get("path"))
        .or_else(|| obj.get("file_path"))
        .and_then(Value::as_str)
    {
        record_touched_file(raw_path, project_dir, seen, out);
    }
}

pub(crate) fn record_touched_file(
    raw_path: &str,
    project_dir: &Path,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return;
    }
    let display = Path::new(trimmed)
        .strip_prefix(project_dir)
        .ok()
        .map(|rel| rel.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| trimmed.to_owned());
    if seen.insert(display.clone()) {
        out.push(display);
    }
}

fn read_tail_utf8(path: &Path, max_bytes: u64) -> io::Result<String> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let offset = len.saturating_sub(max_bytes);
    if offset > 0 {
        file.seek(SeekFrom::Start(offset))?;
    }
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    // If we sought mid-line, drop the partial first line.
    if offset > 0 {
        if let Some(pos) = text.find('\n') {
            return Ok(text[pos + 1..].to_owned());
        }
    }
    Ok(text)
}
