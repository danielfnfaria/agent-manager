//! Discovery of the target session (6.1, 6.2, 6.3). Read-only.
//!
//! Supports both Claude Code (`~/.claude`) and Antigravity CLI (`~/.gemini/antigravity-cli`).
//! Roots are parameters so tests pass fixture trees without touching `$HOME`.

use crate::nodes_codex::{
    find_new_codex_session, is_codex_rollout_path, list_codex_session_ids, read_codex_session_meta,
    resolve_codex,
};
use crate::opencode::{
    find_new_opencode_session, is_sqlite_file, list_opencode_session_ids, opencode_db_path,
    resolve_opencode,
};
use crate::translation::SourceKind;
use crate::translation::antigravity::is_valid_id;
use crate::translation::codex::parse_codex_rollout_filename_id;
use chrono::{DateTime, Utc};
use monitor_domain::{SessionId, SessionPlatform};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default Claude Code data root: `$CLAUDE_CONFIG_DIR` when set and non-empty,
/// else `$HOME/.claude`.
pub fn default_claude_root(
    home: Option<&Path>,
    claude_config_dir: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(dir) = claude_config_dir.filter(|p| !p.as_os_str().is_empty()) {
        return Some(dir.to_path_buf());
    }
    home.map(|h| h.join(".claude"))
}

/// Converts a working path into Claude Code's project directory name:
/// every non-alphanumeric (Unicode) character becomes `-`, one per character.
pub fn project_dir_name(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect()
}

/// Which source(s) discovery is allowed to inspect (`--source`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SourceChoice {
    #[default]
    Auto,
    Claude,
    Antigravity,
    OpenCode,
    Codex,
}

impl SourceChoice {
    /// Converts a concrete transcript [`SourceKind`] into its matching [`SourceChoice`].
    pub const fn from_source_kind(kind: SourceKind) -> Self {
        match kind {
            SourceKind::Claude => Self::Claude,
            SourceKind::Antigravity => Self::Antigravity,
            SourceKind::OpenCode => Self::OpenCode,
            SourceKind::Codex => Self::Codex,
        }
    }

    /// Converts a concrete [`SessionPlatform`] into its matching [`SourceChoice`].
    pub const fn from_platform(platform: SessionPlatform) -> Self {
        match platform {
            SessionPlatform::ClaudeCode => Self::Claude,
            SessionPlatform::Antigravity => Self::Antigravity,
            SessionPlatform::OpenCode => Self::OpenCode,
            SessionPlatform::Codex => Self::Codex,
        }
    }
}

/// What the user asked for, in order of precedence.
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub file: Option<PathBuf>,
    pub session: Option<String>,
    /// Working path of the project.
    pub project: Option<PathBuf>,
    pub current_dir: PathBuf,
}

/// Which precedence resolved the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precedence {
    ExplicitFile,
    SessionIdentifier,
    ProjectDirectory,
    CurrentDirectory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenSession {
    pub path: PathBuf,
    pub session: SessionId,
    pub precedence: Precedence,
    pub source: SourceKind,
    /// Workspace directory when known from discovery (Antigravity transcripts do
    /// not repeat `cwd` on every line).
    pub directory: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryError {
    /// Explicit target that does not exist: never falls back to another session.
    TargetNotFound {
        kind: &'static str,
        target: String,
        searched: PathBuf,
    },
    /// The target resolved, but there is no transcript in it.
    NoSession {
        searched: PathBuf,
    },
    /// It exists, but cannot be read.
    PermissionDenied {
        path: PathBuf,
    },
    Io {
        path: PathBuf,
        message: String,
    },
}

impl fmt::Display for DiscoveryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TargetNotFound {
                kind,
                target,
                searched,
            } => write!(
                f,
                "invalid target: {kind} '{target}' does not exist (searched in {})",
                searched.display()
            ),
            Self::NoSession { searched } => write!(
                f,
                "no session to observe (searched in {})",
                searched.display()
            ),
            Self::PermissionDenied { path } => {
                write!(f, "no read permission on {}", path.display())
            }
            Self::Io { path, message } => {
                write!(f, "error reading {}: {message}", path.display())
            }
        }
    }
}

impl std::error::Error for DiscoveryError {}

pub(crate) fn io_error(path: &Path, e: std::io::Error) -> DiscoveryError {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        DiscoveryError::PermissionDenied {
            path: path.to_path_buf(),
        }
    } else {
        DiscoveryError::Io {
            path: path.to_path_buf(),
            message: e.to_string(),
        }
    }
}

pub(crate) fn session_of_file(path: &Path) -> SessionId {
    SessionId::new(
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default(),
    )
}

/// Given `.../brain/<conv-id>/.system_generated/logs/transcript.jsonl`,
/// returns `Some((<root>, <conv-id>))`.
pub fn antigravity_parts_from_transcript(path: &Path) -> Option<(PathBuf, SessionId)> {
    let logs_dir = path.parent()?;
    if logs_dir.file_name().and_then(|n| n.to_str()) != Some("logs") {
        return None;
    }
    let sys_dir = logs_dir.parent()?;
    if sys_dir.file_name().and_then(|n| n.to_str()) != Some(".system_generated") {
        return None;
    }
    let conv_dir = sys_dir.parent()?;
    let id = conv_dir.file_name().and_then(|n| n.to_str())?;
    if !is_valid_id(id) {
        return None;
    }
    let brain_dir = conv_dir.parent()?;
    if brain_dir.file_name().and_then(|n| n.to_str()) != Some("brain") {
        return None;
    }
    let root = brain_dir.parent()?.to_path_buf();
    Some((root, SessionId::new(id)))
}

