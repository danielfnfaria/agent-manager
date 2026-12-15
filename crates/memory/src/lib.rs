//! Curated local Markdown memory vault, SQLite FTS5 hybrid search index,
//! deterministic session briefing compiler, agent bundle generators, and
//! stdio MCP server for AI coding agents.
//!
//! Zero network dependencies; writes stay strictly within the configured
//! vault directory except when the user explicitly runs `install`/`uninstall`.

pub mod analytics;
pub mod brief;
pub mod bundle;
pub mod db;
pub mod hooks;
pub mod install;
pub mod mcp;
pub mod model;
pub mod project;
pub mod prune;
pub mod sessions;
pub(crate) mod sqlite;
pub mod telemetry;
pub mod vault;

pub use analytics::{
    AgentUsage, BacklinkRef, BriefInspection, BriefSectionStat, DEFAULT_ANALYTICS_DAYS,
    DailyActivity, EffectiveUsageSummary, GraphData, GraphEdge, GraphNode, HandoffInsight,
    HandoffsAnalytics, HealthSummary, InventorySummary, KindCounts, PageDetail, PageInsight,
    ProjectSummary, QueryStat, ResolvedLink, TagCount, ToolCounts, VaultAnalytics,
    build_analytics_snapshot, build_graph, build_handoffs_analytics, inspect_brief, inspect_page,
};
pub use brief::{
    BriefStats, Briefing, DEFAULT_BRIEF_MAX_CHARS, MAX_BRIEF_MAX_CHARS, MIN_BRIEF_MAX_CHARS,
    build_brief, build_brief_excluding_session,
};
pub use bundle::{
    MEMORY_ROUTING_INSTRUCTIONS, build_claude_mcp_json, build_codex_mcp_config_overrides,
    build_opencode_config_json,
};
pub use db::{IndexDb, IndexedSession, SearchHit, SessionSearchHit, SyncStats};
pub use hooks::{
    BRIEF_MAX_CHECKPOINTS, CheckpointDiskFile, DEFAULT_CHECKPOINT_MAX_AGE_DAYS,
    DEFAULT_PROMPT_MAX_CHARS, MAX_DETECTED_PREFERENCES, MAX_PROJECT_CHECKPOINTS,
    MAX_PROMPT_MAX_CHARS, MAX_SESSION_TURNS, MAX_TOOL_EVENTS, MAX_TURN_ASSISTANT_CHARS,
    MAX_TURN_FILES, MAX_TURN_PROMPT_CHARS, MAX_TURN_TOOLS, MIN_PROMPT_MAX_CHARS, SessionCheckpoint,
    SessionTurn, ToolActivityEntry, detect_durable_preference, extract_prompt_search_query,
    find_session_checkpoint_any_project, format_prompt_output, format_session_start_output,
    is_reload_context_trigger, list_checkpoints, parse_checkpoint_markdown,
    prune_checkpoints_older_than, read_session_checkpoint, redact_sensitive,
    render_checkpoint_markdown, run_hook_capture, run_hook_prompt, run_hook_session_start,
    run_hook_tool_use, sanitize_session_key, scan_checkpoint_files, write_checkpoint,
};
pub use install::{
    AGY_ALLOW_RULE, CLAUDE_ALLOW_RULE, FileChange, FileChangeKind, InstallAgent,
    InstallMemoryOptions, MANAGED_RULES_END, MANAGED_RULES_START, MCP_SERVER_KEY,
    OPENCODE_PERMISSION_KEY, UninstallMemoryOptions, agent_hooks_path, agent_mcp_config_path,
    agent_mcp_config_path_with_claude_dir, agent_permissions_path, agent_rules_path,
    install_memory, is_agent_memory_installed, is_agent_memory_installed_with_claude_dir,
    remove_managed_markdown_block, uninstall_memory, upsert_managed_markdown_block,
};
pub use mcp::{McpServerConfig, run_stdio};
pub use model::{
    CreateHandoffInput, DEFAULT_DECAY_LAMBDA, EXCERPT_L0_MAX_CHARS, EXCERPT_L1_MAX_CHARS,
    FeedbackVerdict, Handoff, HandoffStatus, Kind, PROJECT_SCOPE_BOOST, Page, PageFeedback,
    PageMeta, PageUsageSignals, PathHint, RRF_K, STALE_RETENTION_THRESHOLD, Scope, SearchScope,
    WritePageInput, canonical_page_ref, compute_retention_multiplier, days_between_ymd, excerpt_l0,
    excerpt_l1, extract_links, is_expired, normalize_slug, normalize_tags, parse_handoff_markdown,
    parse_markdown, render_handoff_markdown, render_markdown, rrf_fuse, sqlite_page_key,
};
pub use project::{
    default_vault_dir, normalize_git_remote_url, resolve_project_id, vault_dir_from_env,
};
pub use prune::{PruneOptions, PruneReport, StalePageCandidate, prune_vault};
pub use sessions::{
    DEFAULT_SESSION_READ_MAX_CHARS, DEFAULT_SESSION_READ_TURNS, DEFAULT_SESSIONS_LIMIT,
    MAX_SESSION_READ_MAX_CHARS, MAX_SESSION_READ_TURNS, MAX_SESSIONS_LIMIT,
    MIN_SESSION_READ_MAX_CHARS, SessionReadOptions, SessionReadResult, SessionScope,
    SessionSummary, TranscriptRoots, collect_workspace_project_ids, list_sessions, read_session,
    search_sessions,
};
pub use telemetry::{UsageDb, UsageEvent, UsageEventInput, UsageSource, normalize_agent_label};
pub use vault::{DiskFile, ProjectVaultSummary, Vault};

