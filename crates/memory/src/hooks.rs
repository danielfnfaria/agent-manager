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
//!   gated on `invocationNum == 0` (Antigravity CLI); detects durable PT-BR/EN
//!   preferences or rules and runs zero-LLM contextual vault recall, injecting
//!   compact guidance via `additionalContext` / `injectSteps`.
//! - `tool-use`: runs on `PostToolUse` (Claude Code & Antigravity CLI); records
//!   secret-redacted, size-bounded tool inputs/outputs and edited files into the
//!   isolated per-session checkpoint file and always outputs `{}`.
//! - `capture`: passively reads the tail of the session transcript (read-only)
//!   plus git branch from `.git/HEAD`, merges with any existing per-session
//!   checkpoint (preserving tool activity and recording detected durable
//!   preferences as a fallback), prunes checkpoints beyond
//!   [`MAX_PROJECT_CHECKPOINTS`], and always outputs `{}` (strictly fail-open,
//!   zero extra LLM turns).

use crate::MemoryStore;
use crate::brief::{DEFAULT_BRIEF_MAX_CHARS, build_brief_excluding_session};
use crate::install::InstallAgent;
use crate::model::{SearchScope, truncate_chars};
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

/// Default character budget for `prompt` hook contextual injection.
pub const DEFAULT_PROMPT_MAX_CHARS: usize = 1_200;

/// Minimum allowed character budget for `prompt` hook injection.
pub const MIN_PROMPT_MAX_CHARS: usize = 300;

/// Maximum allowed character budget for `prompt` hook injection.
pub const MAX_PROMPT_MAX_CHARS: usize = 4_000;

/// Maximum number of redacted tool executions retained per session checkpoint.
pub const MAX_TOOL_EVENTS: usize = 12;

/// Maximum number of detected durable preferences retained per session checkpoint.
pub const MAX_DETECTED_PREFERENCES: usize = 6;

/// Maximum character length of a recorded tool input snippet.
const MAX_TOOL_INPUT_CHARS: usize = 220;

/// Maximum character length of a recorded tool output/error snippet.
const MAX_TOOL_OUTPUT_CHARS: usize = 260;

/// Maximum tail bytes read from a transcript file during passive capture.
const MAX_TRANSCRIPT_TAIL_BYTES: u64 = 512 * 1024;

/// Maximum number of touched files recorded per checkpoint.
const MAX_TOUCHED_FILES: usize = 10;

/// Maximum contextual vault search hits surfaced on a prompt hook.
const PROMPT_RECALL_LIMIT: usize = 3;

/// Single redacted, size-bounded tool execution recorded by a `PostToolUse` hook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolActivityEntry {
    pub ts: String,
    pub tool: String,
    pub input: Option<String>,
    pub output: Option<String>,
    pub is_error: bool,
}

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
    #[serde(default)]
    pub detected_preferences: Vec<String>,
    #[serde(default)]
    pub recent_tools: Vec<ToolActivityEntry>,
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
        out.push('\n');
    }

    if !cp.detected_preferences.is_empty() {
        out.push_str("## Detected Preferences\n\n");
        for pref in &cp.detected_preferences {
            out.push_str(&format!("- {pref}\n"));
        }
        out.push('\n');
    }

    if !cp.recent_tools.is_empty() {
        out.push_str("## Recent Tool Activity\n\n");
        for entry in &cp.recent_tools {
            out.push_str(&render_tool_activity_line(entry));
            out.push('\n');
        }
    }

    out
}

fn render_tool_activity_line(entry: &ToolActivityEntry) -> String {
    let status = if entry.is_error { "err" } else { "ok" };
    let tool = sanitize_pipe_field(&entry.tool);
    let mut line = format!("- [{}] {tool} | {status}", entry.ts);
    if let Some(inp) = entry
        .input
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        line.push_str(" | in: ");
        line.push_str(&sanitize_pipe_field(inp));
    }
    if let Some(out) = entry
        .output
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        line.push_str(" | out: ");
        line.push_str(&sanitize_pipe_field(out));
    }
    line
}