/// Detects whether a transcript file is OpenCode SQLite, Antigravity CLI, or
/// Claude Code format by inspecting its header/first line, falling back to path shape.
pub fn detect_format_of_file(path: &Path) -> SourceKind {
    if is_sqlite_file(path) {
        return SourceKind::OpenCode;
    }
    if let Ok(file) = File::open(path) {
        let reader = BufReader::new(file);
        for line in reader.lines().take(16).flatten() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                if v.get("step_index").is_some() && v.get("created_at").is_some() {
                    return SourceKind::Antigravity;
                }
                if let Some(kind) = v.get("type").and_then(Value::as_str) {
                    if matches!(
                        kind,
                        "USER_INPUT" | "PLANNER_RESPONSE" | "GENERIC" | "SYSTEM_MESSAGE"
                    ) {
                        return SourceKind::Antigravity;
                    }
                    if matches!(
                        kind,
                        "session_meta"
                            | "turn_context"
                            | "token_usage_record"
                            | "event_msg"
                            | "response_item"
                    ) {
                        return SourceKind::Codex;
                    }
                    if matches!(
                        kind,
                        "user"
                            | "assistant"
                            | "system"
                            | "agent-color"
                            | "custom-title"
                            | "agent-name"
                            | "ai-title"
                    ) {
                        return SourceKind::Claude;
                    }
                }
                if v.get("timestamp").is_some() {
                    return SourceKind::Claude;
                }
            }
            break;
        }
    }
    if antigravity_parts_from_transcript(path).is_some() {
        SourceKind::Antigravity
    } else if is_codex_rollout_path(path) {
        SourceKind::Codex
    } else {
        SourceKind::Claude
    }
}

/// Resolves a Claude Code transcript under `root` (`~/.claude`).
pub fn resolve(root: &Path, request: &Request) -> Result<ChosenSession, DiscoveryError> {
    resolve_claude(root, request)
}

/// Resolves a session when an explicit `--root` directory was given.
/// In `Auto` mode, inspects whether `root` looks like Claude Code (`projects/`),
/// Antigravity CLI (`brain/` or `history.jsonl`), OpenCode (`opencode.db`), or any combination.
pub fn resolve_with_root(
    root: &Path,
    choice: SourceChoice,
    request: &Request,
) -> Result<ChosenSession, DiscoveryError> {
    match choice {
        SourceChoice::Claude => resolve_claude(root, request),
        SourceChoice::Antigravity => resolve_antigravity(root, request),
        SourceChoice::OpenCode => resolve_opencode(root, request),
        SourceChoice::Codex => resolve_codex(root, request),
        SourceChoice::Auto => {
            if let Some(file) = request.file.as_deref() {
                return resolve_explicit_file(file, request, SourceChoice::Auto, Some(root));
            }
            let has_claude = root.join("projects").is_dir();
            let has_agy = root.join("brain").is_dir() || root.join("history.jsonl").is_file();
            let has_opencode = opencode_db_path(root).is_file();
            let has_codex = root.join("sessions").is_dir();
            if has_claude || has_agy || has_opencode || has_codex {
                resolve_all_sources(
                    has_claude.then_some(root),
                    has_agy.then_some(root),
                    has_opencode.then_some(root),
                    has_codex.then_some(root),
                    SourceChoice::Auto,
                    request,
                )
            } else {
                resolve_claude(root, request)
            }
        }
    }
}

/// Resolves a session across optional Claude Code and Antigravity CLI roots
/// according to `choice`.
pub fn resolve_multi(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    choice: SourceChoice,
    request: &Request,
) -> Result<ChosenSession, DiscoveryError> {
    resolve_all(claude_root, antigravity_root, None, choice, request)
}

/// Resolves a session across optional Claude Code, Antigravity CLI, and OpenCode
/// roots according to `choice`.
pub fn resolve_all(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    opencode_root: Option<&Path>,
    choice: SourceChoice,
    request: &Request,
) -> Result<ChosenSession, DiscoveryError> {
    resolve_all_sources(
        claude_root,
        antigravity_root,
        opencode_root,
        None,
        choice,
        request,
    )
}

/// Resolves a session across optional Claude Code, Antigravity CLI, OpenCode,
/// and Codex CLI roots according to `choice`.
pub fn resolve_all_sources(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    opencode_root: Option<&Path>,
    codex_root: Option<&Path>,
    choice: SourceChoice,
    request: &Request,
) -> Result<ChosenSession, DiscoveryError> {
    if let Some(file) = request.file.as_deref() {
        return resolve_explicit_file(file, request, choice, antigravity_root);
    }
    match choice {
        SourceChoice::Claude => match claude_root {
            Some(r) => resolve_claude(r, request),
            None => Err(DiscoveryError::NoSession {
                searched: PathBuf::from(".claude"),
            }),
        },
        SourceChoice::Antigravity => match antigravity_root {
            Some(r) => resolve_antigravity(r, request),
            None => Err(DiscoveryError::NoSession {
                searched: PathBuf::from(".gemini/antigravity-cli"),
            }),
        },
        SourceChoice::OpenCode => match opencode_root {
            Some(r) => resolve_opencode(r, request),
            None => Err(DiscoveryError::NoSession {
                searched: PathBuf::from(".local/share/opencode/opencode.db"),
            }),
        },
        SourceChoice::Codex => match codex_root {
            Some(r) => resolve_codex(r, request),
            None => Err(DiscoveryError::NoSession {
                searched: PathBuf::from(".codex/sessions"),
            }),
        },
        SourceChoice::Auto => {
            let results = [
                claude_root.map(|r| resolve_claude(r, request)),
                antigravity_root.map(|r| resolve_antigravity(r, request)),
                opencode_root.map(|r| resolve_opencode(r, request)),
                codex_root.map(|r| resolve_codex(r, request)),
            ];
            let mut best: Option<(ChosenSession, Option<SystemTime>)> = None;
            let mut first_perm: Option<DiscoveryError> = None;
            let mut combined_err: Option<DiscoveryError> = None;
            for res in results.into_iter().flatten() {
                match res {
                    Ok(chosen) => {
                        let mtime = file_mtime(&chosen.path);
                        let replace = match &best {
                            None => true,
                            Some((_, best_mtime)) => mtime > *best_mtime,
                        };
                        if replace {
                            best = Some((chosen, mtime));
                        }
                    }
                    Err(e @ DiscoveryError::PermissionDenied { .. }) => {
                        if first_perm.is_none() {
                            first_perm = Some(e);
                        }
                    }
                    Err(e) => {
                        combined_err = Some(match combined_err {
                            None => e,
                            Some(prev) => combine_errors(prev, e),
                        });
                    }
                }
            }
            if let Some((chosen, _)) = best {
                return Ok(chosen);
            }
            if let Some(perm) = first_perm {
                return Err(perm);
            }
            Err(combined_err.unwrap_or_else(|| DiscoveryError::NoSession {
                searched: PathBuf::from(
                    ".claude / .gemini/antigravity-cli / .local/share/opencode / .codex",
                ),
            }))
        }
    }
}

