//! Read-only OpenCode SQLite adapter (`~/.local/share/opencode/opencode.db`).
//!
//! Discovers root sessions (`parent_id IS NULL`), walks the native `parent_id`
//! subagent tree, and translates OpenCode's `session` / `message` / `part` rows
//! into pure `monitor_domain::Event`s and `AgentNode`s without ever writing to the
//! database or interfering with OpenCode's WAL writer.

use crate::discovery::{
    ChosenSession, DiscoveryError, Precedence, Request, io_error, normalize_workspace,
};
use crate::sqlite_ro::ReadOnlyDb;
use crate::summary::summarize;
use crate::translation::SourceKind;
use crate::translation::antigravity::extract_effort_from_model;
use chrono::{DateTime, Utc};
use monitor_domain::{
    AgentId, AgentMeta, AgentNode, Event, MessageId, Origin, SessionId, SessionPlatform,
    SessionState, Tokens, ToolUseId,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Default OpenCode data directory: `$XDG_DATA_HOME/opencode` or `$HOME/.local/share/opencode`.
pub fn default_opencode_root(xdg_data_home: Option<&str>, home: Option<&Path>) -> Option<PathBuf> {
    if let Some(xdg) = xdg_data_home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(xdg).join("opencode"));
    }
    home.map(|h| h.join(".local").join("share").join("opencode"))
}

/// Path to `opencode.db` under an OpenCode data root.
pub fn opencode_db_path(root: &Path) -> PathBuf {
    root.join("opencode.db")
}

/// Returns `true` when `path` begins with the 16-byte SQLite 3 magic header.
pub fn is_sqlite_file(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; 16];
    f.read_exact(&mut header).is_ok() && &header == b"SQLite format 3\0"
}

#[derive(Debug, Clone)]
struct SessionRow {
    id: String,
    parent_id: Option<String>,
    directory: String,
    title: String,
    version: String,
    agent: Option<String>,
    model: Option<String>,
    time_created: i64,
    time_updated: i64,
}

#[derive(Debug, Clone)]
struct MessageRow {
    id: String,
    session_id: String,
    time_created: i64,
    time_updated: i64,
    data: String,
}

#[derive(Debug, Clone)]
struct PartRow {
    id: String,
    message_id: String,
    session_id: String,
    time_created: i64,
    time_updated: i64,
    data: String,
}

/// Optional columns present on `session` (added by later OpenCode migrations).
#[derive(Debug, Clone, Copy)]
struct SessionColumns {
    has_agent: bool,
    has_model: bool,
    has_archived: bool,
}

fn inspect_session_columns(db: &ReadOnlyDb) -> io::Result<SessionColumns> {
    let mut stmt = db.prepare("PRAGMA table_info(session)")?;
    let mut cols = SessionColumns {
        has_agent: false,
        has_model: false,
        has_archived: false,
    };
    while stmt.step()? {
        if let Some(name) = stmt.text(1) {
            match name.as_str() {
                "agent" => cols.has_agent = true,
                "model" => cols.has_model = true,
                "time_archived" => cols.has_archived = true,
                _ => {}
            }
        }
    }
    Ok(cols)
}

fn epoch_ms_to_utc(ms: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

fn epoch_ms_to_system_time(ms: i64) -> SystemTime {
    if ms >= 0 {
        UNIX_EPOCH + Duration::from_millis(ms as u64)
    } else {
        UNIX_EPOCH
    }
}

fn parse_session_model(raw: Option<&str>) -> Option<String> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    if text.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(text) {
            if let Some(id) = v
                .get("id")
                .or_else(|| v.get("modelID"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(id.to_owned());
            }
        }
    }
    Some(text.to_owned())
}

/// Splits OpenCode's subagent title suffix (`"Fix bug (@coder subagent)"`) into
/// `(clean_description, optional_agent_kind)`.
pub fn split_subagent_title(title: &str) -> (String, Option<String>) {
    let trimmed = title.trim();
    if let Some(open) = trimmed.rfind(" (@") {
        let suffix = &trimmed[open + 3..];
        if let Some(agent) = suffix.strip_suffix(" subagent)") {
            let desc = trimmed[..open].trim();
            let kind = agent.trim();
            return (
                if desc.is_empty() {
                    trimmed.to_owned()
                } else {
                    desc.to_owned()
                },
                (!kind.is_empty()).then(|| kind.to_owned()),
            );
        }
    }
    (trimmed.to_owned(), None)
}

