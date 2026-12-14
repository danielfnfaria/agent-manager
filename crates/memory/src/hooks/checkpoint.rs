//! Per-session Markdown checkpoint serialization, parsing, atomic storage, and pruning.

use crate::model::{days_between_ymd, split_frontmatter};
use crate::vault::atomic_write;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Maximum number of per-session checkpoint files retained per project.
pub const MAX_PROJECT_CHECKPOINTS: usize = 8;

/// Default maximum age in days before an idle session checkpoint is considered cold and pruned.
pub const DEFAULT_CHECKPOINT_MAX_AGE_DAYS: usize = 30;

/// Maximum number of recent session checkpoints rendered into a session briefing.
pub const BRIEF_MAX_CHECKPOINTS: usize = 3;

/// Maximum number of redacted tool executions retained per session checkpoint.
pub const MAX_TOOL_EVENTS: usize = 12;

/// Maximum number of detected durable preferences retained per session checkpoint.
pub const MAX_DETECTED_PREFERENCES: usize = 6;

/// Maximum number of touched files recorded per checkpoint.
pub(crate) const MAX_TOUCHED_FILES: usize = 10;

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckpointSection {
    None,
    Goal,
    Output,
    Files,
    Preferences,
    Tools,
}

impl CheckpointSection {
    fn from_heading(trimmed: &str) -> Option<Self> {
        match trimmed {
            "## Last Goal" => Some(Self::Goal),
            "## Last Output" => Some(Self::Output),
            "## Touched Files" => Some(Self::Files),
            "## Detected Preferences" => Some(Self::Preferences),
            "## Recent Tool Activity" => Some(Self::Tools),
            _ => None,
        }
    }
}

struct CheckpointFrontmatter {
    session_id: String,
    agent: String,
    event: String,
    branch: Option<String>,
    updated_at: String,
}

#[derive(Default)]
struct CheckpointBody {
    last_user_prompt: Option<String>,
    last_assistant_summary: Option<String>,
    touched_files: Vec<String>,
    detected_preferences: Vec<String>,
    recent_tools: Vec<ToolActivityEntry>,
}

/// Parses a [`SessionCheckpoint`] from Markdown produced by [`render_checkpoint_markdown`].
pub fn parse_checkpoint_markdown(raw: &str, fallback_session_id: &str) -> SessionCheckpoint {
    let normalized = raw.replace("\r\n", "\n");
    let (fm, body) = split_frontmatter(&normalized);
    let header = parse_checkpoint_frontmatter(fm, fallback_session_id);
    let parsed_body = parse_checkpoint_body(body);

    SessionCheckpoint {
        session_id: header.session_id,
        agent: header.agent,
        event: header.event,
        branch: header.branch,
        updated_at: header.updated_at,
        last_user_prompt: parsed_body.last_user_prompt,
        last_assistant_summary: parsed_body.last_assistant_summary,
        touched_files: parsed_body.touched_files,
        detected_preferences: parsed_body.detected_preferences,
        recent_tools: parsed_body.recent_tools,
    }
}

fn parse_checkpoint_frontmatter(
    fm: Option<&str>,
    fallback_session_id: &str,
) -> CheckpointFrontmatter {
    let mut header = CheckpointFrontmatter {
        session_id: fallback_session_id.to_owned(),
        agent: "unknown".to_owned(),
        event: "stop".to_owned(),
        branch: None,
        updated_at: String::new(),
    };

    if let Some(raw_header) = fm {
        for line in raw_header.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let val = yaml_unquote(v.trim());
            match k.trim() {
                "session_id" if !val.is_empty() => header.session_id = val,
                "agent" if !val.is_empty() => header.agent = val,
                "event" if !val.is_empty() => header.event = val,
                "branch" if !val.is_empty() => header.branch = Some(val),
                "updated_at" if !val.is_empty() => header.updated_at = val,
                _ => {}
            }
        }
    }

    header
}

fn parse_checkpoint_body(body: &str) -> CheckpointBody {
    let mut out = CheckpointBody::default();
    let mut section = CheckpointSection::None;
    let mut buf = String::new();

    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(next_section) = CheckpointSection::from_heading(trimmed) {
            flush_checkpoint_prose(section, &mut buf, &mut out);
            section = next_section;
            continue;
        }
        parse_checkpoint_body_line(section, line, trimmed, &mut buf, &mut out);
    }
    flush_checkpoint_prose(section, &mut buf, &mut out);
    out
}

fn flush_checkpoint_prose(section: CheckpointSection, buf: &mut String, out: &mut CheckpointBody) {
    let text = buf.trim().to_owned();
    buf.clear();
    if text.is_empty() {
        return;
    }
    match section {
        CheckpointSection::Goal => out.last_user_prompt = Some(text),
        CheckpointSection::Output => out.last_assistant_summary = Some(text),
        _ => {}
    }
}

fn parse_checkpoint_body_line(
    section: CheckpointSection,
    line: &str,
    trimmed: &str,
    buf: &mut String,
    out: &mut CheckpointBody,
) {
    match section {
        CheckpointSection::Files => {
            if let Some(item) = bullet_item(trimmed) {
                out.touched_files.push(item.to_owned());
            }
        }
        CheckpointSection::Preferences => {
            if let Some(item) = bullet_item(trimmed) {
                out.detected_preferences.push(item.to_owned());
            }
        }
        CheckpointSection::Tools => {
            if let Some(entry) = bullet_item(trimmed).and_then(parse_tool_activity_line) {
                out.recent_tools.push(entry);
            }
        }
        CheckpointSection::Goal | CheckpointSection::Output => {
            if !buf.is_empty() {
                buf.push('\n');
            }
            buf.push_str(line);
        }
        CheckpointSection::None => {}
    }
}

fn bullet_item(trimmed: &str) -> Option<&str> {
    trimmed
        .strip_prefix("- ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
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

/// Removes (or lists, when `dry_run` is `true`) checkpoint files whose
/// `updated_at` timestamp is strictly older than `max_age_days` relative to
/// `today_ymd` (`YYYY-MM-DD`). Returns relative checkpoint labels
/// (`_checkpoints/<name>`) sorted deterministically.
pub fn prune_checkpoints_older_than(
    vault_root: &Path,
    project_id: &str,
    max_age_days: usize,
    today_ymd: &str,
    dry_run: bool,
) -> Vec<String> {
    if project_id.is_empty()
        || project_id.contains('/')
        || project_id.contains('\\')
        || project_id.contains("..")
    {
        return Vec::new();
    }
    let dir = checkpoints_dir(vault_root, project_id);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let threshold = max_age_days as i64;
    let mut pruned = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || !name.ends_with(".md") || !path.is_file() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let updated = parse_checkpoint_markdown(&raw, name).updated_at;
        let is_cold = days_between_ymd(&updated, today_ymd).is_some_and(|age| age > threshold);
        if !is_cold {
            continue;
        }
        if !dry_run && fs::remove_file(&path).is_err() {
            continue;
        }
        pruned.push(format!("_checkpoints/{name}"));
    }
    pruned.sort();
    pruned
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