fn combine_errors(claude_err: DiscoveryError, agy_err: DiscoveryError) -> DiscoveryError {
    match (claude_err, agy_err) {
        (
            DiscoveryError::TargetNotFound {
                kind,
                target,
                searched: cs,
            },
            DiscoveryError::TargetNotFound { searched: as_, .. },
        ) => DiscoveryError::TargetNotFound {
            kind,
            target,
            searched: PathBuf::from(format!("{} and {}", cs.display(), as_.display())),
        },
        (
            DiscoveryError::NoSession { searched: cs },
            DiscoveryError::NoSession { searched: as_ },
        ) => DiscoveryError::NoSession {
            searched: PathBuf::from(format!("{} and {}", cs.display(), as_.display())),
        },
        (first, _) => first,
    }
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn resolve_explicit_file(
    file: &Path,
    request: &Request,
    choice: SourceChoice,
    antigravity_root: Option<&Path>,
) -> Result<ChosenSession, DiscoveryError> {
    match fs::metadata(file) {
        Ok(m) if m.is_file() => {}
        Ok(_) => {
            return Err(DiscoveryError::TargetNotFound {
                kind: "file",
                target: file.display().to_string(),
                searched: file.to_path_buf(),
            });
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(DiscoveryError::TargetNotFound {
                kind: "file",
                target: file.display().to_string(),
                searched: file.to_path_buf(),
            });
        }
        Err(e) => return Err(io_error(file, e)),
    }
    let source = match choice {
        SourceChoice::Auto => detect_format_of_file(file),
        SourceChoice::Claude => SourceKind::Claude,
        SourceChoice::Antigravity => SourceKind::Antigravity,
        SourceChoice::OpenCode => SourceKind::OpenCode,
        SourceChoice::Codex => SourceKind::Codex,
    };
    if source == SourceKind::OpenCode {
        let parent = file.parent().unwrap_or_else(|| Path::new("."));
        return resolve_opencode(parent, request);
    }
    let (session, directory) = if source == SourceKind::Antigravity {
        if let Some((inferred_root, id)) = antigravity_parts_from_transcript(file) {
            let dir = lookup_workspace_for_session(
                antigravity_root.unwrap_or(&inferred_root),
                id.as_str(),
            );
            (id, dir)
        } else {
            let id = session_of_file(file);
            let dir = antigravity_root.and_then(|r| lookup_workspace_for_session(r, id.as_str()));
            (id, dir)
        }
    } else if source == SourceKind::Codex {
        let meta = read_codex_session_meta(file);
        let id = meta
            .as_ref()
            .map(|m| SessionId::new(m.id.clone()))
            .or_else(|| {
                file.file_name()
                    .and_then(|n| n.to_str())
                    .and_then(parse_codex_rollout_filename_id)
                    .map(SessionId::new)
            })
            .unwrap_or_else(|| session_of_file(file));
        let dir = meta.and_then(|m| m.cwd);
        (id, dir)
    } else {
        (session_of_file(file), None)
    };
    Ok(ChosenSession {
        path: file.to_path_buf(),
        session,
        precedence: Precedence::ExplicitFile,
        source,
        directory,
    })
}

fn resolve_claude(root: &Path, request: &Request) -> Result<ChosenSession, DiscoveryError> {
    if let Some(file) = request.file.as_deref() {
        return resolve_explicit_file(file, request, SourceChoice::Claude, None);
    }
    let projects = root.join("projects");
    if let Some(id) = &request.session {
        let name = format!("{id}.jsonl");
        if is_valid_id(id) {
            for dir in list_directories(&projects)? {
                let candidate = dir.join(&name);
                if candidate.is_file() {
                    return Ok(ChosenSession {
                        path: candidate,
                        session: SessionId::new(id.clone()),
                        precedence: Precedence::SessionIdentifier,
                        source: SourceKind::Claude,
                        directory: None,
                    });
                }
            }
        }
        return Err(DiscoveryError::TargetNotFound {
            kind: "session",
            target: id.clone(),
            searched: projects,
        });
    }
    if let Some(project) = &request.project {
        let dir = projects.join(project_dir_name(&project.to_string_lossy()));
        if !dir.is_dir() {
            return Err(DiscoveryError::TargetNotFound {
                kind: "project directory",
                target: project.display().to_string(),
                searched: dir,
            });
        }
        return most_recent_claude(&dir, Precedence::ProjectDirectory);
    }
    let dir = projects.join(project_dir_name(&request.current_dir.to_string_lossy()));
    most_recent_claude(&dir, Precedence::CurrentDirectory)
}

/// Resolves an Antigravity CLI transcript under `root` (`~/.gemini/antigravity-cli`).
pub fn resolve_antigravity(
    root: &Path,
    request: &Request,
) -> Result<ChosenSession, DiscoveryError> {
    if let Some(file) = request.file.as_deref() {
        return resolve_explicit_file(file, request, SourceChoice::Antigravity, Some(root));
    }
    let brain = root.join("brain");
    if let Some(id) = &request.session {
        return resolve_antigravity_by_session(root, &brain, id);
    }

    let (target_dir, precedence, is_explicit_project) = match &request.project {
        Some(p) => (p.as_path(), Precedence::ProjectDirectory, true),
        None => (
            request.current_dir.as_path(),
            Precedence::CurrentDirectory,
            false,
        ),
    };
    let target_norm = normalize_workspace(&target_dir.to_string_lossy());
    let matched_ids = collect_antigravity_workspace_ids(root, &brain, &target_norm)?;

    let Some((path, id)) = newest_antigravity_transcript(root, matched_ids) else {
        return Err(if is_explicit_project {
            DiscoveryError::TargetNotFound {
                kind: "project directory",
                target: target_dir.display().to_string(),
                searched: brain,
            }
        } else {
            DiscoveryError::NoSession { searched: brain }
        });
    };

    Ok(ChosenSession {
        path,
        session: SessionId::new(id),
        precedence,
        source: SourceKind::Antigravity,
        directory: Some(target_norm),
    })
}

fn resolve_antigravity_by_session(
    root: &Path,
    brain: &Path,
    id: &str,
) -> Result<ChosenSession, DiscoveryError> {
    if is_valid_id(id) {
        let candidate = antigravity_transcript_path(root, id);
        match fs::metadata(&candidate) {
            Ok(m) if m.is_file() => {
                let directory = lookup_workspace_for_session(root, id);
                return Ok(ChosenSession {
                    path: candidate,
                    session: SessionId::new(id.to_owned()),
                    precedence: Precedence::SessionIdentifier,
                    source: SourceKind::Antigravity,
                    directory,
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(io_error(&candidate, e));
            }
            _ => {}
        }
    }
    Err(DiscoveryError::TargetNotFound {
        kind: "session",
        target: id.to_owned(),
        searched: brain.to_path_buf(),
    })
}

fn collect_antigravity_workspace_ids(
    root: &Path,
    brain: &Path,
    target_norm: &str,
) -> Result<HashSet<String>, DiscoveryError> {
    let history = read_antigravity_history(root)?;
    let mut matched_ids: HashSet<String> = HashSet::new();
    let mut pending_first_turns: Vec<(i64, String)> = Vec::new();
    for entry in &history {
        if normalize_workspace(&entry.workspace) != target_norm {
            continue;
        }
        if let Some(id) = &entry.conversation_id {
            if is_valid_id(id) {
                matched_ids.insert(id.clone());
            }
        } else if entry.entry_type.as_deref() != Some("slash_command") {
            if let (Some(ts_ms), Some(display)) = (entry.timestamp_ms, &entry.display) {
                if !display.is_empty() {
                    pending_first_turns.push((ts_ms, display.clone()));
                }
            }
        }
    }

    // Correlate brand-new 1-turn conversations whose first history.jsonl line
    // omitted `conversationId` (pitfall 2 in PLATAFORMA_ANTIGRAVITY.md).
    if !pending_first_turns.is_empty() {
        for dir in list_directories(brain)? {
            let Some(id) = dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_valid_id(id) || matched_ids.contains(id) {
                continue;
            }
            let transcript = antigravity_transcript_path(root, id);
            if matches_first_turn(&transcript, &pending_first_turns) {
                matched_ids.insert(id.to_owned());
            }
        }
    }
    Ok(matched_ids)
}

fn newest_antigravity_transcript(
    root: &Path,
    matched_ids: HashSet<String>,
) -> Option<(PathBuf, String)> {
    let mut best: Option<(SystemTime, PathBuf, String)> = None;
    for id in matched_ids {
        let path = antigravity_transcript_path(root, &id);
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        if best
            .as_ref()
            .is_none_or(|(m, p, _)| (mtime, &path) > (*m, p))
        {
            best = Some((mtime, path, id));
        }
    }
    best.map(|(_, path, id)| (path, id))
}

pub fn antigravity_transcript_path(root: &Path, id: &str) -> PathBuf {
    root.join("brain")
        .join(id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl")
}

pub(crate) fn normalize_workspace(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() && path.starts_with('/') {
        "/".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(crate) struct HistoryEntry {
    pub(crate) workspace: String,
    pub(crate) conversation_id: Option<String>,
    pub(crate) display: Option<String>,
    pub(crate) timestamp_ms: Option<i64>,
    pub(crate) entry_type: Option<String>,
}

pub(crate) fn read_antigravity_history(root: &Path) -> Result<Vec<HistoryEntry>, DiscoveryError> {
    let path = root.join("history.jsonl");
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_error(&path, e)),
    };
    let mut entries = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(workspace) = v.get("workspace").and_then(Value::as_str) else {
            continue;
        };
        entries.push(HistoryEntry {
            workspace: workspace.to_owned(),
            conversation_id: v
                .get("conversationId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            display: v.get("display").and_then(Value::as_str).map(str::to_owned),
            timestamp_ms: v.get("timestamp").and_then(Value::as_i64),
            entry_type: v.get("type").and_then(Value::as_str).map(str::to_owned),
        });
    }
    Ok(entries)
}

fn lookup_workspace_for_session(root: &Path, session_id: &str) -> Option<String> {
    let entries = read_antigravity_history(root).ok()?;
    let mut by_id: HashMap<&str, &str> = HashMap::new();
    for e in &entries {
        if let Some(id) = e.conversation_id.as_deref() {
            by_id.insert(id, e.workspace.as_str());
        }
    }
    if let Some(ws) = by_id.get(session_id) {
        return Some(normalize_workspace(ws));
    }
    // Fallback: correlate first-turn entry without conversationId.
    let transcript = antigravity_transcript_path(root, session_id);
    for e in &entries {
        if e.conversation_id.is_none() && e.entry_type.as_deref() != Some("slash_command") {
            if let (Some(ts), Some(disp)) = (e.timestamp_ms, e.display.as_deref()) {
                if matches_first_turn(&transcript, &[(ts, disp.to_owned())]) {
                    return Some(normalize_workspace(&e.workspace));
                }
            }
        }
    }
    None
}

/// Checks whether line 0 of `transcript` (`step_index: 0`, `USER_INPUT`) matches
/// any `(timestamp_ms, display)` candidate within ±2 seconds.
pub(crate) fn matches_first_turn(transcript: &Path, candidates: &[(i64, String)]) -> bool {
    let Ok(file) = File::open(transcript) else {
        return false;
    };
    let mut first_line = String::new();
    if BufReader::new(file)
        .read_line(&mut first_line)
        .ok()
        .unwrap_or(0)
        == 0
    {
        return false;
    }
    let Ok(v) = serde_json::from_str::<Value>(&first_line) else {
        return false;
    };
    if v.get("step_index").and_then(Value::as_u64) != Some(0)
        || v.get("type").and_then(Value::as_str) != Some("USER_INPUT")
    {
        return false;
    }
    let Some(created_at) = v
        .get("created_at")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc).timestamp_millis())
    else {
        return false;
    };
    let content = v.get("content").and_then(Value::as_str).unwrap_or("");
    candidates.iter().any(|(ts_ms, display)| {
        (created_at - ts_ms).abs() <= 2_000 && content.contains(display.as_str())
    })
}

pub(crate) fn list_directories(projects: &Path) -> Result<Vec<PathBuf>, DiscoveryError> {
    let entries = match fs::read_dir(projects) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_error(projects, e)),
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    Ok(dirs)
}

/// Most recently modified `*.jsonl` transcript (tie: greater name).
/// Only looks at the directory level: `subagents/` stays out.
fn most_recent_claude(dir: &Path, precedence: Precedence) -> Result<ChosenSession, DiscoveryError> {
    let none = || DiscoveryError::NoSession {
        searched: dir.to_path_buf(),
    };
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(none()),
        Err(e) => return Err(io_error(dir, e)),
    };
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if !path.is_file() {
            continue;
        }
        if best.as_ref().is_none_or(|(m, p)| (mtime, &path) > (*m, p)) {
            best = Some((mtime, path));
        }
    }
    let (_, path) = best.ok_or_else(none)?;
    Ok(ChosenSession {
        session: session_of_file(&path),
        path,
        precedence,
        source: SourceKind::Claude,
        directory: None,
    })
}