fn list_root_sessions(db: &ReadOnlyDb) -> io::Result<Vec<SessionRow>> {
    let cols = inspect_session_columns(db)?;
    let agent_expr = if cols.has_agent { "agent" } else { "NULL" };
    let model_expr = if cols.has_model { "model" } else { "NULL" };
    let where_archived = if cols.has_archived {
        "AND time_archived IS NULL"
    } else {
        ""
    };
    let sql = format!(
        "SELECT id, parent_id, directory, title, version, {agent_expr}, {model_expr}, time_created, time_updated \
         FROM session WHERE parent_id IS NULL {where_archived} \
         ORDER BY time_updated DESC, id DESC"
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = Vec::new();
    while stmt.step()? {
        let Some(id) = stmt.text(0) else { continue };
        rows.push(SessionRow {
            id,
            parent_id: stmt.text(1),
            directory: stmt.text(2).unwrap_or_default(),
            title: stmt.text(3).unwrap_or_default(),
            version: stmt.text(4).unwrap_or_default(),
            agent: stmt.text(5).filter(|s| !s.trim().is_empty()),
            model: parse_session_model(stmt.text(6).as_deref()),
            time_created: stmt.opt_i64(7).unwrap_or(0),
            time_updated: stmt.opt_i64(8).unwrap_or(0),
        });
    }
    Ok(rows)
}

fn query_session_tree(db: &ReadOnlyDb, root_id: &str) -> io::Result<Vec<SessionRow>> {
    let cols = inspect_session_columns(db)?;
    let agent_expr = if cols.has_agent { "s.agent" } else { "NULL" };
    let model_expr = if cols.has_model { "s.model" } else { "NULL" };
    let sql = format!(
        "WITH RECURSIVE tree(id) AS ( \
             SELECT id FROM session WHERE id = ?1 \
             UNION ALL \
             SELECT s.id FROM session s JOIN tree t ON s.parent_id = t.id \
         ) \
         SELECT s.id, s.parent_id, s.directory, s.title, s.version, {agent_expr}, {model_expr}, s.time_created, s.time_updated \
         FROM session s JOIN tree t ON s.id = t.id \
         ORDER BY s.time_created ASC, s.id ASC"
    );
    let mut stmt = db.prepare(&sql)?;
    stmt.bind_str(1, root_id)?;
    let mut rows = Vec::new();
    while stmt.step()? {
        let Some(id) = stmt.text(0) else { continue };
        rows.push(SessionRow {
            id,
            parent_id: stmt.text(1),
            directory: stmt.text(2).unwrap_or_default(),
            title: stmt.text(3).unwrap_or_default(),
            version: stmt.text(4).unwrap_or_default(),
            agent: stmt.text(5).filter(|s| !s.trim().is_empty()),
            model: parse_session_model(stmt.text(6).as_deref()),
            time_created: stmt.opt_i64(7).unwrap_or(0),
            time_updated: stmt.opt_i64(8).unwrap_or(0),
        });
    }
    Ok(rows)
}

fn query_tree_messages(db: &ReadOnlyDb, root_id: &str) -> io::Result<Vec<MessageRow>> {
    let sql = "WITH RECURSIVE tree(id) AS ( \
                   SELECT id FROM session WHERE id = ?1 \
                   UNION ALL \
                   SELECT s.id FROM session s JOIN tree t ON s.parent_id = t.id \
               ) \
               SELECT m.id, m.session_id, m.time_created, m.time_updated, m.data \
               FROM message m JOIN tree t ON m.session_id = t.id \
               ORDER BY m.time_created ASC, m.id ASC";
    let mut stmt = db.prepare(sql)?;
    stmt.bind_str(1, root_id)?;
    let mut rows = Vec::new();
    while stmt.step()? {
        let (Some(id), Some(session_id)) = (stmt.text(0), stmt.text(1)) else {
            continue;
        };
        rows.push(MessageRow {
            id,
            session_id,
            time_created: stmt.opt_i64(2).unwrap_or(0),
            time_updated: stmt.opt_i64(3).unwrap_or(0),
            data: stmt.text(4).unwrap_or_default(),
        });
    }
    Ok(rows)
}

fn query_tree_parts(db: &ReadOnlyDb, root_id: &str) -> io::Result<Vec<PartRow>> {
    let sql = "WITH RECURSIVE tree(id) AS ( \
                   SELECT id FROM session WHERE id = ?1 \
                   UNION ALL \
                   SELECT s.id FROM session s JOIN tree t ON s.parent_id = t.id \
               ) \
               SELECT p.id, p.message_id, p.session_id, p.time_created, p.time_updated, p.data \
               FROM part p JOIN tree t ON p.session_id = t.id \
               ORDER BY p.time_created ASC, p.id ASC";
    let mut stmt = db.prepare(sql)?;
    stmt.bind_str(1, root_id)?;
    let mut rows = Vec::new();
    while stmt.step()? {
        let (Some(id), Some(message_id), Some(session_id)) =
            (stmt.text(0), stmt.text(1), stmt.text(2))
        else {
            continue;
        };
        rows.push(PartRow {
            id,
            message_id,
            session_id,
            time_created: stmt.opt_i64(3).unwrap_or(0),
            time_updated: stmt.opt_i64(4).unwrap_or(0),
            data: stmt.text(5).unwrap_or_default(),
        });
    }
    Ok(rows)
}

/// Resolves an OpenCode session inside `root` (directory containing `opencode.db`).
pub fn resolve_opencode(root: &Path, request: &Request) -> Result<ChosenSession, DiscoveryError> {
    let db_path = if let Some(file) = &request.file {
        file.clone()
    } else {
        opencode_db_path(root)
    };
    if !db_path.is_file() {
        return Err(DiscoveryError::NoSession { searched: db_path });
    }
    let db = ReadOnlyDb::open(&db_path).map_err(|e| io_error(&db_path, e))?;

    if let Some(target_id) = &request.session {
        let roots = list_root_sessions(&db).map_err(|e| io_error(&db_path, e))?;
        if let Some(found) = roots
            .iter()
            .find(|s| s.id == *target_id)
            .or_else(|| roots.iter().find(|s| s.id.starts_with(target_id.as_str())))
        {
            return Ok(ChosenSession {
                path: db_path,
                session: SessionId::new(found.id.clone()),
                precedence: Precedence::SessionIdentifier,
                source: SourceKind::OpenCode,
                directory: (!found.directory.is_empty()).then(|| found.directory.clone()),
            });
        }
        return Err(DiscoveryError::TargetNotFound {
            kind: "session",
            target: target_id.clone(),
            searched: db_path,
        });
    }

    let roots = list_root_sessions(&db).map_err(|e| io_error(&db_path, e))?;
    if request.file.is_some() {
        let Some(first) = roots.into_iter().next() else {
            return Err(DiscoveryError::NoSession { searched: db_path });
        };
        return Ok(ChosenSession {
            path: db_path,
            session: SessionId::new(first.id),
            precedence: Precedence::ExplicitFile,
            source: SourceKind::OpenCode,
            directory: (!first.directory.is_empty()).then_some(first.directory),
        });
    }

    let (target_dir, precedence) = match &request.project {
        Some(p) => (p.as_path(), Precedence::ProjectDirectory),
        None => (request.current_dir.as_path(), Precedence::CurrentDirectory),
    };
    let target_norm = normalize_workspace(&target_dir.to_string_lossy());
    let target_canon = fs::canonicalize(target_dir)
        .ok()
        .map(|p| normalize_workspace(&p.to_string_lossy()));

    let matched = roots
        .into_iter()
        .find(|s| directory_matches(&s.directory, &target_norm, target_canon.as_deref()));

    match matched {
        Some(found) => Ok(ChosenSession {
            path: db_path,
            session: SessionId::new(found.id),
            precedence,
            source: SourceKind::OpenCode,
            directory: (!found.directory.is_empty()).then_some(found.directory),
        }),
        None => Err(DiscoveryError::NoSession { searched: db_path }),
    }
}

fn directory_matches(session_dir: &str, target_norm: &str, target_canon: Option<&str>) -> bool {
    let dir_norm = normalize_workspace(session_dir);
    dir_norm == target_norm
        || target_canon.is_some_and(|c| dir_norm == c || format!("/private{dir_norm}") == c)
        || fs::canonicalize(session_dir)
            .ok()
            .map(|p| normalize_workspace(&p.to_string_lossy()))
            .is_some_and(|c| Some(c.as_str()) == target_canon)
}

/// Lists root OpenCode session IDs matching `project_dir`, ordered most-recently-updated first.
/// Returns an empty list if `opencode.db` does not exist yet.
pub fn list_opencode_session_ids(
    root: &Path,
    project_dir: &Path,
) -> Result<Vec<String>, DiscoveryError> {
    let db_path = opencode_db_path(root);
    if !db_path.is_file() {
        return Ok(Vec::new());
    }
    let db = ReadOnlyDb::open(&db_path).map_err(|e| io_error(&db_path, e))?;
    let roots = list_root_sessions(&db).map_err(|e| io_error(&db_path, e))?;
    let target_norm = normalize_workspace(&project_dir.to_string_lossy());
    let target_canon = fs::canonicalize(project_dir)
        .ok()
        .map(|p| normalize_workspace(&p.to_string_lossy()));
    Ok(roots
        .into_iter()
        .filter(|s| directory_matches(&s.directory, &target_norm, target_canon.as_deref()))
        .map(|s| s.id)
        .collect())
}

/// Non-failing poll helper for `--wait-new`: finds the newest root OpenCode session
/// for `project_dir` that is not in `exclude` and satisfies `after_ms`.
pub fn find_new_opencode_session(
    root: &Path,
    project_dir: &Path,
    after_ms: Option<i64>,
    exclude: &HashSet<String>,
) -> Result<Option<ChosenSession>, DiscoveryError> {
    let db_path = opencode_db_path(root);
    if !db_path.is_file() {
        return Ok(None);
    }
    let db = ReadOnlyDb::open(&db_path).map_err(|e| io_error(&db_path, e))?;
    let roots = list_root_sessions(&db).map_err(|e| io_error(&db_path, e))?;
    let target_norm = normalize_workspace(&project_dir.to_string_lossy());
    let target_canon = fs::canonicalize(project_dir)
        .ok()
        .map(|p| normalize_workspace(&p.to_string_lossy()));

    // When `exclude` is non-empty, pre-existing sessions are already excluded by ID,
    // so allow a 2s grace margin for timestamp granularity. When `exclude` is empty
    // (interactive resume/picker), require activity strictly at or after `after_ms`.
    let grace_ms = if exclude.is_empty() { 0 } else { 2_000 };

    let matched = roots.into_iter().find(|s| {
        if exclude.contains(&s.id) {
            return false;
        }
        if !directory_matches(&s.directory, &target_norm, target_canon.as_deref()) {
            return false;
        }
        if let Some(t0) = after_ms {
            let threshold = t0.saturating_sub(grace_ms);
            // A fresh session must have been *created* at or after launch; checking
            // `time_updated` would falsely match an older sibling session in the same
            // directory that happened to receive a new message after `t0`.
            if s.time_created < threshold {
                return false;
            }
        }
        true
    });

    Ok(matched.map(|found| ChosenSession {
        path: db_path,
        session: SessionId::new(found.id),
        precedence: Precedence::ProjectDirectory,
        source: SourceKind::OpenCode,
        directory: (!found.directory.is_empty()).then_some(found.directory),
    }))
}

/// Candidate produced by probing `opencode.db` for `--auto` discovery.
#[derive(Debug, Clone)]
pub struct OpenCodeProbeCandidate {
    pub session: ChosenSession,
    pub active: bool,
    pub effective_mtime: SystemTime,
    pub ancestor_depth: usize,
    pub matched_dir: PathBuf,
}

/// Probes `root/opencode.db` against ancestor directory levels for `--auto`.
pub fn probe_opencode_candidates(
    root: &Path,
    levels: &[(usize, Vec<String>)],
    now: SystemTime,
    staleness: Duration,
) -> Result<(Vec<OpenCodeProbeCandidate>, PathBuf), DiscoveryError> {
    let db_path = opencode_db_path(root);
    if !db_path.is_file() {
        return Ok((Vec::new(), db_path));
    }
    let db = ReadOnlyDb::open(&db_path).map_err(|e| io_error(&db_path, e))?;
    let roots = list_root_sessions(&db).map_err(|e| io_error(&db_path, e))?;

    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for (depth, variants) in levels {
        for s in &roots {
            if seen.contains(&s.id) {
                continue;
            }
            let dir_norm = normalize_workspace(&s.directory);
            let dir_canon = fs::canonicalize(&s.directory)
                .ok()
                .map(|p| normalize_workspace(&p.to_string_lossy()));
            let matched = variants
                .iter()
                .find(|v| dir_norm == **v || dir_canon.as_deref().is_some_and(|c| c == v.as_str()));
            let Some(matched_dir) = matched else {
                continue;
            };
            seen.insert(s.id.clone());

            let (active, effective_mtime) = evaluate_opencode_activity(&db, s, now, staleness)?;
            out.push(OpenCodeProbeCandidate {
                session: ChosenSession {
                    path: db_path.clone(),
                    session: SessionId::new(s.id.clone()),
                    precedence: Precedence::CurrentDirectory,
                    source: SourceKind::OpenCode,
                    directory: (!s.directory.is_empty()).then(|| s.directory.clone()),
                },
                active,
                effective_mtime,
                ancestor_depth: *depth,
                matched_dir: PathBuf::from(matched_dir),
            });
        }
    }

    Ok((out, db_path))
}

fn evaluate_opencode_activity(
    db: &ReadOnlyDb,
    root: &SessionRow,
    now: SystemTime,
    staleness: Duration,
) -> Result<(bool, SystemTime), DiscoveryError> {
    let tree = query_session_tree(db, &root.id).unwrap_or_else(|_| vec![root.clone()]);
    let msgs = query_tree_messages(db, &root.id).unwrap_or_default();
    let parts = query_tree_parts(db, &root.id).unwrap_or_default();

    let mut max_ms = root.time_updated;
    for s in &tree {
        max_ms = max_ms.max(s.time_updated);
    }
    for m in &msgs {
        max_ms = max_ms.max(m.time_updated);
    }
    for p in &parts {
        max_ms = max_ms.max(p.time_updated);
    }
    let effective_mtime = epoch_ms_to_system_time(max_ms);
    let fresh = match now.duration_since(effective_mtime) {
        Ok(elapsed) => elapsed < staleness,
        Err(_) => true,
    };
    if !fresh {
        return Ok((false, effective_mtime));
    }

    let mut msgs_by_sess: HashMap<&str, Vec<&MessageRow>> = HashMap::new();
    for m in &msgs {
        msgs_by_sess.entry(&m.session_id).or_default().push(m);
    }
    let mut parts_by_msg: HashMap<&str, Vec<&PartRow>> = HashMap::new();
    for p in &parts {
        parts_by_msg.entry(&p.message_id).or_default().push(p);
    }

    let mut any_active = false;
    for s in &tree {
        let s_msgs = msgs_by_sess
            .get(s.id.as_str())
            .map_or(&[][..], Vec::as_slice);
        let status = analyze_session_liveness(s_msgs, &parts_by_msg);
        if status.turn_open {
            let s_mtime = epoch_ms_to_system_time(status.latest_ms.max(s.time_updated));
            let s_fresh = match now.duration_since(s_mtime) {
                Ok(elapsed) => elapsed < staleness,
                Err(_) => true,
            };
            if s_fresh {
                any_active = true;
                break;
            }
        }
    }

    Ok((any_active, effective_mtime))
}

/// File change stamp for `(opencode.db, opencode.db-wal)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DbFileStamp {
    db_mtime: Option<SystemTime>,
    db_len: u64,
    wal_mtime: Option<SystemTime>,
    wal_len: u64,
}