fn parse_tool_activity_line(item: &str) -> Option<ToolActivityEntry> {
    let rest = item.strip_prefix('[')?;
    let (ts, after_ts) = rest.split_once(']')?;
    let mut parts = after_ts.trim().split(" | ");
    let tool = parts.next()?.trim();
    if tool.is_empty() {
        return None;
    }
    let status = parts.next().map(str::trim).unwrap_or("ok");
    let is_error = status.eq_ignore_ascii_case("err");
    let mut input = None;
    let mut output = None;
    for part in parts {
        if let Some(v) = part.strip_prefix("in: ") {
            let t = v.trim();
            if !t.is_empty() {
                input = Some(t.to_owned());
            }
        } else if let Some(v) = part.strip_prefix("out: ") {
            let t = v.trim();
            if !t.is_empty() {
                output = Some(t.to_owned());
            }
        }
    }
    Some(ToolActivityEntry {
        ts: ts.trim().to_owned(),
        tool: tool.to_owned(),
        input,
        output,
        is_error,
    })
}

fn sanitize_pipe_field(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(" | ", " / ")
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
    let mut detected_preferences = Vec::new();
    let mut recent_tools = Vec::new();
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
        if trimmed == "## Detected Preferences" {
            flush(
                section,
                &mut buf,
                &mut last_user_prompt,
                &mut last_assistant_summary,
            );
            section = "preferences";
            continue;
        }
        if trimmed == "## Recent Tool Activity" {
            flush(
                section,
                &mut buf,
                &mut last_user_prompt,
                &mut last_assistant_summary,
            );
            section = "tools";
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
        } else if section == "preferences" {
            if let Some(item) = trimmed
                .strip_prefix("- ")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                detected_preferences.push(item.to_owned());
            }
        } else if section == "tools" {
            if let Some(item) = trimmed
                .strip_prefix("- ")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(entry) = parse_tool_activity_line(item) {
                    recent_tools.push(entry);
                }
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
        detected_preferences,
        recent_tools,
    }
}