use std::path::PathBuf;

/// High-level facade coordinating the Markdown `Vault`, SQLite `IndexDb`,
/// and persistent usage telemetry `UsageDb`.
///
/// Used identically by the stdio MCP server, CLI subcommands, and local web UI.
#[derive(Debug)]
pub struct MemoryStore {
    vault: Vault,
    db: IndexDb,
    usage: UsageDb,
}

impl MemoryStore {
    /// Opens (or initializes) a memory store rooted at `vault_dir`.
    pub fn open(vault_dir: impl Into<PathBuf>) -> Result<Self, String> {
        let root = vault_dir.into();
        std::fs::create_dir_all(&root)
            .map_err(|e| format!("failed to create vault directory '{}': {e}", root.display()))?;
        let index_path = root.join("index.sqlite");
        let db = IndexDb::open(&index_path)?;
        let usage_path = root.join("usage.sqlite");
        let usage = UsageDb::open(&usage_path)?;
        Ok(Self {
            vault: Vault::new(root),
            db,
            usage,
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

    /// Returns a reference to the underlying usage telemetry database.
    pub fn usage(&self) -> &UsageDb {
        &self.usage
    }

    /// Records a memory usage event (best-effort; never fails core memory operations).
    pub fn record_usage(&self, input: &UsageEventInput) -> Result<(), String> {
        self.usage.record(input)
    }

    /// Computes a complete vault & effective-usage analytics snapshot.
    pub fn analytics_snapshot(
        &self,
        project_filter: Option<&str>,
        window_days: usize,
    ) -> Result<VaultAnalytics, String> {
        build_analytics_snapshot(self, project_filter, window_days)
    }

    /// Builds the interactive knowledge link graph for `project_filter` (or all projects).
    pub fn graph(&self, project_filter: Option<&str>) -> Result<GraphData, String> {
        build_graph(self, project_filter)
    }

    /// Compiles a live briefing inspection with section breakdown and budget utilization.
    pub fn inspect_brief(
        &self,
        project_id: &str,
        max_chars: usize,
    ) -> Result<BriefInspection, String> {
        inspect_brief(self, project_id, max_chars)
    }

    /// Loads a page together with resolved links, backlinks, and usage history (read-only).
    pub fn inspect_page(&self, project_id: &str, page_ref: &str) -> Result<PageDetail, String> {
        inspect_page(self, project_id, page_ref)
    }

    /// Lists all project IDs present in the vault.
    pub fn list_projects(&self) -> Result<Vec<String>, String> {
        self.vault.list_projects()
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

    /// Runs hybrid FTS5 + lexical tag/entity + 1-hop link-neighbor search with RRF,
    /// modulated by temporal salience decay and usage/feedback reinforcement.
    pub fn search(
        &self,
        project_id: &str,
        query: &str,
        scope: SearchScope,
        limit: usize,
    ) -> Result<Vec<SearchHit>, String> {
        let signals = self.usage.load_page_signals(project_id).ok();
        self.db.search_with_signals(
            &self.vault,
            project_id,
            query,
            scope,
            limit,
            signals.as_ref(),
        )
    }

    /// Records quality feedback (`helpful`, `stale`, or `wrong`) for an existing
    /// memory page, validating its reference and normalizing to canonical form.
    pub fn record_feedback(
        &self,
        project_id: &str,
        page_ref: &str,
        verdict: FeedbackVerdict,
        note: Option<&str>,
        agent: &str,
    ) -> Result<PageFeedback, String> {
        let page = self.vault.read_page(project_id, page_ref)?;
        self.usage
            .record_feedback(project_id, &page.meta.page_ref, verdict, note, agent)
    }

    /// Lists recorded feedback entries newest-first for `project_id`.
    pub fn list_feedback(
        &self,
        project_id: &str,
        page_ref: Option<&str>,
        limit: usize,
    ) -> Result<Vec<PageFeedback>, String> {
        self.usage.list_feedback(project_id, page_ref, limit)
    }

    /// Prunes expired non-pinned pages and cold session checkpoints, returning an
    /// audit of removed items plus advisory stale/low-retention page candidates.
    pub fn prune(&self, project_id: &str, opts: &PruneOptions) -> Result<PruneReport, String> {
        prune_vault(self, project_id, opts)
    }

    /// Compiles a deterministic session briefing within `max_chars`.
    pub fn brief(&self, project_id: &str, max_chars: usize) -> Result<Briefing, String> {
        build_brief(self, project_id, max_chars)
    }

    /// Lists recent agent session checkpoints for `project_dir` under `scope`.
    pub fn list_sessions(
        &self,
        project_dir: &std::path::Path,
        scope: SessionScope,
        agent_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SessionSummary>, String> {
        sessions::list_sessions(self, project_dir, scope, agent_filter, limit)
    }

    /// Reads detailed multi-turn session context with optional read-only transcript fallback.
    pub fn read_session(
        &self,
        project_dir: &std::path::Path,
        opts: &SessionReadOptions,
    ) -> Result<SessionReadResult, String> {
        sessions::read_session(self, project_dir, opts)
    }

    /// Searches session checkpoints via FTS5 BM25 within `scope`.
    pub fn search_sessions(
        &self,
        project_dir: &std::path::Path,
        scope: SessionScope,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SessionSearchHit>, String> {
        sessions::search_sessions(self, project_dir, scope, query, limit)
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
