//! SQLite FTS5 + tag/link hybrid index backed by the system `libsqlite3`.
//!
//! Uses direct C FFI via `libc` with zero external database crates. The index
//! at `<vault>/index.sqlite` is a derived cache rebuilt incrementally from
//! curated Markdown files on disk.

use crate::hooks::{
    CheckpointDiskFile, SessionCheckpoint, parse_checkpoint_markdown, redact_sensitive,
    scan_checkpoint_files,
};
use crate::model::{
    Kind, Page, PageMeta, PageUsageSignals, Scope, SearchScope, canonical_page_ref,
    compute_retention_multiplier, excerpt_l0, excerpt_l1, rrf_fuse, truncate_chars,
};
use crate::sqlite::Conn;
use crate::vault::{DiskFile, Vault, current_utc_ymd};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

/// Summary statistics from an index sync or full reindex operation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStats {
    pub indexed: usize,
    pub removed: usize,
    pub unchanged: usize,
}

/// Ranked memory search result returned by `IndexDb::search`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub page_ref: String,
    pub scope: Scope,
    pub kind: Kind,
    pub title: String,
    pub score: f64,
    pub snippet: String,
    pub tags: Vec<String>,
    pub updated_at: String,
}

/// Ranked session checkpoint search hit returned by `IndexDb::search_sessions`
/// and `memory_search` when `include_sessions: true`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSearchHit {
    pub session_id: String,
    pub project_id: String,
    pub agent: String,
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub status: String,
    pub updated_at: String,
    pub turn_count: usize,
    pub score: f64,
    pub snippet: String,
}

/// Indexed metadata record for a session checkpoint stored in `sessions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedSession {
    pub session_id: String,
    pub project_id: String,
    pub agent: String,
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub status: String,
    pub started_at: String,
    pub updated_at: String,
    pub turn_count: usize,
    pub first_goal: Option<String>,
    pub last_goal: Option<String>,
    pub touched_files: Vec<String>,
}

/// Read-write handle to `<vault>/index.sqlite`.
#[derive(Debug)]
pub struct IndexDb {
    conn: Conn,
}