/// Reads an existing per-session checkpoint if present (strictly read-only).
pub fn read_session_checkpoint(
    vault_root: &Path,
    project_id: &str,
    session_id: &str,
) -> Option<SessionCheckpoint> {
    if project_id.is_empty()
        || project_id.contains('/')
        || project_id.contains('\\')
        || project_id.contains("..")
    {
        return None;
    }
    let key = sanitize_session_key(session_id);
    let path = checkpoints_dir(vault_root, project_id).join(format!("{key}.md"));
    let raw = fs::read_to_string(&path).ok()?;
    Some(parse_checkpoint_markdown(&raw, &key))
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
        InstallAgent::Claude => json!({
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

/// Formats the agent-specific `UserPromptSubmit` / `PreInvocation` stdout JSON envelope.
pub fn format_prompt_output(agent: InstallAgent, context_markdown: &str) -> String {
    if context_markdown.trim().is_empty() {
        return "{}\n".to_owned();
    }
    let payload = match agent {
        InstallAgent::Claude => json!({
            "hookSpecificOutput": {
                "hookEventName": "UserPromptSubmit",
                "additionalContext": context_markdown
            }
        }),
        InstallAgent::Antigravity => json!({
            "injectSteps": [
                {
                    "systemMessage": {
                        "systemMessage": context_markdown
                    }
                }
            ]
        }),
        InstallAgent::OpenCode => json!({}),
    };
    serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned()) + "\n"
}

/// Handles a passive `UserPromptSubmit` (Claude Code) or `PreInvocation`
/// (Antigravity CLI, gated on `invocationNum == 0`) hook invocation.
///
/// Runs a fast, zero-LLM PT-BR/EN durable preference/rule detector and
/// contextual FTS5/tag/link vault recall, injecting compact guidance only when
/// relevant. Strictly fail-open: returns `{}` on non-zero `invocationNum`,
/// empty prompts, no signal, or any error.
pub fn run_hook_prompt(
    agent: InstallAgent,
    vault_dir: &Path,
    stdin_json: &str,
    fallback_cwd: &Path,
    max_chars: Option<usize>,
) -> String {
    let payload: Value = serde_json::from_str(stdin_json).unwrap_or(Value::Null);

    // Antigravity `PreInvocation` fires before EVERY model call inside a turn;
    // gate strictly on `invocationNum == 0` so we inject at most once per user turn.
    if agent == InstallAgent::Antigravity {
        if let Some(inv) = payload.get("invocationNum").and_then(Value::as_u64) {
            if inv > 0 {
                return "{}\n".to_owned();
            }
        }
    }

    let Some(prompt) = extract_prompt_text(&payload) else {
        return "{}\n".to_owned();
    };

    let project_dir = extract_project_dir(&payload, fallback_cwd);
    let session_id = extract_session_id(&payload);
    let project_id = resolve_project_id(&project_dir);
    let budget = max_chars
        .unwrap_or(DEFAULT_PROMPT_MAX_CHARS)
        .clamp(MIN_PROMPT_MAX_CHARS, MAX_PROMPT_MAX_CHARS);

    let detected_pref = detect_durable_preference(&prompt);

    // Persist detected durable preference into the session's own checkpoint as a
    // crash-safe fallback so it survives even if the model forgets `memory_write`
    // or the session ends abruptly before `Stop`.
    if let (Some(pref), Some(sid)) = (detected_pref.as_deref(), session_id.as_deref()) {
        let mut cp = read_session_checkpoint(vault_dir, &project_id, sid).unwrap_or_else(|| {
            SessionCheckpoint {
                session_id: sid.to_owned(),
                agent: agent.as_str().to_owned(),
                event: "prompt".to_owned(),
                branch: read_git_branch(&project_dir),
                updated_at: current_utc_rfc3339(),
                last_user_prompt: None,
                last_assistant_summary: None,
                touched_files: Vec::new(),
                detected_preferences: Vec::new(),
                recent_tools: Vec::new(),
            }
        });
        cp.updated_at = current_utc_rfc3339();
        if cp.branch.is_none() {
            cp.branch = read_git_branch(&project_dir);
        }
        if let Some(goal) = clean_snippet_280(&prompt) {
            cp.last_user_prompt = Some(redact_sensitive(&goal));
        }
        push_unique_bounded(
            &mut cp.detected_preferences,
            redact_sensitive(pref),
            MAX_DETECTED_PREFERENCES,
        );
        let _ = write_checkpoint(vault_dir, &project_id, &cp);
    }

    // Zero-LLM contextual vault recall (strictly read-only if vault does not exist).
    let mut recall_hits = Vec::new();
    if vault_dir.exists() {
        if let Some(query) = extract_prompt_search_query(&prompt) {
            if let Ok(store) = MemoryStore::open(vault_dir) {
                if let Ok(hits) =
                    store.search(&project_id, &query, SearchScope::All, PROMPT_RECALL_LIMIT)
                {
                    if !hits.is_empty() {
                        let top_refs: Vec<String> =
                            hits.iter().map(|h| h.page_ref.clone()).collect();
                        let _ = store.record_usage(&UsageEventInput {
                            ts: None,
                            source: UsageSource::Cli,
                            agent: agent.as_str().to_owned(),
                            session_key: session_id.clone(),
                            project_id: project_id.clone(),
                            tool: "memory_search".to_owned(),
                            action: Some("hook_prompt".to_owned()),
                            scope: Some(SearchScope::All.as_str().to_owned()),
                            page_ref: None,
                            query: Some(query),
                            hit_count: Some(hits.len()),
                            top_refs,
                            chars_returned: None,
                            budget_chars: Some(budget),
                            truncated: None,
                            duration_ms: None,
                            ok: true,
                        });
                        recall_hits = hits;
                    }
                }
            }
        }
    }

    if detected_pref.is_none() && recall_hits.is_empty() {
        return "{}\n".to_owned();
    }

    let mut rendered = String::new();
    if let Some(pref) = detected_pref {
        let safe_pref = redact_sensitive(&pref);
        rendered.push_str(&format!(
            "[agent-memory] Durable preference/rule detected in user prompt: \"{safe_pref}\"\n\
             Persist it via `memory_write` (`scope: \"project\"`, `kind: \"rule\"`) after checking `memory_search` to update any existing rule page instead of duplicating. Ask the user before promoting to `scope: \"global\"`.\n"
        ));
    }

    if !recall_hits.is_empty() {
        if !rendered.is_empty() {
            rendered.push('\n');
        }
        rendered.push_str(
            "[agent-memory] Relevant vault memories for this prompt (call `memory_read` if needed):\n",
        );
        for hit in recall_hits {
            let snippet = clean_snippet(&hit.snippet, 160).unwrap_or_default();
            let line = if snippet.is_empty() {
                format!("- `{}` — {}\n", hit.page_ref, hit.title)
            } else {
                format!("- `{}` — {}: {}\n", hit.page_ref, hit.title, snippet)
            };
            if rendered.chars().count() + line.chars().count() > budget {
                break;
            }
            rendered.push_str(&line);
        }
    }

    let final_text = truncate_chars(rendered.trim_end(), budget);
    format_prompt_output(agent, &final_text)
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
    let session_id = extract_session_id(&payload).unwrap_or_else(|| {
        transcript_path
            .as_deref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}-{}", agent.as_str(), std::process::id()))
    });

    let now = current_utc_rfc3339();
    let mut cp =
        read_session_checkpoint(vault_dir, &project_id, &session_id).unwrap_or_else(|| {
            SessionCheckpoint {
                session_id: session_id.clone(),
                agent: agent.as_str().to_owned(),
                event: "tool_use".to_owned(),
                branch: read_git_branch(&project_dir),
                updated_at: now.clone(),
                last_user_prompt: None,
                last_assistant_summary: None,
                touched_files: Vec::new(),
                detected_preferences: Vec::new(),
                recent_tools: Vec::new(),
            }
        });

    cp.updated_at = now.clone();
    if cp.branch.is_none() {
        cp.branch = read_git_branch(&project_dir);
    }

    // Record user prompt from common fields when not yet populated.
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

    // Record edited file path if this was a file-editing tool call.
    if is_any_edit_tool_name(&extracted.tool_name) {
        if let Some(raw_input) = extracted.raw_input.as_ref() {
            let mut seen: HashSet<String> = cp.touched_files.iter().cloned().collect();
            extract_path_from_args_value(raw_input, &project_dir, &mut seen, &mut cp.touched_files);
            if cp.touched_files.len() > MAX_TOUCHED_FILES {
                let start = cp.touched_files.len() - MAX_TOUCHED_FILES;
                cp.touched_files = cp.touched_files.split_off(start);
            }
        }
    }

    let entry = ToolActivityEntry {
        ts: now,
        tool: truncate_chars(&extracted.tool_name, 48),
        input: extracted.input_summary,
        output: extracted.output_summary,
        is_error: extracted.is_error,
    };
    cp.recent_tools.push(entry);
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
    let session_id = extract_session_id(&payload).unwrap_or_else(|| {
        transcript_path
            .as_deref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}-{}", agent.as_str(), std::process::id()))
    });

    let existing = read_session_checkpoint(vault_dir, &project_id, &session_id);

    let mut extracted = transcript_path
        .as_deref()
        .map(|p| extract_turn_context_from_transcript(p, &project_dir))
        .unwrap_or_default();

    // Fall back to direct hook payload fields if transcript tail lacked them.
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

    // Merge with any prior per-session checkpoint state (e.g. PostToolUse activity
    // and preferences recorded earlier in the same session).
    let mut touched_files = existing
        .as_ref()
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
        .as_ref()
        .map(|c| c.detected_preferences.clone())
        .unwrap_or_default();
    for pref in extracted.detected_preferences {
        push_unique_bounded(&mut detected_preferences, pref, MAX_DETECTED_PREFERENCES);
    }

    let recent_tools = existing
        .as_ref()
        .map(|c| c.recent_tools.clone())
        .unwrap_or_default();

    let last_user_prompt = extracted
        .last_user_prompt
        .or_else(|| existing.as_ref().and_then(|c| c.last_user_prompt.clone()));
    let last_assistant_summary = extracted.last_assistant_summary.or_else(|| {
        existing
            .as_ref()
            .and_then(|c| c.last_assistant_summary.clone())
    });

    if last_user_prompt.is_none()
        && last_assistant_summary.is_none()
        && touched_files.is_empty()
        && detected_preferences.is_empty()
        && recent_tools.is_empty()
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
        last_user_prompt,
        last_assistant_summary,
        touched_files,
        detected_preferences,
        recent_tools,
    };

    let _ = write_checkpoint(vault_dir, &project_id, &checkpoint);
    "{}\n".to_owned()
}

