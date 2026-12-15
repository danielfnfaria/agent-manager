//! Per-session Markdown checkpoint serialization, parsing, atomic storage, and pruning.

use super::redact::redact_sensitive;
use crate::model::{days_between_ymd, split_frontmatter};
use crate::vault::atomic_write;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Maximum number of per-session checkpoint files retained per project.
pub const MAX_PROJECT_CHECKPOINTS: usize = 24;

/// Default maximum age in days before an idle session checkpoint is considered cold and pruned.
pub const DEFAULT_CHECKPOINT_MAX_AGE_DAYS: usize = 30;

/// Maximum number of recent session checkpoints rendered into a session briefing.
pub const BRIEF_MAX_CHECKPOINTS: usize = 3;

/// Maximum number of redacted tool executions retained per session checkpoint.
pub const MAX_TOOL_EVENTS: usize = 12;

/// Maximum number of detected durable preferences retained per session checkpoint.
pub const MAX_DETECTED_PREFERENCES: usize = 6;

/// Maximum number of turns retained chronologically per session checkpoint.
pub const MAX_SESSION_TURNS: usize = 20;

/// Maximum characters stored for a single turn's user prompt inside a checkpoint.
pub const MAX_TURN_PROMPT_CHARS: usize = 4_000;

/// Maximum characters stored for a single turn's assistant summary inside a checkpoint.
pub const MAX_TURN_ASSISTANT_CHARS: usize = 6_000;

/// Maximum tool summaries retained per turn inside a checkpoint.
pub const MAX_TURN_TOOLS: usize = 16;

/// Maximum touched files retained per turn inside a checkpoint.
pub const MAX_TURN_FILES: usize = 20;

/// Maximum number of touched files recorded per checkpoint.
pub(crate) const MAX_TOUCHED_FILES: usize = 30;

/// Single redacted, size-bounded tool execution recorded by a `PostToolUse` hook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolActivityEntry {
    pub ts: String,
    pub tool: String,
    pub input: Option<String>,
    pub output: Option<String>,
    pub is_error: bool,
}

/// Single chronological user/assistant turn stored inside a [`SessionCheckpoint`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTurn {
    pub ts: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub user_prompt: Option<String>,
    #[serde(default)]
    pub assistant_summary: Option<String>,
    #[serde(default)]
    pub touched_files: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
}

impl SessionTurn {
    /// Returns the normalized turn status (`"open"` or `"completed"`).
    pub fn effective_status(&self) -> &str {
        match self.status.trim() {
            "open" => "open",
            "completed" => "completed",
            _ if self.assistant_summary.is_some() => "completed",
            _ => "open",
        }
    }
}

/// Passive continuity snapshot for a single agent session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCheckpoint {
    pub session_id: String,
    pub agent: String,
    pub event: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    pub branch: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub started_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub transcript_path: Option<String>,
    pub last_user_prompt: Option<String>,
    pub last_assistant_summary: Option<String>,
    pub touched_files: Vec<String>,
    #[serde(default)]
    pub detected_preferences: Vec<String>,
    #[serde(default)]
    pub recent_tools: Vec<ToolActivityEntry>,
    #[serde(default)]
    pub turns: Vec<SessionTurn>,
}

impl SessionCheckpoint {
    /// Returns the normalized session status (`"active"`, `"compacted"`, or `"completed"`).
    pub fn effective_status(&self) -> &str {
        let trimmed = self.status.trim();
        if !trimmed.is_empty() {
            return trimmed;
        }
        status_from_event(&self.event)
    }

    /// Returns `started_at` if present, falling back to `updated_at` for legacy checkpoints.
    pub fn effective_started_at(&self) -> &str {
        let trimmed = self.started_at.trim();
        if !trimmed.is_empty() {
            trimmed
        } else {
            self.updated_at.trim()
        }
    }

