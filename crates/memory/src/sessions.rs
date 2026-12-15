//! Cross-agent session listing, search, and detailed multi-turn reader with
//! strictly read-only fallback enrichment over Claude Code, Antigravity, and
//! OpenCode transcripts.

use crate::MemoryStore;
use crate::db::{IndexedSession, SessionSearchHit};
use crate::hooks::{
    MAX_TURN_ASSISTANT_CHARS, MAX_TURN_FILES, MAX_TURN_PROMPT_CHARS, MAX_TURN_TOOLS,
    SessionCheckpoint, SessionTurn, clean_snippet, clean_turn_text,
    extract_turn_context_from_transcript, find_session_checkpoint_any_project, prompts_match,
    read_session_checkpoint, redact_sensitive, sanitize_session_key, summarize_tool_input,
};
use crate::model::truncate_chars;
use crate::project::resolve_project_id;
use crate::sqlite::Conn;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Default maximum number of sessions returned by `memory_sessions`.
pub const DEFAULT_SESSIONS_LIMIT: usize = 10;

/// Maximum number of sessions returned by `memory_sessions`.
pub const MAX_SESSIONS_LIMIT: usize = 50;

/// Default number of recent turns returned by `memory_session_read`.
pub const DEFAULT_SESSION_READ_TURNS: usize = 10;

/// Maximum number of turns returned by `memory_session_read`.
pub const MAX_SESSION_READ_TURNS: usize = 50;

/// Default character budget for `memory_session_read`.
pub const DEFAULT_SESSION_READ_MAX_CHARS: usize = 12_000;

/// Minimum allowed character budget for `memory_session_read`.
pub const MIN_SESSION_READ_MAX_CHARS: usize = 1_000;

/// Maximum allowed character budget for `memory_session_read`.
pub const MAX_SESSION_READ_MAX_CHARS: usize = 30_000;

/// Maximum directory recursion depth when scanning a multi-repo workspace for sub-repos.
const WORKSPACE_SCAN_MAX_DEPTH: usize = 3;

/// Scope filter for `memory_sessions` and `memory_session_read`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionScope {
    /// Sessions belonging to the active project (`project_id`).
    #[default]
    Project,
    /// Sessions belonging to `project_dir`, any subdirectory (`cwd` under `project_dir`),
    /// or any sub-repository discovered under `project_dir`.
    Workspace,
    /// Sessions across all projects recorded in the vault.
    All,
}

impl SessionScope {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "project" => Ok(Self::Project),
            "workspace" => Ok(Self::Workspace),
            "all" => Ok(Self::All),
            other => Err(format!(
                "invalid session scope '{other}'; expected 'project', 'workspace', or 'all'"
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Workspace => "workspace",
            Self::All => "all",
        }
    }
}

/// Public alias for indexed session summaries returned by `memory_sessions`.
pub type SessionSummary = IndexedSession;

/// Read-only filesystem roots used for optional fallback transcript enrichment
/// during `memory_session_read`. Never written to or mutated.
#[derive(Debug, Clone, Default)]
pub struct TranscriptRoots {
    pub claude_root: Option<PathBuf>,
    pub agy_root: Option<PathBuf>,
    pub opencode_root: Option<PathBuf>,
}

impl TranscriptRoots {
    /// Resolves read-only agent transcript roots from the process environment,
    /// honoring `CLAUDE_CONFIG_DIR`, `XDG_DATA_HOME`, and `HOME`.
    pub fn from_env() -> Self {
        let home = env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let claude_config = env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let xdg_data = env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);

        let claude_root = claude_config.or_else(|| home.as_ref().map(|h| h.join(".claude")));
        let agy_root = home
            .as_ref()
            .map(|h| h.join(".gemini").join("antigravity-cli"));
        let opencode_root = xdg_data
            .map(|x| x.join("opencode"))
            .or_else(|| home.map(|h| h.join(".local").join("share").join("opencode")));

        Self {
            claude_root,
            agy_root,
            opencode_root,
        }
    }
}

/// Options for reading detailed multi-turn session context.
#[derive(Debug, Clone)]
pub struct SessionReadOptions {
    pub session_id: Option<String>,
    pub latest: bool,
    pub scope: SessionScope,
    pub turns: usize,
    pub max_chars: usize,
    pub exclude_session_id: Option<String>,
    pub roots: TranscriptRoots,
}

impl Default for SessionReadOptions {
    fn default() -> Self {
        Self {
            session_id: None,
            latest: false,
            scope: SessionScope::Project,
            turns: DEFAULT_SESSION_READ_TURNS,
            max_chars: DEFAULT_SESSION_READ_MAX_CHARS,
            exclude_session_id: None,
            roots: TranscriptRoots::from_env(),
        }
    }
}

/// Normalized detailed session read result rendered within `max_chars`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReadResult {
    pub session_id: String,
    pub project_id: String,
    pub agent: String,
    pub status: String,
    pub total_turns: usize,
    pub returned_turns: usize,
    pub enriched_from_transcript: bool,
    pub chars: usize,
    pub max_chars: usize,
    pub truncated: bool,
    pub rendered: String,
}

