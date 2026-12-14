//! Zero-daemon, race-free passive lifecycle hooks and per-session checkpoints.
//!
//! Each agent session writes exclusively to its own atomic Markdown file at
//! `projects/<project_id>/_checkpoints/<sanitized_session_id>.md`, preventing
//! cross-session clobbering or drift when multiple agents run concurrently in
//! the same repository.
//!
//! Supported hook subcommands:
//! - `session-start`: compiles the project briefing (pending handoffs + recent
//!   session checkpoints from other sessions + rules + L0/L1 index) and returns
//!   the native hook JSON payload for Claude Code or Antigravity CLI.
//! - `prompt`: runs on `UserPromptSubmit` (Claude Code) and `PreInvocation`
//!   gated on `invocationNum == 0` (Antigravity CLI); silently logs the prompt
//!   and any detected durable preferences into the per-session checkpoint,
//!   returning `{}` on normal turns. Only injects context on explicit
//!   `reload context` triggers or as a 1st-turn briefing fallback when
//!   `SessionStart` has not delivered a briefing for that session.
//! - `tool-use`: runs on `PostToolUse` (Claude Code & Antigravity CLI); records
//!   secret-redacted, size-bounded tool inputs/outputs and edited files into the
//!   isolated per-session checkpoint file and always outputs `{}`.
//! - `capture`: passively reads the tail of the session transcript (read-only)
//!   plus git branch from `.git/HEAD`, merges with any existing per-session
//!   checkpoint (preserving tool activity and recording detected durable
//!   preferences as a fallback), prunes checkpoints beyond
//!   [`MAX_PROJECT_CHECKPOINTS`], and always outputs `{}` (strictly fail-open,
//!   zero extra LLM turns).

mod checkpoint;
mod prompt;
mod redact;
mod transcript;

pub use checkpoint::{
    BRIEF_MAX_CHECKPOINTS, DEFAULT_CHECKPOINT_MAX_AGE_DAYS, MAX_DETECTED_PREFERENCES,
    MAX_PROJECT_CHECKPOINTS, MAX_TOOL_EVENTS, SessionCheckpoint, ToolActivityEntry,
    list_checkpoints, parse_checkpoint_markdown, prune_checkpoints_older_than,
    read_session_checkpoint, render_checkpoint_markdown, sanitize_session_key, write_checkpoint,
};
pub use prompt::{
    DEFAULT_PROMPT_MAX_CHARS, MAX_PROMPT_MAX_CHARS, MIN_PROMPT_MAX_CHARS,
    detect_durable_preference, extract_prompt_search_query, format_prompt_output,
    is_reload_context_trigger, run_hook_prompt,
};
pub use redact::redact_sensitive;

use crate::MemoryStore;
use crate::brief::{DEFAULT_BRIEF_MAX_CHARS, build_brief_excluding_session};
use crate::install::InstallAgent;
use crate::model::truncate_chars;
use crate::project::resolve_project_id;
use crate::telemetry::{UsageEventInput, UsageSource};
use crate::vault::{current_utc_rfc3339, current_utc_ymd};
use checkpoint::MAX_TOUCHED_FILES;
use prompt::fold_ascii_lower;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use transcript::{
    ExtractedTurnContext, extract_path_from_args_value, extract_turn_context_from_transcript,
    is_edit_tool_name,
};

/// Maximum character length of a recorded tool input snippet.
const MAX_TOOL_INPUT_CHARS: usize = 220;

/// Maximum character length of a recorded tool output/error snippet.
const MAX_TOOL_OUTPUT_CHARS: usize = 260;

