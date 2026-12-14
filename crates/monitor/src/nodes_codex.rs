//! Strictly read-only Codex CLI session discovery, auto-discovery probing,
//! nested subagent tracking, and `session_index.jsonl` title watching.
//!
//! Codex stores interactive and subagent transcripts as JSONL rollouts under:
//! `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<timestamp>-<id>.jsonl`
//! (defaulting to `~/.codex/sessions/...`).
//!
//! Subagent rollouts share `payload.session_id` with their root session and
//! declare `parent_thread_id`, `depth`, `agent_path`, `agent_nickname`, and
//! `subagent_history_start_ordinal` on line 1 (`session_meta`).

use crate::discovery::{
    ChosenSession, DiscoveryError, Precedence, Request, WaitFilter, io_error, normalize_workspace,
};
use crate::nodes::DiscoveredNode;
use crate::translation::SourceKind;
use crate::translation::codex::{
    CodexSessionMeta, CodexSignal, parse_codex_rollout_filename_id, parse_codex_session_meta_line,
};
use chrono::{DateTime, Utc};
use monitor_domain::{AgentId, AgentMeta, AgentNode, Origin, SessionId, ToolUseId};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Default Codex data root: `$CODEX_HOME` when set and non-empty, else `$HOME/.codex`.
pub fn default_codex_root(home: Option<&Path>, codex_home: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = codex_home.filter(|p| !p.as_os_str().is_empty()) {
        return Some(dir.to_path_buf());
    }
    home.map(|h| h.join(".codex"))
}

/// Given a Codex rollout transcript path (`<root>/sessions/YYYY/MM/DD/rollout-*.jsonl`),
/// returns `<root>` if a `"sessions"` ancestor exists.
pub fn codex_root_from_transcript(path: &Path) -> Option<PathBuf> {
    let mut cur = path.parent();
    while let Some(dir) = cur {
        if dir.file_name().and_then(|n| n.to_str()) == Some("sessions") {
            return dir.parent().map(Path::to_path_buf);
        }
        cur = dir.parent();
    }
    None
}

/// Returns `true` when `path` looks like a Codex rollout file (`rollout-*.jsonl`).
pub fn is_codex_rollout_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(".jsonl"))
}

/// Reads only the first non-empty line of a Codex rollout JSONL file and parses
/// its `session_meta` header. Strictly read-only.
pub fn read_codex_session_meta(path: &Path) -> Option<CodexSessionMeta> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);
    for line in reader.lines().take(4).map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        return parse_codex_session_meta_line(trimmed);
    }
    None
}

/// Lists all `rollout-*.jsonl` files under `dir` recursively (strictly read-only).
/// Missing `dir` returns `Ok(vec![])`.
pub fn list_codex_rollout_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    scan_rollout_dir(dir, &mut files, 0)?;
    Ok(files)
}

fn scan_rollout_dir(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) -> io::Result<()> {
    if depth > 6 {
        return Ok(());
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() {
            scan_rollout_dir(&path, out, depth + 1)?;
        } else if ft.is_file() && is_codex_rollout_path(&path) {
            out.push(path);
        }
    }
    Ok(())
}

fn dir_variants_local(dir: &Path) -> Vec<String> {
    let mut variants = Vec::new();
    let mut push = |s: String| {
        if !s.is_empty() && !variants.contains(&s) {
            variants.push(s);
        }
    };
    push(normalize_workspace(&dir.to_string_lossy()));
    if let Ok(canon) = fs::canonicalize(dir) {
        let canon_norm = normalize_workspace(&canon.to_string_lossy());
        push(canon_norm.clone());
        if let Some(rest) = canon_norm.strip_prefix("/private/") {
            let alias = format!("/{rest}");
            if fs::canonicalize(&alias)
                .ok()
                .is_some_and(|c| normalize_workspace(&c.to_string_lossy()) == canon_norm)
            {
                push(alias);
            }
        }
    }
    variants
}