fn file_stamp(path: &Path) -> io::Result<DbFileStamp> {
    let meta = fs::metadata(path)?;
    let wal_path = PathBuf::from(format!("{}-wal", path.display()));
    let (wal_mtime, wal_len) = match fs::metadata(&wal_path) {
        Ok(m) => (m.modified().ok(), m.len()),
        Err(_) => (None, 0),
    };
    Ok(DbFileStamp {
        db_mtime: meta.modified().ok(),
        db_len: meta.len(),
        wal_mtime,
        wal_len,
    })
}

/// Per-session fingerprint so unchanged sessions skip event replay.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionFingerprint {
    title: String,
    time_updated: i64,
    msg_count: usize,
    max_msg_updated: i64,
    part_count: usize,
    max_part_updated: i64,
}

/// Stateful incremental OpenCode observer tracker embedded inside `Observer`.
#[derive(Debug)]
pub struct OpenCodeTracker {
    db_path: PathBuf,
    root_session_id: String,
    last_stamp: Option<DbFileStamp>,
    fingerprints: BTreeMap<String, SessionFingerprint>,
    pub main_mtime: Option<DateTime<Utc>>,
    pub nodes: Vec<AgentNode>,
}

impl OpenCodeTracker {
    pub fn new(db_path: PathBuf, root_session_id: String) -> Self {
        Self {
            db_path,
            root_session_id,
            last_stamp: None,
            fingerprints: BTreeMap::new(),
            main_mtime: None,
            nodes: Vec::new(),
        }
    }

