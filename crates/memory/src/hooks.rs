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
//! - `capture`: passively reads the tail of the session transcript (read-only)
//!   plus git branch from `.git/HEAD`, atomically updates the session's
//!   checkpoint file, prunes checkpoints beyond [`MAX_PROJECT_CHECKPOINTS`], and
//!   always outputs `{}` (strictly fail-open, zero extra LLM turns).

use crate::MemoryStore;
use crate::brief::{DEFAULT_BRIEF_MAX_CHARS, build_brief_excluding_session};
use crate::install::InstallAgent;
use crate::model::truncate_chars;
use crate::project::resolve_project_id;
use crate::telemetry::{UsageEventInput, UsageSource};
use crate::vault::{atomic_write, current_utc_rfc3339};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Maximum number of per-session checkpoint files retained per project.
pub const MAX_PROJECT_CHECKPOINTS: usize = 8;

/// Maximum number of recent session checkpoints rendered into a session briefing.
pub const BRIEF_MAX_CHECKPOINTS: usize = 3;

/// Maximum tail bytes read from a transcript file during passive capture.
const MAX_TRANSCRIPT_TAIL_BYTES: u64 = 512 * 1024;

/// Maximum number of touched files recorded per checkpoint.
const MAX_TOUCHED_FILES: usize = 10;

/// Passive continuity snapshot for a single agent session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCheckpoint {
    pub session_id: String,
    pub agent: String,
    pub event: String,
    pub branch: Option<String>,
    pub updated_at: String,
    pub last_user_prompt: Option<String>,
    pub last_assistant_summary: Option<String>,
    pub touched_files: Vec<String>,
}

/// Sanitizes an arbitrary session/conversation identifier into a safe filename
/// stem (`[a-z0-9_-]`, max 64 chars, never empty, never path-traversal).
pub fn sanitize_session_key(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(64));
    let mut prev_dash = true;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 64 {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "session".to_owned()
    } else {
        out
    }
}

/// Serializes a [`SessionCheckpoint`] into clean YAML-frontmatter Markdown.
pub fn render_checkpoint_markdown(cp: &SessionCheckpoint) -> String {
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("session_id: {}\n", yaml_quote(&cp.session_id)));
    out.push_str(&format!("agent: {}\n", yaml_quote(&cp.agent)));
    out.push_str(&format!("event: {}\n", yaml_quote(&cp.event)));
    if let Some(branch) = cp.branch.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!("branch: {}\n", yaml_quote(branch)));
    }
    out.push_str(&format!("updated_at: {}\n", yaml_quote(&cp.updated_at)));
    out.push_str("---\n\n");

    if let Some(prompt) = cp
        .last_user_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str("## Last Goal\n\n");
        out.push_str(prompt);
        out.push_str("\n\n");
    }

    if let Some(summary) = cp
        .last_assistant_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str("## Last Output\n\n");
        out.push_str(summary);
        out.push_str("\n\n");
    }

    if !cp.touched_files.is_empty() {
        out.push_str("## Touched Files\n\n");
        for f in &cp.touched_files {
            out.push_str(&format!("- {f}\n"));
        }
    }

    out
}

