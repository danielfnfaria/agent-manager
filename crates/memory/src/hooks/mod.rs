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
    BRIEF_MAX_CHECKPOINTS, CheckpointDiskFile, DEFAULT_CHECKPOINT_MAX_AGE_DAYS,
    MAX_DETECTED_PREFERENCES, MAX_PROJECT_CHECKPOINTS, MAX_SESSION_TURNS, MAX_TOOL_EVENTS,
    MAX_TURN_ASSISTANT_CHARS, MAX_TURN_FILES, MAX_TURN_PROMPT_CHARS, MAX_TURN_TOOLS,
    SessionCheckpoint, SessionTurn, ToolActivityEntry, find_session_checkpoint_any_project,
    list_checkpoints, parse_checkpoint_markdown, prune_checkpoints_older_than,
    read_session_checkpoint, render_checkpoint_markdown, sanitize_session_key,
    scan_checkpoint_files, write_checkpoint,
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
use checkpoint::{MAX_TOUCHED_FILES, format_tool_activity_compact, status_from_event};
use prompt::fold_ascii_lower;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
pub(crate) use transcript::{ExtractedTurnContext, extract_turn_context_from_transcript};
use transcript::{extract_path_from_args_value, is_edit_tool_name};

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
            new_empty_checkpoint(
                session_id.clone(),
                agent,
                "tool_use",
                &project_id,
                &project_dir,
                &now,
            )
        });

    cp.updated_at = now.clone();
    cp.event = "tool_use".to_owned();
    cp.status = "active".to_owned();
    cp.project_id = Some(project_id.clone());
    cp.cwd = Some(project_dir.to_string_lossy().into_owned());
    if cp.started_at.is_empty() {
        cp.started_at = now.clone();
    }
    if cp.branch.is_none() {
        cp.branch = read_git_branch(&project_dir);
    }
    if cp.transcript_path.is_none() {
        cp.transcript_path = transcript_path
            .as_deref()
            .map(|p| p.to_string_lossy().into_owned());
    }

    merge_prompt_from_payload(&payload, &mut cp, &now);
    let newly_edited = merge_edited_file_from_tool(&extracted, &project_dir, &mut cp);

    let entry = ToolActivityEntry {
        ts: now.clone(),
        tool: truncate_chars(&extracted.tool_name, 48),
        input: extracted.input_summary,
        output: extracted.output_summary,
        is_error: extracted.is_error,
    };
    let compact_tool = format_tool_activity_compact(&entry);
    cp.recent_tools.push(entry);
    if cp.recent_tools.len() > MAX_TOOL_EVENTS {
        let start = cp.recent_tools.len() - MAX_TOOL_EVENTS;
        cp.recent_tools = cp.recent_tools.split_off(start);
    }

    attach_tool_to_active_turn(&mut cp, &now, compact_tool, &newly_edited);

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

    let (direct_turn_prompt, direct_turn_assistant) =
        apply_direct_capture_fallbacks(&payload, &mut extracted);

    if let Some(checkpoint) = build_merged_capture_checkpoint(
        existing.as_ref(),
        extracted,
        direct_turn_prompt,
        direct_turn_assistant,
        session_id,
        agent,
        event,
        &project_id,
        &project_dir,
        transcript_path.as_deref(),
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
    project_id: &str,
    project_dir: &Path,
    updated_at: &str,
) -> SessionCheckpoint {
    SessionCheckpoint {
        session_id,
        agent: agent.as_str().to_owned(),
        event: event.to_owned(),
        project_id: Some(project_id.to_owned()),
        cwd: Some(project_dir.to_string_lossy().into_owned()),
        branch: read_git_branch(project_dir),
        status: status_from_event(event).to_owned(),
        started_at: updated_at.to_owned(),
        updated_at: updated_at.to_owned(),
        transcript_path: None,
        last_user_prompt: None,
        last_assistant_summary: None,
        touched_files: Vec::new(),
        detected_preferences: Vec::new(),
        recent_tools: Vec::new(),
        turns: Vec::new(),
    }
}