/// Normalizes an optional agent filter (`claude`, `agy`/`antigravity`, `opencode`, `codex`).
pub fn normalize_session_agent_filter(raw: Option<&str>) -> Result<Option<&'static str>, String> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match val.to_ascii_lowercase().as_str() {
        "claude" | "claude-code" | "claudecode" => Ok(Some("claude")),
        "agy" | "antigravity" => Ok(Some("agy")),
        "opencode" | "open-code" => Ok(Some("opencode")),
        "codex" => Ok(Some("codex")),
        other => Err(format!(
            "invalid agent filter '{other}'; expected 'claude', 'agy', 'opencode', or 'codex'"
        )),
    }
}

/// Lists recent sessions from the vault matching `scope` and optional `agent` filter.
pub fn list_sessions(
    store: &MemoryStore,
    project_dir: &Path,
    scope: SessionScope,
    agent_filter: Option<&str>,
    limit: usize,
) -> Result<Vec<SessionSummary>, String> {
    let normalized_agent = normalize_session_agent_filter(agent_filter)?;
    let clamped_limit = limit.clamp(1, MAX_SESSIONS_LIMIT);
    let project_id = resolve_project_id(project_dir);

    match scope {
        SessionScope::Project => {
            let mut pids = HashSet::new();
            pids.insert(project_id.clone());
            store.db().list_indexed_sessions(
                store.vault(),
                Some(&project_id),
                Some(&pids),
                |_| false,
                normalized_agent,
                clamped_limit,
            )
        }
        SessionScope::Workspace => {
            let pids = collect_workspace_project_ids(project_dir);
            let ws_bounds = WorkspaceBounds::new(project_dir);
            store.db().list_indexed_sessions(
                store.vault(),
                None,
                Some(&pids),
                |cwd| ws_bounds.contains(cwd),
                normalized_agent,
                clamped_limit,
            )
        }
        SessionScope::All => store.db().list_indexed_sessions(
            store.vault(),
            None,
            None,
            |_| true,
            normalized_agent,
            clamped_limit,
        ),
    }
}

/// Searches session checkpoints via FTS5 BM25 within `scope` (`Project`, `Workspace`, or `All`).
pub fn search_sessions(
    store: &MemoryStore,
    project_dir: &Path,
    scope: SessionScope,
    query: &str,
    limit: usize,
) -> Result<Vec<SessionSearchHit>, String> {
    let clamped_limit = limit.clamp(1, MAX_SESSIONS_LIMIT);
    let project_id = resolve_project_id(project_dir);

    match scope {
        SessionScope::Project => {
            let mut pids = HashSet::new();
            pids.insert(project_id.clone());
            store.db().search_sessions(
                store.vault(),
                Some(&project_id),
                Some(&pids),
                |_| false,
                query,
                clamped_limit,
            )
        }
        SessionScope::Workspace => {
            let pids = collect_workspace_project_ids(project_dir);
            let ws_bounds = WorkspaceBounds::new(project_dir);
            store.db().search_sessions(
                store.vault(),
                None,
                Some(&pids),
                |cwd| ws_bounds.contains(cwd),
                query,
                clamped_limit,
            )
        }
        SessionScope::All => {
            store
                .db()
                .search_sessions(store.vault(), None, None, |_| true, query, clamped_limit)
        }
    }
}

/// Reads detailed multi-turn context for a target session (or the latest prior session)
/// with strictly read-only transcript fallback enrichment and strict `max_chars` budgeting.
pub fn read_session(
    store: &MemoryStore,
    project_dir: &Path,
    opts: &SessionReadOptions,
) -> Result<SessionReadResult, String> {
    let project_id = resolve_project_id(project_dir);
    let requested_turns = opts.turns.clamp(1, MAX_SESSION_READ_TURNS);
    let max_chars = opts
        .max_chars
        .clamp(MIN_SESSION_READ_MAX_CHARS, MAX_SESSION_READ_MAX_CHARS);

    let explicit_id = opts
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (mut cp, from_fallback_only) = if let Some(target_id) = explicit_id.filter(|_| !opts.latest)
    {
        if let Some(found) = read_session_checkpoint(store.vault().root(), &project_id, target_id)
            .or_else(|| find_session_checkpoint_any_project(store.vault().root(), target_id))
        {
            (found, false)
        } else if let Some(fallback_cp) =
            read_checkpoint_from_transcript_roots(target_id, project_dir, &project_id, &opts.roots)
        {
            (fallback_cp, true)
        } else {
            return Err(format!("session '{target_id}' not found"));
        }
    } else {
        let candidates = list_sessions(store, project_dir, opts.scope, None, 20)?;
        let chosen_summary = pick_latest_prior_session(
            store.vault().root(),
            &candidates,
            opts.exclude_session_id.as_deref(),
        )
        .ok_or_else(|| {
            format!(
                "no recorded session found for project '{project_id}' (scope: {})",
                opts.scope.as_str()
            )
        })?;
        let found = read_session_checkpoint(
            store.vault().root(),
            &chosen_summary.project_id,
            &chosen_summary.session_id,
        )
        .or_else(|| {
            find_session_checkpoint_any_project(store.vault().root(), &chosen_summary.session_id)
        })
        .ok_or_else(|| {
            format!(
                "session '{}' checkpoint unreadable",
                chosen_summary.session_id
            )
        })?;
        (found, false)
    };

    if cp.project_id.is_none() {
        cp.project_id = Some(project_id);
    }

    // Attempt strictly read-only transcript fallback enrichment when checkpoint turns
    // are incomplete (legacy checkpoint, open turn without assistant output, or fewer
    // stored turns than requested).
    let mut enriched_from_transcript = from_fallback_only;
    if !from_fallback_only
        && should_try_transcript_enrichment(&cp, requested_turns)
        && enrich_checkpoint_from_transcript_readonly(&mut cp, project_dir, &opts.roots)
    {
        enriched_from_transcript = true;
    }

    Ok(render_session_read_result(
        &cp,
        requested_turns,
        max_chars,
        enriched_from_transcript,
    ))
}