    /// Returns the number of recorded turns (counting legacy single-turn checkpoints as 1).
    pub fn turn_count(&self) -> usize {
        if !self.turns.is_empty() {
            self.turns.len()
        } else if self.last_user_prompt.is_some() || self.last_assistant_summary.is_some() {
            1
        } else {
            0
        }
    }

    /// Returns the chronological turns for this session, synthesizing a single turn
    /// from legacy `last_user_prompt` / `last_assistant_summary` fields when `turns` is empty.
    pub fn effective_turns(&self) -> Vec<SessionTurn> {
        if !self.turns.is_empty() {
            return self.turns.clone();
        }
        if self.last_user_prompt.is_none() && self.last_assistant_summary.is_none() {
            return Vec::new();
        }
        let tools = self
            .recent_tools
            .iter()
            .map(format_tool_activity_compact)
            .collect();
        vec![SessionTurn {
            ts: self.updated_at.clone(),
            status: if self.last_assistant_summary.is_some() {
                "completed".to_owned()
            } else {
                "open".to_owned()
            },
            user_prompt: self.last_user_prompt.clone(),
            assistant_summary: self.last_assistant_summary.clone(),
            touched_files: self.touched_files.clone(),
            tools,
        }]
    }

    /// Returns the earliest recorded user goal in this session.
    pub fn first_goal(&self) -> Option<&str> {
        self.turns
            .iter()
            .find_map(|t| t.user_prompt.as_deref())
            .or(self.last_user_prompt.as_deref())
    }

    /// Returns the most recent user goal in this session.
    pub fn last_goal(&self) -> Option<&str> {
        self.turns
            .iter()
            .rev()
            .find_map(|t| t.user_prompt.as_deref())
            .or(self.last_user_prompt.as_deref())
    }
}

/// Maps a lifecycle hook event name into a normalized session status.
pub(crate) fn status_from_event(event: &str) -> &'static str {
    match event.trim().to_ascii_lowercase().as_str() {
        "prompt" | "tool_use" | "active" | "in_progress" => "active",
        "pre_compact" | "pre-compact" | "precompact" | "compacted" => "compacted",
        _ => "completed",
    }
}

/// Compact one-line representation of a [`ToolActivityEntry`] suitable for turn summaries.
pub(crate) fn format_tool_activity_compact(entry: &ToolActivityEntry) -> String {
    let err = if entry.is_error { "!" } else { "" };
    match entry
        .input
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(inp) => format!("{}{}({})", entry.tool, err, inp),
        None => format!("{}{}", entry.tool, err),
    }
}

/// On-disk fingerprint for an isolated checkpoint file under `<vault>/projects/<id>/_checkpoints/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointDiskFile {
    pub path: PathBuf,
    pub project_id: String,
    pub stem: String,
    pub session_key: String,
    pub mtime_ns: i64,
    pub size_bytes: i64,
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