/// Filter options for waiting / new-session discovery (`--wait` and `--wait-new`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WaitFilter {
    /// When `true`, wait for a newly created/updated session rather than an existing one.
    pub wait_new: bool,
    /// Launch timestamp in Unix epoch milliseconds (`--after`).
    pub after_ms: Option<i64>,
    /// Pre-launch session IDs to ignore (`--exclude-session`).
    pub exclude_sessions: HashSet<String>,
}

fn system_time_to_epoch_ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn workspace_variants(dir: &Path) -> Vec<String> {
    let raw = normalize_workspace(&dir.to_string_lossy());
    let mut variants = vec![raw.clone()];
    if let Ok(canon) = fs::canonicalize(dir) {
        let c = normalize_workspace(&canon.to_string_lossy());
        if c != raw {
            variants.push(c);
        }
    }
    variants
}

fn claude_project_dirs(root: &Path, project_dir: &Path) -> Vec<PathBuf> {
    let projects = root.join("projects");
    let mut dirs = Vec::new();
    for variant in workspace_variants(project_dir) {
        let d = projects.join(project_dir_name(&variant));
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs
}

fn collect_antigravity_ids_for_workspace(
    root: &Path,
    project_dir: &Path,
) -> Result<Vec<(SystemTime, PathBuf, String)>, DiscoveryError> {
    let brain = root.join("brain");
    let variants = workspace_variants(project_dir);
    let history = read_antigravity_history(root)?;

    let mut matched_ids: HashSet<String> = HashSet::new();
    let mut pending_first_turns: Vec<(i64, String)> = Vec::new();
    for entry in &history {
        let ws = normalize_workspace(&entry.workspace);
        if !variants.iter().any(|v| v == &ws) {
            continue;
        }
        if let Some(id) = &entry.conversation_id {
            if is_valid_id(id) {
                matched_ids.insert(id.clone());
            }
        } else if entry.entry_type.as_deref() != Some("slash_command") {
            if let (Some(ts_ms), Some(display)) = (entry.timestamp_ms, &entry.display) {
                if !display.is_empty() {
                    pending_first_turns.push((ts_ms, display.clone()));
                }
            }
        }
    }

    if !pending_first_turns.is_empty() {
        for dir in list_directories(&brain)? {
            let Some(id) = dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_valid_id(id) || matched_ids.contains(id) {
                continue;
            }
            let transcript = antigravity_transcript_path(root, id);
            if matches_first_turn(&transcript, &pending_first_turns) {
                matched_ids.insert(id.to_owned());
            }
        }
    }

    let mut items = Vec::new();
    for id in matched_ids {
        let path = antigravity_transcript_path(root, &id);
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        items.push((mtime, path, id));
    }
    items.sort_by(|a, b| (b.0, &b.1).cmp(&(a.0, &a.1)));
    Ok(items)
}

/// Captures existing session IDs for `project_dir` (most recently modified first)
/// before launching an agent, so `--wait-new` can exclude pre-existing sessions.
/// Read-only; ignores missing roots/directories.
pub fn snapshot_session_ids(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    opencode_root: Option<&Path>,
    choice: SourceChoice,
    project_dir: &Path,
) -> Vec<String> {
    snapshot_session_ids_sources(
        claude_root,
        antigravity_root,
        opencode_root,
        None,
        choice,
        project_dir,
    )
}

/// Snapshots existing session IDs across Claude Code, Antigravity CLI, OpenCode,
/// and Codex CLI roots for `(choice, project_dir)`.
pub fn snapshot_session_ids_sources(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    opencode_root: Option<&Path>,
    codex_root: Option<&Path>,
    choice: SourceChoice,
    project_dir: &Path,
) -> Vec<String> {
    match choice {
        SourceChoice::Claude => {
            let Some(root) = claude_root else {
                return Vec::new();
            };
            let mut items: Vec<(SystemTime, String)> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for dir in claude_project_dirs(root, project_dir) {
                let Ok(entries) = fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.filter_map(Result::ok) {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("jsonl") || !path.is_file()
                    {
                        continue;
                    }
                    let id = session_of_file(&path).as_str().to_owned();
                    if id.is_empty() || !seen.insert(id.clone()) {
                        continue;
                    }
                    let mtime = entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(UNIX_EPOCH);
                    items.push((mtime, id));
                }
            }
            items.sort_by(|a, b| (b.0, &b.1).cmp(&(a.0, &a.1)));
            items.into_iter().map(|(_, id)| id).collect()
        }
        SourceChoice::Antigravity => {
            let Some(root) = antigravity_root else {
                return Vec::new();
            };
            collect_antigravity_ids_for_workspace(root, project_dir)
                .unwrap_or_default()
                .into_iter()
                .map(|(_, _, id)| id)
                .collect()
        }
        SourceChoice::OpenCode => {
            let Some(root) = opencode_root else {
                return Vec::new();
            };
            list_opencode_session_ids(root, project_dir).unwrap_or_default()
        }
        SourceChoice::Codex => {
            let Some(root) = codex_root else {
                return Vec::new();
            };
            list_codex_session_ids(root, project_dir)
        }
        SourceChoice::Auto => {
            let mut combined = Vec::new();
            let mut seen = HashSet::new();
            for src in [
                SourceChoice::Claude,
                SourceChoice::Antigravity,
                SourceChoice::OpenCode,
                SourceChoice::Codex,
            ] {
                for id in snapshot_session_ids_sources(
                    claude_root,
                    antigravity_root,
                    opencode_root,
                    codex_root,
                    src,
                    project_dir,
                ) {
                    if seen.insert(id.clone()) {
                        combined.push(id);
                    }
                }
            }
            combined
        }
    }
}

/// Parses the creation timestamp (epoch ms) of line 0 (`step_index: 0`) of an
/// Antigravity transcript, if present.
fn antigravity_first_turn_created_at_ms(transcript: &Path) -> Option<i64> {
    let file = File::open(transcript).ok()?;
    let mut first_line = String::new();
    if BufReader::new(file).read_line(&mut first_line).ok()? == 0 {
        return None;
    }
    let v = serde_json::from_str::<Value>(&first_line).ok()?;
    v.get("created_at")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc).timestamp_millis())
}