/// Handles a passive `SessionStart` hook invocation from Claude Code or Antigravity.
///
/// Compiles the project briefing (pending handoffs, recent session checkpoints
/// from other sessions, rules, and project index) and formats the agent's exact
/// stdout JSON payload. Returns `{}` when no memory exists yet or on any error
/// (strictly fail-open).
pub fn run_hook_session_start(
    agent: InstallAgent,
    vault_dir: &Path,
    stdin_json: &str,
    fallback_cwd: &Path,
    max_chars: Option<usize>,
) -> String {
    let payload: Value = serde_json::from_str(stdin_json).unwrap_or(Value::Null);
    let project_dir = extract_project_dir(&payload, fallback_cwd);
    let session_id = extract_session_id(&payload);
    let project_id = resolve_project_id(&project_dir);

    // Do not create an empty vault on disk if the user has no memory yet.
    if !vault_dir.exists() {
        return "{}\n".to_owned();
    }

    // Bounded, fail-open cleanup of cold session checkpoints (>30d old).
    let _ = prune_checkpoints_older_than(
        vault_dir,
        &project_id,
        DEFAULT_CHECKPOINT_MAX_AGE_DAYS,
        &current_utc_ymd(),
        false,
    );

    let Ok(store) = MemoryStore::open(vault_dir) else {
        return "{}\n".to_owned();
    };
    let budget = max_chars.unwrap_or(DEFAULT_BRIEF_MAX_CHARS);
    let Ok(briefing) =
        build_brief_excluding_session(&store, &project_id, budget, session_id.as_deref())
    else {
        return "{}\n".to_owned();
    };

    if briefing.stats.pending_handoffs == 0
        && briefing.stats.recent_checkpoints == 0
        && briefing.stats.project_pages == 0
        && briefing.stats.global_rules == 0
    {
        return "{}\n".to_owned();
    }

    let _ = store.record_usage(&UsageEventInput {
        ts: None,
        source: UsageSource::Cli,
        agent: agent.as_str().to_owned(),
        session_key: session_id,
        project_id,
        tool: "memory_brief".to_owned(),
        action: Some("hook_session_start".to_owned()),
        scope: None,
        page_ref: None,
        query: None,
        hit_count: None,
        top_refs: Vec::new(),
        chars_returned: Some(briefing.stats.chars),
        budget_chars: Some(briefing.stats.max_chars),
        truncated: Some(briefing.stats.chars >= briefing.stats.max_chars.saturating_sub(8)),
        duration_ms: None,
        ok: true,
    });

    format_session_start_output(agent, &briefing.rendered)
}

/// Formats the agent-specific `SessionStart` stdout JSON envelope.
pub fn format_session_start_output(agent: InstallAgent, briefing_markdown: &str) -> String {
    let payload = match agent {
        InstallAgent::Claude | InstallAgent::Codex => json!({
            "hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": briefing_markdown
            }
        }),
        InstallAgent::Antigravity => json!({
            "injectSteps": [
                {
                    "systemMessage": {
                        "systemMessage": briefing_markdown
                    }
                }
            ]
        }),
        InstallAgent::OpenCode => json!({}),
    };
    serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned()) + "\n"
}

/// Handles a passive `PostToolUse` hook invocation from Claude Code or Antigravity CLI.
///
/// Records a secret-redacted, size-bounded tool input/output entry (plus any
/// edited file path) into the session's isolated checkpoint file under
/// `projects/<project_id>/_checkpoints/<sanitized_session_id>.md`, auto-pruned
/// and excluded from FTS5. Always outputs `{}` (strictly fail-open).
pub fn run_hook_tool_use(
    agent: InstallAgent,
    vault_dir: &Path,
    stdin_json: &str,
    fallback_cwd: &Path,
) -> String {
    let payload: Value = serde_json::from_str(stdin_json).unwrap_or(Value::Null);
    let Some(extracted) = extract_post_tool_use(&payload) else {
        return "{}\n".to_owned();
    };
    if is_memory_self_tool(&extracted.tool_name, extracted.raw_input.as_ref()) {
        return "{}\n".to_owned();
    }

    let project_dir = extract_project_dir(&payload, fallback_cwd);
    let project_id = resolve_project_id(&project_dir);
    let transcript_path = extract_transcript_path(&payload);
    let session_id = resolve_session_id(&payload, transcript_path.as_deref(), agent);

    let now = current_utc_rfc3339();
    let mut cp =
        read_session_checkpoint(vault_dir, &project_id, &session_id).unwrap_or_else(|| {
            new_empty_checkpoint(session_id.clone(), agent, "tool_use", &project_dir, &now)
        });

    cp.updated_at = now.clone();
    if cp.branch.is_none() {
        cp.branch = read_git_branch(&project_dir);
    }

    merge_prompt_from_payload(&payload, &mut cp);
    merge_edited_file_from_tool(&extracted, &project_dir, &mut cp);

    cp.recent_tools.push(ToolActivityEntry {
        ts: now,
        tool: truncate_chars(&extracted.tool_name, 48),
        input: extracted.input_summary,
        output: extracted.output_summary,
        is_error: extracted.is_error,
    });
    if cp.recent_tools.len() > MAX_TOOL_EVENTS {
        let start = cp.recent_tools.len() - MAX_TOOL_EVENTS;
        cp.recent_tools = cp.recent_tools.split_off(start);
    }

    let _ = write_checkpoint(vault_dir, &project_id, &cp);
    "{}\n".to_owned()
}

