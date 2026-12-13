//! SQLite FTS5 + tag/link hybrid index backed by the system `libsqlite3`.
//!
//! Uses direct C FFI via `libc` with zero external database crates. The index
//! at `<vault>/index.sqlite` is a derived cache rebuilt incrementally from
//! curated Markdown files on disk.

use crate::model::{
    Kind, Page, PageMeta, Scope, SearchScope, canonical_page_ref, excerpt_l0, excerpt_l1, rrf_fuse,
};
use crate::vault::{DiskFile, Vault, current_utc_ymd};
use libc::{c_char, c_int, c_void};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fs;
use std::path::Path;
use std::ptr;

#[repr(C)]
struct Sqlite3 {
    _private: [u8; 0],
}

#[repr(C)]
struct Sqlite3Stmt {
    _private: [u8; 0],
}

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
const SQLITE_NULL: c_int = 5;

const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;
const SQLITE_OPEN_NOMUTEX: c_int = 0x0000_8000;

/// Special destructor instructing SQLite to copy bound strings immediately.
const SQLITE_TRANSIENT: isize = -1;

#[link(name = "sqlite3")]
unsafe extern "C" {
    fn sqlite3_open_v2(
        filename: *const c_char,
        pp_db: *mut *mut Sqlite3,
        flags: c_int,
        z_vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close_v2(db: *mut Sqlite3) -> c_int;
    fn sqlite3_exec(
        db: *mut Sqlite3,
        sql: *const c_char,
        callback: Option<
            unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_char, *mut *mut c_char) -> c_int,
        >,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_free(ptr: *mut c_void);
    fn sqlite3_busy_timeout(db: *mut Sqlite3, ms: c_int) -> c_int;
    fn sqlite3_errmsg(db: *mut Sqlite3) -> *const c_char;
    fn sqlite3_prepare_v2(
        db: *mut Sqlite3,
        z_sql: *const c_char,
        n_byte: c_int,
        pp_stmt: *mut *mut Sqlite3Stmt,
        pz_tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_finalize(stmt: *mut Sqlite3Stmt) -> c_int;
    fn sqlite3_step(stmt: *mut Sqlite3Stmt) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut Sqlite3Stmt,
        index: c_int,
        val: *const c_char,
        n: c_int,
        destructor: isize,
    ) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut Sqlite3Stmt, index: c_int, val: i64) -> c_int;
    fn sqlite3_bind_null(stmt: *mut Sqlite3Stmt, index: c_int) -> c_int;
    fn sqlite3_column_type(stmt: *mut Sqlite3Stmt, i_col: c_int) -> c_int;
    fn sqlite3_column_text(stmt: *mut Sqlite3Stmt, i_col: c_int) -> *const u8;
    fn sqlite3_column_bytes(stmt: *mut Sqlite3Stmt, i_col: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut Sqlite3Stmt, i_col: c_int) -> i64;
}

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

/// Read-write handle to `<vault>/index.sqlite`.
#[derive(Debug)]
pub struct IndexDb {
    raw: *mut Sqlite3,
}

// Each `IndexDb` owns its connection handle exclusively with `SQLITE_OPEN_NOMUTEX`.
unsafe impl Send for IndexDb {}