    /// Polls `opencode.db` when the file or WAL changed, updating `state`,
    /// `self.nodes`, and `self.main_mtime`. Returns `Ok(true)` when any state changed.
    pub fn poll(&mut self, state: &mut SessionState) -> io::Result<bool> {
        let stamp = file_stamp(&self.db_path)?;
        if self.last_stamp == Some(stamp) {
            return Ok(false);
        }

        let db = ReadOnlyDb::open(&self.db_path)?;
        let sessions = query_session_tree(&db, &self.root_session_id)?;
        if sessions.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("session '{}' not found in database", self.root_session_id),
            ));
        }
        let messages = query_tree_messages(&db, &self.root_session_id)?;
        let parts = query_tree_parts(&db, &self.root_session_id)?;
        self.last_stamp = Some(stamp);

        let (msgs_by_sess, parts_by_msg, parts_by_sess) =
            index_messages_and_parts(&messages, &parts);
        let mut changed = self.prune_vanished_sessions(&sessions, state);
        let task_links = extract_task_links(&parts);

        let mut new_nodes = Vec::new();
        let mut new_main_mtime = self.main_mtime;

        for s in &sessions {
            let s_msgs = msgs_by_sess
                .get(s.id.as_str())
                .map_or(&[][..], Vec::as_slice);
            let max_msg_updated = s_msgs.iter().map(|m| m.time_updated).max().unwrap_or(0);
            let (part_count, max_part_updated) =
                parts_by_sess.get(s.id.as_str()).copied().unwrap_or((0, 0));
            let fp = SessionFingerprint {
                title: s.title.clone(),
                time_updated: s.time_updated,
                msg_count: s_msgs.len(),
                max_msg_updated,
                part_count,
                max_part_updated,
            };

            let is_root = s.id == self.root_session_id;
            let liveness = analyze_session_liveness(s_msgs, &parts_by_msg);
            let latest_ms = s
                .time_updated
                .max(max_msg_updated)
                .max(max_part_updated)
                .max(liveness.latest_ms);

            if is_root {
                new_main_mtime = Some(epoch_ms_to_utc(latest_ms));
            }
            if self.apply_if_changed(s, is_root, s_msgs, &parts_by_msg, fp, state) {
                changed = true;
            }
            if !is_root {
                new_nodes.push(self.build_subagent_node(
                    s,
                    liveness,
                    latest_ms,
                    s_msgs.is_empty(),
                    &task_links,
                ));
            }
        }

        if new_main_mtime != self.main_mtime {
            self.main_mtime = new_main_mtime;
            changed = true;
        }
        if new_nodes != self.nodes {
            self.nodes = new_nodes;
            changed = true;
        }
        Ok(changed)
    }

    fn prune_vanished_sessions(
        &mut self,
        sessions: &[SessionRow],
        state: &mut SessionState,
    ) -> bool {
        let active_ids: HashSet<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
        let vanished: Vec<String> = self
            .fingerprints
            .keys()
            .filter(|id| !active_ids.contains(id.as_str()))
            .cloned()
            .collect();
        let mut changed = false;
        for id in vanished {
            self.fingerprints.remove(&id);
            if id != self.root_session_id {
                state.discard_origin(&Origin::Subagent(AgentId::new(id)));
                changed = true;
            }
        }
        changed
    }

    fn apply_if_changed(
        &mut self,
        session: &SessionRow,
        is_root: bool,
        messages: &[&MessageRow],
        parts_by_msg: &HashMap<&str, Vec<&PartRow>>,
        fp: SessionFingerprint,
        state: &mut SessionState,
    ) -> bool {
        if self.fingerprints.get(&session.id) == Some(&fp) {
            return false;
        }
        let origin = if is_root {
            Origin::Main
        } else {
            Origin::Subagent(AgentId::new(session.id.clone()))
        };
        state.discard_origin(&origin);
        let events = translate_session_events(session, is_root, messages, parts_by_msg);
        for ev in &events {
            state.apply(&origin, ev);
        }
        self.fingerprints.insert(session.id.clone(), fp);
        true
    }

    fn build_subagent_node(
        &self,
        session: &SessionRow,
        liveness: SessionLiveness,
        latest_ms: i64,
        has_no_messages: bool,
        task_links: &HashMap<String, (ToolUseId, Option<String>)>,
    ) -> AgentNode {
        let (clean_desc, title_agent) = split_subagent_title(&session.title);
        let kind = session
            .agent
            .clone()
            .or(title_agent)
            .or_else(|| Some("subagent".to_owned()));
        let description = (!clean_desc.is_empty()).then_some(clean_desc);
        let parent = match session.parent_id.as_deref() {
            Some(pid) if pid != self.root_session_id => Some(AgentId::new(pid)),
            _ => None,
        };
        let (tool_use_id, task_model) = match task_links.get(&session.id) {
            Some((tid, tm)) => (Some(tid.clone()), tm.clone()),
            None => (None, None),
        };
        let model = liveness
            .last_model
            .or_else(|| session.model.clone())
            .or(task_model);
        let finished = (!liveness.turn_open && liveness.has_terminal_turn).then_some(true);
        let stopped_by_user = liveness.aborted.then_some(true);
        let transcript_mtime = Some(epoch_ms_to_utc(latest_ms));
        let meta_mtime = if has_no_messages {
            Some(epoch_ms_to_utc(session.time_created))
        } else {
            None
        };

        AgentNode {
            id: AgentId::new(session.id.clone()),
            meta: Some(AgentMeta {
                kind,
                description,
                tool_use_id,
                depth: None,
                parent,
                model,
                finished,
                stopped_by_user,
            }),
            meta_mtime,
            transcript_mtime,
        }
    }
}