fn pick_latest_prior_session<'a>(
    vault_root: &Path,
    candidates: &'a [SessionSummary],
    exclude_session_id: Option<&str>,
) -> Option<&'a SessionSummary> {
    let excluded_key = exclude_session_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(sanitize_session_key);

    let filtered: Vec<&SessionSummary> = candidates
        .iter()
        .filter(|s| {
            excluded_key
                .as_deref()
                .is_none_or(|ex| sanitize_session_key(&s.session_id) != ex)
        })
        .collect();

    if filtered.is_empty() {
        return None;
    }
    if filtered.len() == 1 {
        return Some(filtered[0]);
    }

    // If the newest candidate is a brand-new single-turn active prompt with no assistant
    // output, files, or tool activity (typically the caller's own turn 1 before `stop`),
    // prefer the immediately preceding session.
    let first = filtered[0];
    if first.status == "active" && first.turn_count <= 1 && first.touched_files.is_empty() {
        if let Some(cp) = read_session_checkpoint(vault_root, &first.project_id, &first.session_id)
        {
            if cp.last_assistant_summary.is_none()
                && cp.recent_tools.is_empty()
                && cp.turns.iter().all(|t| t.assistant_summary.is_none())
            {
                return Some(filtered[1]);
            }
        }
    }

    Some(first)
}

fn should_try_transcript_enrichment(cp: &SessionCheckpoint, requested_turns: usize) -> bool {
    if cp.turns.is_empty() {
        return true;
    }
    if cp.turns.iter().any(|t| t.assistant_summary.is_none()) {
        return true;
    }
    cp.turns.len() < requested_turns
}

fn enrich_checkpoint_from_transcript_readonly(
    cp: &mut SessionCheckpoint,
    fallback_project_dir: &Path,
    roots: &TranscriptRoots,
) -> bool {
    let effective_dir = cp
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| fallback_project_dir.to_path_buf());

    // 1. Try explicit transcript_path recorded on the checkpoint (JSONL only; never SQLite WAL).
    if let Some(tp) = cp.transcript_path.as_deref().map(Path::new) {
        if tp.is_file() && !is_sqlite_magic_file(tp) {
            let extracted = extract_turn_context_from_transcript(tp, &effective_dir);
            if merge_enrichment_into_checkpoint(cp, extracted.turns, &extracted.touched_files) {
                return true;
            }
        }
    }

    // 2. Try agent-specific read-only discovery roots.
    let agent = cp.agent.to_ascii_lowercase();
    if agent == "claude" || agent == "unknown" {
        if let Some(path) = find_claude_transcript_readonly(
            roots.claude_root.as_deref(),
            &cp.session_id,
            &effective_dir,
        ) {
            let extracted = extract_turn_context_from_transcript(&path, &effective_dir);
            if merge_enrichment_into_checkpoint(cp, extracted.turns, &extracted.touched_files) {
                return true;
            }
        }
    }

    if agent == "agy" || agent == "antigravity" || agent == "unknown" {
        if let Some(path) =
            find_antigravity_transcript_readonly(roots.agy_root.as_deref(), &cp.session_id)
        {
            let extracted = extract_turn_context_from_transcript(&path, &effective_dir);
            if merge_enrichment_into_checkpoint(cp, extracted.turns, &extracted.touched_files) {
                return true;
            }
        }
    }

    if agent == "opencode" || agent == "unknown" {
        if let Some((turns, files, _cwd, _updated)) = read_opencode_session_readonly(
            roots.opencode_root.as_deref(),
            &cp.session_id,
            &effective_dir,
        ) {
            if merge_enrichment_into_checkpoint(cp, turns, &files) {
                return true;
            }
        }
    }

    false
}