/// Serializes a [`SessionCheckpoint`] into clean YAML-frontmatter Markdown,
/// applying secret redaction to all prose and tool fields.
pub fn render_checkpoint_markdown(cp: &SessionCheckpoint) -> String {
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("session_id: {}\n", yaml_quote(&cp.session_id)));
    out.push_str(&format!("agent: {}\n", yaml_quote(&cp.agent)));
    out.push_str(&format!("event: {}\n", yaml_quote(&cp.event)));
    if let Some(pid) = cp.project_id.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!("project_id: {}\n", yaml_quote(pid)));
    }
    if let Some(cwd) = cp.cwd.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!("cwd: {}\n", yaml_quote(cwd)));
    }
    if let Some(branch) = cp.branch.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!("branch: {}\n", yaml_quote(branch)));
    }
    out.push_str(&format!("status: {}\n", yaml_quote(cp.effective_status())));
    let started = cp.effective_started_at();
    if !started.is_empty() {
        out.push_str(&format!("started_at: {}\n", yaml_quote(started)));
    }
    out.push_str(&format!("updated_at: {}\n", yaml_quote(&cp.updated_at)));
    if let Some(tp) = cp
        .transcript_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        out.push_str(&format!("transcript_path: {}\n", yaml_quote(tp)));
    }
    out.push_str("---\n\n");

    if let Some(prompt) = cp
        .last_user_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str("## Last Goal\n\n");
        out.push_str(&redact_sensitive(prompt));
        out.push_str("\n\n");
    }

    if let Some(summary) = cp
        .last_assistant_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str("## Last Output\n\n");
        out.push_str(&redact_sensitive(summary));
        out.push_str("\n\n");
    }

    if !cp.touched_files.is_empty() {
        out.push_str("## Touched Files\n\n");
        for f in &cp.touched_files {
            out.push_str(&format!("- {}\n", redact_sensitive(f)));
        }
        out.push('\n');
    }

    if !cp.detected_preferences.is_empty() {
        out.push_str("## Detected Preferences\n\n");
        for pref in &cp.detected_preferences {
            out.push_str(&format!("- {}\n", redact_sensitive(pref)));
        }
        out.push('\n');
    }

    if !cp.recent_tools.is_empty() {
        out.push_str("## Recent Tool Activity\n\n");
        for entry in &cp.recent_tools {
            out.push_str(&render_tool_activity_line(entry));
            out.push('\n');
        }
        out.push('\n');
    }

    if !cp.turns.is_empty() {
        render_checkpoint_turns(&cp.turns, &mut out);
    }

    out
}

fn render_checkpoint_turns(turns: &[SessionTurn], out: &mut String) {
    out.push_str("## Turn History\n\n");
    for (idx, turn) in turns.iter().enumerate() {
        let num = idx + 1;
        let status = turn.effective_status();
        let ts = turn.ts.trim();
        out.push_str(&format!("### Turn {num} · {ts} · {status}\n"));
        if let Some(prompt) = turn
            .user_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str("#### User\n");
            push_quoted_block(out, &redact_sensitive(prompt));
        }
        if let Some(summary) = turn
            .assistant_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str("#### Assistant\n");
            push_quoted_block(out, &redact_sensitive(summary));
        }
        if !turn.touched_files.is_empty() {
            out.push_str("#### Files\n");
            for f in &turn.touched_files {
                let clean = sanitize_single_line(&redact_sensitive(f));
                if !clean.is_empty() {
                    out.push_str(&format!("- {clean}\n"));
                }
            }
        }
        if !turn.tools.is_empty() {
            out.push_str("#### Tools\n");
            for tool in &turn.tools {
                let clean = sanitize_single_line(&redact_sensitive(tool));
                if !clean.is_empty() {
                    out.push_str(&format!("- {clean}\n"));
                }
            }
        }
        out.push('\n');
    }
}

fn push_quoted_block(out: &mut String, text: &str) {
    for line in text.lines() {
        if line.is_empty() {
            out.push_str(">\n");
        } else {
            out.push_str("> ");
            out.push_str(line);
            out.push('\n');
        }
    }
}

fn sanitize_single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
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
        line.push_str(&sanitize_pipe_field(&redact_sensitive(inp)));
    }
    if let Some(out) = entry
        .output
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        line.push_str(" | out: ");
        line.push_str(&sanitize_pipe_field(&redact_sensitive(out)));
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
    TurnHistory,
}