type SessionTreeIndexes<'a> = (
    HashMap<&'a str, Vec<&'a MessageRow>>,
    HashMap<&'a str, Vec<&'a PartRow>>,
    HashMap<&'a str, (usize, i64)>,
);

fn index_messages_and_parts<'a>(
    messages: &'a [MessageRow],
    parts: &'a [PartRow],
) -> SessionTreeIndexes<'a> {
    let mut msgs_by_sess: HashMap<&str, Vec<&MessageRow>> = HashMap::new();
    for m in messages {
        msgs_by_sess.entry(&m.session_id).or_default().push(m);
    }
    let mut parts_by_msg: HashMap<&str, Vec<&PartRow>> = HashMap::new();
    let mut parts_by_sess: HashMap<&str, (usize, i64)> = HashMap::new();
    for p in parts {
        parts_by_msg.entry(&p.message_id).or_default().push(p);
        let entry = parts_by_sess.entry(&p.session_id).or_insert((0, 0));
        entry.0 += 1;
        entry.1 = entry.1.max(p.time_updated);
    }
    (msgs_by_sess, parts_by_msg, parts_by_sess)
}

/// Maps child session ID -> parent `task` tool call ID / model if present.
fn extract_task_links(parts: &[PartRow]) -> HashMap<String, (ToolUseId, Option<String>)> {
    let mut task_links = HashMap::new();
    for p in parts {
        let Ok(v) = serde_json::from_str::<Value>(&p.data) else {
            continue;
        };
        if v.get("type").and_then(Value::as_str) != Some("tool")
            || v.get("tool").and_then(Value::as_str) != Some("task")
        {
            continue;
        }
        let call_id = v
            .get("callID")
            .and_then(Value::as_str)
            .unwrap_or(&p.id)
            .to_owned();
        let meta = v.get("state").and_then(|s| s.get("metadata"));
        if let Some(child_sid) = meta
            .and_then(|m| m.get("sessionId"))
            .and_then(Value::as_str)
        {
            let task_model = meta.and_then(|m| m.get("model")).and_then(|m| {
                m.as_str()
                    .map(str::to_owned)
                    .or_else(|| m.get("id").and_then(Value::as_str).map(str::to_owned))
                    .or_else(|| m.get("modelID").and_then(Value::as_str).map(str::to_owned))
            });
            task_links.insert(child_sid.to_owned(), (ToolUseId::new(call_id), task_model));
        }
    }
    task_links
}

