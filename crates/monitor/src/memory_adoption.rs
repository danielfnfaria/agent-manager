//! Strictly read-only cross-reference scanner measuring memory tool adoption
//! across observed Claude Code, Antigravity CLI, and OpenCode sessions.
//!
//! Invariants:
//! - Opens agent session files strictly read-only (`File::open` and `ReadOnlyDb::open`).
//! - Never creates, modifies, or deletes anything under `~/.claude`,
//!   `~/.gemini/antigravity-cli`, or `~/.local/share/opencode`.
//! - Never opens any Antigravity SQLite WAL database; inspects only
//!   `history.jsonl` and `brain/<id>/.system_generated/logs/transcript.jsonl`.

use crate::discovery::{normalize_workspace, read_antigravity_history};
use crate::nodes_codex::{list_codex_rollout_files, read_codex_session_meta};
use crate::opencode::opencode_db_path;
use crate::sqlite_ro::ReadOnlyDb;
use crate::translation::antigravity::{is_valid_id, unwrap_json_string};
use crate::translation::codex::qualify_codex_tool_name;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Per-tool memory invocation counts observed in a single agent session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryToolCounts {
    pub brief: usize,
    pub search: usize,
    pub read: usize,
    pub write: usize,
    pub handoff: usize,
    pub total: usize,
}

impl MemoryToolCounts {
    fn bump(&mut self, canonical_tool: &str) {
        match canonical_tool {
            "memory_brief" => self.brief += 1,
            "memory_search" => self.search += 1,
            "memory_read" | "memory_sessions" | "memory_session_read" => self.read += 1,
            "memory_write" | "memory_feedback" => self.write += 1,
            "memory_handoff" => self.handoff += 1,
            _ => return,
        }
        self.total += 1;
    }
}

/// Memory adoption record for one observed agent session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedSessionAdoption {
    pub session_id: String,
    pub platform: String,
    pub workspace: Option<String>,
    pub project_id: Option<String>,
    pub modified_at: String,
    pub used_memory: bool,
    pub memory_calls: MemoryToolCounts,
}

/// Per-platform session adoption aggregates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlatformAdoptionSummary {
    pub platform: String,
    pub sessions_scanned: usize,
    pub sessions_using_memory: usize,
    pub adoption_rate_pct: Option<f64>,
    pub total_memory_calls: usize,
}

/// Full read-only session adoption report across Claude Code, Antigravity CLI, and OpenCode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionAdoptionReport {
    pub window_days: usize,
    pub sessions_scanned: usize,
    pub sessions_using_memory: usize,
    pub adoption_rate_pct: Option<f64>,
    pub by_platform: Vec<PlatformAdoptionSummary>,
    pub sessions: Vec<ObservedSessionAdoption>,
}

/// Scans recent sessions across the provided platform roots (strictly read-only)
/// and reports which sessions invoked `agent-memory` tools.
pub fn scan_memory_adoption(
    claude_root: Option<&Path>,
    agy_root: Option<&Path>,
    opencode_root: Option<&Path>,
    window_days: usize,
    max_per_platform: usize,
) -> SessionAdoptionReport {
    scan_memory_adoption_all(
        claude_root,
        agy_root,
        opencode_root,
        None,
        window_days,
        max_per_platform,
    )
}

/// Scans recent sessions across Claude Code, Antigravity CLI, OpenCode, and
/// Codex CLI roots (strictly read-only) and reports `agent-memory` tool adoption.
pub fn scan_memory_adoption_all(
    claude_root: Option<&Path>,
    agy_root: Option<&Path>,
    opencode_root: Option<&Path>,
    codex_root: Option<&Path>,
    window_days: usize,
    max_per_platform: usize,
) -> SessionAdoptionReport {
    let days = window_days.clamp(1, 365);
    let cap = max_per_platform.clamp(1, 500);
    let cutoff = DateTime::<Utc>::from(SystemTime::now()) - Duration::days(days as i64);

    let mut sessions = Vec::new();
    if let Some(root) = claude_root {
        sessions.extend(scan_claude_sessions(root, cutoff, cap));
    }
    if let Some(root) = agy_root {
        sessions.extend(scan_antigravity_sessions(root, cutoff, cap));
    }
    if let Some(root) = opencode_root {
        sessions.extend(scan_opencode_sessions(root, cutoff, cap));
    }
    if let Some(root) = codex_root {
        sessions.extend(scan_codex_sessions(root, cutoff, cap));
    }

    sessions.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });

    summarize_sessions(sessions, days)
}