/// Parses a [`SessionCheckpoint`] from Markdown produced by [`render_checkpoint_markdown`].
pub fn parse_checkpoint_markdown(raw: &str, fallback_session_id: &str) -> SessionCheckpoint {
    let normalized = raw.replace("\r\n", "\n");
    let (fm, body) = split_frontmatter(&normalized);

    let mut session_id = fallback_session_id.to_owned();
    let mut agent = "unknown".to_owned();
    let mut event = "stop".to_owned();
    let mut branch: Option<String> = None;
    let mut updated_at = String::new();

    if let Some(header) = fm {
        for line in header.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let val = yaml_unquote(v.trim());
            match k.trim() {
                "session_id" if !val.is_empty() => session_id = val,
                "agent" if !val.is_empty() => agent = val,
                "event" if !val.is_empty() => event = val,
                "branch" if !val.is_empty() => branch = Some(val),
                "updated_at" if !val.is_empty() => updated_at = val,
                _ => {}
            }
        }
    }

    let mut last_user_prompt: Option<String> = None;
    let mut last_assistant_summary: Option<String> = None;
    let mut touched_files = Vec::new();
    let mut section = "";
    let mut buf = String::new();

    let flush =
        |sec: &str, buf: &mut String, goal: &mut Option<String>, summary: &mut Option<String>| {
            let text = buf.trim().to_owned();
            buf.clear();
            if text.is_empty() {
                return;
            }
            match sec {
                "goal" => *goal = Some(text),
                "output" => *summary = Some(text),
                _ => {}
            }
        };

    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed == "## Last Goal" {
            flush(
                section,
                &mut buf,
                &mut last_user_prompt,
                &mut last_assistant_summary,
            );
            section = "goal";
            continue;
        }
        if trimmed == "## Last Output" {
            flush(
                section,
                &mut buf,
                &mut last_user_prompt,
                &mut last_assistant_summary,
            );
            section = "output";
            continue;
        }
        if trimmed == "## Touched Files" {
            flush(
                section,
                &mut buf,
                &mut last_user_prompt,
                &mut last_assistant_summary,
            );
            section = "files";
            continue;
        }

        if section == "files" {
            if let Some(item) = trimmed
                .strip_prefix("- ")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                touched_files.push(item.to_owned());
            }
        } else if !section.is_empty() {
            if !buf.is_empty() {
                buf.push('\n');
            }
            buf.push_str(line);
        }
    }
    flush(
        section,
        &mut buf,
        &mut last_user_prompt,
        &mut last_assistant_summary,
    );

    SessionCheckpoint {
        session_id,
        agent,
        event,
        branch,
        updated_at,
        last_user_prompt,
        last_assistant_summary,
        touched_files,
    }
}

/// Atomically writes a per-session checkpoint under
/// `<vault_root>/projects/<project_id>/_checkpoints/<sanitized_session_id>.md`
/// and prunes checkpoints older than the newest [`MAX_PROJECT_CHECKPOINTS`].
pub fn write_checkpoint(
    vault_root: &Path,
    project_id: &str,
    checkpoint: &SessionCheckpoint,
) -> Result<PathBuf, String> {
    if project_id.is_empty()
        || project_id.contains('/')
        || project_id.contains('\\')
        || project_id.contains("..")
    {
        return Err(format!("invalid project_id '{project_id}'"));
    }
    let dir = checkpoints_dir(vault_root, project_id);
    let key = sanitize_session_key(&checkpoint.session_id);
    let path = dir.join(format!("{key}.md"));
    let rendered = render_checkpoint_markdown(checkpoint);
    atomic_write(&path, rendered.as_bytes())
        .map_err(|e| format!("failed to write checkpoint '{}': {e}", path.display()))?;
    prune_checkpoints(&dir, MAX_PROJECT_CHECKPOINTS);
    Ok(path)
}

/// Lists up to `limit` most recent checkpoints for `project_id` (strictly read-only).
///
/// When `exclude_session_id` is provided, omits that session's own checkpoint so
/// a running session only sees checkpoints from other/prior sessions.
pub fn list_checkpoints(
    vault_root: &Path,
    project_id: &str,
    exclude_session_id: Option<&str>,
    limit: usize,
) -> Vec<SessionCheckpoint> {
    if limit == 0 || project_id.is_empty() || project_id.contains("..") {
        return Vec::new();
    }
    let dir = checkpoints_dir(vault_root, project_id);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let excluded_key = exclude_session_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(sanitize_session_key);

    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || !name.ends_with(".md") || !path.is_file() {
            continue;
        }
        let stem = name.trim_end_matches(".md");
        if excluded_key.as_deref() == Some(stem) {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let cp = parse_checkpoint_markdown(&raw, stem);
        if excluded_key
            .as_deref()
            .is_some_and(|ex| sanitize_session_key(&cp.session_id) == ex)
        {
            continue;
        }
        items.push(cp);
    }

    items.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    items.truncate(limit);
    items
}

fn checkpoints_dir(vault_root: &Path, project_id: &str) -> PathBuf {
    vault_root
        .join("projects")
        .join(project_id)
        .join("_checkpoints")
}