#[derive(Debug, Default)]
struct SessionLiveness {
    turn_open: bool,
    has_terminal_turn: bool,
    aborted: bool,
    last_model: Option<String>,
    latest_ms: i64,
}

fn analyze_session_liveness(
    messages: &[&MessageRow],
    parts_by_msg: &HashMap<&str, Vec<&PartRow>>,
) -> SessionLiveness {
    let mut out = SessionLiveness::default();
    for msg in messages {
        out.latest_ms = out.latest_ms.max(msg.time_updated);
        let Ok(v) = serde_json::from_str::<Value>(&msg.data) else {
            continue;
        };
        let role = v.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "user" {
            out.turn_open = true;
            out.aborted = false;
            if let Some(m) = v
                .get("model")
                .and_then(|m| m.get("modelID"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                out.last_model = Some(m.to_owned());
            }
            continue;
        }
        if role != "assistant" {
            continue;
        }
        if let Some(m) = v
            .get("modelID")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            out.last_model = Some(m.to_owned());
        }
        let msg_parts = parts_by_msg
            .get(msg.id.as_str())
            .map_or(&[][..], Vec::as_slice);
        let mut any_tool_running = false;
        let mut any_tool_interrupted = false;
        for p in msg_parts {
            out.latest_ms = out.latest_ms.max(p.time_updated);
            if let Ok(pv) = serde_json::from_str::<Value>(&p.data) {
                if pv.get("type").and_then(Value::as_str) == Some("tool") {
                    let st = pv
                        .get("state")
                        .and_then(|s| s.get("status"))
                        .and_then(Value::as_str);
                    if matches!(st, Some("pending" | "running")) {
                        any_tool_running = true;
                    }
                    if pv
                        .get("state")
                        .and_then(|s| s.get("metadata"))
                        .and_then(|m| m.get("interrupted"))
                        .and_then(Value::as_bool)
                        == Some(true)
                    {
                        any_tool_interrupted = true;
                    }
                }
            }
        }

        let err_name = v
            .get("error")
            .and_then(|e| e.get("name"))
            .and_then(Value::as_str);
        let has_error = v.get("error").is_some_and(|e| !e.is_null());
        let completed_ms = v
            .get("time")
            .and_then(|t| t.get("completed"))
            .and_then(Value::as_i64);
        let finish = v.get("finish").and_then(Value::as_str);

        if any_tool_running {
            out.turn_open = true;
            out.aborted = false;
        } else if has_error {
            out.turn_open = false;
            out.has_terminal_turn = true;
            out.aborted = err_name == Some("MessageAbortedError") || any_tool_interrupted;
        } else if completed_ms.is_some() && finish != Some("tool-calls") {
            out.turn_open = false;
            out.has_terminal_turn = true;
            out.aborted = false;
        } else {
            out.turn_open = true;
            out.aborted = false;
        }
    }
    out
}