fn read_checkpoint_from_transcript_roots(
    session_id: &str,
    project_dir: &Path,
    project_id: &str,
    roots: &TranscriptRoots,
) -> Option<SessionCheckpoint> {
    if let Some(path) =
        find_claude_transcript_readonly(roots.claude_root.as_deref(), session_id, project_dir)
    {
        let extracted = extract_turn_context_from_transcript(&path, project_dir);
        if !extracted.turns.is_empty() {
            return Some(checkpoint_from_extracted(
                session_id,
                "claude",
                project_id,
                project_dir,
                Some(path.to_string_lossy().into_owned()),
                extracted.turns,
                extracted.touched_files,
                None,
            ));
        }
    }

    if let Some(path) = find_antigravity_transcript_readonly(roots.agy_root.as_deref(), session_id)
    {
        let extracted = extract_turn_context_from_transcript(&path, project_dir);
        if !extracted.turns.is_empty() {
            return Some(checkpoint_from_extracted(
                session_id,
                "agy",
                project_id,
                project_dir,
                Some(path.to_string_lossy().into_owned()),
                extracted.turns,
                extracted.touched_files,
                None,
            ));
        }
    }

    if let Some((turns, files, cwd, updated)) =
        read_opencode_session_readonly(roots.opencode_root.as_deref(), session_id, project_dir)
    {
        if !turns.is_empty() {
            let eff_dir = cwd
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_else(|| project_dir.to_path_buf());
            let eff_pid = resolve_project_id(&eff_dir);
            return Some(checkpoint_from_extracted(
                session_id, "opencode", &eff_pid, &eff_dir, None, turns, files, updated,
            ));
        }
    }

    None
}

#[allow(clippy::too_many_arguments)]
fn checkpoint_from_extracted(
    session_id: &str,
    agent: &str,
    project_id: &str,
    project_dir: &Path,
    transcript_path: Option<String>,
    turns: Vec<SessionTurn>,
    touched_files: Vec<String>,
    updated_override: Option<String>,
) -> SessionCheckpoint {
    let started_at = turns
        .first()
        .map(|t| t.ts.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| updated_override.clone())
        .unwrap_or_default();
    let updated_at = updated_override
        .or_else(|| {
            turns
                .iter()
                .rev()
                .find_map(|t| (!t.ts.is_empty()).then(|| t.ts.clone()))
        })
        .unwrap_or_else(|| started_at.clone());
    let status = if turns
        .last()
        .is_some_and(|t| t.effective_status() == "completed")
    {
        "completed"
    } else {
        "active"
    };
    let last_user_prompt = turns
        .iter()
        .rev()
        .find_map(|t| t.user_prompt.clone())
        .map(|s| truncate_chars(&s, 280));
    let last_assistant_summary = turns
        .iter()
        .rev()
        .find_map(|t| t.assistant_summary.clone())
        .map(|s| truncate_chars(&s, 400));

    SessionCheckpoint {
        session_id: session_id.to_owned(),
        agent: agent.to_owned(),
        event: status.to_owned(),
        project_id: Some(project_id.to_owned()),
        cwd: Some(project_dir.to_string_lossy().into_owned()),
        branch: None,
        status: status.to_owned(),
        started_at,
        updated_at,
        transcript_path,
        last_user_prompt,
        last_assistant_summary,
        touched_files,
        detected_preferences: Vec::new(),
        recent_tools: Vec::new(),
        turns,
    }
}

fn merge_enrichment_into_checkpoint(
    cp: &mut SessionCheckpoint,
    mut transcript_turns: Vec<SessionTurn>,
    transcript_files: &[String],
) -> bool {
    if transcript_turns.is_empty() {
        return false;
    }

    let existing = cp.effective_turns();
    let existing_total_chars: usize = existing.iter().map(turn_text_len).sum();
    let transcript_total_chars: usize = transcript_turns.iter().map(turn_text_len).sum();

    // Only replace/merge when the transcript genuinely adds turns, completes an open turn,
    // or provides fuller untruncated text.
    let existing_incomplete = existing.iter().any(|t| t.assistant_summary.is_none());
    let transcript_more_complete = transcript_turns.len() > existing.len()
        || transcript_total_chars > existing_total_chars
        || (existing_incomplete
            && transcript_turns
                .last()
                .is_some_and(|t| t.assistant_summary.is_some()));

    if !transcript_more_complete {
        return false;
    }

    // Carry over any per-turn PostToolUse tool summaries / files from matching existing turns.
    for t in &mut transcript_turns {
        if let Some(ex) =
            existing.iter().find(
                |ex| match (ex.user_prompt.as_deref(), t.user_prompt.as_deref()) {
                    (Some(a), Some(b)) => prompts_match(a, b),
                    _ => false,
                },
            )
        {
            if t.ts.is_empty() && !ex.ts.is_empty() {
                t.ts = ex.ts.clone();
            }
            for f in &ex.touched_files {
                if !t.touched_files.contains(f) && t.touched_files.len() < MAX_TURN_FILES {
                    t.touched_files.push(f.clone());
                }
            }
            for tool in &ex.tools {
                if !t.tools.contains(tool) && t.tools.len() < MAX_TURN_TOOLS {
                    t.tools.push(tool.clone());
                }
            }
        }
    }

    cp.turns = transcript_turns;
    for f in transcript_files {
        if !cp.touched_files.contains(f) {
            cp.touched_files.push(f.clone());
        }
    }
    true
}