fn cwd_matches_variants(cwd: &str, variants: &[String]) -> bool {
    let norm = normalize_workspace(cwd);
    if variants.iter().any(|v| v == &norm) {
        return true;
    }
    if let Ok(canon) = fs::canonicalize(cwd) {
        let canon_norm = normalize_workspace(&canon.to_string_lossy());
        if variants.iter().any(|v| v == &canon_norm) {
            return true;
        }
    }
    false
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Resolves a Codex session under `root` (`~/.codex` or `$CODEX_HOME`).
pub fn resolve_codex(root: &Path, request: &Request) -> Result<ChosenSession, DiscoveryError> {
    let sessions_dir = root.join("sessions");
    let files = list_codex_rollout_files(&sessions_dir).map_err(|e| io_error(&sessions_dir, e))?;

    if let Some(target_id) = &request.session {
        for path in &files {
            let file_id = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(parse_codex_rollout_filename_id);
            let meta = read_codex_session_meta(path);
            let matched = meta.as_ref().is_some_and(|m| m.id == *target_id)
                || file_id.as_deref() == Some(target_id.as_str());
            if matched {
                let id = meta
                    .as_ref()
                    .map(|m| m.id.clone())
                    .or(file_id)
                    .unwrap_or_else(|| target_id.clone());
                let directory = meta.and_then(|m| m.cwd);
                return Ok(ChosenSession {
                    path: path.clone(),
                    session: SessionId::new(id),
                    precedence: Precedence::SessionIdentifier,
                    source: SourceKind::Codex,
                    directory,
                });
            }
        }
        return Err(DiscoveryError::TargetNotFound {
            kind: "session",
            target: target_id.clone(),
            searched: sessions_dir,
        });
    }

    let (target_dir, precedence) = match &request.project {
        Some(p) => (p.as_path(), Precedence::ProjectDirectory),
        None => (request.current_dir.as_path(), Precedence::CurrentDirectory),
    };
    let variants = dir_variants_local(target_dir);

    let mut best: Option<(ChosenSession, SystemTime)> = None;
    for path in files {
        let Some(meta) = read_codex_session_meta(&path) else {
            continue;
        };
        if meta.is_subagent {
            continue;
        }
        let Some(cwd) = meta.cwd.as_deref() else {
            continue;
        };
        if !cwd_matches_variants(cwd, &variants) {
            continue;
        }
        let mtime = file_mtime(&path).unwrap_or(UNIX_EPOCH);
        if best.as_ref().is_none_or(|(_, bm)| mtime > *bm) {
            best = Some((
                ChosenSession {
                    path,
                    session: SessionId::new(meta.id),
                    precedence,
                    source: SourceKind::Codex,
                    directory: meta.cwd,
                },
                mtime,
            ));
        }
    }

    best.map(|(chosen, _)| chosen)
        .ok_or(DiscoveryError::NoSession {
            searched: sessions_dir,
        })
}

/// Lists all non-subagent Codex session IDs matching `project_dir`, sorted newest-first.
pub fn list_codex_session_ids(root: &Path, project_dir: &Path) -> Vec<String> {
    let sessions_dir = root.join("sessions");
    let Ok(files) = list_codex_rollout_files(&sessions_dir) else {
        return Vec::new();
    };
    let variants = dir_variants_local(project_dir);
    let mut items: Vec<(SystemTime, String)> = Vec::new();
    for path in files {
        let Some(meta) = read_codex_session_meta(&path) else {
            continue;
        };
        if meta.is_subagent {
            continue;
        }
        if meta
            .cwd
            .as_deref()
            .is_some_and(|cwd| cwd_matches_variants(cwd, &variants))
        {
            let mtime = file_mtime(&path).unwrap_or(UNIX_EPOCH);
            items.push((mtime, meta.id));
        }
    }
    items.sort_by(|a, b| (b.0, &b.1).cmp(&(a.0, &a.1)));
    let mut seen = HashSet::new();
    items
        .into_iter()
        .map(|(_, id)| id)
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

/// Polls for a brand-new Codex root session matching `project_dir` and `filter`.
pub fn find_new_codex_session(
    root: &Path,
    project_dir: &Path,
    filter: &WaitFilter,
) -> Result<Option<(ChosenSession, SystemTime)>, DiscoveryError> {
    let sessions_dir = root.join("sessions");
    let files = list_codex_rollout_files(&sessions_dir).map_err(|e| io_error(&sessions_dir, e))?;
    let variants = dir_variants_local(project_dir);

    let grace_ms = if filter.exclude_sessions.is_empty() {
        0
    } else {
        2_000
    };
    let require_created = !filter.exclude_sessions.is_empty();

    let mut best: Option<(ChosenSession, SystemTime)> = None;
    for path in files {
        let Some(meta) = read_codex_session_meta(&path) else {
            continue;
        };
        if meta.is_subagent {
            continue;
        }
        if filter.exclude_sessions.contains(&meta.id) {
            continue;
        }
        let Some(cwd) = meta.cwd.as_deref() else {
            continue;
        };
        if !cwd_matches_variants(cwd, &variants) {
            continue;
        }
        let mtime = file_mtime(&path).unwrap_or(UNIX_EPOCH);
        if let Some(t0) = filter.after_ms {
            let threshold = t0.saturating_sub(grace_ms);
            let mtime_ms = mtime
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|d| i64::try_from(d.as_millis()).ok())
                .unwrap_or(0);
            if mtime_ms < threshold {
                continue;
            }
            if require_created {
                if let Some(created_dt) = meta.timestamp {
                    if created_dt.timestamp_millis() < threshold {
                        continue;
                    }
                }
            }
        }
        if best.as_ref().is_none_or(|(_, bm)| mtime > *bm) {
            best = Some((
                ChosenSession {
                    path,
                    session: SessionId::new(meta.id),
                    precedence: Precedence::ProjectDirectory,
                    source: SourceKind::Codex,
                    directory: meta.cwd,
                },
                mtime,
            ));
        }
    }
    Ok(best)
}

/// Candidate returned by [`probe_codex_candidates`] for `--auto` ranking.
#[derive(Debug, Clone)]
pub struct CodexAutoCandidate {
    pub session: ChosenSession,
    pub active: bool,
    pub effective_mtime: SystemTime,
    pub ancestor_depth: usize,
    pub matched_dir: PathBuf,
}

/// Probes `<root>/sessions` for Codex root sessions matching any ancestor level
/// in `levels` (`(depth, normalized_variants)`).
pub fn probe_codex_candidates(
    root: &Path,
    levels: &[(usize, Vec<String>)],
    now: SystemTime,
    staleness: Duration,
) -> Result<(Vec<CodexAutoCandidate>, PathBuf), DiscoveryError> {
    let sessions_dir = root.join("sessions");
    let files = list_codex_rollout_files(&sessions_dir).map_err(|e| io_error(&sessions_dir, e))?;

    // Collect metadata + mtime for both roots and subagents so effective_mtime
    // reflects active child subagent writes.
    let mut subagent_max_mtime: HashMap<String, SystemTime> = HashMap::new();
    let mut roots: Vec<(PathBuf, CodexSessionMeta, SystemTime)> = Vec::new();

    for path in files {
        let Some(meta) = read_codex_session_meta(&path) else {
            continue;
        };
        let mtime = file_mtime(&path).unwrap_or(UNIX_EPOCH);
        if meta.is_subagent {
            let entry = subagent_max_mtime
                .entry(meta.root_session_id.clone())
                .or_insert(mtime);
            if mtime > *entry {
                *entry = mtime;
            }
        } else {
            roots.push((path, meta, mtime));
        }
    }

    let mut out = Vec::new();
    for (path, meta, mtime) in roots {
        let Some(cwd) = meta.cwd.as_deref() else {
            continue;
        };
        let matched = levels
            .iter()
            .find(|(_, variants)| cwd_matches_variants(cwd, variants));
        let Some((depth, variants)) = matched else {
            continue;
        };
        let effective_mtime = subagent_max_mtime
            .get(&meta.id)
            .copied()
            .map_or(mtime, |sm| sm.max(mtime));
        let active = is_recently_modified(effective_mtime, now, staleness);
        let matched_dir = variants
            .first()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(cwd));
        out.push(CodexAutoCandidate {
            session: ChosenSession {
                path,
                session: SessionId::new(meta.id),
                precedence: if *depth == 0 {
                    Precedence::CurrentDirectory
                } else {
                    Precedence::ProjectDirectory
                },
                source: SourceKind::Codex,
                directory: meta.cwd,
            },
            active,
            effective_mtime,
            ancestor_depth: *depth,
            matched_dir,
        });
    }

    Ok((out, sessions_dir))
}