/// Handles a passive `Stop`, `PreCompact`, or `SessionEnd` hook invocation.
///
/// Extracts the last user goal, last assistant summary, edited files, and any
/// detected durable preferences from the session's transcript (read-only) plus
/// current git branch, merges with any existing per-session checkpoint (keeping
/// `PostToolUse` activity and previously detected preferences), writes the
/// isolated per-session checkpoint file via `atomic_write`, and always returns
/// `{}` (strictly fail-open, zero extra LLM calls, never blocks stop).
pub fn run_hook_capture(
    agent: InstallAgent,
    event: &str,
    vault_dir: &Path,
    stdin_json: &str,
    fallback_cwd: &Path,
) -> String {
    let payload: Value = serde_json::from_str(stdin_json).unwrap_or(Value::Null);
    let project_dir = extract_project_dir(&payload, fallback_cwd);
    let project_id = resolve_project_id(&project_dir);
    let transcript_path = extract_transcript_path(&payload);
    let session_id = resolve_session_id(&payload, transcript_path.as_deref(), agent);

    let existing = read_session_checkpoint(vault_dir, &project_id, &session_id);
    let mut extracted = transcript_path
        .as_deref()
        .map(|p| extract_turn_context_from_transcript(p, &project_dir))
        .unwrap_or_default();

    apply_direct_capture_fallbacks(&payload, &mut extracted);

    if let Some(checkpoint) = build_merged_capture_checkpoint(
        existing.as_ref(),
        extracted,
        session_id,
        agent,
        event,
        &project_dir,
    ) {
        let _ = write_checkpoint(vault_dir, &project_id, &checkpoint);
    }
    "{}\n".to_owned()
}

fn resolve_session_id(
    payload: &Value,
    transcript_path: Option<&Path>,
    agent: InstallAgent,
) -> String {
    extract_session_id(payload).unwrap_or_else(|| {
        transcript_path
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}-{}", agent.as_str(), std::process::id()))
    })
}

pub(crate) fn new_empty_checkpoint(
    session_id: String,
    agent: InstallAgent,
    event: &str,
    project_dir: &Path,
    updated_at: &str,
) -> SessionCheckpoint {
    SessionCheckpoint {
        session_id,
        agent: agent.as_str().to_owned(),
        event: event.to_owned(),
        branch: read_git_branch(project_dir),
        updated_at: updated_at.to_owned(),
        last_user_prompt: None,
        last_assistant_summary: None,
        touched_files: Vec::new(),
        detected_preferences: Vec::new(),
        recent_tools: Vec::new(),
    }
}

fn merge_prompt_from_payload(payload: &Value, cp: &mut SessionCheckpoint) {
    if let Some(prompt) = payload
        .get("lastUserInput")
        .or_else(|| payload.get("prompt"))
        .and_then(Value::as_str)
        .and_then(extract_user_request_tag_or_plain)
    {
        if cp.last_user_prompt.is_none() {
            if let Some(clean) = clean_snippet_280(&prompt) {
                cp.last_user_prompt = Some(redact_sensitive(&clean));
            }
        }
        if let Some(pref) = detect_durable_preference(&prompt) {
            push_unique_bounded(
                &mut cp.detected_preferences,
                redact_sensitive(&pref),
                MAX_DETECTED_PREFERENCES,
            );
        }
    }
}