fn turn_text_len(t: &SessionTurn) -> usize {
    t.user_prompt.as_deref().map_or(0, str::len)
        + t.assistant_summary.as_deref().map_or(0, str::len)
}

/// Strictly read-only lookup of a Claude Code transcript (`<claude_root>/projects/<enc>/<id>.jsonl`).
fn find_claude_transcript_readonly(
    claude_root: Option<&Path>,
    session_id: &str,
    project_dir: &Path,
) -> Option<PathBuf> {
    if !is_safe_session_filename(session_id) {
        return None;
    }
    let root = claude_root?;
    let projects_dir = root.join("projects");
    if !projects_dir.is_dir() {
        return None;
    }
    let file_name = format!("{session_id}.jsonl");

    // 1. Direct encoded project directory match.
    let encoded: String = project_dir
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    let direct = projects_dir.join(&encoded).join(&file_name);
    if direct.is_file() {
        return Some(direct);
    }

    // 2. Fallback scan across immediate project folders under `<claude_root>/projects/`.
    let entries = fs::read_dir(&projects_dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path().join(&file_name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Strictly read-only lookup of an Antigravity `transcript.jsonl`.
/// NEVER opens any SQLite/WAL database under `.gemini`.
fn find_antigravity_transcript_readonly(
    agy_root: Option<&Path>,
    session_id: &str,
) -> Option<PathBuf> {
    if !is_safe_session_filename(session_id) {
        return None;
    }
    let root = agy_root?;
    let path = root
        .join("brain")
        .join(session_id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    path.is_file().then_some(path)
}

type OpenCodeSessionPayload = (
    Vec<SessionTurn>,
    Vec<String>,
    Option<String>,
    Option<String>,
);

struct OpenCodeMessageParts {
    text_blocks: Vec<String>,
    tools: Vec<String>,
    files: Vec<String>,
}

fn collect_opencode_message_parts(
    parts: &[String],
    effective_dir: &Path,
    seen_all_files: &mut HashSet<String>,
    all_files: &mut Vec<String>,
) -> OpenCodeMessageParts {
    let mut text_blocks = Vec::new();
    let mut tools = Vec::new();
    let mut files = Vec::new();
    for raw_part in parts {
        let Ok(pv) = serde_json::from_str::<Value>(raw_part) else {
            continue;
        };
        match pv.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = pv.get("text").and_then(Value::as_str) {
                    let trimmed = t.trim();
                    if !trimmed.is_empty() {
                        text_blocks.push(trimmed.to_owned());
                    }
                }
            }
            Some("tool") => {
                extract_opencode_tool_part(
                    &pv,
                    effective_dir,
                    &mut tools,
                    &mut files,
                    seen_all_files,
                    all_files,
                );
            }
            _ => {}
        }
    }
    OpenCodeMessageParts {
        text_blocks,
        tools,
        files,
    }
}

fn extract_opencode_tool_part(
    pv: &Value,
    effective_dir: &Path,
    msg_tools: &mut Vec<String>,
    msg_files: &mut Vec<String>,
    seen_all_files: &mut HashSet<String>,
    all_files: &mut Vec<String>,
) {
    let Some(tool_name) = pv.get("tool").and_then(Value::as_str) else {
        return;
    };
    let input = pv.pointer("/state/input").or_else(|| pv.get("input"));
    let summary = match input
        .and_then(summarize_tool_input)
        .map(|s| redact_sensitive(&s))
        .and_then(|s| clean_snippet(&s, 80))
    {
        Some(inp) => format!("{tool_name}({inp})"),
        None => tool_name.to_owned(),
    };
    msg_tools.push(summary);
    if !matches!(
        tool_name.to_ascii_lowercase().as_str(),
        "edit" | "write" | "patch" | "edit_file" | "write_file"
    ) {
        return;
    }
    let Some(raw_path) = input
        .and_then(|v| {
            v.get("filePath")
                .or_else(|| v.get("file_path"))
                .or_else(|| v.get("path"))
        })
        .and_then(Value::as_str)
    else {
        return;
    };
    let rel = Path::new(raw_path)
        .strip_prefix(effective_dir)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| raw_path.to_owned());
    if !msg_files.contains(&rel) {
        msg_files.push(rel.clone());
    }
    if seen_all_files.insert(rel.clone()) {
        all_files.push(rel);
    }
}

fn apply_opencode_assistant_message(
    turns: &mut Vec<SessionTurn>,
    ts: String,
    joined_text: &str,
    msg_files: Vec<String>,
    msg_tools: Vec<String>,
) {
    if turns.is_empty() {
        turns.push(SessionTurn {
            ts,
            status: "open".to_owned(),
            user_prompt: None,
            assistant_summary: None,
            touched_files: Vec::new(),
            tools: Vec::new(),
        });
    }
    let Some(turn) = turns.last_mut() else {
        return;
    };
    if let Some(asst) = clean_turn_text(joined_text, MAX_TURN_ASSISTANT_CHARS) {
        let redacted = redact_sensitive(&asst);
        match &mut turn.assistant_summary {
            Some(existing) => {
                let combined = format!("{existing}\n\n{redacted}");
                *existing = truncate_markdown_chars(&combined, MAX_TURN_ASSISTANT_CHARS);
            }
            None => turn.assistant_summary = Some(redacted),
        }
        turn.status = "completed".to_owned();
    }
    for f in msg_files {
        if !turn.touched_files.contains(&f) && turn.touched_files.len() < MAX_TURN_FILES {
            turn.touched_files.push(f);
        }
    }
    for tool in msg_tools {
        if !turn.tools.contains(&tool) && turn.tools.len() < MAX_TURN_TOOLS {
            turn.tools.push(tool);
        }
    }
}

/// Strictly read-only lookup of an OpenCode session from `opencode.db` (`mode=ro`).
fn read_opencode_session_readonly(
    opencode_root: Option<&Path>,
    session_id: &str,
    project_dir: &Path,
) -> Option<OpenCodeSessionPayload> {
    let db_path = opencode_root?.join("opencode.db");
    if !db_path.is_file() {
        return None;
    }
    let db = Conn::open_readonly(&db_path).ok()?;

    let mut sess_stmt = db
        .prepare("SELECT directory, time_updated FROM session WHERE id = ?1 LIMIT 1")
        .ok()?;
    sess_stmt.bind_str(1, session_id).ok()?;
    if !sess_stmt.step().ok()? {
        return None;
    }
    let cwd = sess_stmt.text(0).filter(|s| !s.trim().is_empty());
    let updated_ms = sess_stmt.opt_i64(1).unwrap_or(0);
    let updated_rfc = (updated_ms > 0).then(|| epoch_ms_to_rfc3339(updated_ms));
    drop(sess_stmt);

    let effective_dir = cwd
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| project_dir.to_path_buf());

    let mut msg_stmt = db
        .prepare(
            "SELECT id, time_created, data FROM message WHERE session_id = ?1 ORDER BY time_created ASC, id ASC",
        )
        .ok()?;
    msg_stmt.bind_str(1, session_id).ok()?;
    let mut messages: Vec<(String, i64, String)> = Vec::new();
    while msg_stmt.step().ok()? {
        if let Some(id) = msg_stmt.text(0) {
            messages.push((
                id,
                msg_stmt.opt_i64(1).unwrap_or(0),
                msg_stmt.text(2).unwrap_or_default(),
            ));
        }
    }
    drop(msg_stmt);

    let mut part_stmt = db
        .prepare(
            "SELECT message_id, data FROM part WHERE session_id = ?1 ORDER BY time_created ASC, id ASC",
        )
        .ok()?;
    part_stmt.bind_str(1, session_id).ok()?;
    let mut parts_by_msg: HashMap<String, Vec<String>> = HashMap::new();
    while part_stmt.step().ok()? {
        if let (Some(mid), Some(data)) = (part_stmt.text(0), part_stmt.text(1)) {
            parts_by_msg.entry(mid).or_default().push(data);
        }
    }
    drop(part_stmt);

    let mut turns: Vec<SessionTurn> = Vec::new();
    let mut all_files: Vec<String> = Vec::new();
    let mut seen_all_files: HashSet<String> = HashSet::new();

    for (mid, created_ms, msg_json) in messages {
        let Ok(mv) = serde_json::from_str::<Value>(&msg_json) else {
            continue;
        };
        let role = mv.get("role").and_then(Value::as_str).unwrap_or("");
        let ts = if created_ms > 0 {
            epoch_ms_to_rfc3339(created_ms)
        } else {
            String::new()
        };
        let parts = parts_by_msg
            .get(mid.as_str())
            .map_or(&[][..], Vec::as_slice);
        let parsed = collect_opencode_message_parts(
            parts,
            &effective_dir,
            &mut seen_all_files,
            &mut all_files,
        );
        let joined_text = parsed.text_blocks.join("\n");
        if role == "user" {
            if let Some(prompt) = clean_turn_text(&joined_text, MAX_TURN_PROMPT_CHARS) {
                turns.push(SessionTurn {
                    ts,
                    status: "open".to_owned(),
                    user_prompt: Some(redact_sensitive(&prompt)),
                    assistant_summary: None,
                    touched_files: Vec::new(),
                    tools: Vec::new(),
                });
            }
        } else if role == "assistant" {
            apply_opencode_assistant_message(
                &mut turns,
                ts,
                &joined_text,
                parsed.files,
                parsed.tools,
            );
        }
    }

    Some((turns, all_files, cwd, updated_rfc))
}

