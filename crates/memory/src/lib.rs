//! Curated local Markdown memory vault, SQLite FTS5 hybrid search index,
//! deterministic session briefing compiler, agent bundle generators, and
//! stdio MCP server for AI coding agents.
//!
//! Zero network dependencies; all writes stay strictly within the configured
//! vault directory and isolated Antigravity bundle directory.

pub mod brief;
pub mod bundle;
pub mod db;
pub mod mcp;
pub mod model;
pub mod project;
pub mod vault;

pub use brief::{
    BriefStats, Briefing, DEFAULT_BRIEF_MAX_CHARS, MAX_BRIEF_MAX_CHARS, MIN_BRIEF_MAX_CHARS,
    build_brief,
};
pub use bundle::{
    MEMORY_ROUTING_INSTRUCTIONS, build_claude_mcp_json, build_opencode_config_json,
    materialize_agy_bundle,
};
pub use db::{IndexDb, SearchHit, SyncStats};
pub use mcp::{McpServerConfig, run_stdio};
pub use model::{
    CreateHandoffInput, EXCERPT_L0_MAX_CHARS, EXCERPT_L1_MAX_CHARS, Handoff, HandoffStatus, Kind,
    PROJECT_SCOPE_BOOST, Page, PageMeta, PathHint, RRF_K, Scope, SearchScope, WritePageInput,
    canonical_page_ref, excerpt_l0, excerpt_l1, extract_links, is_expired, normalize_slug,
    normalize_tags, parse_handoff_markdown, parse_markdown, render_handoff_markdown,
    render_markdown, rrf_fuse, sqlite_page_key,
};
pub use project::{
    agy_bundle_dir_from_env, default_agy_bundle_dir, default_vault_dir, normalize_git_remote_url,
    resolve_project_id, vault_dir_from_env,
};
pub use vault::{DiskFile, Vault};

use std::path::PathBuf;

/// High-level facade coordinating the Markdown `Vault` and SQLite `IndexDb`.
///
/// Used identically by both the stdio MCP server and the CLI subcommands.
#[derive(Debug)]
pub struct MemoryStore {
    vault: Vault,
    db: IndexDb,
}

impl MemoryStore {
    /// Opens (or initializes) a memory store rooted at `vault_dir`.
    pub fn open(vault_dir: impl Into<PathBuf>) -> Result<Self, String> {
        let root = vault_dir.into();
        std::fs::create_dir_all(&root)
            .map_err(|e| format!("failed to create vault directory '{}': {e}", root.display()))?;
        let index_path = root.join("index.sqlite");
        let db = IndexDb::open(&index_path)?;
        Ok(Self {
            vault: Vault::new(root),
            db,
        })
    }

    /// Returns a reference to the underlying Markdown vault.
    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    /// Returns a reference to the underlying SQLite index.
    pub fn db(&self) -> &IndexDb {
        &self.db
    }

    /// Incrementally synchronizes `_global/` and `projects/<project_id>/` into SQLite.
    pub fn sync(&self, project_id: &str) -> Result<SyncStats, String> {
        self.db.sync(&self.vault, project_id)
    }

    /// Rebuilds the SQLite index from Markdown files on disk.
    pub fn reindex(&self, project_id: Option<&str>) -> Result<SyncStats, String> {
        self.db.reindex(&self.vault, project_id)
    }

    /// Writes a curated Markdown page atomically and syncs it into the index.
    pub fn write_page(&self, project_id: &str, input: WritePageInput) -> Result<Page, String> {
        let page = self.vault.write_page(project_id, input)?;
        self.db.sync(&self.vault, project_id)?;
        Ok(page)
    }

    /// Reads a curated Markdown page by canonical or relative reference.
    pub fn read_page(&self, project_id: &str, page_ref: &str) -> Result<Page, String> {
        self.vault.read_page(project_id, page_ref)
    }

    /// Deletes a curated Markdown page and prunes it from the index.
    pub fn delete_page(&self, project_id: &str, page_ref: &str) -> Result<bool, String> {
        let deleted = self.vault.delete_page(project_id, page_ref)?;
        if deleted {
            self.db.sync(&self.vault, project_id)?;
        }
        Ok(deleted)
    }

    /// Lists all pages matching `scope`.
    pub fn list_pages(&self, project_id: &str, scope: SearchScope) -> Result<Vec<Page>, String> {
        self.vault.list_pages(project_id, scope)
    }

    /// Runs hybrid FTS5 + lexical tag/entity + 1-hop link-neighbor search with RRF.
    pub fn search(
        &self,
        project_id: &str,
        query: &str,
        scope: SearchScope,
        limit: usize,
    ) -> Result<Vec<SearchHit>, String> {
        self.db.search(&self.vault, project_id, query, scope, limit)
    }

    /// Compiles a deterministic session briefing within `max_chars`.
    pub fn brief(&self, project_id: &str, max_chars: usize) -> Result<Briefing, String> {
        build_brief(self, project_id, max_chars)
    }

    /// Creates a new pending inter-agent handoff for `project_id`.
    pub fn create_handoff(
        &self,
        project_id: &str,
        input: CreateHandoffInput,
    ) -> Result<Handoff, String> {
        self.vault.create_handoff(project_id, input)
    }

    /// Marks the specified (or latest pending) handoff as `accepted`.
    pub fn accept_handoff(&self, project_id: &str, id: Option<&str>) -> Result<Handoff, String> {
        self.vault.accept_handoff(project_id, id)
    }

    /// Marks the specified (or latest pending) handoff as `cancelled`.
    pub fn cancel_handoff(&self, project_id: &str, id: Option<&str>) -> Result<Handoff, String> {
        self.vault.cancel_handoff(project_id, id)
    }

    /// Lists handoffs for `project_id` (pending only unless `include_closed` is `true`).
    pub fn list_handoffs(
        &self,
        project_id: &str,
        include_closed: bool,
    ) -> Result<Vec<Handoff>, String> {
        self.vault.list_handoffs(project_id, include_closed)
    }
}