impl IndexDb {
    /// Opens or creates the SQLite index database at `path`, applying WAL pragmas
    /// and initializing the schema.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create index directory: {e}"))?;
        }

        let path_str = path.to_string_lossy();
        let c_path = CString::new(path_str.as_ref())
            .map_err(|_| "index path contains NUL byte".to_owned())?;

        let mut raw: *mut Sqlite3 = ptr::null_mut();
        let flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOMUTEX;
        let rc = unsafe { sqlite3_open_v2(c_path.as_ptr(), &mut raw, flags, ptr::null()) };
        if rc != SQLITE_OK || raw.is_null() {
            let msg = if raw.is_null() {
                format!("sqlite open failed ({rc})")
            } else {
                let err = unsafe {
                    let p = sqlite3_errmsg(raw);
                    if p.is_null() {
                        format!("sqlite open failed ({rc})")
                    } else {
                        CStr::from_ptr(p).to_string_lossy().into_owned()
                    }
                };
                unsafe {
                    let _ = sqlite3_close_v2(raw);
                }
                err
            };
            return Err(msg);
        }

        unsafe {
            let _ = sqlite3_busy_timeout(raw, 5000);
        }

        let db = Self { raw };
        db.exec_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;",
        )?;
        db.ensure_schema()?;
        Ok(db)
    }

    fn ensure_schema(&self) -> Result<(), String> {
        self.exec_batch(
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
                expires_at TEXT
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
            CREATE INDEX IF NOT EXISTS idx_page_links_to_ref ON page_links(to_ref);",
        )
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

        self.in_transaction(|| {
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
        self.in_transaction(|| {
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
                    self.exec_batch(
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

        Ok(SyncStats {
            indexed: files.len(),
            removed,
            unchanged: 0,
        })
    }

    /// Hybrid search combining FTS5 BM25, lexical tag/entity matching, and
    /// 1-hop link-neighbor graph expansion via Reciprocal Rank Fusion (`k = 60`,
    /// `1.5x` boost for pages in the active project).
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

        // Fuse channels via RRF with 1.5x boost for current-project pages.
        let project_prefix = format!("project:{project_id}:");
        let fused = rrf_fuse(&[&fts_ranked, &lexical_ranked, &graph_ranked], |key| {
            key.starts_with(&project_prefix)
        });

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

        let mut stmt = self.prepare(sql)?;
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

        let mut stmt = self.prepare(sql)?;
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
        let mut out_stmt = self.prepare("SELECT to_ref FROM page_links WHERE from_key = ?1")?;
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

        let mut in_stmt = self.prepare("SELECT from_key, to_ref FROM page_links")?;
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
                "SELECT page_key, scope, rel_path, title
                 FROM pages
                 WHERE (scope = 'global' OR (scope = 'project' AND project_id = ?1))
                   AND (expires_at IS NULL OR expires_at = '' OR substr(expires_at, 1, 10) >= ?2)",
                true,
            ),
            SearchScope::Project => (
                "SELECT page_key, scope, rel_path, title
                 FROM pages
                 WHERE scope = 'project' AND project_id = ?1
                   AND (expires_at IS NULL OR expires_at = '' OR substr(expires_at, 1, 10) >= ?2)",
                true,
            ),
            SearchScope::Global => (
                "SELECT page_key, scope, rel_path, title
                 FROM pages
                 WHERE scope = 'global'
                   AND (expires_at IS NULL OR expires_at = '' OR substr(expires_at, 1, 10) >= ?1)",
                false,
            ),
        };

        let mut stmt = self.prepare(sql)?;
        if bind_project {
            stmt.bind_str(1, project_id)?;
            stmt.bind_str(2, today)?;
        } else {
            stmt.bind_str(1, today)?;
        }

        let mut map = HashMap::new();
        while stmt.step()? {
            if let (Some(page_key), Some(scope_s), Some(rel_path), Some(title)) =
                (stmt.text(0), stmt.text(1), stmt.text(2), stmt.text(3))
            {
                let page_scope = Scope::parse(&scope_s).unwrap_or(Scope::Project);
                let slug = Path::new(&rel_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                map.insert(
                    page_key,
                    CatalogEntry {
                        scope: page_scope,
                        rel_path,
                        slug,
                        title,
                    },
                );
            }
        }
        Ok(map)
    }

    fn fetch_search_hit(&self, page_key: &str, score: f64) -> Result<Option<SearchHit>, String> {
        let mut stmt = self.prepare(
            "SELECT scope, project_id, kind, rel_path, title, summary, body, tags_json, updated_at, expires_at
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
        let mut stmt = self.prepare(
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
        let mut stmt = self.prepare("SELECT COUNT(*) FROM pages")?;
        if stmt.step()? {
            Ok(stmt.i64(0).max(0) as usize)
        } else {
            Ok(0)
        }
    }

    fn delete_page_key(&self, page_key: &str) -> Result<(), String> {
        let mut fts_del = self.prepare("DELETE FROM pages_fts WHERE page_key = ?1")?;
        fts_del.bind_str(1, page_key)?;
        let _ = fts_del.step()?;

        let mut page_del = self.prepare("DELETE FROM pages WHERE page_key = ?1")?;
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

        let mut ins_page = self.prepare(
            "INSERT INTO pages (
                page_key, scope, project_id, kind, rel_path, title, summary, body,
                tags_json, mtime_ns, size_bytes, updated_at, expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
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
        let _ = ins_page.step()?;

        let mut ins_fts = self.prepare(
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
            let mut ins_tag =
                self.prepare("INSERT OR IGNORE INTO page_tags (page_key, tag) VALUES (?1, ?2)")?;
            for tag in &page.meta.tags {
                ins_tag.reset()?;
                ins_tag.bind_str(1, page_key)?;
                ins_tag.bind_str(2, tag)?;
                let _ = ins_tag.step()?;
            }
        }

        if !page.meta.links.is_empty() {
            let mut ins_link = self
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

    fn in_transaction<T, F>(&self, f: F) -> Result<T, String>
    where
        F: FnOnce() -> Result<T, String>,
    {
        self.exec_batch("BEGIN IMMEDIATE;")?;
        match f() {
            Ok(val) => {
                self.exec_batch("COMMIT;")?;
                Ok(val)
            }
            Err(err) => {
                let _ = self.exec_batch("ROLLBACK;");
                Err(err)
            }
        }
    }

    fn exec_batch(&self, sql: &str) -> Result<(), String> {
        let c_sql = CString::new(sql).map_err(|_| "SQL contains NUL byte".to_owned())?;
        let mut errmsg: *mut c_char = ptr::null_mut();
        let rc =
            unsafe { sqlite3_exec(self.raw, c_sql.as_ptr(), None, ptr::null_mut(), &mut errmsg) };
        if rc != SQLITE_OK {
            let msg = if errmsg.is_null() {
                self.last_error(rc)
            } else {
                let s = unsafe { CStr::from_ptr(errmsg).to_string_lossy().into_owned() };
                unsafe { sqlite3_free(errmsg.cast::<c_void>()) };
                s
            };
            return Err(msg);
        }
        Ok(())
    }

    fn prepare(&self, sql: &str) -> Result<Stmt<'_>, String> {
        let c_sql = CString::new(sql).map_err(|_| "SQL contains NUL byte".to_owned())?;
        let mut stmt: *mut Sqlite3Stmt = ptr::null_mut();
        let rc = unsafe {
            sqlite3_prepare_v2(
                self.raw,
                c_sql.as_ptr(),
                c_sql.as_bytes().len() as c_int,
                &mut stmt,
                ptr::null_mut(),
            )
        };
        if rc != SQLITE_OK || stmt.is_null() {
            return Err(self.last_error(rc));
        }
        Ok(Stmt {
            raw: stmt,
            db: self,
        })
    }

    fn last_error(&self, rc: c_int) -> String {
        unsafe {
            let p = sqlite3_errmsg(self.raw);
            if p.is_null() {
                format!("sqlite error {rc}")
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }
}

impl Drop for IndexDb {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                let _ = sqlite3_close_v2(self.raw);
            }
            self.raw = ptr::null_mut();
        }
    }
}

#[link(name = "sqlite3")]
unsafe extern "C" {
    fn sqlite3_reset(stmt: *mut Sqlite3Stmt) -> c_int;
    fn sqlite3_clear_bindings(stmt: *mut Sqlite3Stmt) -> c_int;
}

struct Stmt<'a> {
    raw: *mut Sqlite3Stmt,
    db: &'a IndexDb,
}

impl<'a> Stmt<'a> {
    fn reset(&mut self) -> Result<(), String> {
        let rc = unsafe { sqlite3_reset(self.raw) };
        if rc != SQLITE_OK {
            return Err(self.db.last_error(rc));
        }
        let rc2 = unsafe { sqlite3_clear_bindings(self.raw) };
        if rc2 != SQLITE_OK {
            return Err(self.db.last_error(rc2));
        }
        Ok(())
    }

    fn bind_str(&mut self, index: usize, value: &str) -> Result<(), String> {
        let rc = unsafe {
            sqlite3_bind_text(
                self.raw,
                index as c_int,
                value.as_ptr().cast::<c_char>(),
                value.len() as c_int,
                SQLITE_TRANSIENT,
            )
        };
        if rc != SQLITE_OK {
            return Err(self.db.last_error(rc));
        }
        Ok(())
    }

    fn bind_opt_str(&mut self, index: usize, value: Option<&str>) -> Result<(), String> {
        match value {
            Some(s) => self.bind_str(index, s),
            None => {
                let rc = unsafe { sqlite3_bind_null(self.raw, index as c_int) };
                if rc != SQLITE_OK {
                    return Err(self.db.last_error(rc));
                }
                Ok(())
            }
        }
    }

    fn bind_i64(&mut self, index: usize, value: i64) -> Result<(), String> {
        let rc = unsafe { sqlite3_bind_int64(self.raw, index as c_int, value) };
        if rc != SQLITE_OK {
            return Err(self.db.last_error(rc));
        }
        Ok(())
    }

    fn step(&mut self) -> Result<bool, String> {
        let rc = unsafe { sqlite3_step(self.raw) };
        match rc {
            SQLITE_ROW => Ok(true),
            SQLITE_DONE => Ok(false),
            other => Err(self.db.last_error(other)),
        }
    }

    fn text(&self, col: usize) -> Option<String> {
        let c = col as c_int;
        let ty = unsafe { sqlite3_column_type(self.raw, c) };
        if ty == SQLITE_NULL {
            return None;
        }
        let ptr = unsafe { sqlite3_column_text(self.raw, c) };
        if ptr.is_null() {
            return Some(String::new());
        }
        let len = unsafe { sqlite3_column_bytes(self.raw, c) }.max(0) as usize;
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
        Some(String::from_utf8_lossy(bytes).into_owned())
    }

    fn i64(&self, col: usize) -> i64 {
        unsafe { sqlite3_column_int64(self.raw, col as c_int) }
    }
}

impl Drop for Stmt<'_> {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                let _ = sqlite3_finalize(self.raw);
            }
            self.raw = ptr::null_mut();
        }
    }
}

struct CatalogEntry {
    scope: Scope,
    rel_path: String,
    slug: String,
    title: String,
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