/// Maximum number of lines inspected near the top of a Claude Code JSONL
/// transcript to locate its first RFC3339 `"timestamp"`. Recent Claude Code
/// versions write several metadata header lines (`mode`, `permission-mode`,
/// `session-owner`, `atis-latch`, `api-request-route`, `file-history-snapshot`,
/// etc.) before the first timestamped `user` record.
const CLAUDE_TIMESTAMP_PEEK_LINES: usize = 64;

/// Parses the first RFC3339 `"timestamp"` (epoch ms) near the top of a Claude
/// Code JSONL transcript, if present.
fn claude_first_timestamp_ms(transcript: &Path) -> Option<i64> {
    let file = File::open(transcript).ok()?;
    let reader = BufReader::new(file);
    for line in reader
        .lines()
        .take(CLAUDE_TIMESTAMP_PEEK_LINES)
        .map_while(Result::ok)
    {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(ms) = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc).timestamp_millis())
        {
            return Some(ms);
        }
    }
    None
}

fn find_new_claude_session(
    root: &Path,
    project_dir: &Path,
    filter: &WaitFilter,
) -> Result<Option<(ChosenSession, SystemTime)>, DiscoveryError> {
    let grace_ms = if filter.exclude_sessions.is_empty() {
        0
    } else {
        2_000
    };
    let require_created = !filter.exclude_sessions.is_empty();
    let mut best: Option<(SystemTime, PathBuf, String)> = None;
    for dir in claude_project_dirs(root, project_dir) {
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(io_error(&dir, e)),
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") || !path.is_file() {
                continue;
            }
            let id = session_of_file(&path).as_str().to_owned();
            if id.is_empty() || filter.exclude_sessions.contains(&id) {
                continue;
            }
            let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) else {
                continue;
            };
            if let Some(t0) = filter.after_ms {
                let threshold = t0.saturating_sub(grace_ms);
                if system_time_to_epoch_ms(mtime) < threshold {
                    continue;
                }
                if require_created {
                    if let Some(created_ms) = claude_first_timestamp_ms(&path) {
                        if created_ms < threshold {
                            continue;
                        }
                    }
                }
            }
            if best
                .as_ref()
                .is_none_or(|(m, p, _)| (mtime, &path) > (*m, p))
            {
                best = Some((mtime, path, id));
            }
        }
    }
    Ok(best.map(|(mtime, path, id)| {
        (
            ChosenSession {
                path,
                session: SessionId::new(id),
                precedence: Precedence::ProjectDirectory,
                source: SourceKind::Claude,
                directory: None,
            },
            mtime,
        )
    }))
}