/// Recomputes platform and overall adoption aggregates from a (possibly filtered)
/// list of observed sessions.
pub fn summarize_sessions(
    sessions: Vec<ObservedSessionAdoption>,
    window_days: usize,
) -> SessionAdoptionReport {
    let mut by_platform = Vec::with_capacity(4);
    for platform in ["claude", "agy", "opencode", "codex"] {
        let mut scanned = 0usize;
        let mut using = 0usize;
        let mut total_calls = 0usize;
        for s in &sessions {
            if s.platform == platform {
                scanned += 1;
                if s.used_memory {
                    using += 1;
                }
                total_calls += s.memory_calls.total;
            }
        }
        let rate = if scanned > 0 {
            Some(round1((using as f64 / scanned as f64) * 100.0))
        } else {
            None
        };
        by_platform.push(PlatformAdoptionSummary {
            platform: platform.to_owned(),
            sessions_scanned: scanned,
            sessions_using_memory: using,
            adoption_rate_pct: rate,
            total_memory_calls: total_calls,
        });
    }

    let sessions_scanned = sessions.len();
    let sessions_using_memory = sessions.iter().filter(|s| s.used_memory).count();
    let adoption_rate_pct = if sessions_scanned > 0 {
        Some(round1(
            (sessions_using_memory as f64 / sessions_scanned as f64) * 100.0,
        ))
    } else {
        None
    };

    SessionAdoptionReport {
        window_days,
        sessions_scanned,
        sessions_using_memory,
        adoption_rate_pct,
        by_platform,
        sessions,
    }
}

/// Maps any raw MCP tool identifier (bare or server-prefixed) to one of the
/// 8 canonical `agent-memory` tool names.
pub fn classify_memory_tool(raw_name: &str) -> Option<&'static str> {
    let trimmed = raw_name.trim().to_ascii_lowercase();
    [
        "memory_brief",
        "memory_search",
        "memory_read",
        "memory_write",
        "memory_handoff",
        "memory_feedback",
        "memory_sessions",
        "memory_session_read",
    ]
    .into_iter()
    .find(|&canonical| {
        trimmed == canonical
            || trimmed.ends_with(&format!("__{canonical}"))
            || trimmed.ends_with(&format!("_{canonical}"))
            || trimmed.ends_with(&format!(":{canonical}"))
            || trimmed.ends_with(&format!("/{canonical}"))
    })
}

// ---------------------------------------------------------------------------
// Claude Code (`~/.claude/projects/<encoded>/*.jsonl`)
// ---------------------------------------------------------------------------

fn scan_claude_sessions(
    claude_root: &Path,
    cutoff: DateTime<Utc>,
    cap: usize,
) -> Vec<ObservedSessionAdoption> {
    let projects_dir = claude_root.join("projects");
    let Ok(project_entries) = fs::read_dir(&projects_dir) else {
        return Vec::new();
    };

    let mut candidates: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in project_entries.flatten() {
        let proj_path = entry.path();
        if !proj_path.is_dir() {
            continue;
        }
        let Ok(files) = fs::read_dir(&proj_path) else {
            continue;
        };
        for f in files.flatten() {
            let path = f.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".jsonl") || name.starts_with("agent-") || !path.is_file() {
                continue;
            }
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let Ok(mtime) = meta.modified() else {
                continue;
            };
            let dt = DateTime::<Utc>::from(mtime);
            if dt >= cutoff {
                candidates.push((mtime, path));
            }
        }
    }

    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates.truncate(cap);

    candidates
        .into_iter()
        .map(|(mtime, path)| inspect_claude_transcript(&path, mtime))
        .collect()
}