fn epoch_ms_to_rfc3339(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn is_safe_session_filename(id: &str) -> bool {
    let t = id.trim();
    !t.is_empty() && !t.contains('/') && !t.contains('\\') && !t.contains("..") && !t.contains('\0')
}

fn is_sqlite_magic_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 16];
    f.read_exact(&mut header).is_ok() && &header == b"SQLite format 3\0"
}

fn render_session_read_header(
    cp: &SessionCheckpoint,
    project_id: &str,
    status: &str,
    total_turns: usize,
    selected_len: usize,
    enriched_from_transcript: bool,
) -> String {
    let mut header = String::new();
    header.push_str(&format!("# Session `{}`\n\n", cp.session_id));
    header.push_str(&format!("- Agent: {}\n", cp.agent));
    if !project_id.is_empty() {
        header.push_str(&format!("- Project: `{project_id}`\n"));
    }
    if let Some(cwd) = cp.cwd.as_deref().filter(|s| !s.trim().is_empty()) {
        header.push_str(&format!("- CWD: `{cwd}`\n"));
    }
    if let Some(branch) = cp.branch.as_deref().filter(|s| !s.trim().is_empty()) {
        header.push_str(&format!("- Branch: `{branch}`\n"));
    }
    header.push_str(&format!("- Status: {status}\n"));
    let started = cp.effective_started_at();
    if !started.is_empty() {
        header.push_str(&format!("- Started: {started}\n"));
    }
    if !cp.updated_at.is_empty() {
        header.push_str(&format!("- Updated: {}\n", cp.updated_at));
    }
    header.push_str(&format!(
        "- Turns: {total_turns} total (showing up to {selected_len})\n"
    ));
    if enriched_from_transcript {
        header.push_str("- Source: checkpoint + read-only transcript enrichment\n");
    } else {
        header.push_str("- Source: checkpoint\n");
    }
    header
}