fn find_new_antigravity_session(
    root: &Path,
    project_dir: &Path,
    filter: &WaitFilter,
) -> Result<Option<(ChosenSession, SystemTime)>, DiscoveryError> {
    let grace_ms = if filter.exclude_sessions.is_empty() {
        0
    } else {
        2_000
    };
    let require_created = !filter.exclude_sessions.is_empty();
    let items = collect_antigravity_ids_for_workspace(root, project_dir)?;
    let target_norm = normalize_workspace(&project_dir.to_string_lossy());
    for (mtime, path, id) in items {
        if filter.exclude_sessions.contains(&id) {
            continue;
        }
        if let Some(t0) = filter.after_ms {
            let threshold = t0.saturating_sub(grace_ms);
            if system_time_to_epoch_ms(mtime) < threshold {
                continue;
            }
            if require_created {
                if let Some(created_ms) = antigravity_first_turn_created_at_ms(&path) {
                    if created_ms < threshold {
                        continue;
                    }
                }
            }
        }
        return Ok(Some((
            ChosenSession {
                path,
                session: SessionId::new(id),
                precedence: Precedence::ProjectDirectory,
                source: SourceKind::Antigravity,
                directory: Some(target_norm),
            },
            mtime,
        )));
    }
    Ok(None)
}