fn merge_edited_file_from_tool(
    extracted: &ExtractedPostToolUse,
    project_dir: &Path,
    cp: &mut SessionCheckpoint,
) {
    if !is_any_edit_tool_name(&extracted.tool_name) {
        return;
    }
    let Some(raw_input) = extracted.raw_input.as_ref() else {
        return;
    };
    let mut seen: HashSet<String> = cp.touched_files.iter().cloned().collect();
    extract_path_from_args_value(raw_input, project_dir, &mut seen, &mut cp.touched_files);
    if cp.touched_files.len() > MAX_TOUCHED_FILES {
        let start = cp.touched_files.len() - MAX_TOUCHED_FILES;
        cp.touched_files = cp.touched_files.split_off(start);
    }
}

fn apply_direct_capture_fallbacks(payload: &Value, extracted: &mut ExtractedTurnContext) {
    let direct_prompt = payload
        .get("lastUserInput")
        .or_else(|| payload.get("prompt"))
        .and_then(Value::as_str)
        .and_then(extract_user_request_tag_or_plain);
    if let Some(ref raw_prompt) = direct_prompt {
        if let Some(pref) = detect_durable_preference(raw_prompt) {
            push_unique_bounded(
                &mut extracted.detected_preferences,
                redact_sensitive(&pref),
                MAX_DETECTED_PREFERENCES,
            );
        }
    }
    if extracted.last_user_prompt.is_none() {
        extracted.last_user_prompt = direct_prompt
            .as_deref()
            .and_then(clean_snippet_280)
            .map(|s| redact_sensitive(&s));
    }
    if extracted.last_assistant_summary.is_none() {
        extracted.last_assistant_summary = payload
            .get("last_assistant_message")
            .or_else(|| payload.get("lastAssistantMessage"))
            .and_then(Value::as_str)
            .and_then(clean_snippet_400)
            .map(|s| redact_sensitive(&s));
    }
}

fn build_merged_capture_checkpoint(
    existing: Option<&SessionCheckpoint>,
    extracted: ExtractedTurnContext,
    session_id: String,
    agent: InstallAgent,
    event: &str,
    project_dir: &Path,
) -> Option<SessionCheckpoint> {
    let mut touched_files = existing
        .map(|c| c.touched_files.clone())
        .unwrap_or_default();
    let mut seen_files: HashSet<String> = touched_files.iter().cloned().collect();
    for file in extracted.touched_files {
        if seen_files.insert(file.clone()) {
            touched_files.push(file);
        }
    }
    if touched_files.len() > MAX_TOUCHED_FILES {
        let start = touched_files.len() - MAX_TOUCHED_FILES;
        touched_files = touched_files.split_off(start);
    }

    let mut detected_preferences = existing
        .map(|c| c.detected_preferences.clone())
        .unwrap_or_default();
    for pref in extracted.detected_preferences {
        push_unique_bounded(&mut detected_preferences, pref, MAX_DETECTED_PREFERENCES);
    }

    let recent_tools = existing.map(|c| c.recent_tools.clone()).unwrap_or_default();
    let last_user_prompt = extracted
        .last_user_prompt
        .or_else(|| existing.and_then(|c| c.last_user_prompt.clone()));
    let last_assistant_summary = extracted
        .last_assistant_summary
        .or_else(|| existing.and_then(|c| c.last_assistant_summary.clone()));

    if last_user_prompt.is_none()
        && last_assistant_summary.is_none()
        && touched_files.is_empty()
        && detected_preferences.is_empty()
        && recent_tools.is_empty()
    {
        return None;
    }

    let normalized_event = match event.trim().to_ascii_lowercase().as_str() {
        "pre-compact" | "pre_compact" | "precompact" => "pre_compact",
        "session-end" | "session_end" | "sessionend" => "session_end",
        _ => "stop",
    };

    Some(SessionCheckpoint {
        session_id,
        agent: agent.as_str().to_owned(),
        event: normalized_event.to_owned(),
        branch: read_git_branch(project_dir),
        updated_at: current_utc_rfc3339(),
        last_user_prompt,
        last_assistant_summary,
        touched_files,
        detected_preferences,
        recent_tools,
    })
}