impl IndexDb {
    /// Opens or creates the SQLite index database at `path`, applying WAL pragmas
    /// and initializing the schema.
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Conn::open(path, "index")?;
        conn.exec_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;",
        )?;
        let db = Self { conn };
        db.ensure_schema()?;
        Ok(db)
    }

    fn ensure_schema(&self) -> Result<(), String> {
        self.conn.exec_batch(
            "CREATE TABLE IF NOT EXISTS pages (
                page_key TEXT PRIMARY KEY,
                scope TEXT NOT NULL,
                project_id TEXT,
                kind TEXT NOT NULL,
                rel_path TEXT NOT NULL,
                title TEXT NOT NULL,
                summary TEXT NOT NULL,
                body TEXT NOT NULL,
                tags_json TEXT NOT NULL,
                mtime_ns INTEGER NOT NULL,
                size_bytes INTEGER NOT NULL,
                updated_at TEXT NOT NULL,
                expires_at TEXT,
                pinned INTEGER NOT NULL DEFAULT 0
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS pages_fts USING fts5(
                page_key UNINDEXED,
                title,
                summary,
                body,
                tags,
                rel_path,
                tokenize=\"unicode61 tokenchars '/'\"
            );

            CREATE TABLE IF NOT EXISTS page_tags (
                page_key TEXT NOT NULL,
                tag TEXT NOT NULL,
                PRIMARY KEY(page_key, tag),
                FOREIGN KEY(page_key) REFERENCES pages(page_key) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS page_links (
                from_key TEXT NOT NULL,
                to_ref TEXT NOT NULL,
                PRIMARY KEY(from_key, to_ref),
                FOREIGN KEY(from_key) REFERENCES pages(page_key) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_pages_scope_project ON pages(scope, project_id);
            CREATE INDEX IF NOT EXISTS idx_page_tags_tag ON page_tags(tag);
            CREATE INDEX IF NOT EXISTS idx_page_links_to_ref ON page_links(to_ref);

            CREATE TABLE IF NOT EXISTS sessions (
                session_key TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                project_id TEXT NOT NULL,
                agent TEXT NOT NULL,
                cwd TEXT,
                branch TEXT,
                status TEXT NOT NULL,
                event TEXT NOT NULL,
                started_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                turn_count INTEGER NOT NULL DEFAULT 0,
                first_goal TEXT,
                last_goal TEXT,
                last_output TEXT,
                touched_files_json TEXT NOT NULL,
                body TEXT NOT NULL,
                mtime_ns INTEGER NOT NULL,
                size_bytes INTEGER NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS sessions_fts USING fts5(
                session_key UNINDEXED,
                session_id UNINDEXED,
                project_id UNINDEXED,
                agent UNINDEXED,
                first_goal,
                last_goal,
                body,
                touched_files,
                tokenize=\"unicode61 tokenchars '/'\"
            );

            CREATE INDEX IF NOT EXISTS idx_sessions_project_updated
                ON sessions(project_id, updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_sessions_updated
                ON sessions(updated_at DESC);",
        )?;
        self.ensure_pages_pinned_column()?;
        self.ensure_sessions_columns()
    }

    fn ensure_sessions_columns(&self) -> Result<(), String> {
        let mut stmt = self.conn.prepare("PRAGMA table_info(sessions)")?;
        let mut cols = HashSet::new();
        while stmt.step()? {
            if let Some(name) = stmt.text(1) {
                cols.insert(name);
            }
        }
        drop(stmt);
        // Safe forward-compatible migrations if an earlier schema omitted optional columns.
        if !cols.contains("cwd") {
            self.conn
                .exec_batch("ALTER TABLE sessions ADD COLUMN cwd TEXT;")?;
        }
        if !cols.contains("started_at") {
            self.conn.exec_batch(
                "ALTER TABLE sessions ADD COLUMN started_at TEXT NOT NULL DEFAULT '';",
            )?;
        }
        if !cols.contains("turn_count") {
            self.conn.exec_batch(
                "ALTER TABLE sessions ADD COLUMN turn_count INTEGER NOT NULL DEFAULT 0;",
            )?;
        }
        if !cols.contains("first_goal") {
            self.conn
                .exec_batch("ALTER TABLE sessions ADD COLUMN first_goal TEXT;")?;
        }
        Ok(())
    }

    fn ensure_pages_pinned_column(&self) -> Result<(), String> {
        let mut stmt = self.conn.prepare("PRAGMA table_info(pages)")?;
        let mut has_pinned = false;
        while stmt.step()? {
            if stmt.text(1).as_deref() == Some("pinned") {
                has_pinned = true;
                break;
            }
        }
        drop(stmt);
        if !has_pinned {
            self.conn
                .exec_batch("ALTER TABLE pages ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;")?;
        }
        Ok(())
    }

    /// Incrementally synchronizes `_global/` and `projects/<project_id>/` from disk
    /// into SQLite, re-parsing only added/modified files and pruning removed ones.
    pub fn sync(&self, vault: &Vault, project_id: &str) -> Result<SyncStats, String> {
        let disk_files = vault
            .scan_disk_files(project_id)
            .map_err(|e| format!("failed to scan vault files: {e}"))?;

        let disk_map: HashMap<&str, &DiskFile> = disk_files
            .iter()
            .map(|f| (f.page_key.as_str(), f))
            .collect();

        let existing = self.load_fingerprints_for_project(project_id)?;

        let mut removed = Vec::new();
        for key in existing.keys() {
            if !disk_map.contains_key(key.as_str()) {
                removed.push(key.clone());
            }
        }

        let mut changed = Vec::new();
        let mut unchanged = 0usize;
        for file in &disk_files {
            match existing.get(&file.page_key) {
                Some(&(mtime_ns, size_bytes))
                    if mtime_ns == file.mtime_ns && size_bytes == file.size_bytes =>
                {
                    unchanged += 1;
                }
                _ => changed.push(file),
            }
        }

        if removed.is_empty() && changed.is_empty() {
            return Ok(SyncStats {
                indexed: 0,
                removed: 0,
                unchanged,
            });
        }

        self.conn.in_transaction(|| {
            for key in &removed {
                self.delete_page_key(key)?;
            }
            for file in &changed {
                let page = vault.parse_disk_file(file)?;
                self.upsert_page(&file.page_key, &page, file.mtime_ns, file.size_bytes)?;
            }
            Ok(())
        })?;

        Ok(SyncStats {
            indexed: changed.len(),
            removed: removed.len(),
            unchanged,
        })
    }

    /// Rebuilds the SQLite index from Markdown files on disk.
    ///
    /// When `project_id` is `Some(pid)`, rebuilds `_global/` + that project.
    /// When `project_id` is `None`, rebuilds the entire vault across all projects.
    pub fn reindex(&self, vault: &Vault, project_id: Option<&str>) -> Result<SyncStats, String> {
        let files = match project_id {
            Some(pid) => vault
                .scan_disk_files(pid)
                .map_err(|e| format!("failed to scan vault files: {e}"))?,
            None => vault
                .scan_all_disk_files()
                .map_err(|e| format!("failed to scan vault files: {e}"))?,
        };

        let mut removed = 0usize;
        self.conn.in_transaction(|| {
            match project_id {
                Some(pid) => {
                    let keys = self.load_fingerprints_for_project(pid)?;
                    removed = keys.len();
                    for key in keys.keys() {
                        self.delete_page_key(key)?;
                    }
                }
                None => {
                    removed = self.count_all_pages()?;
                    self.conn.exec_batch(
                        "DELETE FROM pages_fts;
                         DELETE FROM page_tags;
                         DELETE FROM page_links;
                         DELETE FROM pages;",
                    )?;
                }
            }

            for file in &files {
                let page = vault.parse_disk_file(file)?;
                self.upsert_page(&file.page_key, &page, file.mtime_ns, file.size_bytes)?;
            }
            Ok(())
        })?;

        // Keep sessions index in sync with on-disk checkpoints as well.
        let _ = self.sync_sessions(vault, project_id);

        Ok(SyncStats {
            indexed: files.len(),
            removed,
            unchanged: 0,
        })
    }

    /// Incrementally synchronizes on-disk `_checkpoints/*.md` files into the
    /// `sessions` and `sessions_fts` tables.
    ///
    /// When `project_id` is `Some(pid)`, syncs only that project's checkpoints.
    /// When `None`, syncs checkpoints across every project in the vault.
    pub fn sync_sessions(
        &self,
        vault: &Vault,
        project_id: Option<&str>,
    ) -> Result<SyncStats, String> {
        let disk_files = scan_checkpoint_files(vault.root(), project_id);
        let disk_map: HashMap<&str, &CheckpointDiskFile> = disk_files
            .iter()
            .map(|f| (f.session_key.as_str(), f))
            .collect();

        let existing = self.load_session_fingerprints(project_id)?;

        let mut removed = Vec::new();
        for key in existing.keys() {
            if !disk_map.contains_key(key.as_str()) {
                removed.push(key.clone());
            }
        }

        let mut changed = Vec::new();
        let mut unchanged = 0usize;
        for file in &disk_files {
            match existing.get(&file.session_key) {
                Some(&(mtime_ns, size_bytes))
                    if mtime_ns == file.mtime_ns && size_bytes == file.size_bytes =>
                {
                    unchanged += 1;
                }
                _ => changed.push(file),
            }
        }

        if removed.is_empty() && changed.is_empty() {
            return Ok(SyncStats {
                indexed: 0,
                removed: 0,
                unchanged,
            });
        }

        self.conn.in_transaction(|| {
            for key in &removed {
                self.delete_session_key(key)?;
            }
            for file in &changed {
                if let Ok(raw) = fs::read_to_string(&file.path) {
                    let mut cp = parse_checkpoint_markdown(&raw, &file.stem);
                    if cp.project_id.is_none() {
                        cp.project_id = Some(file.project_id.clone());
                    }
                    self.upsert_session(
                        &file.session_key,
                        &file.project_id,
                        &cp,
                        file.mtime_ns,
                        file.size_bytes,
                    )?;
                }
            }
            Ok(())
        })?;

        Ok(SyncStats {
            indexed: changed.len(),
            removed: removed.len(),
            unchanged,
        })
    }

    /// Lists indexed session checkpoints matching optional `project_ids` / `cwd_predicate`
    /// and optional `agent_filter`, sorted newest `updated_at` first.
    pub fn list_indexed_sessions<F>(
        &self,
        vault: &Vault,
        sync_project: Option<&str>,
        project_ids: Option<&HashSet<String>>,
        cwd_matches: F,
        agent_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<IndexedSession>, String>
    where
        F: Fn(&str) -> bool,
    {
        self.sync_sessions(vault, sync_project)?;
        if limit == 0 {
            return Ok(Vec::new());
        }

        let mut stmt = self.conn.prepare(
            "SELECT session_id, project_id, agent, cwd, branch, status, started_at,
                    updated_at, turn_count, first_goal, last_goal, touched_files_json
             FROM sessions
             ORDER BY updated_at DESC, session_id ASC",
        )?;

        let mut out = Vec::new();
        while stmt.step()? {
            let Some(session_id) = stmt.text(0) else {
                continue;
            };
            let project_id = stmt.text(1).unwrap_or_default();
            let agent = stmt.text(2).unwrap_or_default();
            let cwd = stmt.text(3).filter(|s| !s.trim().is_empty());

            if let Some(expected_agent) = agent_filter {
                if !agent.eq_ignore_ascii_case(expected_agent) {
                    continue;
                }
            }

            if let Some(allowed_pids) = project_ids {
                let in_project = allowed_pids.contains(&project_id);
                let in_cwd = cwd.as_deref().is_some_and(&cwd_matches);
                if !in_project && !in_cwd {
                    continue;
                }
            }

            let branch = stmt.text(4).filter(|s| !s.trim().is_empty());
            let status = stmt.text(5).unwrap_or_else(|| "completed".to_owned());
            let started_at = stmt.text(6).unwrap_or_default();
            let updated_at = stmt.text(7).unwrap_or_default();
            let turn_count = stmt.i64(8).max(0) as usize;
            let first_goal = stmt
                .text(9)
                .filter(|s| !s.trim().is_empty())
                .map(|s| redact_sensitive(&s));
            let last_goal = stmt
                .text(10)
                .filter(|s| !s.trim().is_empty())
                .map(|s| redact_sensitive(&s));
            let files_json = stmt.text(11).unwrap_or_else(|| "[]".to_owned());
            let touched_files: Vec<String> = serde_json::from_str::<Vec<String>>(&files_json)
                .unwrap_or_default()
                .into_iter()
                .map(|f| redact_sensitive(&f))
                .collect();

            out.push(IndexedSession {
                session_id,
                project_id,
                agent,
                cwd,
                branch,
                status,
                started_at: if started_at.is_empty() {
                    updated_at.clone()
                } else {
                    started_at
                },
                updated_at,
                turn_count,
                first_goal,
                last_goal,
                touched_files,
            });
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    /// Searches session checkpoints via FTS5 BM25 across turns, goals, and touched files.
    pub fn search_sessions<F>(
        &self,
        vault: &Vault,
        sync_project: Option<&str>,
        project_ids: Option<&HashSet<String>>,
        cwd_matches: F,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SessionSearchHit>, String>
    where
        F: Fn(&str) -> bool,
    {
        self.sync_sessions(vault, sync_project)?;
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let tokens = extract_fts5_tokens(trimmed);
        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        let fetch_limit = (limit * 4).max(20);
        let mut raw_hits = if tokens.len() > 1 {
            let and_expr = tokens.join(" AND ");
            self.run_sessions_fts_query(&and_expr, fetch_limit)?
        } else {
            Vec::new()
        };
        if raw_hits.is_empty() {
            let or_expr = tokens.join(" OR ");
            raw_hits = self.run_sessions_fts_query(&or_expr, fetch_limit)?;
        }

        let terms = extract_lexical_terms(trimmed);
        let mut out = Vec::new();
        for row in raw_hits {
            if let Some(allowed_pids) = project_ids {
                let in_project = allowed_pids.contains(&row.project_id);
                let in_cwd = row.cwd.as_deref().is_some_and(&cwd_matches);
                if !in_project && !in_cwd {
                    continue;
                }
            }
            let snippet = build_session_search_snippet(&row.body, &terms);
            out.push(SessionSearchHit {
                session_id: row.session_id,
                project_id: row.project_id,
                agent: row.agent,
                cwd: row.cwd,
                branch: row.branch,
                status: row.status,
                updated_at: row.updated_at,
                turn_count: row.turn_count,
                score: row.score,
                snippet: redact_sensitive(&snippet),
            });
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    /// Hybrid search combining FTS5 BM25, lexical tag/entity matching, and
    /// 1-hop link-neighbor graph expansion via Reciprocal Rank Fusion (`k = 60`,
    /// `1.5x` boost for pages in the active project), modulated by temporal
    /// salience decay and usage/feedback reinforcement.
    ///
    /// Runs incremental `sync()` first so manual `.md` edits are immediately searchable.
    pub fn search(
        &self,
        vault: &Vault,
        project_id: &str,
        query: &str,
        scope: SearchScope,
        limit: usize,
    ) -> Result<Vec<SearchHit>, String> {
        self.search_with_signals(vault, project_id, query, scope, limit, None)
    }

    /// Hybrid search applying optional per-page usage/feedback reinforcement signals.
    pub fn search_with_signals(
        &self,
        vault: &Vault,
        project_id: &str,
        query: &str,
        scope: SearchScope,
        limit: usize,
        signals: Option<&HashMap<String, PageUsageSignals>>,
    ) -> Result<Vec<SearchHit>, String> {
        self.sync(vault, project_id)?;
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let max_results = limit.max(1);
        let today = current_utc_ymd();

        // Channel 1: FTS5 BM25 retrieval (try strict AND first for precision,
        // falling back to OR when AND matches nothing).
        let fts_ranked = self.search_fts(project_id, trimmed, scope, &today, max_results * 3)?;

        // Load lightweight scope-filtered catalog for lexical matching & 1-hop link resolution.
        let scoped_pages = self.load_scoped_catalog(project_id, scope, &today)?;
        if scoped_pages.is_empty() {
            return Ok(Vec::new());
        }

        // Channel 2: Lexical tag / entity match across tags, rel_path, and title.
        let lexical_ranked =
            self.search_lexical(project_id, trimmed, scope, &today, &scoped_pages)?;

        // Channel 3: 1-hop link-neighbor expansion (outgoing + incoming) from top seeds.
        let graph_ranked =
            self.expand_link_neighbors(&fts_ranked, &lexical_ranked, &scoped_pages)?;

        // Fuse channels via RRF with 1.5x boost for current-project pages, then
        // modulate by salience/decay + usage/feedback reinforcement.
        let project_prefix = format!("project:{project_id}:");
        let mut fused: Vec<(String, f64)> =
            rrf_fuse(&[&fts_ranked, &lexical_ranked, &graph_ranked], |key| {
                key.starts_with(&project_prefix)
            })
            .into_iter()
            .map(|(page_key, base_score)| {
                let adjusted = match scoped_pages.get(&page_key) {
                    Some(entry) => {
                        let page_ref = canonical_page_ref(entry.scope, &entry.rel_path);
                        let sig = signals.and_then(|s| s.get(&page_ref));
                        let mult = compute_retention_multiplier(
                            entry.kind,
                            entry.pinned,
                            &entry.updated_at,
                            &today,
                            sig,
                        );
                        base_score * mult
                    }
                    None => base_score,
                };
                (page_key, adjusted)
            })
            .collect();

        fused.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut hits = Vec::with_capacity(max_results.min(fused.len()));
        for (page_key, score) in fused.into_iter().take(max_results) {
            if let Some(hit) = self.fetch_search_hit(&page_key, score)? {
                hits.push(hit);
            }
        }
        Ok(hits)
    }

    // -----------------------------------------------------------------------
    // Internal query & mutation helpers
    // -----------------------------------------------------------------------

    fn search_fts(
        &self,
        project_id: &str,
        query: &str,
        scope: SearchScope,
        today: &str,
        limit: usize,
    ) -> Result<Vec<String>, String> {
        let tokens = extract_fts5_tokens(query);
        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        if tokens.len() > 1 {
            let and_expr = tokens.join(" AND ");
            let strict_hits = self.run_fts_query(&and_expr, project_id, scope, today, limit)?;
            if !strict_hits.is_empty() {
                return Ok(strict_hits);
            }
        }

        let or_expr = tokens.join(" OR ");
        self.run_fts_query(&or_expr, project_id, scope, today, limit)
    }

    fn run_fts_query(
        &self,
        fts_expr: &str,
        project_id: &str,
        scope: SearchScope,
        today: &str,
        limit: usize,
    ) -> Result<Vec<String>, String> {
        let (sql, bind_project) = match scope {
            SearchScope::All => (
                "SELECT p.page_key
                 FROM pages_fts
                 JOIN pages p ON p.page_key = pages_fts.page_key
                 WHERE pages_fts MATCH ?1
                   AND (p.scope = 'global' OR (p.scope = 'project' AND p.project_id = ?2))
                   AND (p.expires_at IS NULL OR p.expires_at = '' OR substr(p.expires_at, 1, 10) >= ?3)
                 ORDER BY bm25(pages_fts, 0.0, 5.0, 3.0, 1.0, 4.0, 4.0) ASC, p.page_key ASC
                 LIMIT ?4",
                true,
            ),
            SearchScope::Project => (
                "SELECT p.page_key
                 FROM pages_fts
                 JOIN pages p ON p.page_key = pages_fts.page_key
                 WHERE pages_fts MATCH ?1
                   AND p.scope = 'project' AND p.project_id = ?2
                   AND (p.expires_at IS NULL OR p.expires_at = '' OR substr(p.expires_at, 1, 10) >= ?3)
                 ORDER BY bm25(pages_fts, 0.0, 5.0, 3.0, 1.0, 4.0, 4.0) ASC, p.page_key ASC
                 LIMIT ?4",
                true,
            ),
            SearchScope::Global => (
                "SELECT p.page_key
                 FROM pages_fts
                 JOIN pages p ON p.page_key = pages_fts.page_key
                 WHERE pages_fts MATCH ?1
                   AND p.scope = 'global'
                   AND (p.expires_at IS NULL OR p.expires_at = '' OR substr(p.expires_at, 1, 10) >= ?2)
                 ORDER BY bm25(pages_fts, 0.0, 5.0, 3.0, 1.0, 4.0, 4.0) ASC, p.page_key ASC
                 LIMIT ?3",
                false,
            ),
        };

        let mut stmt = self.conn.prepare(sql)?;
        stmt.bind_str(1, fts_expr)?;
        if bind_project {
            stmt.bind_str(2, project_id)?;
            stmt.bind_str(3, today)?;
            stmt.bind_i64(4, limit as i64)?;
        } else {
            stmt.bind_str(2, today)?;
            stmt.bind_i64(3, limit as i64)?;
        }

        let mut out = Vec::new();
        while stmt.step()? {
            if let Some(key) = stmt.text(0) {
                out.push(key);
            }
        }
        Ok(out)
    }

    fn search_lexical(
        &self,
        project_id: &str,
        query: &str,
        scope: SearchScope,
        today: &str,
        catalog: &HashMap<String, CatalogEntry>,
    ) -> Result<Vec<String>, String> {
        let terms = extract_lexical_terms(query);
        if terms.is_empty() {
            return Ok(Vec::new());
        }

        let mut scores: BTreeMap<String, usize> = BTreeMap::new();

        // Score tag matches from `page_tags` table.
        let (sql, bind_project) = match scope {
            SearchScope::All => (
                "SELECT pt.page_key, pt.tag
                 FROM page_tags pt
                 JOIN pages p ON p.page_key = pt.page_key
                 WHERE (p.scope = 'global' OR (p.scope = 'project' AND p.project_id = ?1))
                   AND (p.expires_at IS NULL OR p.expires_at = '' OR substr(p.expires_at, 1, 10) >= ?2)",
                true,
            ),
            SearchScope::Project => (
                "SELECT pt.page_key, pt.tag
                 FROM page_tags pt
                 JOIN pages p ON p.page_key = pt.page_key
                 WHERE p.scope = 'project' AND p.project_id = ?1
                   AND (p.expires_at IS NULL OR p.expires_at = '' OR substr(p.expires_at, 1, 10) >= ?2)",
                true,
            ),
            SearchScope::Global => (
                "SELECT pt.page_key, pt.tag
                 FROM page_tags pt
                 JOIN pages p ON p.page_key = pt.page_key
                 WHERE p.scope = 'global'
                   AND (p.expires_at IS NULL OR p.expires_at = '' OR substr(p.expires_at, 1, 10) >= ?1)",
                false,
            ),
        };

        let mut stmt = self.conn.prepare(sql)?;
        if bind_project {
            stmt.bind_str(1, project_id)?;
            stmt.bind_str(2, today)?;
        } else {
            stmt.bind_str(1, today)?;
        }

        while stmt.step()? {
            if let (Some(key), Some(tag)) = (stmt.text(0), stmt.text(1)) {
                let tag_lower = tag.to_ascii_lowercase();
                for term in &terms {
                    if tag_lower == *term {
                        *scores.entry(key.clone()).or_insert(0) += 4;
                    } else if tag_lower.starts_with(term.as_str())
                        || (term.len() >= 3 && tag_lower.contains(term.as_str()))
                    {
                        *scores.entry(key.clone()).or_insert(0) += 2;
                    }
                }
            }
        }

        // Score entity matches on `rel_path` and `title`.
        for (key, entry) in catalog {
            let rel_lower = entry.rel_path.to_ascii_lowercase();
            let title_lower = entry.title.to_ascii_lowercase();
            let mut bonus = 0usize;
            for term in &terms {
                if rel_lower == *term || entry.slug == *term {
                    bonus += 4;
                } else if rel_lower.contains(term.as_str()) {
                    bonus += 2;
                }
                if title_lower.contains(term.as_str()) {
                    bonus += 2;
                }
            }
            if bonus > 0 {
                *scores.entry(key.clone()).or_insert(0) += bonus;
            }
        }

        let mut ranked: Vec<(String, usize)> = scores.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        Ok(ranked.into_iter().map(|(k, _)| k).collect())
    }

    fn expand_link_neighbors(
        &self,
        fts_ranked: &[String],
        lexical_ranked: &[String],
        catalog: &HashMap<String, CatalogEntry>,
    ) -> Result<Vec<String>, String> {
        let mut seeds = Vec::new();
        let mut seen_seeds = HashSet::new();
        for key in fts_ranked
            .iter()
            .take(5)
            .chain(lexical_ranked.iter().take(5))
        {
            if seen_seeds.insert(key.as_str()) {
                seeds.push(key.as_str());
            }
        }
        if seeds.is_empty() {
            return Ok(Vec::new());
        }

        // Build lookup index from link target aliases -> matching page_keys inside allowed scope.
        let mut alias_to_keys: HashMap<String, Vec<String>> = HashMap::new();
        for (key, entry) in catalog {
            for alias in entry.link_aliases() {
                alias_to_keys.entry(alias).or_default().push(key.clone());
            }
        }

        let mut neighbor_scores: BTreeMap<String, usize> = BTreeMap::new();

        // Outgoing 1-hop links from each seed.
        let mut out_stmt = self
            .conn
            .prepare("SELECT to_ref FROM page_links WHERE from_key = ?1")?;
        for (seed_idx, seed_key) in seeds.iter().enumerate() {
            let weight = seeds.len().saturating_sub(seed_idx).max(1);
            out_stmt.reset()?;
            out_stmt.bind_str(1, seed_key)?;
            while out_stmt.step()? {
                if let Some(to_ref) = out_stmt.text(0) {
                    let norm = normalize_link_target(&to_ref);
                    if let Some(targets) = alias_to_keys.get(&norm) {
                        for target_key in targets {
                            if target_key != seed_key {
                                *neighbor_scores.entry(target_key.clone()).or_insert(0) += weight;
                            }
                        }
                    }
                }
            }
        }

        // Incoming 1-hop links (backlinks) pointing to any seed.
        let mut seed_aliases: HashMap<String, usize> = HashMap::new();
        for (seed_idx, seed_key) in seeds.iter().enumerate() {
            let weight = seeds.len().saturating_sub(seed_idx).max(1);
            if let Some(entry) = catalog.get(*seed_key) {
                for alias in entry.link_aliases() {
                    let e = seed_aliases.entry(alias).or_insert(0);
                    *e = (*e).max(weight);
                }
            }
        }

        let mut in_stmt = self
            .conn
            .prepare("SELECT from_key, to_ref FROM page_links")?;
        while in_stmt.step()? {
            if let (Some(from_key), Some(to_ref)) = (in_stmt.text(0), in_stmt.text(1)) {
                if !catalog.contains_key(&from_key) || seen_seeds.contains(from_key.as_str()) {
                    continue;
                }
                let norm = normalize_link_target(&to_ref);
                if let Some(&weight) = seed_aliases.get(&norm) {
                    *neighbor_scores.entry(from_key).or_insert(0) += weight;
                }
            }
        }

        let mut ranked: Vec<(String, usize)> = neighbor_scores.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        Ok(ranked.into_iter().map(|(k, _)| k).collect())
    }

    fn load_scoped_catalog(
        &self,
        project_id: &str,
        scope: SearchScope,
        today: &str,
    ) -> Result<HashMap<String, CatalogEntry>, String> {
        let (sql, bind_project) = match scope {
            SearchScope::All => (
                "SELECT page_key, scope, kind, rel_path, title, updated_at, pinned
                 FROM pages
                 WHERE (scope = 'global' OR (scope = 'project' AND project_id = ?1))
                   AND (expires_at IS NULL OR expires_at = '' OR substr(expires_at, 1, 10) >= ?2)",
                true,
            ),
            SearchScope::Project => (
                "SELECT page_key, scope, kind, rel_path, title, updated_at, pinned
                 FROM pages
                 WHERE scope = 'project' AND project_id = ?1
                   AND (expires_at IS NULL OR expires_at = '' OR substr(expires_at, 1, 10) >= ?2)",
                true,
            ),
            SearchScope::Global => (
                "SELECT page_key, scope, kind, rel_path, title, updated_at, pinned
                 FROM pages
                 WHERE scope = 'global'
                   AND (expires_at IS NULL OR expires_at = '' OR substr(expires_at, 1, 10) >= ?1)",
                false,
            ),
        };

        let mut stmt = self.conn.prepare(sql)?;
        if bind_project {
            stmt.bind_str(1, project_id)?;
            stmt.bind_str(2, today)?;
        } else {
            stmt.bind_str(1, today)?;
        }

        let mut map = HashMap::new();
        while stmt.step()? {
            if let (Some(page_key), Some(scope_s), Some(kind_s), Some(rel_path), Some(title)) = (
                stmt.text(0),
                stmt.text(1),
                stmt.text(2),
                stmt.text(3),
                stmt.text(4),
            ) {
                let page_scope = Scope::parse(&scope_s).unwrap_or(Scope::Project);
                let kind = Kind::parse(&kind_s).unwrap_or(Kind::Note);
                let updated_at = stmt.text(5).unwrap_or_default();
                let pinned = stmt.i64(6) != 0;
                let slug = Path::new(&rel_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                map.insert(
                    page_key,
                    CatalogEntry {
                        scope: page_scope,
                        kind,
                        rel_path,
                        slug,
                        title,
                        updated_at,
                        pinned,
                    },
                );
            }
        }
        Ok(map)
    }

    fn fetch_search_hit(&self, page_key: &str, score: f64) -> Result<Option<SearchHit>, String> {
        let mut stmt = self.conn.prepare(
            "SELECT scope, project_id, kind, rel_path, title, summary, body, tags_json, updated_at, expires_at, pinned
             FROM pages
             WHERE page_key = ?1",
        )?;
        stmt.bind_str(1, page_key)?;
        if !stmt.step()? {
            return Ok(None);
        }

        let scope = Scope::parse(&stmt.text(0).unwrap_or_default()).unwrap_or(Scope::Project);
        let project_id = stmt.text(1);
        let kind = Kind::parse(&stmt.text(2).unwrap_or_default()).unwrap_or(Kind::Note);
        let rel_path = stmt.text(3).unwrap_or_default();
        let title = stmt.text(4).unwrap_or_default();
        let summary = stmt.text(5).unwrap_or_default();
        let body = stmt.text(6).unwrap_or_default();
        let tags_json = stmt.text(7).unwrap_or_else(|| "[]".to_owned());
        let updated_at = stmt.text(8).unwrap_or_default();
        let expires_at = stmt.text(9);
        let pinned = stmt.i64(10) != 0;

        let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
        let page_ref = canonical_page_ref(scope, &rel_path);
        let slug = Path::new(&rel_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_owned();

        let page = Page {
            meta: PageMeta {
                scope,
                project_id,
                kind,
                slug,
                rel_path,
                page_ref: page_ref.clone(),
                title: title.clone(),
                summary: summary.clone(),
                tags: tags.clone(),
                links: Vec::new(),
                updated_at: updated_at.clone(),
                expires_at,
                pinned,
            },
            body,
        };

        let snippet = if summary.chars().count() >= 80 {
            excerpt_l0(&page)
        } else {
            excerpt_l1(&page)
        };

        Ok(Some(SearchHit {
            page_ref,
            scope,
            kind,
            title,
            score,
            snippet,
            tags,
            updated_at,
        }))
    }

    fn load_fingerprints_for_project(
        &self,
        project_id: &str,
    ) -> Result<HashMap<String, (i64, i64)>, String> {
        let mut stmt = self.conn.prepare(
            "SELECT page_key, mtime_ns, size_bytes
             FROM pages
             WHERE scope = 'global' OR (scope = 'project' AND project_id = ?1)",
        )?;
        stmt.bind_str(1, project_id)?;

        let mut map = HashMap::new();
        while stmt.step()? {
            if let Some(key) = stmt.text(0) {
                let mtime_ns = stmt.i64(1);
                let size_bytes = stmt.i64(2);
                map.insert(key, (mtime_ns, size_bytes));
            }
        }
        Ok(map)
    }

    fn count_all_pages(&self) -> Result<usize, String> {
        let mut stmt = self.conn.prepare("SELECT COUNT(*) FROM pages")?;
        if stmt.step()? {
            Ok(stmt.i64(0).max(0) as usize)
        } else {
            Ok(0)
        }
    }

    fn delete_page_key(&self, page_key: &str) -> Result<(), String> {
        let mut fts_del = self
            .conn
            .prepare("DELETE FROM pages_fts WHERE page_key = ?1")?;
        fts_del.bind_str(1, page_key)?;
        let _ = fts_del.step()?;

        let mut page_del = self.conn.prepare("DELETE FROM pages WHERE page_key = ?1")?;
        page_del.bind_str(1, page_key)?;
        let _ = page_del.step()?;
        Ok(())
    }

    fn upsert_page(
        &self,
        page_key: &str,
        page: &Page,
        mtime_ns: i64,
        size_bytes: i64,
    ) -> Result<(), String> {
        // Clear old FTS/tag/link rows first so updates are clean and idempotent.
        self.delete_page_key(page_key)?;

        let tags_json = serde_json::to_string(&page.meta.tags).unwrap_or_else(|_| "[]".to_owned());
        let tags_text = page.meta.tags.join(" ");

        let mut ins_page = self.conn.prepare(
            "INSERT INTO pages (
                page_key, scope, project_id, kind, rel_path, title, summary, body,
                tags_json, mtime_ns, size_bytes, updated_at, expires_at, pinned
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )?;
        ins_page.bind_str(1, page_key)?;
        ins_page.bind_str(2, page.meta.scope.as_str())?;
        ins_page.bind_opt_str(3, page.meta.project_id.as_deref())?;
        ins_page.bind_str(4, page.meta.kind.as_str())?;
        ins_page.bind_str(5, &page.meta.rel_path)?;
        ins_page.bind_str(6, &page.meta.title)?;
        ins_page.bind_str(7, &page.meta.summary)?;
        ins_page.bind_str(8, &page.body)?;
        ins_page.bind_str(9, &tags_json)?;
        ins_page.bind_i64(10, mtime_ns)?;
        ins_page.bind_i64(11, size_bytes)?;
        ins_page.bind_str(12, &page.meta.updated_at)?;
        ins_page.bind_opt_str(13, page.meta.expires_at.as_deref())?;
        ins_page.bind_i64(14, i64::from(page.meta.pinned))?;
        let _ = ins_page.step()?;

        let mut ins_fts = self.conn.prepare(
            "INSERT INTO pages_fts (page_key, title, summary, body, tags, rel_path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        ins_fts.bind_str(1, page_key)?;
        ins_fts.bind_str(2, &page.meta.title)?;
        ins_fts.bind_str(3, &page.meta.summary)?;
        ins_fts.bind_str(4, &page.body)?;
        ins_fts.bind_str(5, &tags_text)?;
        ins_fts.bind_str(6, &page.meta.rel_path)?;
        let _ = ins_fts.step()?;

        if !page.meta.tags.is_empty() {
            let mut ins_tag = self
                .conn
                .prepare("INSERT OR IGNORE INTO page_tags (page_key, tag) VALUES (?1, ?2)")?;
            for tag in &page.meta.tags {
                ins_tag.reset()?;
                ins_tag.bind_str(1, page_key)?;
                ins_tag.bind_str(2, tag)?;
                let _ = ins_tag.step()?;
            }
        }

        if !page.meta.links.is_empty() {
            let mut ins_link = self
                .conn
                .prepare("INSERT OR IGNORE INTO page_links (from_key, to_ref) VALUES (?1, ?2)")?;
            for link in &page.meta.links {
                ins_link.reset()?;
                ins_link.bind_str(1, page_key)?;
                ins_link.bind_str(2, link)?;
                let _ = ins_link.step()?;
            }
        }

        Ok(())
    }

    fn load_session_fingerprints(
        &self,
        project_id: Option<&str>,
    ) -> Result<HashMap<String, (i64, i64)>, String> {
        let mut map = HashMap::new();
        let mut stmt = match project_id {
            Some(pid) => {
                let mut s = self.conn.prepare(
                    "SELECT session_key, mtime_ns, size_bytes FROM sessions WHERE project_id = ?1",
                )?;
                s.bind_str(1, pid)?;
                s
            }
            None => self
                .conn
                .prepare("SELECT session_key, mtime_ns, size_bytes FROM sessions")?,
        };
        while stmt.step()? {
            if let Some(key) = stmt.text(0) {
                map.insert(key, (stmt.i64(1), stmt.i64(2)));
            }
        }
        Ok(map)
    }

    fn delete_session_key(&self, session_key: &str) -> Result<(), String> {
        let mut fts_del = self
            .conn
            .prepare("DELETE FROM sessions_fts WHERE session_key = ?1")?;
        fts_del.bind_str(1, session_key)?;
        let _ = fts_del.step()?;

        let mut row_del = self
            .conn
            .prepare("DELETE FROM sessions WHERE session_key = ?1")?;
        row_del.bind_str(1, session_key)?;
        let _ = row_del.step()?;
        Ok(())
    }

    fn upsert_session(
        &self,
        session_key: &str,
        project_id: &str,
        cp: &SessionCheckpoint,
        mtime_ns: i64,
        size_bytes: i64,
    ) -> Result<(), String> {
        self.delete_session_key(session_key)?;

        let first_goal = cp
            .first_goal()
            .map(|g| truncate_chars(&redact_sensitive(g), 220));
        let last_goal = cp
            .last_goal()
            .map(|g| truncate_chars(&redact_sensitive(g), 220));
        let last_output = cp
            .last_assistant_summary
            .as_deref()
            .map(|s| truncate_chars(&redact_sensitive(s), 400));
        let redacted_files: Vec<String> = cp
            .touched_files
            .iter()
            .map(|f| redact_sensitive(f))
            .collect();
        let touched_files_json =
            serde_json::to_string(&redacted_files).unwrap_or_else(|_| "[]".to_owned());
        let touched_files_text = redacted_files.join(" ");
        let body = build_session_index_body(cp);
        let status = cp.effective_status().to_owned();
        let started_at = cp.effective_started_at().to_owned();
        let turn_count = cp.turn_count() as i64;

        let mut ins = self.conn.prepare(
            "INSERT INTO sessions (
                session_key, session_id, project_id, agent, cwd, branch, status, event,
                started_at, updated_at, turn_count, first_goal, last_goal, last_output,
                touched_files_json, body, mtime_ns, size_bytes
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13, ?14,
                ?15, ?16, ?17, ?18
             )",
        )?;
        ins.bind_str(1, session_key)?;
        ins.bind_str(2, &cp.session_id)?;
        ins.bind_str(3, project_id)?;
        ins.bind_str(4, &cp.agent)?;
        ins.bind_opt_str(5, cp.cwd.as_deref())?;
        ins.bind_opt_str(6, cp.branch.as_deref())?;
        ins.bind_str(7, &status)?;
        ins.bind_str(8, &cp.event)?;
        ins.bind_str(9, &started_at)?;
        ins.bind_str(10, &cp.updated_at)?;
        ins.bind_i64(11, turn_count)?;
        ins.bind_opt_str(12, first_goal.as_deref())?;
        ins.bind_opt_str(13, last_goal.as_deref())?;
        ins.bind_opt_str(14, last_output.as_deref())?;
        ins.bind_str(15, &touched_files_json)?;
        ins.bind_str(16, &body)?;
        ins.bind_i64(17, mtime_ns)?;
        ins.bind_i64(18, size_bytes)?;
        let _ = ins.step()?;

        let mut ins_fts = self.conn.prepare(
            "INSERT INTO sessions_fts (
                session_key, session_id, project_id, agent, first_goal, last_goal, body, touched_files
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        ins_fts.bind_str(1, session_key)?;
        ins_fts.bind_str(2, &cp.session_id)?;
        ins_fts.bind_str(3, project_id)?;
        ins_fts.bind_str(4, &cp.agent)?;
        ins_fts.bind_str(5, first_goal.as_deref().unwrap_or(""))?;
        ins_fts.bind_str(6, last_goal.as_deref().unwrap_or(""))?;
        ins_fts.bind_str(7, &body)?;
        ins_fts.bind_str(8, &touched_files_text)?;
        let _ = ins_fts.step()?;

        Ok(())
    }

    fn run_sessions_fts_query(
        &self,
        fts_expr: &str,
        limit: usize,
    ) -> Result<Vec<RawSessionHit>, String> {
        let mut stmt = self.conn.prepare(
            "SELECT s.session_id, s.project_id, s.agent, s.cwd, s.branch, s.status,
                    s.updated_at, s.turn_count, s.body,
                    bm25(sessions_fts, 0.0, 0.0, 0.0, 0.0, 3.0, 4.0, 1.0, 3.0) AS rank
             FROM sessions_fts
             JOIN sessions s ON s.session_key = sessions_fts.session_key
             WHERE sessions_fts MATCH ?1
             ORDER BY rank ASC, s.updated_at DESC, s.session_id ASC
             LIMIT ?2",
        )?;
        stmt.bind_str(1, fts_expr)?;
        stmt.bind_i64(2, limit as i64)?;

        let mut out = Vec::new();
        while stmt.step()? {
            let Some(session_id) = stmt.text(0) else {
                continue;
            };
            let bm25_rank = stmt.f64(9);
            // Convert SQLite's negative BM25 rank (lower = better) into a clean positive score.
            let score = 1.0 / (1.0 + bm25_rank.abs());
            out.push(RawSessionHit {
                session_id,
                project_id: stmt.text(1).unwrap_or_default(),
                agent: stmt.text(2).unwrap_or_default(),
                cwd: stmt.text(3).filter(|s| !s.trim().is_empty()),
                branch: stmt.text(4).filter(|s| !s.trim().is_empty()),
                status: stmt.text(5).unwrap_or_else(|| "completed".to_owned()),
                updated_at: stmt.text(6).unwrap_or_default(),
                turn_count: stmt.i64(7).max(0) as usize,
                body: stmt.text(8).unwrap_or_default(),
                score,
            });
        }
        Ok(out)
    }
}

struct RawSessionHit {
    session_id: String,
    project_id: String,
    agent: String,
    cwd: Option<String>,
    branch: Option<String>,
    status: String,
    updated_at: String,
    turn_count: usize,
    body: String,
    score: f64,
}

fn build_session_index_body(cp: &SessionCheckpoint) -> String {
    let mut parts = Vec::new();
    let turns = cp.effective_turns();
    for turn in &turns {
        if let Some(p) = turn
            .user_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("User: {}", redact_sensitive(p)));
        }
        if let Some(a) = turn
            .assistant_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("Assistant: {}", redact_sensitive(a)));
        }
        if !turn.touched_files.is_empty() {
            let files: Vec<String> = turn
                .touched_files
                .iter()
                .map(|f| redact_sensitive(f))
                .collect();
            parts.push(format!("Files: {}", files.join(", ")));
        }
        if !turn.tools.is_empty() {
            let tools: Vec<String> = turn.tools.iter().map(|t| redact_sensitive(t)).collect();
            parts.push(format!("Tools: {}", tools.join(", ")));
        }
    }
    if parts.is_empty() {
        if let Some(g) = cp.last_user_prompt.as_deref() {
            parts.push(redact_sensitive(g));
        }
        if let Some(o) = cp.last_assistant_summary.as_deref() {
            parts.push(redact_sensitive(o));
        }
    }
    if !cp.detected_preferences.is_empty() {
        let prefs: Vec<String> = cp
            .detected_preferences
            .iter()
            .map(|p| redact_sensitive(p))
            .collect();
        parts.push(format!("Preferences: {}", prefs.join(" ; ")));
    }
    parts.join("\n")
}

fn build_session_search_snippet(body: &str, terms: &[String]) -> String {
    let single_line = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.is_empty() {
        return String::new();
    }
    const SNIPPET_LEN: usize = 300;
    if single_line.chars().count() <= SNIPPET_LEN {
        return single_line;
    }

    let lower = single_line.to_ascii_lowercase();
    let best_byte = terms
        .iter()
        .filter(|t| t.len() >= 2)
        .filter_map(|t| lower.find(t.as_str()))
        .min();

    let Some(match_byte) = best_byte else {
        return truncate_chars(&single_line, SNIPPET_LEN);
    };

    let char_pos = single_line[..match_byte].chars().count();
    let start_char = char_pos.saturating_sub(80);
    let chars: Vec<char> = single_line.chars().collect();
    let end_char = (start_char + SNIPPET_LEN).min(chars.len());
    let mut snippet: String = chars[start_char..end_char].iter().collect();
    if start_char > 0 {
        snippet = format!("...{}", snippet.trim_start());
    }
    if end_char < chars.len() {
        snippet = format!("{}...", snippet.trim_end());
    }
    snippet
}

struct CatalogEntry {
    scope: Scope,
    kind: Kind,
    rel_path: String,
    slug: String,
    title: String,
    updated_at: String,
    pinned: bool,
}

impl CatalogEntry {
    fn link_aliases(&self) -> Vec<String> {
        let rel_lower = self.rel_path.to_ascii_lowercase();
        let rel_no_md = rel_lower
            .strip_suffix(".md")
            .unwrap_or(&rel_lower)
            .to_owned();
        let canonical = format!("{}:{rel_lower}", self.scope.as_str());
        let canonical_no_md = format!("{}:{rel_no_md}", self.scope.as_str());
        vec![
            canonical,
            canonical_no_md,
            rel_lower,
            rel_no_md,
            self.slug.clone(),
        ]
    }
}

fn normalize_link_target(raw: &str) -> String {
    raw.trim()
        .strip_prefix("./")
        .unwrap_or(raw.trim())
        .split('#')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// Sanitizes an arbitrary user query into safe double-quoted FTS5 prefix tokens.
///
/// Preserves `/` inside path tokens (matching `tokenize="unicode61 tokenchars '/'"`),
/// strips punctuation that could trigger FTS5 syntax errors (`-`, `:`, `"`, `*`, etc.),
/// double-quotes every token so FTS5 operators (`AND`/`OR`/`NOT`/`NEAR`) are treated
/// literally, and applies prefix matching `*` to each token.
fn extract_fts5_tokens(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut seen = HashSet::new();
    let mut cur = String::new();

    for ch in raw.chars() {
        if ch.is_alphanumeric() || ch == '/' {
            cur.push(ch);
        } else if !cur.is_empty() {
            push_fts_token(&cur, &mut seen, &mut tokens);
            cur.clear();
        }
    }
    if !cur.is_empty() {
        push_fts_token(&cur, &mut seen, &mut tokens);
    }

    tokens
}

fn push_fts_token(raw: &str, seen: &mut HashSet<String>, out: &mut Vec<String>) {
    let cleaned = raw.trim_matches('/');
    if cleaned.is_empty() {
        return;
    }
    let lower = cleaned.to_ascii_lowercase();
    if seen.insert(lower) {
        let escaped = cleaned.replace('"', "");
        if !escaped.is_empty() {
            out.push(format!("\"{escaped}\"*"));
        }
    }
}

fn extract_lexical_terms(raw: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut seen = HashSet::new();

    for word in raw.split_whitespace() {
        let trimmed = word
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != '-' && c != '_')
            .to_ascii_lowercase();
        if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
            terms.push(trimmed.clone());
        }
        // Also split hyphenated/punctuated compounds into sub-tokens.
        for sub in trimmed.split(|c: char| !c.is_alphanumeric() && c != '/') {
            let sub = sub.trim_matches('/');
            if sub.len() >= 2 && seen.insert(sub.to_owned()) {
                terms.push(sub.to_owned());
            }
        }
    }
    terms
}