/// Non-failing poll helper for waiting mode with an explicit `--root`.
/// Returns `Ok(None)` while no matching session exists yet, propagating real I/O
/// or permission errors.
pub fn try_resolve_waiting_with_root(
    root: &Path,
    choice: SourceChoice,
    request: &Request,
    filter: &WaitFilter,
) -> Result<Option<ChosenSession>, DiscoveryError> {
    if !filter.wait_new {
        return match resolve_with_root(root, choice, request) {
            Ok(chosen) => Ok(Some(chosen)),
            Err(DiscoveryError::NoSession { .. } | DiscoveryError::TargetNotFound { .. }) => {
                Ok(None)
            }
            Err(e) => Err(e),
        };
    }
    match choice {
        SourceChoice::Claude => try_resolve_waiting_sources(
            Some(root),
            None,
            None,
            None,
            SourceChoice::Claude,
            request,
            filter,
        ),
        SourceChoice::Antigravity => try_resolve_waiting_sources(
            None,
            Some(root),
            None,
            None,
            SourceChoice::Antigravity,
            request,
            filter,
        ),
        SourceChoice::OpenCode => try_resolve_waiting_sources(
            None,
            None,
            Some(root),
            None,
            SourceChoice::OpenCode,
            request,
            filter,
        ),
        SourceChoice::Codex => try_resolve_waiting_sources(
            None,
            None,
            None,
            Some(root),
            SourceChoice::Codex,
            request,
            filter,
        ),
        SourceChoice::Auto => try_resolve_waiting_sources(
            Some(root),
            Some(root),
            Some(root),
            Some(root),
            SourceChoice::Auto,
            request,
            filter,
        ),
    }
}

/// Non-failing poll helper for waiting mode across optional Claude, Antigravity,
/// and OpenCode roots.
pub fn try_resolve_waiting_all(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    opencode_root: Option<&Path>,
    choice: SourceChoice,
    request: &Request,
    filter: &WaitFilter,
) -> Result<Option<ChosenSession>, DiscoveryError> {
    try_resolve_waiting_sources(
        claude_root,
        antigravity_root,
        opencode_root,
        None,
        choice,
        request,
        filter,
    )
}

/// Non-failing poll helper for waiting mode across optional Claude, Antigravity,
/// OpenCode, and Codex roots.
pub fn try_resolve_waiting_sources(
    claude_root: Option<&Path>,
    antigravity_root: Option<&Path>,
    opencode_root: Option<&Path>,
    codex_root: Option<&Path>,
    choice: SourceChoice,
    request: &Request,
    filter: &WaitFilter,
) -> Result<Option<ChosenSession>, DiscoveryError> {
    if !filter.wait_new {
        return match resolve_all_sources(
            claude_root,
            antigravity_root,
            opencode_root,
            codex_root,
            choice,
            request,
        ) {
            Ok(chosen) => Ok(Some(chosen)),
            Err(DiscoveryError::NoSession { .. } | DiscoveryError::TargetNotFound { .. }) => {
                Ok(None)
            }
            Err(e) => Err(e),
        };
    }

    let target_dir = request.project.as_deref().unwrap_or(&request.current_dir);

    match choice {
        SourceChoice::Claude => match claude_root {
            Some(r) => Ok(find_new_claude_session(r, target_dir, filter)?.map(|(c, _)| c)),
            None => Ok(None),
        },
        SourceChoice::Antigravity => match antigravity_root {
            Some(r) => Ok(find_new_antigravity_session(r, target_dir, filter)?.map(|(c, _)| c)),
            None => Ok(None),
        },
        SourceChoice::OpenCode => match opencode_root {
            Some(r) => {
                find_new_opencode_session(r, target_dir, filter.after_ms, &filter.exclude_sessions)
            }
            None => Ok(None),
        },
        SourceChoice::Codex => match codex_root {
            Some(r) => Ok(find_new_codex_session(r, target_dir, filter)?.map(|(c, _)| c)),
            None => Ok(None),
        },
        SourceChoice::Auto => {
            let mut best: Option<(ChosenSession, SystemTime)> = None;
            if let Some(r) = claude_root {
                if let Some((c, mtime)) = find_new_claude_session(r, target_dir, filter)? {
                    best = Some((c, mtime));
                }
            }
            if let Some(r) = antigravity_root {
                if let Some((c, mtime)) = find_new_antigravity_session(r, target_dir, filter)? {
                    if best.as_ref().is_none_or(|(_, bm)| mtime > *bm) {
                        best = Some((c, mtime));
                    }
                }
            }
            if let Some(r) = opencode_root {
                if let Some(c) = find_new_opencode_session(
                    r,
                    target_dir,
                    filter.after_ms,
                    &filter.exclude_sessions,
                )? {
                    let mtime = file_mtime(&c.path).unwrap_or(UNIX_EPOCH);
                    if best.as_ref().is_none_or(|(_, bm)| mtime > *bm) {
                        best = Some((c, mtime));
                    }
                }
            }
            if let Some(r) = codex_root {
                if let Some((c, mtime)) = find_new_codex_session(r, target_dir, filter)? {
                    if best.as_ref().is_none_or(|(_, bm)| mtime > *bm) {
                        best = Some((c, mtime));
                    }
                }
            }
            Ok(best.map(|(c, _)| c))
        }
    }
}

/// Grace tolerance (ms) applied when setting `FollowTracker::after_ms`, covering
/// fast `/clear` transitions and Antigravity 1-turn `history.jsonl` timestamp alignment.
const FOLLOW_TOLERANCE_MS: u64 = 2_000;

fn current_epoch_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// Strictly read-only in-memory session tracker for `--follow`.
///
/// Snapshots every pre-existing session ID for `(source, project_dir)` into an
/// unbounded `HashSet<String>` (no CLI argument cap) so sibling sessions in the
/// same workspace are never falsely jumped to, while brand-new sessions created
/// after `/clear` or `/new` are detected cleanly across Claude Code,
/// Antigravity CLI, and OpenCode.
#[derive(Debug, Clone)]
pub struct FollowTracker {
    claude_root: Option<PathBuf>,
    antigravity_root: Option<PathBuf>,
    opencode_root: Option<PathBuf>,
    codex_root: Option<PathBuf>,
    source: SourceChoice,
    project_dir: PathBuf,
    seen_sessions: HashSet<String>,
    after_ms: u64,
}

/// Configuration for constructing a [`FollowTracker`].
#[derive(Debug, Clone)]
pub struct FollowTrackerConfig {
    pub claude_root: Option<PathBuf>,
    pub antigravity_root: Option<PathBuf>,
    pub opencode_root: Option<PathBuf>,
    pub codex_root: Option<PathBuf>,
    pub source: SourceChoice,
    pub project_dir: PathBuf,
    pub initial_excludes: Vec<String>,
    pub initial_session_id: Option<String>,
    pub now_ms: u64,
}