#[derive(Debug, Default)]
struct ExtractedTurnContext {
    last_user_prompt: Option<String>,
    last_assistant_summary: Option<String>,
    touched_files: Vec<String>,
    detected_preferences: Vec<String>,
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
                        if let Some(pref) = detect_durable_preference(&text) {
                            push_unique_bounded(
                                &mut ctx.detected_preferences,
                                redact_sensitive(&pref),
                                MAX_DETECTED_PREFERENCES,
                            );
                        }
                        if let Some(clean) = clean_snippet_280(&text) {
                            ctx.last_user_prompt = Some(redact_sensitive(&clean));
                        }
                    }
                }
                "assistant" => {
                    if let Some(text) = extract_claude_message_text(&v) {
                        if let Some(clean) = clean_snippet_400(&text) {
                            ctx.last_assistant_summary = Some(redact_sensitive(&clean));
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
                        if let Some(pref) = detect_durable_preference(&text) {
                            push_unique_bounded(
                                &mut ctx.detected_preferences,
                                redact_sensitive(&pref),
                                MAX_DETECTED_PREFERENCES,
                            );
                        }
                        if let Some(clean) = clean_snippet_280(&text) {
                            ctx.last_user_prompt = Some(redact_sensitive(&clean));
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
                        ctx.last_assistant_summary = Some(redact_sensitive(&clean));
                    }
                    extract_agy_touched_files(
                        &v,
                        project_dir,
                        &mut seen_files,
                        &mut ctx.touched_files,
                    );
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

fn push_unique_bounded(list: &mut Vec<String>, item: String, max_len: usize) {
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

fn extract_prompt_text(payload: &Value) -> Option<String> {
    let raw = payload
        .get("prompt")
        .or_else(|| payload.get("lastUserInput"))
        .or_else(|| payload.get("userInput"))
        .and_then(Value::as_str)?;
    let extracted = extract_user_request_tag_or_plain(raw)?;
    let trimmed = extracted.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("<SYSTEM_MESSAGE>")
        || trimmed.starts_with("<RULE[")
        || trimmed.starts_with("[Request interrupted")
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Strips fenced Markdown code blocks (```` ```...``` ````) so pasted code or
/// logs never trigger preference rules or pollute contextual recall keywords.
fn strip_fenced_code_blocks(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_fence = false;
    for line in raw.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Accent-tolerant ASCII lowercase folding for bilingual PT-BR / EN matching.
fn fold_ascii_lower(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let mapped = match ch {
            'A'..='Z' => ch.to_ascii_lowercase(),
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'Á' | 'À' | 'Â' | 'Ã' | 'Ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'Ó' | 'Ò' | 'Ô' | 'Õ' | 'Ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
            'ç' | 'Ç' => 'c',
            'ñ' | 'Ñ' => 'n',
            other => other,
        };
        out.push(mapped);
    }
    out
}

const EXPLICIT_MEMORY_CUES: &[&str] = &[
    // PT-BR
    "lembre-se",
    "lembre que",
    "lembra que",
    "lembre de",
    "lembra de",
    "salve na memoria",
    "salva na memoria",
    "salve isso na memoria",
    "guarde na memoria",
    "guarda na memoria",
    "anote na memoria",
    "anota na memoria",
    "salve essa preferencia",
    "salva essa preferencia",
    "salve essa regra",
    "salva essa regra",
    "registre essa regra",
    "registre essa preferencia",
    "memorize",
    // EN
    "remember that",
    "remember to",
    "save to memory",
    "save this preference",
    "save this rule",
    "store in memory",
    "keep in mind",
];

const DURABLE_PREFERENCE_CUES: &[&str] = &[
    // PT-BR
    "a partir de agora",
    "daqui pra frente",
    "daqui para frente",
    "de hoje em diante",
    "toda vez que",
    "sempre que ",
    "nunca mais",
    "nunca pergunte",
    "nunca peca",
    "nunca faca",
    "nunca use",
    "nunca rode",
    "sempre execute",
    "sempre rode",
    "sempre use",
    "sempre faca",
    "sempre responda",
    "sempre prefira",
    "nao pergunte",
    "nao peca confirmacao",
    "nao precisa pedir",
    "nao precisa perguntar",
    "nao quero que voce",
    "prefiro que voce",
    "minha preferencia",
    "por padrao",
    "como regra",
    "regra:",
    "preferencia:",
    // EN
    "from now on",
    "going forward",
    "every time you",
    "whenever you",
    "never ask",
    "never use",
    "never run",
    "never do",
    "always run",
    "always use",
    "always execute",
    "always prefer",
    "always respond",
    "don't ask for confirmation",
    "do not ask for confirmation",
    "no need to ask",
    "my preference is",
    "as a rule",
    "by default,",
    "rule:",
    "preference:",
];

/// Fast, zero-LLM bilingual (PT-BR & EN) detector for durable user preferences,
/// workflow rules, and explicit memory instructions.
///
/// Ignores fenced code blocks and ordinary questions (unless an explicit memory
/// cue is present). Returns a concise cleaned snippet (up to 240 chars) when matched.
pub fn detect_durable_preference(raw: &str) -> Option<String> {
    let prose = strip_fenced_code_blocks(raw);
    let trimmed = prose.trim();
    if trimmed.chars().count() < 12
        || trimmed.starts_with("<SYSTEM_MESSAGE>")
        || trimmed.starts_with("<RULE[")
    {
        return None;
    }

    // Inspect line by line (and sentence by sentence within long lines) so a
    // specific rule embedded in a longer message is cleanly extracted.
    for line in trimmed.lines() {
        let line_trim = line.trim();
        if line_trim.chars().count() < 10 {
            continue;
        }
        let folded = fold_ascii_lower(line_trim);
        if EXPLICIT_MEMORY_CUES.iter().any(|cue| folded.contains(cue)) {
            return clean_snippet(line_trim, 240);
        }
        // Skip pure questions for softer workflow cues to avoid false positives.
        if line_trim.ends_with('?') {
            continue;
        }
        if DURABLE_PREFERENCE_CUES
            .iter()
            .any(|cue| folded.contains(cue))
        {
            return clean_snippet(line_trim, 240);
        }
    }

    None
}

const PROMPT_STOP_WORDS: &[&str] = &[
    // English stop words, directive filler & conversational verbs
    "the",
    "and",
    "for",
    "that",
    "this",
    "with",
    "from",
    "have",
    "will",
    "would",
    "could",
    "should",
    "what",
    "when",
    "where",
    "which",
    "while",
    "about",
    "into",
    "your",
    "please",
    "thanks",
    "thank",
    "hello",
    "continue",
    "proceed",
    "okay",
    "sure",
    "just",
    "make",
    "want",
    "need",
    "help",
    "look",
    "check",
    "here",
    "there",
    "them",
    "they",
    "then",
    "than",
    "some",
    "more",
    "also",
    "very",
    "only",
    "does",
    "dont",
    "cant",
    "always",
    "never",
    "every",
    "going",
    "forward",
    "remember",
    "preference",
    "rule",
    "default",
    "using",
    "running",
    "working",
    "without",
    "asking",
    "confirm",
    "confirmation",
    // Portuguese stop words, directive filler & conversational verbs
    "para",
    "com",
    "que",
    "uma",
    "como",
    "mais",
    "mas",
    "por",
    "isso",
    "este",
    "esta",
    "esse",
    "essa",
    "aqui",
    "voce",
    "voces",
    "pode",
    "podemos",
    "quero",
    "preciso",
    "precisa",
    "vamos",
    "certo",
    "beleza",
    "obrigado",
    "obrigada",
    "continuar",
    "continua",
    "agora",
    "fazer",
    "faca",
    "favor",
    "tudo",
    "muito",
    "tambem",
    "onde",
    "quando",
    "qual",
    "quais",
    "pelo",
    "pela",
    "pelos",
    "pelas",
    "sobre",
    "entre",
    "depois",
    "antes",
    "sempre",
    "nunca",
    "ainda",
    "mesmo",
    "apenas",
    "entao",
    "porque",
    "tenho",
    "temos",
    "estou",
    "estao",
    "partir",
    "frente",
    "hoje",
    "diante",
    "toda",
    "execute",
    "executar",
    "rodar",
    "rode",
    "usar",
    "perguntar",
    "pergunte",
    "pedir",
    "peca",
    "mexer",
    "lembre",
    "lembra",
    "salve",
    "salva",
    "regra",
    "preferencia",
    "padrao",
];

const SHORT_TECH_TOKENS: &[&str] = &[
    "mcp", "tui", "sql", "fts", "wal", "cli", "agy", "git", "ssh", "aws", "k8s", "api", "dns",
    "tls", "jwt", "env", "log", "bug", "fix", "tag", "rrf", "hud", "spa", "csp", "xdg",
];

/// Extracts compact, stop-word-filtered search keywords from a user prompt for
/// zero-LLM contextual vault recall. Returns `None` for casual/filler prompts.
pub fn extract_prompt_search_query(raw: &str) -> Option<String> {
    let prose = strip_fenced_code_blocks(raw);
    let mut tech_terms = Vec::new();
    let mut general_terms = Vec::new();
    let mut seen = HashSet::new();

    for token in prose.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-' && c != '/') {
        let cleaned = token.trim_matches(|c: char| !c.is_alphanumeric());
        if cleaned.is_empty() {
            continue;
        }
        let folded = fold_ascii_lower(cleaned);
        let char_len = folded.chars().count();
        if char_len < 3 {
            continue;
        }
        let is_short_tech = char_len == 3 && SHORT_TECH_TOKENS.contains(&folded.as_str());
        if char_len == 3 && !is_short_tech {
            continue;
        }
        if PROMPT_STOP_WORDS.contains(&folded.as_str()) {
            continue;
        }
        if folded.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if seen.insert(folded) {
            let is_code_like = is_short_tech
                || cleaned.contains('_')
                || cleaned.contains('-')
                || cleaned.contains('/')
                || cleaned.chars().skip(1).any(|c| c.is_ascii_uppercase());
            if is_code_like {
                tech_terms.push(cleaned.to_owned());
            } else {
                general_terms.push(cleaned.to_owned());
            }
        }
    }

    tech_terms.extend(general_terms);
    tech_terms.truncate(12);

    if tech_terms.is_empty() {
        None
    } else {
        Some(tech_terms.join(" "))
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
            "memory_brief" | "memory_search" | "memory_read" | "memory_write" | "memory_handoff"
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

/// Redacts common secret patterns (private keys, URL credentials, Bearer/Basic
/// auth tokens, API key prefixes, JWTs, and sensitive key-value pairs) with
/// zero external regex dependencies.
pub fn redact_sensitive(raw: &str) -> String {
    let s = redact_pem_blocks(raw);
    let s = redact_url_credentials(&s);
    let s = redact_auth_headers(&s);
    let s = redact_known_token_prefixes(&s);
    redact_sensitive_key_values(&s)
}

fn redact_pem_blocks(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(begin_pos) = rest.find("-----BEGIN ") {
        let after_begin = &rest[begin_pos..];
        let Some(header_end) = after_begin.find("-----") else {
            break;
        };
        let header_line_end = after_begin[header_end + 5..]
            .find("-----")
            .map(|p| header_end + 5 + p + 5);
        let Some(hdr_end) = header_line_end else {
            break;
        };
        let header = &after_begin[..hdr_end];
        if !header.contains("PRIVATE KEY") {
            out.push_str(&rest[..begin_pos + hdr_end]);
            rest = &rest[begin_pos + hdr_end..];
            continue;
        }
        out.push_str(&rest[..begin_pos]);
        out.push_str("[REDACTED_PRIVATE_KEY]");
        if let Some(end_marker) = after_begin[hdr_end..].find("-----END ") {
            let tail = &after_begin[hdr_end + end_marker + 9..];
            if let Some(close) = tail.find("-----") {
                rest = &tail[close + 5..];
            } else {
                rest = "";
            }
        } else {
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

fn redact_url_credentials(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(scheme_pos) = rest.find("://") {
        let auth_start = scheme_pos + 3;
        out.push_str(&rest[..auth_start]);
        let after = &rest[auth_start..];
        let auth_end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\'' | ')'))
            .unwrap_or(after.len());
        let authority = &after[..auth_end];
        if let Some(at_pos) = authority.rfind('@') {
            let userinfo = &authority[..at_pos];
            if userinfo.contains(':') && !userinfo.starts_with('[') {
                out.push_str("[REDACTED]");
                out.push_str(&authority[at_pos..]);
            } else {
                out.push_str(authority);
            }
        } else {
            out.push_str(authority);
        }
        rest = &after[auth_end..];
    }
    out.push_str(rest);
    out
}

fn redact_auth_headers(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let bytes = raw.as_bytes();
    let lower_bytes = lower.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;

    while i < bytes.len() {
        let boundary = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        let matched = if boundary && lower_bytes[i..].starts_with(b"bearer ") {
            Some(7usize)
        } else if boundary && lower_bytes[i..].starts_with(b"basic ") {
            Some(6usize)
        } else {
            None
        };

        if let Some(prefix_len) = matched {
            let tok_start = i + prefix_len;
            let mut tok_end = tok_start;
            while tok_end < bytes.len() && is_token_byte(bytes[tok_end]) {
                tok_end += 1;
            }
            if tok_end - tok_start >= 6 && &raw[tok_start..tok_end] != "[REDACTED]" {
                out.push_str(&raw[i..tok_start]);
                out.push_str("[REDACTED]");
                i = tok_end;
                continue;
            }
        }

        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_known_token_prefixes(raw: &str) -> String {
    const PREFIXES: &[(&str, usize)] = &[
        ("github_pat_", 10),
        ("sk-ant-", 12),
        ("sk-proj-", 12),
        ("ghp_", 12),
        ("gho_", 12),
        ("ghu_", 12),
        ("ghs_", 12),
        ("ghr_", 12),
        ("xoxb-", 10),
        ("xoxp-", 10),
        ("xoxa-", 10),
        ("xoxr-", 10),
        ("xoxs-", 10),
        ("glpat-", 10),
        ("AIza", 16),
        ("AKIA", 12),
        ("ASIA", 12),
        ("npm_", 12),
        ("hf_", 12),
        ("pypi-", 12),
        ("sk-", 16),
    ];

    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;

    while i < bytes.len() {
        let boundary = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if boundary {
            // JWT check (`eyJ... . ... . ...`)
            if raw[i..].starts_with("eyJ") {
                let mut end = i;
                while end < bytes.len() && is_token_byte(bytes[end]) {
                    end += 1;
                }
                let candidate = &raw[i..end];
                if candidate.len() >= 24 && candidate.matches('.').count() == 2 {
                    out.push_str("[REDACTED_JWT]");
                    i = end;
                    continue;
                }
            }

            let mut replaced = false;
            for &(prefix, min_suffix) in PREFIXES {
                if raw[i..].starts_with(prefix) {
                    let mut end = i + prefix.len();
                    while end < bytes.len() && is_token_byte(bytes[end]) {
                        end += 1;
                    }
                    if end - (i + prefix.len()) >= min_suffix {
                        out.push_str("[REDACTED]");
                        i = end;
                        replaced = true;
                        break;
                    }
                }
            }
            if replaced {
                continue;
            }
        }

        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_sensitive_key_values(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let key_start = i;
            let mut key_end = i;
            while key_end < bytes.len()
                && (bytes[key_end].is_ascii_alphanumeric()
                    || bytes[key_end] == b'_'
                    || bytes[key_end] == b'-')
            {
                key_end += 1;
            }
            let key = &raw[key_start..key_end];
            if is_sensitive_key(key) {
                let mut j = key_end;
                if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    j += 1;
                }
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'=' || bytes[j] == b':') {
                    j += 1;
                    while j < bytes.len() && bytes[j] == b' ' {
                        j += 1;
                    }
                    if j < bytes.len() {
                        if bytes[j] == b'"' || bytes[j] == b'\'' {
                            let quote = bytes[j];
                            let val_start = j + 1;
                            let mut val_end = val_start;
                            while val_end < bytes.len() && bytes[val_end] != quote {
                                if bytes[val_end] == b'\\' && val_end + 1 < bytes.len() {
                                    val_end += 2;
                                } else {
                                    val_end += 1;
                                }
                            }
                            let val = &raw[val_start..val_end];
                            if should_redact_value(val) {
                                out.push_str(&raw[key_start..val_start]);
                                out.push_str("[REDACTED]");
                                if val_end < bytes.len() {
                                    out.push(quote as char);
                                    i = val_end + 1;
                                } else {
                                    i = val_end;
                                }
                                continue;
                            }
                        } else {
                            let val_start = j;
                            let mut val_end = val_start;
                            while val_end < bytes.len()
                                && !bytes[val_end].is_ascii_whitespace()
                                && !matches!(bytes[val_end], b',' | b'}' | b']' | b';' | b')')
                            {
                                val_end += 1;
                            }
                            let val = &raw[val_start..val_end];
                            if should_redact_value(val) {
                                out.push_str(&raw[key_start..val_start]);
                                out.push_str("[REDACTED]");
                                i = val_end;
                                continue;
                            }
                        }
                    }
                }
            }
            out.push_str(key);
            i = key_end;
            continue;
        }

        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+' | b'/' | b'=')
}

fn is_sensitive_key(raw_key: &str) -> bool {
    let lower = raw_key.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "password"
            | "passwd"
            | "secret"
            | "token"
            | "api_key"
            | "apikey"
            | "api-key"
            | "access_key"
            | "private_key"
            | "client_secret"
            | "authorization"
            | "cookie"
            | "set-cookie"
            | "credential"
            | "credentials"
            | "database_url"
    ) {
        return true;
    }
    lower.ends_with("_password")
        || lower.ends_with("_passwd")
        || lower.ends_with("_secret")
        || lower.ends_with("_api_key")
        || lower.ends_with("_apikey")
        || lower.ends_with("_access_key")
        || lower.ends_with("_private_key")
        || lower.ends_with("_token")
        || lower.ends_with("-token")
        || lower.ends_with("-secret")
        || lower.ends_with("-api-key")
        || lower.ends_with("-access-key")
        || lower.ends_with("-private-key")
        || lower.ends_with("-secret-key")
        || lower.ends_with("-auth-key")
}

fn should_redact_value(val: &str) -> bool {
    let t = val.trim();
    if t.len() < 4 {
        return false;
    }
    if t == "[REDACTED]" || t == "[REDACTED_JWT]" || t == "[REDACTED_PRIVATE_KEY]" {
        return false;
    }
    if matches!(
        t.to_ascii_lowercase().as_str(),
        "true" | "false" | "null" | "none" | "undefined" | "redacted"
    ) {
        return false;
    }
    if t.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    true
}