fn is_recently_modified(mtime: SystemTime, now: SystemTime, staleness: Duration) -> bool {
    match now.duration_since(mtime) {
        Ok(age) => age < staleness,
        // Clock skew slightly in the future counts as active.
        Err(_) => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    mtime: SystemTime,
    size: u64,
    inode: u64,
}

fn file_stamp(path: &Path) -> io::Result<FileStamp> {
    let m = fs::metadata(path)?;
    Ok(FileStamp {
        mtime: m.modified()?,
        size: m.len(),
        inode: m.ino(),
    })
}

#[derive(Debug, Default, Clone)]
struct SubagentLiveState {
    model: Option<String>,
    finished: Option<bool>,
    stopped_by_user: Option<bool>,
}

/// Discovers and tracks Codex subagent rollouts belonging to one observed main session.
///
/// Uses a per-file `(mtime, size, inode)` cache so idle polls never reopen unchanged
/// rollout files. Correlates `spawn_agent` tool calls with subagent `agent_path` /
/// `id` and derives each subagent's live turn state from `CodexSignal`.
#[derive(Debug)]
pub struct CodexTracker {
    search_root: PathBuf,
    main_transcript: PathBuf,
    main_session_id: SessionId,
    meta_cache: HashMap<PathBuf, (FileStamp, Option<CodexSessionMeta>)>,
    spawn_by_path: HashMap<String, ToolUseId>,
    spawn_by_id: HashMap<String, ToolUseId>,
    live_state: HashMap<AgentId, SubagentLiveState>,
}

impl CodexTracker {
    pub fn new(main_transcript: PathBuf, main_session_id: SessionId) -> Self {
        let search_root = codex_root_from_transcript(&main_transcript)
            .map(|r| r.join("sessions"))
            .or_else(|| main_transcript.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            search_root,
            main_transcript,
            main_session_id,
            meta_cache: HashMap::new(),
            spawn_by_path: HashMap::new(),
            spawn_by_id: HashMap::new(),
            live_state: HashMap::new(),
        }
    }

    pub fn discard_origin(&mut self, origin: &Origin) {
        match origin {
            Origin::Main => {
                self.spawn_by_path.clear();
                self.spawn_by_id.clear();
            }
            Origin::Subagent(id) => {
                self.live_state.remove(id);
            }
        }
    }

    pub fn apply_signals(&mut self, origin: &Origin, signals: &[CodexSignal]) {
        for signal in signals {
            match signal {
                CodexSignal::SpawnAgentResolved {
                    tool_use,
                    agent_path,
                    agent_id,
                    ..
                } => {
                    if let Some(p) = agent_path {
                        self.spawn_by_path.insert(p.clone(), tool_use.clone());
                    }
                    if let Some(id) = agent_id {
                        self.spawn_by_id.insert(id.clone(), tool_use.clone());
                    }
                }
                CodexSignal::TurnStarted => {
                    if let Origin::Subagent(id) = origin {
                        let st = self.live_state.entry(id.clone()).or_default();
                        st.finished = Some(false);
                        st.stopped_by_user = Some(false);
                    }
                }
                CodexSignal::TurnCompleted => {
                    if let Origin::Subagent(id) = origin {
                        let st = self.live_state.entry(id.clone()).or_default();
                        st.finished = Some(true);
                        st.stopped_by_user = Some(false);
                    }
                }
                CodexSignal::TurnAborted => {
                    if let Origin::Subagent(id) = origin {
                        let st = self.live_state.entry(id.clone()).or_default();
                        st.finished = Some(true);
                        st.stopped_by_user = Some(true);
                    }
                }
                CodexSignal::ModelObserved(model) => {
                    if let Origin::Subagent(id) = origin {
                        let st = self.live_state.entry(id.clone()).or_default();
                        st.model = Some(model.clone());
                    }
                }
            }
        }
    }

    /// Scans `search_root` for subagent rollouts belonging to `main_session_id`.
    pub fn discover(&mut self) -> io::Result<Vec<DiscoveredNode>> {
        let all_subagents = self.collect_cached_subagents()?;
        let matched = self.match_session_subagents(&all_subagents);
        Ok(matched
            .into_iter()
            .map(|(id, (path, stamp, meta))| self.build_discovered_node(id, path, stamp, &meta))
            .collect())
    }

    fn collect_cached_subagents(
        &mut self,
    ) -> io::Result<Vec<(PathBuf, FileStamp, CodexSessionMeta)>> {
        let files = list_codex_rollout_files(&self.search_root)?;
        let alive: HashSet<PathBuf> = files.iter().cloned().collect();
        self.meta_cache.retain(|p, _| alive.contains(p));

        let mut all_subagents = Vec::new();
        for path in files {
            if path == self.main_transcript {
                continue;
            }
            let stamp = match file_stamp(&path) {
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let meta = match self.meta_cache.get(&path) {
                Some((cached_stamp, cached_meta)) if *cached_stamp == stamp => cached_meta.clone(),
                _ => {
                    let parsed = read_codex_session_meta(&path);
                    self.meta_cache
                        .insert(path.clone(), (stamp, parsed.clone()));
                    parsed
                }
            };
            if let Some(m) = meta {
                if m.is_subagent && m.id != self.main_session_id.as_str() {
                    all_subagents.push((path, stamp, m));
                }
            }
        }
        Ok(all_subagents)
    }

    fn match_session_subagents(
        &self,
        all_subagents: &[(PathBuf, FileStamp, CodexSessionMeta)],
    ) -> BTreeMap<AgentId, (PathBuf, FileStamp, CodexSessionMeta)> {
        // Collect all subagents whose `root_session_id` equals `main_session_id`,
        // plus any transitive children via `parent_thread_id` (handles older Codex
        // rollouts where `session_id` was not echoed onto nested children).
        let mut known_ids: HashSet<String> = HashSet::new();
        known_ids.insert(self.main_session_id.as_str().to_owned());

        let mut matched: BTreeMap<AgentId, (PathBuf, FileStamp, CodexSessionMeta)> =
            BTreeMap::new();
        for _ in 0..8 {
            let before = matched.len();
            for (path, stamp, meta) in all_subagents {
                let agent_id = AgentId::new(meta.id.clone());
                if matched.contains_key(&agent_id) {
                    continue;
                }
                let belongs = meta.root_session_id == self.main_session_id.as_str()
                    || meta
                        .parent_thread_id
                        .as_deref()
                        .is_some_and(|pid| known_ids.contains(pid));
                if belongs {
                    known_ids.insert(meta.id.clone());
                    matched.insert(agent_id, (path.clone(), *stamp, meta.clone()));
                }
            }
            if matched.len() == before {
                break;
            }
        }
        matched
    }

    fn build_discovered_node(
        &self,
        id: AgentId,
        path: PathBuf,
        stamp: FileStamp,
        meta: &CodexSessionMeta,
    ) -> DiscoveredNode {
        let parent = meta
            .parent_thread_id
            .as_deref()
            .filter(|pid| *pid != self.main_session_id.as_str())
            .map(AgentId::new);

        let task_segment = meta
            .agent_path
            .as_deref()
            .and_then(|p| p.rsplit('/').find(|s| !s.is_empty()))
            .map(str::to_owned);

        let (kind, description) = match (&meta.agent_role, &meta.agent_nickname, &task_segment) {
            (Some(role), Some(nick), Some(seg)) => {
                (Some(role.clone()), Some(format!("{nick} · {seg}")))
            }
            (Some(role), None, Some(seg)) => (Some(role.clone()), Some(seg.clone())),
            (Some(role), Some(nick), None) => (Some(role.clone()), Some(nick.clone())),
            (Some(role), None, None) => (Some(role.clone()), None),
            (None, Some(nick), Some(seg)) => (Some(nick.clone()), Some(seg.clone())),
            (None, Some(nick), None) => (Some(nick.clone()), None),
            (None, None, Some(seg)) => (Some(seg.clone()), None),
            (None, None, None) => (None, None),
        };

        let tool_use_id = meta
            .agent_path
            .as_deref()
            .and_then(|p| self.spawn_by_path.get(p))
            .or_else(|| self.spawn_by_id.get(&meta.id))
            .cloned();

        let live = self.live_state.get(&id);
        let transcript_mtime = Some(DateTime::<Utc>::from(stamp.mtime));

        DiscoveredNode {
            node: AgentNode {
                id,
                meta: Some(AgentMeta {
                    kind,
                    description,
                    tool_use_id,
                    depth: meta.depth,
                    parent,
                    model: live.and_then(|s| s.model.clone()),
                    finished: live.and_then(|s| s.finished),
                    stopped_by_user: live.and_then(|s| s.stopped_by_user),
                }),
                meta_mtime: transcript_mtime,
                transcript_mtime,
            },
            transcript: path,
        }
    }
}

/// Read-only watcher for Codex's `session_index.jsonl`, which stores session
/// titles (`{"id": "...", "thread_name": "...", "updated_at": "..."}`).
#[derive(Debug)]
pub struct CodexTitleWatcher {
    path: PathBuf,
    session_id: String,
    last_stamp: Option<(Option<SystemTime>, u64)>,
    title: Option<String>,
}

impl CodexTitleWatcher {
    pub fn new(codex_root: &Path, session_id: impl Into<String>) -> Self {
        Self {
            path: codex_root.join("session_index.jsonl"),
            session_id: session_id.into(),
            last_stamp: None,
            title: None,
        }
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// Returns `true` when the resolved session title changed.
    pub fn poll(&mut self) -> bool {
        let Ok(meta) = fs::metadata(&self.path) else {
            let changed = self.title.is_some();
            self.last_stamp = None;
            self.title = None;
            return changed;
        };
        let stamp = (meta.modified().ok(), meta.len());
        if self.last_stamp == Some(stamp) {
            return false;
        }
        self.last_stamp = Some(stamp);
        let new_title = parse_session_index_title(&self.path, &self.session_id);
        if new_title != self.title {
            self.title = new_title;
            true
        } else {
            false
        }
    }
}

/// Reads `<root>/session_index.jsonl` and returns the latest non-empty `thread_name`
/// for `session_id`.
pub fn parse_session_index_title(path: &Path, session_id: &str) -> Option<String> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);
    let mut latest: Option<String> = None;
    for line in reader.lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if v.get("id").and_then(Value::as_str) != Some(session_id) {
            continue;
        }
        if let Some(name) = v
            .get("thread_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            latest = Some(name.to_owned());
        }
    }
    latest
}