impl FollowTracker {
    /// Creates a new read-only tracker from `config`, snapshotting all pre-existing
    /// session IDs for `(source, project_dir)` alongside `initial_excludes` and
    /// `initial_session_id`.
    pub fn from_config(config: FollowTrackerConfig) -> Self {
        let mut seen_sessions: HashSet<String> = snapshot_session_ids_sources(
            config.claude_root.as_deref(),
            config.antigravity_root.as_deref(),
            config.opencode_root.as_deref(),
            config.codex_root.as_deref(),
            config.source,
            &config.project_dir,
        )
        .into_iter()
        .collect();
        for id in config.initial_excludes {
            if !id.is_empty() {
                seen_sessions.insert(id);
            }
        }
        if let Some(id) = config.initial_session_id {
            if !id.is_empty() {
                seen_sessions.insert(id);
            }
        }
        Self {
            claude_root: config.claude_root,
            antigravity_root: config.antigravity_root,
            opencode_root: config.opencode_root,
            codex_root: config.codex_root,
            source: config.source,
            project_dir: config.project_dir,
            seen_sessions,
            after_ms: config.now_ms.saturating_sub(FOLLOW_TOLERANCE_MS),
        }
    }

    /// Creates a new read-only tracker, snapshotting all pre-existing session IDs
    /// for `(source, project_dir)` alongside `initial_excludes` and `initial_session_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        claude_root: Option<PathBuf>,
        antigravity_root: Option<PathBuf>,
        opencode_root: Option<PathBuf>,
        source: SourceChoice,
        project_dir: PathBuf,
        initial_excludes: &[String],
        initial_session_id: Option<&str>,
        now_ms: u64,
    ) -> Self {
        Self::new_sources(
            claude_root,
            antigravity_root,
            opencode_root,
            None,
            source,
            project_dir,
            initial_excludes,
            initial_session_id,
            now_ms,
        )
    }

    /// Creates a new read-only tracker covering Claude Code, Antigravity CLI,
    /// OpenCode, and Codex CLI roots.
    #[allow(clippy::too_many_arguments)]
    pub fn new_sources(
        claude_root: Option<PathBuf>,
        antigravity_root: Option<PathBuf>,
        opencode_root: Option<PathBuf>,
        codex_root: Option<PathBuf>,
        source: SourceChoice,
        project_dir: PathBuf,
        initial_excludes: &[String],
        initial_session_id: Option<&str>,
        now_ms: u64,
    ) -> Self {
        Self::from_config(FollowTrackerConfig {
            claude_root,
            antigravity_root,
            opencode_root,
            codex_root,
            source,
            project_dir,
            initial_excludes: initial_excludes.to_vec(),
            initial_session_id: initial_session_id.map(str::to_owned),
            now_ms,
        })
    }

    /// Records a newly attached session ID and advances `after_ms` with tolerance,
    /// preserving all previously seen sibling session IDs.
    pub fn record_attached(&mut self, session_id: &str, now_ms: u64) {
        if !session_id.is_empty() {
            self.seen_sessions.insert(session_id.to_owned());
        }
        self.after_ms = now_ms.saturating_sub(FOLLOW_TOLERANCE_MS);
    }

    /// Narrows `SourceChoice::Auto` to a concrete source once a session attaches,
    /// so following one agent never jumps to an unrelated agent in the same directory.
    pub fn pin_source(&mut self, source: SourceChoice) {
        if self.source == SourceChoice::Auto && source != SourceChoice::Auto {
            self.source = source;
        }
    }

    /// Convenience wrapper around [`Self::pin_source`] using a [`SourceKind`].
    pub fn pin_source_from_kind(&mut self, kind: SourceKind) {
        self.pin_source(SourceChoice::from_source_kind(kind));
    }

    /// Convenience wrapper around [`Self::pin_source`] using a [`SessionPlatform`].
    pub fn pin_source_from_platform(&mut self, platform: SessionPlatform) {
        self.pin_source(SourceChoice::from_platform(platform));
    }

    /// Removes `session_id` from `seen_sessions` so a transient attach failure
    /// (e.g. file not yet readable) can be retried on the next poll tick.
    pub fn unsee(&mut self, session_id: &str) {
        self.seen_sessions.remove(session_id);
    }

    pub fn source(&self) -> SourceChoice {
        self.source
    }

    pub fn seen_sessions(&self) -> &HashSet<String> {
        &self.seen_sessions
    }

    pub fn after_ms(&self) -> u64 {
        self.after_ms
    }

    /// Polls for a brand-new unseen session in `project_dir` using the current wall clock.
    pub fn poll_next(&mut self) -> Result<Option<ChosenSession>, String> {
        self.poll_next_at(current_epoch_ms_u64())
    }

    /// Polls for a brand-new unseen session in `project_dir`, advancing `after_ms`
    /// relative to `now_ms` when a new session is detected.
    pub fn poll_next_at(&mut self, now_ms: u64) -> Result<Option<ChosenSession>, String> {
        let request = Request {
            project: Some(self.project_dir.clone()),
            current_dir: self.project_dir.clone(),
            ..Request::default()
        };
        let filter = WaitFilter {
            wait_new: true,
            after_ms: i64::try_from(self.after_ms).ok(),
            exclude_sessions: self.seen_sessions.clone(),
        };
        let found = try_resolve_waiting_sources(
            self.claude_root.as_deref(),
            self.antigravity_root.as_deref(),
            self.opencode_root.as_deref(),
            self.codex_root.as_deref(),
            self.source,
            &request,
            &filter,
        )
        .map_err(|e| e.to_string())?;

        let Some(chosen) = found else {
            return Ok(None);
        };
        if self.seen_sessions.contains(chosen.session.as_str()) {
            return Ok(None);
        }
        self.seen_sessions
            .insert(chosen.session.as_str().to_owned());
        self.pin_source_from_kind(chosen.source);
        self.after_ms = self
            .after_ms
            .max(now_ms.saturating_sub(FOLLOW_TOLERANCE_MS));
        Ok(Some(chosen))
    }
}