fn prune_checkpoints(dir: &Path, max_keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || !name.ends_with(".md") || !path.is_file() {
            continue;
        }
        let updated = fs::read_to_string(&path)
            .ok()
            .map(|raw| parse_checkpoint_markdown(&raw, name).updated_at)
            .unwrap_or_default();
        files.push((updated, path));
    }
    if files.len() <= max_keep {
        return;
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, old_path) in files.into_iter().skip(max_keep) {
        // Ignore NotFound when parallel sessions prune concurrently.
        let _ = fs::remove_file(old_path);
    }
}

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

/// Handles a passive `Stop`, `PreCompact`, or `SessionEnd` hook invocation.
///
/// Extracts the last user goal, last assistant summary, and edited files from
/// the session's transcript (read-only) plus current git branch, writes an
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
    let session_id = extract_session_id(&payload).unwrap_or_else(|| {
        transcript_path
            .as_deref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}-{}", agent.as_str(), std::process::id()))
    });

    let mut extracted = transcript_path
        .as_deref()
        .map(|p| extract_turn_context_from_transcript(p, &project_dir))
        .unwrap_or_default();

    // Fall back to direct hook payload fields if transcript tail lacked them.
    if extracted.last_user_prompt.is_none() {
        extracted.last_user_prompt = payload
            .get("lastUserInput")
            .or_else(|| payload.get("prompt"))
            .and_then(Value::as_str)
            .and_then(clean_snippet_280);
    }
    if extracted.last_assistant_summary.is_none() {
        extracted.last_assistant_summary = payload
            .get("last_assistant_message")
            .or_else(|| payload.get("lastAssistantMessage"))
            .and_then(Value::as_str)
            .and_then(clean_snippet_400);
    }

    if extracted.last_user_prompt.is_none()
        && extracted.last_assistant_summary.is_none()
        && extracted.touched_files.is_empty()
    {
        return "{}\n".to_owned();
    }

    let normalized_event = match event.trim().to_ascii_lowercase().as_str() {
        "pre-compact" | "pre_compact" | "precompact" => "pre_compact",
        "session-end" | "session_end" | "sessionend" => "session_end",
        _ => "stop",
    };

    let checkpoint = SessionCheckpoint {
        session_id,
        agent: agent.as_str().to_owned(),
        event: normalized_event.to_owned(),
        branch: read_git_branch(&project_dir),
        updated_at: current_utc_rfc3339(),
        last_user_prompt: extracted.last_user_prompt,
        last_assistant_summary: extracted.last_assistant_summary,
        touched_files: extracted.touched_files,
    };

    let _ = write_checkpoint(vault_dir, &project_id, &checkpoint);
    "{}\n".to_owned()
}

#[derive(Debug, Default)]
struct ExtractedTurnContext {
    last_user_prompt: Option<String>,
    last_assistant_summary: Option<String>,
    touched_files: Vec<String>,
}