fn render_session_read_meta_sections(cp: &SessionCheckpoint) -> String {
    let mut meta_sections = String::new();
    if !cp.touched_files.is_empty() {
        meta_sections.push_str("\n## Touched Files\n\n");
        for f in &cp.touched_files {
            meta_sections.push_str(&format!("- {}\n", redact_sensitive(f)));
        }
    }
    if !cp.detected_preferences.is_empty() {
        meta_sections.push_str("\n## Detected Preferences\n\n");
        for pref in &cp.detected_preferences {
            meta_sections.push_str(&format!("- {}\n", redact_sensitive(pref)));
        }
    }
    if !cp.recent_tools.is_empty() {
        meta_sections.push_str("\n## Recent Tools\n\n");
        for tool in &cp.recent_tools {
            let err = if tool.is_error { " [err]" } else { "" };
            let inp = tool
                .input
                .as_deref()
                .map(|s| format!(" ({})", redact_sensitive(s)))
                .unwrap_or_default();
            let out = tool
                .output
                .as_deref()
                .map(|s| format!(" -> {}", redact_sensitive(s)))
                .unwrap_or_default();
            meta_sections.push_str(&format!("- [{}] {}{err}{inp}{out}\n", tool.ts, tool.tool));
        }
    }
    meta_sections
}

fn render_session_read_result(
    cp: &SessionCheckpoint,
    requested_turns: usize,
    max_chars: usize,
    enriched_from_transcript: bool,
) -> SessionReadResult {
    let all_turns = cp.effective_turns();
    let total_turns = all_turns.len();
    let slice_start = total_turns.saturating_sub(requested_turns);
    let selected = &all_turns[slice_start..];
    let project_id = cp.project_id.clone().unwrap_or_default();
    let status = cp.effective_status().to_owned();

    let header = render_session_read_header(
        cp,
        &project_id,
        &status,
        total_turns,
        selected.len(),
        enriched_from_transcript,
    );
    let meta_sections = render_session_read_meta_sections(cp);

    // Reserve at least 65% of max_chars for chronological turns so metadata/tools
    // never crowd out the actual conversation context.
    let meta_budget = (max_chars / 3).max(600).min(max_chars);
    let mut out = String::with_capacity(max_chars.min(16_384));
    out.push_str(&truncate_markdown_chars(&header, meta_budget));
    let remaining_meta = meta_budget.saturating_sub(out.chars().count());
    if !meta_sections.is_empty() && remaining_meta > 32 {
        if meta_sections.chars().count() <= remaining_meta {
            out.push_str(&meta_sections);
        } else {
            out.push_str(&truncate_markdown_chars(&meta_sections, remaining_meta));
            out.push('\n');
        }
    }

    let turns_header = "\n## Turns (chronological)\n\n";
    let mut truncated = false;
    let mut returned_turns = 0usize;

    if !selected.is_empty() && out.chars().count() + turns_header.chars().count() + 32 < max_chars {
        out.push_str(turns_header);
        let turn_budget = max_chars.saturating_sub(out.chars().count());

        let rendered_turns: Vec<String> = selected
            .iter()
            .enumerate()
            .map(|(offset, turn)| format_session_turn_block(slice_start + offset + 1, turn))
            .collect();

        let mut chosen_rev: Vec<String> = Vec::new();
        let mut used = 0usize;
        for block in rendered_turns.iter().rev() {
            let len = block.chars().count();
            if used + len <= turn_budget {
                used += len;
                chosen_rev.push(block.clone());
            } else {
                truncated = true;
                if chosen_rev.is_empty() && turn_budget > 64 {
                    let note = "\n[... truncated to max_chars budget ...]\n";
                    let take = turn_budget.saturating_sub(note.chars().count());
                    let clipped: String = block.chars().take(take).collect();
                    chosen_rev.push(format!("{}{note}", clipped.trim_end()));
                }
                break;
            }
        }
        chosen_rev.reverse();
        returned_turns = chosen_rev.len();

        if truncated && returned_turns < selected.len() {
            let omitted = selected.len() - returned_turns;
            let notice = format!(
                "_Note: {omitted} earlier turn(s) omitted to stay within `max_chars={max_chars}`._\n\n"
            );
            if out.chars().count() + notice.chars().count() + used <= max_chars {
                out.push_str(&notice);
            }
        }
        for block in chosen_rev {
            out.push_str(&block);
        }
    } else if !selected.is_empty() {
        truncated = true;
    }

    if out.chars().count() > max_chars {
        out = truncate_markdown_chars(&out, max_chars);
        truncated = true;
    }
    let chars = out.chars().count();

    SessionReadResult {
        session_id: cp.session_id.clone(),
        project_id,
        agent: cp.agent.clone(),
        status,
        total_turns,
        returned_turns,
        enriched_from_transcript,
        chars,
        max_chars,
        truncated,
        rendered: out,
    }
}