fn inspect_claude_transcript(path: &Path, mtime: SystemTime) -> ObservedSessionAdoption {
    let session_id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_owned();
    let modified_at = DateTime::<Utc>::from(mtime).to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut workspace: Option<String> = None;
    let mut counts = MemoryToolCounts::default();

    if let Ok(file) = File::open(path) {
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let need_cwd = workspace.is_none() && line.contains("\"cwd\"");
            let maybe_memory = line.contains("memory_");
            if !need_cwd && !maybe_memory {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if workspace.is_none() {
                if let Some(cwd) = v
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    workspace = Some(normalize_workspace(cwd));
                }
            }
            if maybe_memory {
                if let Some(blocks) = v
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_array)
                {
                    for block in blocks {
                        if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                            if let Some(name) = block.get("name").and_then(Value::as_str) {
                                if let Some(canonical) = classify_memory_tool(name) {
                                    counts.bump(canonical);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    ObservedSessionAdoption {
        session_id,
        platform: "claude".to_owned(),
        workspace,
        project_id: None,
        modified_at,
        used_memory: counts.total > 0,
        memory_calls: counts,
    }
}

// ---------------------------------------------------------------------------
// Antigravity CLI (`~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/transcript.jsonl`)
// ---------------------------------------------------------------------------

fn scan_antigravity_sessions(
    agy_root: &Path,
    cutoff: DateTime<Utc>,
    cap: usize,
) -> Vec<ObservedSessionAdoption> {
    let brain_dir = agy_root.join("brain");
    let Ok(entries) = fs::read_dir(&brain_dir) else {
        return Vec::new();
    };

    let mut workspace_by_id: HashMap<String, String> = HashMap::new();
    if let Ok(history) = read_antigravity_history(agy_root) {
        for entry in history {
            if let Some(cid) = entry.conversation_id {
                workspace_by_id.insert(cid, normalize_workspace(&entry.workspace));
            }
        }
    }

    let mut candidates: Vec<(SystemTime, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let conv_dir = entry.path();
        if !conv_dir.is_dir() {
            continue;
        }
        let Some(conv_id) = conv_dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_valid_id(conv_id) {
            continue;
        }
        let transcript = conv_dir
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        if !transcript.is_file() {
            continue;
        }
        let Ok(meta) = fs::metadata(&transcript) else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        let dt = DateTime::<Utc>::from(mtime);
        if dt >= cutoff {
            candidates.push((mtime, conv_id.to_owned(), transcript));
        }
    }

    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates.truncate(cap);

    candidates
        .into_iter()
        .map(|(mtime, conv_id, transcript)| {
            let workspace = workspace_by_id.get(&conv_id).cloned();
            inspect_antigravity_transcript(&conv_id, &transcript, workspace, mtime)
        })
        .collect()
}

fn inspect_antigravity_transcript(
    conv_id: &str,
    path: &Path,
    workspace: Option<String>,
    mtime: SystemTime,
) -> ObservedSessionAdoption {
    let modified_at = DateTime::<Utc>::from(mtime).to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut counts = MemoryToolCounts::default();

    if let Ok(file) = File::open(path) {
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if !line.contains("memory_") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let tool_calls = v
                .get("tool_calls")
                .and_then(Value::as_array)
                .or_else(|| {
                    v.get("plannerResponse")
                        .and_then(|pr| pr.get("tool_calls").or_else(|| pr.get("toolCalls")))
                        .and_then(Value::as_array)
                })
                .or_else(|| v.get("toolCalls").and_then(Value::as_array));
            if let Some(calls) = tool_calls {
                for tc in calls {
                    let Some(name) = tc.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    if let Some(canonical) = classify_memory_tool(name) {
                        counts.bump(canonical);
                        continue;
                    }
                    // Handle generic MCP dispatchers (`call_mcp_tool` / `mcp_tool_call`).
                    if name.to_ascii_lowercase().contains("mcp") {
                        if let Some(inner) = extract_mcp_inner_tool_name(tc) {
                            if let Some(canonical) = classify_memory_tool(&inner) {
                                counts.bump(canonical);
                            }
                        }
                    }
                }
            }
        }
    }

    ObservedSessionAdoption {
        session_id: conv_id.to_owned(),
        platform: "agy".to_owned(),
        workspace,
        project_id: None,
        modified_at,
        used_memory: counts.total > 0,
        memory_calls: counts,
    }
}

fn extract_mcp_inner_tool_name(tc: &Value) -> Option<String> {
    const KEYS: [&str; 4] = ["tool_name", "ToolName", "toolName", "name"];

    if let Some(args_obj) = tc.get("args").and_then(Value::as_object) {
        for key in KEYS {
            if let Some(s) = args_obj.get(key).and_then(Value::as_str) {
                let unwrapped = unwrap_json_string(s);
                let trimmed = unwrapped.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    for raw_key in ["argsJson", "args_json", "args"] {
        if let Some(raw_json) = tc.get(raw_key).and_then(Value::as_str) {
            if let Ok(parsed) = serde_json::from_str::<Value>(raw_json) {
                for key in KEYS {
                    if let Some(s) = parsed.get(key).and_then(Value::as_str) {
                        let unwrapped = unwrap_json_string(s);
                        let trimmed = unwrapped.trim();
                        if !trimmed.is_empty() {
                            return Some(trimmed.to_owned());
                        }
                    }
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// OpenCode (`~/.local/share/opencode/opencode.db`, strictly read-only)
// ---------------------------------------------------------------------------

fn scan_opencode_sessions(
    opencode_root: &Path,
    cutoff: DateTime<Utc>,
    cap: usize,
) -> Vec<ObservedSessionAdoption> {
    let db_path = opencode_db_path(opencode_root);
    if !db_path.is_file() {
        return Vec::new();
    }
    let Ok(db) = ReadOnlyDb::open(&db_path) else {
        return Vec::new();
    };

    let cutoff_ms = cutoff.timestamp_millis();
    let Ok(mut stmt) = db.prepare(
        "SELECT id, directory, time_updated
         FROM session
         WHERE parent_id IS NULL AND time_updated >= ?1
         ORDER BY time_updated DESC
         LIMIT ?2",
    ) else {
        return Vec::new();
    };
    if stmt.bind_i64(1, cutoff_ms).is_err() || stmt.bind_i64(2, cap as i64).is_err() {
        return Vec::new();
    }

    let mut raw_sessions: Vec<(String, String, i64)> = Vec::new();
    while let Ok(true) = stmt.step() {
        if let (Some(id), Some(dir), Some(updated)) = (stmt.text(0), stmt.text(1), stmt.opt_i64(2))
        {
            raw_sessions.push((id, dir, updated));
        }
    }
    drop(stmt);

    let mut out = Vec::with_capacity(raw_sessions.len());
    for (id, dir, updated_ms) in raw_sessions {
        let mut counts = MemoryToolCounts::default();
        if let Ok(mut part_stmt) =
            db.prepare("SELECT data FROM part WHERE session_id = ?1 AND data LIKE '%memory_%'")
        {
            if part_stmt.bind_str(1, &id).is_ok() {
                while let Ok(true) = part_stmt.step() {
                    if let Some(raw) = part_stmt.text(0) {
                        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                            if v.get("type").and_then(Value::as_str) == Some("tool") {
                                if let Some(tool) = v.get("tool").and_then(Value::as_str) {
                                    if let Some(canonical) = classify_memory_tool(tool) {
                                        counts.bump(canonical);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let modified_at = epoch_ms_to_rfc3339(updated_ms);
        let workspace = if dir.trim().is_empty() {
            None
        } else {
            Some(normalize_workspace(&dir))
        };
        out.push(ObservedSessionAdoption {
            session_id: id,
            platform: "opencode".to_owned(),
            workspace,
            project_id: None,
            modified_at,
            used_memory: counts.total > 0,
            memory_calls: counts,
        });
    }

    out
}

// ---------------------------------------------------------------------------
// Codex CLI (`~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`)
// ---------------------------------------------------------------------------

fn scan_codex_sessions(
    codex_root: &Path,
    cutoff: DateTime<Utc>,
    cap: usize,
) -> Vec<ObservedSessionAdoption> {
    let sessions_dir = codex_root.join("sessions");
    let Ok(files) = list_codex_rollout_files(&sessions_dir) else {
        return Vec::new();
    };
    let mut candidates: Vec<(SystemTime, PathBuf, String, Option<String>)> = Vec::new();
    for path in files {
        let Ok(meta_fs) = fs::metadata(&path) else {
            continue;
        };
        let Ok(mtime) = meta_fs.modified() else {
            continue;
        };
        let dt = DateTime::<Utc>::from(mtime);
        if dt < cutoff {
            continue;
        }
        let Some(meta) = read_codex_session_meta(&path) else {
            continue;
        };
        if meta.is_subagent {
            continue;
        }
        let workspace = meta.cwd.map(|c| normalize_workspace(&c));
        candidates.push((mtime, path, meta.id, workspace));
    }

    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates.truncate(cap);

    candidates
        .into_iter()
        .map(|(mtime, path, session_id, workspace)| {
            inspect_codex_transcript(&path, session_id, workspace, mtime)
        })
        .collect()
}

fn inspect_codex_transcript(
    path: &Path,
    session_id: String,
    workspace: Option<String>,
    mtime: SystemTime,
) -> ObservedSessionAdoption {
    let modified_at = DateTime::<Utc>::from(mtime).to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut counts = MemoryToolCounts::default();

    if let Ok(file) = File::open(path) {
        let reader = BufReader::new(file);
        for line in reader.lines().map_while(Result::ok) {
            if !line.contains("memory_") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v.get("type").and_then(Value::as_str) != Some("response_item") {
                continue;
            }
            let Some(payload) = v.get("payload").and_then(Value::as_object) else {
                continue;
            };
            let ptype = payload.get("type").and_then(Value::as_str);
            if !matches!(ptype, Some("function_call" | "custom_tool_call")) {
                continue;
            }
            let Some(name) = payload.get("name").and_then(Value::as_str) else {
                continue;
            };
            let ns = payload.get("namespace").and_then(Value::as_str);
            let qualified = qualify_codex_tool_name(ns, name);
            if let Some(canonical) = classify_memory_tool(&qualified) {
                counts.bump(canonical);
            }
        }
    }

    ObservedSessionAdoption {
        session_id,
        platform: "codex".to_owned(),
        workspace,
        project_id: None,
        modified_at,
        used_memory: counts.total > 0,
        memory_calls: counts,
    }
}

fn epoch_ms_to_rfc3339(ms: i64) -> String {
    let dt = if ms >= 0 {
        DateTime::<Utc>::from(UNIX_EPOCH + std::time::Duration::from_millis(ms as u64))
    } else {
        DateTime::<Utc>::UNIX_EPOCH
    };
    dt.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}