impl CheckpointSection {
    fn from_heading(trimmed: &str) -> Option<Self> {
        match trimmed {
            "## Last Goal" => Some(Self::Goal),
            "## Last Output" => Some(Self::Output),
            "## Touched Files" => Some(Self::Files),
            "## Detected Preferences" => Some(Self::Preferences),
            "## Recent Tool Activity" => Some(Self::Tools),
            "## Turn History" => Some(Self::TurnHistory),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnSubSection {
    None,
    User,
    Assistant,
    Files,
    Tools,
}

struct CheckpointFrontmatter {
    session_id: String,
    agent: String,
    event: String,
    project_id: Option<String>,
    cwd: Option<String>,
    branch: Option<String>,
    status: String,
    started_at: String,
    updated_at: String,
    transcript_path: Option<String>,
}

#[derive(Default)]
struct CheckpointBody {
    last_user_prompt: Option<String>,
    last_assistant_summary: Option<String>,
    touched_files: Vec<String>,
    detected_preferences: Vec<String>,
    recent_tools: Vec<ToolActivityEntry>,
    turns: Vec<SessionTurn>,
}

/// Parses a [`SessionCheckpoint`] from Markdown produced by [`render_checkpoint_markdown`],
/// maintaining full backward compatibility with legacy single-turn checkpoints.
pub fn parse_checkpoint_markdown(raw: &str, fallback_session_id: &str) -> SessionCheckpoint {
    let normalized = raw.replace("\r\n", "\n");
    let (fm, body) = split_frontmatter(&normalized);
    let header = parse_checkpoint_frontmatter(fm, fallback_session_id);
    let parsed_body = parse_checkpoint_body(body);

    let status = if header.status.is_empty() {
        status_from_event(&header.event).to_owned()
    } else {
        header.status
    };
    let started_at = if header.started_at.is_empty() {
        header.updated_at.clone()
    } else {
        header.started_at
    };

    SessionCheckpoint {
        session_id: header.session_id,
        agent: header.agent,
        event: header.event,
        project_id: header.project_id,
        cwd: header.cwd,
        branch: header.branch,
        status,
        started_at,
        updated_at: header.updated_at,
        transcript_path: header.transcript_path,
        last_user_prompt: parsed_body.last_user_prompt,
        last_assistant_summary: parsed_body.last_assistant_summary,
        touched_files: parsed_body.touched_files,
        detected_preferences: parsed_body.detected_preferences,
        recent_tools: parsed_body.recent_tools,
        turns: parsed_body.turns,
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
        project_id: None,
        cwd: None,
        branch: None,
        status: String::new(),
        started_at: String::new(),
        updated_at: String::new(),
        transcript_path: None,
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
                "project_id" if !val.is_empty() => header.project_id = Some(val),
                "cwd" if !val.is_empty() => header.cwd = Some(val),
                "branch" if !val.is_empty() => header.branch = Some(val),
                "status" if !val.is_empty() => header.status = val,
                "started_at" if !val.is_empty() => header.started_at = val,
                "updated_at" if !val.is_empty() => header.updated_at = val,
                "transcript_path" if !val.is_empty() => header.transcript_path = Some(val),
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
    let mut turn_sub = TurnSubSection::None;
    let mut current_turn: Option<SessionTurn> = None;
    let mut turn_buf = String::new();

    for line in body.lines() {
        let trimmed = line.trim();
        // Inside Turn History, quoted lines (`> ...`) belong to turn prose and never
        // match top-level headings.
        if section != CheckpointSection::TurnHistory {
            if let Some(next_section) = CheckpointSection::from_heading(trimmed) {
                flush_checkpoint_prose(section, &mut buf, &mut out);
                section = next_section;
                continue;
            }
            parse_checkpoint_body_line(section, line, trimmed, &mut buf, &mut out);
        } else {
            parse_turn_history_line(
                line,
                trimmed,
                &mut current_turn,
                &mut turn_sub,
                &mut turn_buf,
                &mut out.turns,
            );
        }
    }
    flush_checkpoint_prose(section, &mut buf, &mut out);
    flush_turn_subsection(turn_sub, &mut turn_buf, &mut current_turn);
    if let Some(t) = current_turn {
        out.turns.push(t);
    }
    out
}

fn parse_turn_history_line(
    line: &str,
    trimmed: &str,
    current_turn: &mut Option<SessionTurn>,
    turn_sub: &mut TurnSubSection,
    turn_buf: &mut String,
    turns: &mut Vec<SessionTurn>,
) {
    if let Some(rest) = trimmed.strip_prefix("### Turn ") {
        flush_turn_subsection(*turn_sub, turn_buf, current_turn);
        if let Some(prev) = current_turn.take() {
            turns.push(prev);
        }
        let (ts, status) = parse_turn_heading_meta(rest);
        *current_turn = Some(SessionTurn {
            ts,
            status,
            user_prompt: None,
            assistant_summary: None,
            touched_files: Vec::new(),
            tools: Vec::new(),
        });
        *turn_sub = TurnSubSection::None;
        return;
    }

    match trimmed {
        "#### User" => {
            flush_turn_subsection(*turn_sub, turn_buf, current_turn);
            *turn_sub = TurnSubSection::User;
            return;
        }
        "#### Assistant" => {
            flush_turn_subsection(*turn_sub, turn_buf, current_turn);
            *turn_sub = TurnSubSection::Assistant;
            return;
        }
        "#### Files" => {
            flush_turn_subsection(*turn_sub, turn_buf, current_turn);
            *turn_sub = TurnSubSection::Files;
            return;
        }
        "#### Tools" => {
            flush_turn_subsection(*turn_sub, turn_buf, current_turn);
            *turn_sub = TurnSubSection::Tools;
            return;
        }
        _ => {}
    }

    match *turn_sub {
        TurnSubSection::User | TurnSubSection::Assistant => {
            if let Some(unquoted) = strip_blockquote_prefix(line) {
                if !turn_buf.is_empty() {
                    turn_buf.push('\n');
                }
                turn_buf.push_str(unquoted);
            }
        }
        TurnSubSection::Files => {
            if let (Some(turn), Some(item)) = (current_turn.as_mut(), bullet_item(trimmed)) {
                turn.touched_files.push(item.to_owned());
            }
        }
        TurnSubSection::Tools => {
            if let (Some(turn), Some(item)) = (current_turn.as_mut(), bullet_item(trimmed)) {
                turn.tools.push(item.to_owned());
            }
        }
        TurnSubSection::None => {}
    }
}

fn parse_turn_heading_meta(rest: &str) -> (String, String) {
    // Expected: "<num> · <ts> · <status>"
    let mut parts = rest.split(" · ");
    let _num = parts.next();
    let ts = parts.next().map(str::trim).unwrap_or("").to_owned();
    let status = parts.next().map(str::trim).unwrap_or("").to_owned();
    (ts, status)
}

fn strip_blockquote_prefix(line: &str) -> Option<&str> {
    if let Some(after) = line.strip_prefix("> ") {
        Some(after)
    } else if line == ">" {
        Some("")
    } else {
        None
    }
}

fn flush_turn_subsection(
    sub: TurnSubSection,
    buf: &mut String,
    current_turn: &mut Option<SessionTurn>,
) {
    let text = buf.trim().to_owned();
    buf.clear();
    if text.is_empty() {
        return;
    }
    if let Some(turn) = current_turn.as_mut() {
        match sub {
            TurnSubSection::User => turn.user_prompt = Some(text),
            TurnSubSection::Assistant => turn.assistant_summary = Some(text),
            TurnSubSection::Files | TurnSubSection::Tools | TurnSubSection::None => {}
        }
    }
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
        CheckpointSection::None | CheckpointSection::TurnHistory => {}
    }
}

fn bullet_item(trimmed: &str) -> Option<&str> {
    trimmed
        .strip_prefix("- ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Scans on-disk checkpoint `.md` files for a single project (when `project_id` is `Some`)
/// or across all projects under `<vault_root>/projects/` (when `None`). Strictly read-only.
pub fn scan_checkpoint_files(
    vault_root: &Path,
    project_id: Option<&str>,
) -> Vec<CheckpointDiskFile> {
    let mut out = Vec::new();
    match project_id {
        Some(pid) => {
            if is_valid_project_id(pid) {
                scan_project_checkpoints_dir(vault_root, pid, &mut out);
            }
        }
        None => {
            let projects_root = vault_root.join("projects");
            let Ok(entries) = fs::read_dir(&projects_root) else {
                return out;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(pid) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if pid.starts_with('.') || !is_valid_project_id(pid) {
                    continue;
                }
                scan_project_checkpoints_dir(vault_root, pid, &mut out);
            }
        }
    }
    out.sort_by(|a, b| a.session_key.cmp(&b.session_key));
    out
}

fn scan_project_checkpoints_dir(
    vault_root: &Path,
    project_id: &str,
    out: &mut Vec<CheckpointDiskFile>,
) {
    let dir = checkpoints_dir(vault_root, project_id);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || !name.ends_with(".md") || !path.is_file() {
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
            .unwrap_or(0);
        let size_bytes = meta.len() as i64;
        let stem = name.trim_end_matches(".md").to_owned();
        let session_key = format!("{project_id}:{stem}");
        out.push(CheckpointDiskFile {
            path,
            project_id: project_id.to_owned(),
            stem,
            session_key,
            mtime_ns,
            size_bytes,
        });
    }
}

/// Reads an existing per-session checkpoint if present (strictly read-only).
pub fn read_session_checkpoint(
    vault_root: &Path,
    project_id: &str,
    session_id: &str,
) -> Option<SessionCheckpoint> {
    if !is_valid_project_id(project_id) {
        return None;
    }
    let key = sanitize_session_key(session_id);
    let path = checkpoints_dir(vault_root, project_id).join(format!("{key}.md"));
    let raw = fs::read_to_string(&path).ok()?;
    let mut cp = parse_checkpoint_markdown(&raw, &key);
    if cp.project_id.is_none() {
        cp.project_id = Some(project_id.to_owned());
    }
    Some(cp)
}

/// Searches across all projects in `vault_root` for a checkpoint matching `session_id`
/// (exact `session_id` or sanitized filename stem). Strictly read-only.
pub fn find_session_checkpoint_any_project(
    vault_root: &Path,
    session_id: &str,
) -> Option<SessionCheckpoint> {
    let trimmed = session_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    let sanitized = sanitize_session_key(trimmed);
    let mut matches = Vec::new();
    for file in scan_checkpoint_files(vault_root, None) {
        if file.stem == sanitized {
            if let Ok(raw) = fs::read_to_string(&file.path) {
                let mut cp = parse_checkpoint_markdown(&raw, &file.stem);
                if cp.project_id.is_none() {
                    cp.project_id = Some(file.project_id);
                }
                matches.push(cp);
            }
        }
    }
    // Prefer exact session_id match, then newest updated_at.
    matches.sort_by(|a, b| {
        let a_exact = a.session_id == trimmed;
        let b_exact = b.session_id == trimmed;
        b_exact
            .cmp(&a_exact)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    matches.into_iter().next()
}

/// Atomically writes a per-session checkpoint under
/// `<vault_root>/projects/<project_id>/_checkpoints/<sanitized_session_id>.md`
/// and prunes checkpoints older than the newest [`MAX_PROJECT_CHECKPOINTS`].
pub fn write_checkpoint(
    vault_root: &Path,
    project_id: &str,
    checkpoint: &SessionCheckpoint,
) -> Result<PathBuf, String> {
    if !is_valid_project_id(project_id) {
        return Err(format!("invalid project_id '{project_id}'"));
    }
    let dir = checkpoints_dir(vault_root, project_id);
    let key = sanitize_session_key(&checkpoint.session_id);
    let path = dir.join(format!("{key}.md"));
    let mut cp_to_write = checkpoint.clone();
    if cp_to_write.project_id.is_none() {
        cp_to_write.project_id = Some(project_id.to_owned());
    }
    let rendered = render_checkpoint_markdown(&cp_to_write);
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
    if limit == 0 || !is_valid_project_id(project_id) {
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
        let mut cp = parse_checkpoint_markdown(&raw, stem);
        if cp.project_id.is_none() {
            cp.project_id = Some(project_id.to_owned());
        }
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
    if !is_valid_project_id(project_id) {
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

fn is_valid_project_id(project_id: &str) -> bool {
    !project_id.is_empty()
        && !project_id.contains('/')
        && !project_id.contains('\\')
        && !project_id.contains("..")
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