pub(crate) fn extract_user_request_tag_or_plain(raw: &str) -> Option<String> {
    if let Some(start) = raw.find("<USER_REQUEST>") {
        let after = &raw[start + "<USER_REQUEST>".len()..];
        let body = match after.find("</USER_REQUEST>") {
            Some(end) => &after[..end],
            None => after,
        };
        let t = body.trim();
        if !t.is_empty() {
            return Some(t.to_owned());
        }
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

pub(crate) fn clean_snippet_280(raw: &str) -> Option<String> {
    clean_snippet(raw, 280)
}

pub(crate) fn clean_snippet_400(raw: &str) -> Option<String> {
    clean_snippet(raw, 400)
}

pub(crate) fn clean_snippet(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("<SYSTEM_MESSAGE>")
        || trimmed.starts_with("<RULE[")
        || trimmed.starts_with("[Request interrupted")
    {
        return None;
    }
    let single_line = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.is_empty() {
        None
    } else {
        Some(truncate_chars(&single_line, max_chars))
    }
}

pub(crate) fn extract_project_dir(payload: &Value, fallback: &Path) -> PathBuf {
    if let Some(cwd) = payload
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(cwd);
        // Prefer a real workspace path when Antigravity passes a bundle dir or $HOME as cwd.
        if let Some(ws) = extract_first_workspace_path(payload) {
            if !is_bundle_path(&ws) && is_bundle_path(&p) {
                return ws;
            }
        }
        return p;
    }
    if let Some(ws) = extract_first_workspace_path(payload) {
        return ws;
    }
    fallback.to_path_buf()
}

fn extract_first_workspace_path(payload: &Value) -> Option<PathBuf> {
    let arr = payload.get("workspacePaths").and_then(Value::as_array)?;
    for item in arr {
        if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            let p = PathBuf::from(s);
            if !is_bundle_path(&p) {
                return Some(p);
            }
        }
    }
    arr.first()
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn is_bundle_path(path: &Path) -> bool {
    path.parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        == Some("agy-bundle")
}

pub(crate) fn extract_session_id(payload: &Value) -> Option<String> {
    payload
        .get("session_id")
        .or_else(|| payload.get("sessionId"))
        .or_else(|| payload.get("conversationId"))
        .or_else(|| payload.get("conversation_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn extract_transcript_path(payload: &Value) -> Option<PathBuf> {
    payload
        .get("transcript_path")
        .or_else(|| payload.get("transcriptPath"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// Reads the current Git branch directly from `.git/HEAD` (zero subprocess spawns).
pub(crate) fn read_git_branch(start_dir: &Path) -> Option<String> {
    let mut cur = start_dir;
    loop {
        let dot_git = cur.join(".git");
        let head_path = if dot_git.is_dir() {
            Some(dot_git.join("HEAD"))
        } else if dot_git.is_file() {
            fs::read_to_string(&dot_git).ok().and_then(|content| {
                let raw = content
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("gitdir:"))?
                    .trim();
                let gd = PathBuf::from(raw);
                let resolved = if gd.is_absolute() { gd } else { cur.join(gd) };
                Some(resolved.join("HEAD"))
            })
        } else {
            None
        };

        if let Some(hp) = head_path {
            let head = fs::read_to_string(hp).ok()?;
            let line = head.trim();
            if let Some(branch) = line.strip_prefix("ref: refs/heads/") {
                let b = branch.trim();
                return (!b.is_empty()).then(|| b.to_owned());
            }
            if line.len() >= 7 {
                return Some(line[..7].to_owned());
            }
            return None;
        }

        match cur.parent() {
            Some(parent) if parent != cur => cur = parent,
            _ => return None,
        }
    }
}

pub(crate) fn push_unique_bounded(list: &mut Vec<String>, item: String, max_len: usize) {
    let trimmed = item.trim();
    if trimmed.is_empty() {
        return;
    }
    let key = fold_ascii_lower(trimmed);
    if list
        .iter()
        .any(|existing| fold_ascii_lower(existing) == key)
    {
        return;
    }
    list.push(trimmed.to_owned());
    if list.len() > max_len {
        let start = list.len() - max_len;
        *list = list.split_off(start);
    }
}

struct ExtractedPostToolUse {
    tool_name: String,
    raw_input: Option<Value>,
    input_summary: Option<String>,
    output_summary: Option<String>,
    is_error: bool,
}

fn extract_post_tool_use(payload: &Value) -> Option<ExtractedPostToolUse> {
    // 1. Claude Code shape (`tool_name`, `tool_input`, `tool_response` / `tool_output`).
    // 2. Antigravity shape (`toolCall.{name, args}`, `error`, optional `toolResult` / `result`).
    let tool_name = payload
        .get("tool_name")
        .or_else(|| payload.pointer("/toolCall/name"))
        .or_else(|| payload.get("toolName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();

    let raw_input = payload
        .get("tool_input")
        .or_else(|| payload.pointer("/toolCall/args"))
        .or_else(|| payload.get("input"))
        .cloned();

    let raw_response = payload
        .get("tool_response")
        .or_else(|| payload.get("tool_output"))
        .or_else(|| payload.get("toolResult"))
        .or_else(|| payload.get("result"));

    let top_error = payload
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let response_is_error = raw_response
        .and_then(|v| {
            v.get("is_error")
                .or_else(|| v.get("isError"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(false);
    let is_error = top_error.is_some() || response_is_error;

    let input_summary = raw_input
        .as_ref()
        .and_then(summarize_tool_input)
        .map(|s| redact_sensitive(&s))
        .and_then(|s| clean_snippet(&s, MAX_TOOL_INPUT_CHARS));

    let output_summary = if let Some(err) = top_error {
        let redacted = redact_sensitive(err);
        clean_snippet(&format!("error: {redacted}"), MAX_TOOL_OUTPUT_CHARS)
    } else {
        raw_response
            .and_then(summarize_tool_output)
            .map(|s| redact_sensitive(&s))
            .and_then(|s| clean_snippet(&s, MAX_TOOL_OUTPUT_CHARS))
    };

    Some(ExtractedPostToolUse {
        tool_name,
        raw_input,
        input_summary,
        output_summary,
        is_error,
    })
}

fn summarize_tool_input(input: &Value) -> Option<String> {
    if let Some(s) = input.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_owned());
    }
    let obj = input.as_object()?;
    for key in [
        "command",
        "CommandLine",
        "file_path",
        "Path",
        "TargetFile",
        "path",
        "notebook_path",
        "pattern",
        "query",
        "url",
    ] {
        if let Some(val) = obj
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(format!("{key}={val}"));
        }
    }
    let rendered = serde_json::to_string(input).ok()?;
    let trimmed = rendered.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn summarize_tool_output(output: &Value) -> Option<String> {
    if let Some(s) = output.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_owned());
    }
    if let Some(obj) = output.as_object() {
        for key in ["stderr", "error", "stdout", "output", "text", "message"] {
            if let Some(val) = obj
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(val.to_owned());
            }
        }
        if let Some(arr) = obj.get("content").and_then(Value::as_array) {
            for block in arr {
                if let Some(text) = block
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(text.to_owned());
                }
            }
        }
    }
    let rendered = serde_json::to_string(output).ok()?;
    let trimmed = rendered.trim();
    if trimmed.is_empty() || trimmed == "{}" || trimmed == "null" {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn is_memory_self_tool(tool_name: &str, raw_input: Option<&Value>) -> bool {
    let lower = tool_name.to_ascii_lowercase();
    if lower.starts_with("mcp__agent-memory__")
        || lower.starts_with("agent-memory_")
        || matches!(
            lower.as_str(),
            "memory_brief"
                | "memory_search"
                | "memory_read"
                | "memory_write"
                | "memory_handoff"
                | "memory_feedback"
        )
    {
        return true;
    }
    if lower == "call_mcp_tool" {
        if let Some(server) = raw_input
            .and_then(|v| v.get("ServerName").or_else(|| v.get("server_name")))
            .and_then(Value::as_str)
        {
            return server.eq_ignore_ascii_case("agent-memory");
        }
    }
    false
}

fn is_any_edit_tool_name(name: &str) -> bool {
    is_edit_tool_name(name)
        || matches!(
            name,
            "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "edit" | "write"
        )
}