/// Truncates Markdown text to at most `max_chars` characters while preserving newlines.
fn truncate_markdown_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    if max_chars <= 3 {
        return s.chars().take(max_chars).collect();
    }
    let limit = max_chars - 3;
    let cut: String = s.chars().take(limit).collect();
    let trimmed = cut.trim_end_matches([' ', '\t']);
    format!("{trimmed}...")
}

fn format_session_turn_block(turn_number: usize, turn: &SessionTurn) -> String {
    let mut out = String::new();
    let ts_part = if turn.ts.trim().is_empty() {
        String::new()
    } else {
        format!("{} · ", turn.ts.trim())
    };
    out.push_str(&format!(
        "### Turn {turn_number} ({ts_part}{})\n\n",
        turn.effective_status()
    ));
    if let Some(prompt) = turn
        .user_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str("**User:**\n");
        out.push_str(&redact_sensitive(prompt));
        out.push_str("\n\n");
    }
    if let Some(assistant) = turn
        .assistant_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str("**Assistant:**\n");
        out.push_str(&redact_sensitive(assistant));
        out.push_str("\n\n");
    }
    if !turn.touched_files.is_empty() {
        let files: Vec<String> = turn
            .touched_files
            .iter()
            .map(|f| redact_sensitive(f))
            .collect();
        out.push_str(&format!("**Files:** {}\n", files.join(", ")));
    }
    if !turn.tools.is_empty() {
        let tools: Vec<String> = turn.tools.iter().map(|t| redact_sensitive(t)).collect();
        out.push_str(&format!("**Tools:** {}\n", tools.join(", ")));
    }
    if !turn.touched_files.is_empty() || !turn.tools.is_empty() {
        out.push('\n');
    }
    out
}

/// Path matcher for `SessionScope::Workspace`, handling symlinks (e.g. macOS `/var` -> `/private/var`)
/// and enforcing component-boundary prefix matching (`Path::starts_with`).
struct WorkspaceBounds {
    raw: PathBuf,
    canonical: Option<PathBuf>,
}

impl WorkspaceBounds {
    fn new(workspace: &Path) -> Self {
        let canonical = fs::canonicalize(workspace).ok();
        Self {
            raw: workspace.to_path_buf(),
            canonical,
        }
    }

    fn contains(&self, candidate_cwd: &str) -> bool {
        let trimmed = candidate_cwd.trim();
        if trimmed.is_empty() {
            return false;
        }
        let cand_path = Path::new(trimmed);
        if cand_path.starts_with(&self.raw) {
            return true;
        }
        if let Some(canon_ws) = &self.canonical {
            if cand_path.starts_with(canon_ws) {
                return true;
            }
            if let Ok(canon_cand) = fs::canonicalize(cand_path) {
                if canon_cand.starts_with(canon_ws) || canon_cand.starts_with(&self.raw) {
                    return true;
                }
            }
        }
        false
    }
}

/// Returns the set of `project_id`s belonging to `workspace_dir` itself plus any
/// Git sub-repositories found up to [`WORKSPACE_SCAN_MAX_DEPTH`] levels below it.
/// Strictly read-only.
pub fn collect_workspace_project_ids(workspace_dir: &Path) -> HashSet<String> {
    let mut ids = HashSet::new();
    ids.insert(resolve_project_id(workspace_dir));
    scan_subrepo_project_ids(workspace_dir, 0, &mut ids);
    ids
}

fn scan_subrepo_project_ids(dir: &Path, depth: usize, out: &mut HashSet<String>) {
    if depth >= WORKSPACE_SCAN_MAX_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || is_ignored_workspace_dir(name) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        if path.join(".git").exists() {
            out.insert(resolve_project_id(&path));
            // Do not descend into sub-repositories' internal trees.
            continue;
        }
        scan_subrepo_project_ids(&path, depth + 1, out);
    }
}

fn is_ignored_workspace_dir(name: &str) -> bool {
    matches!(
        name,
        "node_modules"
            | "target"
            | "vendor"
            | "dist"
            | "build"
            | "out"
            | "__pycache__"
            | "venv"
            | "Pods"
    )
}