/// Read-only parser over the tail of a Claude Code or Antigravity JSONL transcript.
fn extract_turn_context_from_transcript(path: &Path, project_dir: &Path) -> ExtractedTurnContext {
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

        // 1. Claude Code JSONL shape (`type: "user" | "assistant"`).
        if let Some(ty) = v.get("type").and_then(Value::as_str) {
            match ty {
                "user" => {
                    if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    if let Some(text) = extract_claude_message_text(&v) {
                        if let Some(clean) = clean_snippet_280(&text) {
                            ctx.last_user_prompt = Some(clean);
                        }
                    }
                }
                "assistant" => {
                    if let Some(text) = extract_claude_message_text(&v) {
                        if let Some(clean) = clean_snippet_400(&text) {
                            ctx.last_assistant_summary = Some(clean);
                        }
                    }
                    extract_claude_touched_files(
                        &v,
                        project_dir,
                        &mut seen_files,
                        &mut ctx.touched_files,
                    );
                }
                // 2. Antigravity JSONL shape (`USER_INPUT`, `PLANNER_RESPONSE`, edit tools).
                "USER_INPUT" => {
                    let raw = v
                        .get("content")
                        .and_then(Value::as_str)
                        .or_else(|| v.get("userResponse").and_then(Value::as_str));
                    if let Some(text) = raw.and_then(extract_user_request_tag_or_plain) {
                        if let Some(clean) = clean_snippet_280(&text) {
                            ctx.last_user_prompt = Some(clean);
                        }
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
                        ctx.last_assistant_summary = Some(clean);
                    }
                    extract_agy_touched_files(
                        &v,
                        project_dir,
                        &mut seen_files,
                        &mut ctx.touched_files,
                    );
                }
                // 3. Codex CLI JSONL shape (`event_msg`, `response_item`).
                "event_msg" => {
                    if let Some(pl) = v.get("payload").and_then(Value::as_object) {
                        match pl.get("type").and_then(Value::as_str) {
                            Some("user_message") => {
                                if let Some(clean) = pl
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .and_then(clean_snippet_280)
                                {
                                    ctx.last_user_prompt = Some(clean);
                                }
                            }
                            Some("task_complete") => {
                                if let Some(clean) = pl
                                    .get("last_agent_message")
                                    .and_then(Value::as_str)
                                    .and_then(clean_snippet_400)
                                {
                                    ctx.last_assistant_summary = Some(clean);
                                }
                            }
                            Some("item_completed") => {
                                if let Some(item) = pl.get("item").and_then(Value::as_object) {
                                    let itype = item.get("type").and_then(Value::as_str);
                                    let text =
                                        item.get("content").and_then(Value::as_array).map(|arr| {
                                            arr.iter()
                                                .filter_map(|c| {
                                                    c.get("text").and_then(Value::as_str)
                                                })
                                                .collect::<Vec<_>>()
                                                .join(" ")
                                        });
                                    if itype == Some("UserMessage") {
                                        if let Some(clean) =
                                            text.as_deref().and_then(clean_snippet_280)
                                        {
                                            ctx.last_user_prompt = Some(clean);
                                        }
                                    } else if itype == Some("AgentMessage") {
                                        if let Some(clean) =
                                            text.as_deref().and_then(clean_snippet_400)
                                        {
                                            ctx.last_assistant_summary = Some(clean);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "response_item" => {
                    if let Some(pl) = v.get("payload").and_then(Value::as_object) {
                        match pl.get("type").and_then(Value::as_str) {
                            Some("custom_tool_call") => {
                                if pl.get("name").and_then(Value::as_str) == Some("apply_patch") {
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
                                                    &mut seen_files,
                                                    &mut ctx.touched_files,
                                                );
                                            }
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
                                                &mut seen_files,
                                                &mut ctx.touched_files,
                                            );
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {
                    // Generic Antigravity tool step (`edit_file`, `write_file`, etc.).
                    extract_agy_touched_files(
                        &v,
                        project_dir,
                        &mut seen_files,
                        &mut ctx.touched_files,
                    );
                }
            }
        }
    }

    // Keep the most recently touched files up to MAX_TOUCHED_FILES.
    if ctx.touched_files.len() > MAX_TOUCHED_FILES {
        let start = ctx.touched_files.len() - MAX_TOUCHED_FILES;
        ctx.touched_files = ctx.touched_files.split_off(start);
    }

    ctx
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

fn is_edit_tool_name(name: &str) -> bool {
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

fn extract_path_from_args_value(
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

fn extract_user_request_tag_or_plain(raw: &str) -> Option<String> {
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

fn clean_snippet_280(raw: &str) -> Option<String> {
    clean_snippet(raw, 280)
}

fn clean_snippet_400(raw: &str) -> Option<String> {
    clean_snippet(raw, 400)
}

fn clean_snippet(raw: &str, max_chars: usize) -> Option<String> {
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

fn extract_project_dir(payload: &Value, fallback: &Path) -> PathBuf {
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

fn extract_session_id(payload: &Value) -> Option<String> {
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
fn read_git_branch(start_dir: &Path) -> Option<String> {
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

fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let Some(rest) = text.strip_prefix("---\n") else {
        return (None, text);
    };
    if let Some(end) = rest.find("\n---\n") {
        let fm = &rest[..end];
        let body = &rest[end + 5..];
        return (Some(fm), body);
    }
    if let Some(end) = rest.find("\n---") {
        let fm = &rest[..end];
        let body = &rest[end + 4..];
        return (Some(fm), body);
    }
    (None, text)
}

fn yaml_quote(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn yaml_unquote(s: &str) -> String {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s[1..s.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        s[1..s.len() - 1].to_owned()
    } else {
        s.to_owned()
    }
}
