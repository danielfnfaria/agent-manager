//! Read-only JSONL transcript tail parser for passive checkpoint capture.

use super::checkpoint::{MAX_DETECTED_PREFERENCES, MAX_TOUCHED_FILES};
use super::prompt::detect_durable_preference;
use super::redact::redact_sensitive;
use super::{
    clean_snippet_280, clean_snippet_400, extract_user_request_tag_or_plain, push_unique_bounded,
};
use serde_json::Value;
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// Maximum tail bytes read from a transcript file during passive capture.
const MAX_TRANSCRIPT_TAIL_BYTES: u64 = 512 * 1024;

#[derive(Debug, Default)]
pub(crate) struct ExtractedTurnContext {
    pub(crate) last_user_prompt: Option<String>,
    pub(crate) last_assistant_summary: Option<String>,
    pub(crate) touched_files: Vec<String>,
    pub(crate) detected_preferences: Vec<String>,
}

/// Read-only parser over the tail of a Claude Code or Antigravity JSONL transcript.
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

    match ty {
        // 1. Claude Code JSONL shape (`type: "user" | "assistant"`).
        "user" => {
            if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
                return;
            }
            if let Some(text) = extract_claude_message_text(v) {
                record_user_prompt_and_preference(&text, ctx);
            }
        }
        "assistant" => {
            if let Some(text) = extract_claude_message_text(v) {
                if let Some(clean) = clean_snippet_400(&text) {
                    ctx.last_assistant_summary = Some(redact_sensitive(&clean));
                }
            }
            extract_claude_touched_files(v, project_dir, seen_files, &mut ctx.touched_files);
        }
        // 2. Antigravity JSONL shape (`USER_INPUT`, `PLANNER_RESPONSE`, edit tools).
        "USER_INPUT" => {
            let raw = v
                .get("content")
                .and_then(Value::as_str)
                .or_else(|| v.get("userResponse").and_then(Value::as_str));
            if let Some(text) = raw.and_then(extract_user_request_tag_or_plain) {
                record_user_prompt_and_preference(&text, ctx);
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
            if let Some(clean) = raw.and_then(clean_snippet_400) {
                ctx.last_assistant_summary = Some(redact_sensitive(&clean));
            }
            extract_agy_touched_files(v, project_dir, seen_files, &mut ctx.touched_files);
        }
        // 3. Codex CLI JSONL shape (`event_msg`, `response_item`).
        "event_msg" => process_codex_event_msg(v, ctx),
        "response_item" => process_codex_response_item(v, project_dir, seen_files, ctx),
        _ => {
            // Generic Antigravity tool step (`edit_file`, `write_file`, etc.).
            extract_agy_touched_files(v, project_dir, seen_files, &mut ctx.touched_files);
        }
    }
}

fn process_codex_event_msg(v: &Value, ctx: &mut ExtractedTurnContext) {
    let Some(pl) = v.get("payload").and_then(Value::as_object) else {
        return;
    };
    match pl.get("type").and_then(Value::as_str) {
        Some("user_message") => {
            if let Some(text) = pl.get("message").and_then(Value::as_str) {
                record_user_prompt_and_preference(text, ctx);
            }
        }
        Some("task_complete") => {
            if let Some(clean) = pl
                .get("last_agent_message")
                .and_then(Value::as_str)
                .and_then(clean_snippet_400)
            {
                ctx.last_assistant_summary = Some(redact_sensitive(&clean));
            }
        }
        Some("item_completed") => process_codex_item_completed(pl, ctx),
        _ => {}
    }
}

fn process_codex_item_completed(
    pl: &serde_json::Map<String, Value>,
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
        (Some("UserMessage"), Some(t)) => record_user_prompt_and_preference(t, ctx),
        (Some("AgentMessage"), Some(t)) => {
            if let Some(clean) = clean_snippet_400(t) {
                ctx.last_assistant_summary = Some(redact_sensitive(&clean));
            }
        }
        _ => {}
    }
}

fn process_codex_response_item(
    v: &Value,
    project_dir: &Path,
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
                    }
                }
            }
        }
        Some("function_call") => {
            if let Some(name) = pl.get("name").and_then(Value::as_str) {
                if is_edit_tool_name(name) {
                    if let Some(args) = pl.get("arguments") {
                        extract_path_from_args_value(
                            args,
                            project_dir,
                            seen_files,
                            &mut ctx.touched_files,
                        );
                    }
                }
            }
        }
        _ => {}
    }
}

fn record_user_prompt_and_preference(text: &str, ctx: &mut ExtractedTurnContext) {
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
        Some(parts.join(" "))
    }
}

fn extract_claude_touched_files(
    entry: &Value,
    project_dir: &Path,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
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
        if !matches!(name, "Edit" | "Write" | "MultiEdit" | "NotebookEdit") {
            continue;
        }
        if let Some(raw_path) = block
            .get("input")
            .and_then(|i| {
                i.get("file_path")
                    .or_else(|| i.get("notebook_path"))
                    .or_else(|| i.get("path"))
            })
            .and_then(Value::as_str)
        {
            record_touched_file(raw_path, project_dir, seen, out);
        }
    }
}

fn extract_agy_touched_files(
    entry: &Value,
    project_dir: &Path,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    // Handle `toolCalls` array inside `PLANNER_RESPONSE` or top-level `toolCall`.
    let calls = entry
        .get("toolCalls")
        .and_then(Value::as_array)
        .or_else(|| {
            entry
                .get("plannerResponse")
                .and_then(|p| p.get("toolCalls"))
                .and_then(Value::as_array)
        });
    if let Some(arr) = calls {
        for call in arr {
            let name = call.get("name").and_then(Value::as_str).unwrap_or("");
            if !is_edit_tool_name(name) {
                continue;
            }
            if let Some(args) = call
                .get("args")
                .or_else(|| call.get("arguments"))
                .or_else(|| call.get("argumentsJson"))
            {
                extract_path_from_args_value(args, project_dir, seen, out);
            }
        }
    }

    if let Some(name) = entry.get("toolName").and_then(Value::as_str) {
        if is_edit_tool_name(name) {
            if let Some(args) = entry.get("args").or_else(|| entry.get("input")) {
                extract_path_from_args_value(args, project_dir, seen, out);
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

fn record_touched_file(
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