fn merge_prompt_from_payload(payload: &Value, cp: &mut SessionCheckpoint, now: &str) {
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
        if cp.turns.is_empty() {
            if let Some(full) = clean_turn_text(&prompt, MAX_TURN_PROMPT_CHARS) {
                cp.turns.push(SessionTurn {
                    ts: now.to_owned(),
                    status: "open".to_owned(),
                    user_prompt: Some(redact_sensitive(&full)),
                    assistant_summary: None,
                    touched_files: Vec::new(),
                    tools: Vec::new(),
                });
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
) -> Vec<String> {
    if !is_any_edit_tool_name(&extracted.tool_name) {
        return Vec::new();
    }
    let Some(raw_input) = extracted.raw_input.as_ref() else {
        return Vec::new();
    };
    let mut newly_added = Vec::new();
    let mut local_seen = HashSet::new();
    extract_path_from_args_value(raw_input, project_dir, &mut local_seen, &mut newly_added);

    let mut seen: HashSet<String> = cp.touched_files.iter().cloned().collect();
    for path in &newly_added {
        if seen.insert(path.clone()) {
            cp.touched_files.push(path.clone());
        }
    }
    if cp.touched_files.len() > MAX_TOUCHED_FILES {
        let start = cp.touched_files.len() - MAX_TOUCHED_FILES;
        cp.touched_files = cp.touched_files.split_off(start);
    }
    newly_added
}

fn attach_tool_to_active_turn(
    cp: &mut SessionCheckpoint,
    now: &str,
    compact_tool: String,
    edited_files: &[String],
) {
    let needs_new = cp
        .turns
        .last()
        .is_none_or(|t| t.effective_status() == "completed");
    if needs_new {
        cp.turns.push(SessionTurn {
            ts: now.to_owned(),
            status: "open".to_owned(),
            user_prompt: None,
            assistant_summary: None,
            touched_files: Vec::new(),
            tools: Vec::new(),
        });
        if cp.turns.len() > MAX_SESSION_TURNS {
            let start = cp.turns.len() - MAX_SESSION_TURNS;
            cp.turns = cp.turns.split_off(start);
        }
    }
    if let Some(turn) = cp.turns.last_mut() {
        let redacted_tool = redact_sensitive(&compact_tool);
        if let Some(bounded) = clean_snippet(&redacted_tool, 140) {
            if turn.tools.last().map(String::as_str) != Some(bounded.as_str()) {
                turn.tools.push(bounded);
                if turn.tools.len() > MAX_TURN_TOOLS {
                    let start = turn.tools.len() - MAX_TURN_TOOLS;
                    turn.tools = turn.tools.split_off(start);
                }
            }
        }
        for file in edited_files {
            if !turn.touched_files.iter().any(|existing| existing == file) {
                turn.touched_files.push(file.clone());
                if turn.touched_files.len() > MAX_TURN_FILES {
                    let start = turn.touched_files.len() - MAX_TURN_FILES;
                    turn.touched_files = turn.touched_files.split_off(start);
                }
            }
        }
    }
}

fn apply_direct_capture_fallbacks(
    payload: &Value,
    extracted: &mut ExtractedTurnContext,
) -> (Option<String>, Option<String>) {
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
    let direct_assistant_raw = payload
        .get("last_assistant_message")
        .or_else(|| payload.get("lastAssistantMessage"))
        .and_then(Value::as_str);
    if extracted.last_assistant_summary.is_none() {
        extracted.last_assistant_summary = direct_assistant_raw
            .and_then(clean_snippet_400)
            .map(|s| redact_sensitive(&s));
    }
    let full_prompt = direct_prompt
        .as_deref()
        .and_then(|p| clean_turn_text(p, MAX_TURN_PROMPT_CHARS))
        .map(|s| redact_sensitive(&s));
    let full_assistant = direct_assistant_raw
        .and_then(|a| clean_turn_text(a, MAX_TURN_ASSISTANT_CHARS))
        .map(|s| redact_sensitive(&s));
    (full_prompt, full_assistant)
}

#[allow(clippy::too_many_arguments)]
fn build_merged_capture_checkpoint(
    existing: Option<&SessionCheckpoint>,
    extracted: ExtractedTurnContext,
    direct_turn_prompt: Option<String>,
    direct_turn_assistant: Option<String>,
    session_id: String,
    agent: InstallAgent,
    event: &str,
    project_id: &str,
    project_dir: &Path,
    transcript_path: Option<&Path>,
) -> Option<SessionCheckpoint> {
    let now = current_utc_rfc3339();
    let mut touched_files = existing
        .map(|c| c.touched_files.clone())
        .unwrap_or_default();
    let mut seen_files: HashSet<String> = touched_files.iter().cloned().collect();
    for file in &extracted.touched_files {
        if seen_files.insert(file.clone()) {
            touched_files.push(file.clone());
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
    let existing_turns = existing.map(|c| c.effective_turns()).unwrap_or_default();

    let turns = merge_capture_turns(
        existing_turns,
        extracted.turns,
        direct_turn_prompt.as_deref(),
        direct_turn_assistant.as_deref(),
        &extracted.touched_files,
        &now,
    );

    let last_user_prompt = extracted
        .last_user_prompt
        .or_else(|| {
            turns
                .iter()
                .rev()
                .find_map(|t| t.user_prompt.as_deref())
                .and_then(clean_snippet_280)
                .map(|s| redact_sensitive(&s))
        })
        .or_else(|| existing.and_then(|c| c.last_user_prompt.clone()));
    let last_assistant_summary = extracted
        .last_assistant_summary
        .or_else(|| {
            turns
                .iter()
                .rev()
                .find_map(|t| t.assistant_summary.as_deref())
                .and_then(clean_snippet_400)
                .map(|s| redact_sensitive(&s))
        })
        .or_else(|| existing.and_then(|c| c.last_assistant_summary.clone()));

    if last_user_prompt.is_none()
        && last_assistant_summary.is_none()
        && touched_files.is_empty()
        && detected_preferences.is_empty()
        && recent_tools.is_empty()
        && turns.is_empty()
    {
        return None;
    }

    let normalized_event = match event.trim().to_ascii_lowercase().as_str() {
        "pre-compact" | "pre_compact" | "precompact" => "pre_compact",
        "session-end" | "session_end" | "sessionend" => "session_end",
        _ => "stop",
    };
    let status = status_from_event(normalized_event).to_owned();
    let started_at = existing
        .map(|c| c.effective_started_at().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| now.clone());
    let resolved_transcript = transcript_path
        .map(|p| p.to_string_lossy().into_owned())
        .or_else(|| existing.and_then(|c| c.transcript_path.clone()));

    Some(SessionCheckpoint {
        session_id,
        agent: agent.as_str().to_owned(),
        event: normalized_event.to_owned(),
        project_id: Some(project_id.to_owned()),
        cwd: Some(project_dir.to_string_lossy().into_owned()),
        branch: read_git_branch(project_dir).or_else(|| existing.and_then(|c| c.branch.clone())),
        status,
        started_at,
        updated_at: now,
        transcript_path: resolved_transcript,
        last_user_prompt,
        last_assistant_summary,
        touched_files,
        detected_preferences,
        recent_tools,
        turns,
    })
}

fn merge_capture_turns(
    mut existing_turns: Vec<SessionTurn>,
    mut extracted_turns: Vec<SessionTurn>,
    direct_prompt: Option<&str>,
    direct_assistant: Option<&str>,
    extracted_files: &[String],
    now: &str,
) -> Vec<SessionTurn> {
    if !extracted_turns.is_empty() {
        // Carry over per-turn PostToolUse tools/files/timestamps from matching existing turns,
        // and prepend any older existing turns that scrolled off the transcript tail.
        let mut matched_existing = vec![false; existing_turns.len()];
        for ext in &mut extracted_turns {
            if let Some(ext_prompt) = ext.user_prompt.as_deref() {
                if let Some((idx, ex)) = existing_turns.iter().enumerate().rev().find(|(i, ex)| {
                    !matched_existing[*i]
                        && ex
                            .user_prompt
                            .as_deref()
                            .is_some_and(|ep| prompts_match(ep, ext_prompt))
                }) {
                    matched_existing[idx] = true;
                    if ext.ts.is_empty() && !ex.ts.is_empty() {
                        ext.ts = ex.ts.clone();
                    }
                    for f in &ex.touched_files {
                        if !ext.touched_files.contains(f)
                            && ext.touched_files.len() < MAX_TURN_FILES
                        {
                            ext.touched_files.push(f.clone());
                        }
                    }
                    for tool in &ex.tools {
                        if !ext.tools.contains(tool) && ext.tools.len() < MAX_TURN_TOOLS {
                            ext.tools.push(tool.clone());
                        }
                    }
                }
            }
            if ext.ts.is_empty() {
                ext.ts = now.to_owned();
            }
        }

        // Preserve any earlier existing turns that occurred before the first matched transcript turn.
        let first_matched = matched_existing.iter().position(|&m| m);
        let prefix: Vec<SessionTurn> = match first_matched {
            Some(pos) => existing_turns.drain(..pos).collect(),
            None => Vec::new(),
        };
        let mut combined = prefix;
        combined.extend(extracted_turns);
        if combined.len() > MAX_SESSION_TURNS {
            let start = combined.len() - MAX_SESSION_TURNS;
            combined = combined.split_off(start);
        }
        return combined;
    }

    // No transcript turns available; update or append using direct payload fallbacks.
    if direct_prompt.is_some() || direct_assistant.is_some() || !extracted_files.is_empty() {
        let can_update_last = existing_turns.last().is_some_and(|last| {
            let prompt_compatible = match (last.user_prompt.as_deref(), direct_prompt) {
                (Some(lp), Some(dp)) => prompts_match(lp, dp),
                (None, _) | (_, None) => true,
            };
            prompt_compatible
                && (last.effective_status() == "open"
                    || (direct_prompt.is_some() && direct_assistant.is_some()))
        });

        if can_update_last {
            if let Some(last) = existing_turns.last_mut() {
                if last.ts.is_empty() {
                    last.ts = now.to_owned();
                }
                if last.user_prompt.is_none() {
                    last.user_prompt = direct_prompt.map(str::to_owned);
                }
                if let Some(asst) = direct_assistant {
                    last.assistant_summary = Some(asst.to_owned());
                    last.status = "completed".to_owned();
                }
                for f in extracted_files {
                    if !last.touched_files.contains(f) && last.touched_files.len() < MAX_TURN_FILES
                    {
                        last.touched_files.push(f.clone());
                    }
                }
            }
        } else {
            existing_turns.push(SessionTurn {
                ts: now.to_owned(),
                status: if direct_assistant.is_some() {
                    "completed".to_owned()
                } else {
                    "open".to_owned()
                },
                user_prompt: direct_prompt.map(str::to_owned),
                assistant_summary: direct_assistant.map(str::to_owned),
                touched_files: extracted_files
                    .iter()
                    .take(MAX_TURN_FILES)
                    .cloned()
                    .collect(),
                tools: Vec::new(),
            });
        }
    }

    if existing_turns.len() > MAX_SESSION_TURNS {
        let start = existing_turns.len() - MAX_SESSION_TURNS;
        existing_turns = existing_turns.split_off(start);
    }
    existing_turns
}

pub(crate) fn prompts_match(a: &str, b: &str) -> bool {
    let a_norm: String = a.split_whitespace().collect::<Vec<_>>().join(" ");
    let b_norm: String = b.split_whitespace().collect::<Vec<_>>().join(" ");
    if a_norm.is_empty() || b_norm.is_empty() {
        return false;
    }
    if a_norm == b_norm {
        return true;
    }
    // Match when one is a truncated prefix of the other (e.g. legacy 280-char snippet vs full prompt).
    let a_prefix: String = a_norm.chars().take(160).collect();
    let b_prefix: String = b_norm.chars().take(160).collect();
    a_prefix == b_prefix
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

pub(crate) fn clean_turn_text(raw: &str, max_chars: usize) -> Option<String> {
    let normalized = raw.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("<SYSTEM_MESSAGE>")
        || trimmed.starts_with("<RULE[")
        || trimmed.starts_with("[Request interrupted")
    {
        return None;
    }
    if trimmed.chars().count() <= max_chars {
        Some(trimmed.to_owned())
    } else {
        Some(truncate_chars(trimmed, max_chars))
    }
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

pub(crate) fn extract_transcript_path(payload: &Value) -> Option<PathBuf> {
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

pub(crate) fn summarize_tool_input(input: &Value) -> Option<String> {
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

pub(crate) fn is_memory_self_tool(tool_name: &str, raw_input: Option<&Value>) -> bool {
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
                | "memory_sessions"
                | "memory_session_read"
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