fn translate_session_events(
    session: &SessionRow,
    is_root: bool,
    messages: &[&MessageRow],
    parts_by_msg: &HashMap<&str, Vec<&PartRow>>,
) -> Vec<Event> {
    let mut events = Vec::new();
    if is_root {
        emit_root_session_preamble(session, messages.is_empty(), &mut events);
    }

    let mut last_user_effort: Option<String> = None;
    for msg in messages {
        let Ok(v) = serde_json::from_str::<Value>(&msg.data) else {
            continue;
        };
        let role = v.get("role").and_then(Value::as_str).unwrap_or("");
        let msg_parts = parts_by_msg
            .get(msg.id.as_str())
            .map_or(&[][..], Vec::as_slice);
        match role {
            "user" => translate_user_message(
                &v,
                epoch_ms_to_utc(msg.time_created),
                msg_parts,
                &mut last_user_effort,
                &mut events,
            ),
            "assistant" => translate_assistant_message(
                session,
                msg,
                &v,
                msg_parts,
                last_user_effort.as_deref(),
                &mut events,
            ),
            _ => {}
        }
    }

    events
}

fn emit_root_session_preamble(session: &SessionRow, no_messages: bool, events: &mut Vec<Event>) {
    let created = epoch_ms_to_utc(session.time_created);
    events.push(Event::SessionStart {
        timestamp: created,
        session: SessionId::new(session.id.clone()),
        directory: (!session.directory.is_empty()).then(|| session.directory.clone()),
        git_branch: None,
        version: (!session.version.is_empty()).then(|| session.version.clone()),
        platform: Some(SessionPlatform::OpenCode),
    });
    if !session.title.trim().is_empty() {
        events.push(Event::SessionTitle {
            session: SessionId::new(session.id.clone()),
            title: session.title.trim().to_owned(),
            explicit: false,
        });
    }
    // Seed session-level model if no assistant message has emitted one yet.
    if no_messages {
        if let Some(model) = &session.model {
            events.push(Event::AssistantTurn {
                timestamp: created,
                model: Some(model.clone()),
                effort: extract_effort_from_model(model),
                advisor: None,
                message: None,
                tokens: None,
            });
            events.push(Event::TurnEnd { timestamp: created });
        }
    }
}

fn translate_user_message(
    v: &Value,
    ts: DateTime<Utc>,
    msg_parts: &[&PartRow],
    last_user_effort: &mut Option<String>,
    events: &mut Vec<Event>,
) {
    if let Some(variant) = v
        .get("variant")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        *last_user_effort = Some(variant.to_owned());
    }
    let mut prompt_text = String::new();
    for p in msg_parts {
        if let Ok(pv) = serde_json::from_str::<Value>(&p.data) {
            if pv.get("type").and_then(Value::as_str) == Some("text") {
                if let Some(t) = pv.get("text").and_then(Value::as_str) {
                    if !prompt_text.is_empty() {
                        prompt_text.push(' ');
                    }
                    prompt_text.push_str(t.trim());
                }
            }
        }
    }
    events.push(Event::UserPrompt {
        timestamp: ts,
        summary: summarize(&prompt_text),
    });
}

fn translate_assistant_message(
    session: &SessionRow,
    msg: &MessageRow,
    v: &Value,
    msg_parts: &[&PartRow],
    last_user_effort: Option<&str>,
    events: &mut Vec<Event>,
) {
    let ts = epoch_ms_to_utc(msg.time_created);
    let model = v
        .get("modelID")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| session.model.clone());
    let effort = v
        .get("variant")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| model.as_deref().and_then(extract_effort_from_model))
        .or_else(|| last_user_effort.map(str::to_owned));
    let tokens = extract_opencode_tokens(v.get("tokens"));
    let message_id = Some(MessageId::new(msg.id.clone()));

    events.push(Event::AssistantTurn {
        timestamp: ts,
        model: model.clone(),
        effort,
        advisor: None,
        message: message_id.clone(),
        tokens,
    });

    let mut any_tool_running = false;
    for p in msg_parts {
        if translate_tool_part(p, model.as_ref(), message_id.as_ref(), events) {
            any_tool_running = true;
        }
    }

    let has_error = v.get("error").is_some_and(|e| !e.is_null());
    let completed_ms = v
        .get("time")
        .and_then(|t| t.get("completed"))
        .and_then(Value::as_i64);
    let finish = v.get("finish").and_then(Value::as_str);
    if !any_tool_running && (has_error || (completed_ms.is_some() && finish != Some("tool-calls")))
    {
        let end_ts = epoch_ms_to_utc(completed_ms.unwrap_or(msg.time_updated));
        events.push(Event::TurnEnd { timestamp: end_ts });
    }
}

/// Translates a single tool `PartRow` into domain events; returns `true` if pending/running.
fn translate_tool_part(
    p: &PartRow,
    model: Option<&String>,
    message_id: Option<&MessageId>,
    events: &mut Vec<Event>,
) -> bool {
    let Ok(pv) = serde_json::from_str::<Value>(&p.data) else {
        return false;
    };
    if pv.get("type").and_then(Value::as_str) != Some("tool") {
        return false;
    }
    let tool_name = pv
        .get("tool")
        .and_then(Value::as_str)
        .unwrap_or("tool")
        .to_owned();
    let call_id = pv
        .get("callID")
        .and_then(Value::as_str)
        .unwrap_or(&p.id)
        .to_owned();
    let tool_use = ToolUseId::new(call_id);
    let p_ts = epoch_ms_to_utc(p.time_created);
    let p_upd = epoch_ms_to_utc(p.time_updated);
    let state_obj = pv.get("state");
    let status = state_obj
        .and_then(|s| s.get("status"))
        .and_then(Value::as_str);
    let input = state_obj.and_then(|s| s.get("input"));

    if tool_name == "task" {
        emit_task_tool_part(
            ToolPartContext {
                tool_use,
                created: p_ts,
                updated: p_upd,
                state_obj,
                status,
                input,
            },
            model,
            message_id,
            events,
        );
    } else {
        emit_regular_tool_part(
            tool_name,
            ToolPartContext {
                tool_use,
                created: p_ts,
                updated: p_upd,
                state_obj,
                status,
                input,
            },
            model,
            message_id,
            events,
        );
    }

    matches!(status, Some("pending" | "running"))
}

struct ToolPartContext<'a> {
    tool_use: ToolUseId,
    created: DateTime<Utc>,
    updated: DateTime<Utc>,
    state_obj: Option<&'a Value>,
    status: Option<&'a str>,
    input: Option<&'a Value>,
}

fn emit_task_tool_part(
    ctx: ToolPartContext<'_>,
    model: Option<&String>,
    message_id: Option<&MessageId>,
    events: &mut Vec<Event>,
) {
    let kind = ctx
        .input
        .and_then(|i| i.get("subagent_type"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let description = ctx
        .input
        .and_then(|i| i.get("description"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    events.push(Event::SubagentStart {
        timestamp: ctx.created,
        tool_use: ctx.tool_use.clone(),
        kind,
        description,
        model: model.cloned(),
        message: message_id.cloned(),
        tokens: None,
    });
    if matches!(ctx.status, Some("completed" | "error")) {
        let child_agent = ctx
            .state_obj
            .and_then(|s| s.get("metadata"))
            .and_then(|m| m.get("sessionId"))
            .and_then(Value::as_str)
            .map(AgentId::new);
        events.push(Event::SubagentEnd {
            timestamp: ctx.updated,
            tool_use: Some(ctx.tool_use),
            agent: child_agent,
            interrupted: ctx.status == Some("error"),
        });
    }
}

fn emit_regular_tool_part(
    tool_name: String,
    ctx: ToolPartContext<'_>,
    model: Option<&String>,
    message_id: Option<&MessageId>,
    events: &mut Vec<Event>,
) {
    let argument = ctx.input.and_then(extract_tool_argument);
    events.push(Event::ToolUseStart {
        timestamp: ctx.created,
        tool_use: ctx.tool_use.clone(),
        name: tool_name,
        argument,
        model: model.cloned(),
        message: message_id.cloned(),
        tokens: None,
    });
    if matches!(ctx.status, Some("completed" | "error")) {
        let summary_raw = ctx
            .state_obj
            .and_then(|s| {
                s.get("error")
                    .and_then(Value::as_str)
                    .or_else(|| s.get("title").and_then(Value::as_str))
                    .or_else(|| s.get("output").and_then(Value::as_str))
            })
            .unwrap_or(if ctx.status == Some("error") {
                "error"
            } else {
                "ok"
            });
        events.push(Event::ToolResult {
            timestamp: ctx.updated,
            tool_use: ctx.tool_use,
            summary: summarize(summary_raw),
        });
    }
}

fn extract_opencode_tokens(val: Option<&Value>) -> Option<Tokens> {
    let t = val?;
    let input = t.get("input").and_then(Value::as_u64).unwrap_or(0);
    let output = t.get("output").and_then(Value::as_u64).unwrap_or(0);
    let reasoning = t.get("reasoning").and_then(Value::as_u64).unwrap_or(0);
    let cache = t.get("cache");
    let cache_read = cache
        .and_then(|c| c.get("read"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_creation = cache
        .and_then(|c| c.get("write"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = input + output + reasoning + cache_read + cache_creation;
    (total > 0).then_some(Tokens {
        input,
        output: output.saturating_add(reasoning),
        cache_read,
        cache_creation,
    })
}

fn extract_tool_argument(input: &Value) -> Option<String> {
    for key in [
        "description",
        "command",
        "filePath",
        "path",
        "pattern",
        "query",
        "url",
        "prompt",
    ] {
        if let Some(s) = input
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(summarize(s));
        }
    }
    None
}
