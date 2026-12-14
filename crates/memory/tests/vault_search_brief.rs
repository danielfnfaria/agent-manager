//! Integration tests for `Vault`, `IndexDb` hybrid search, incremental sync,
//! `build_brief`, and handoff lifecycle.

use memory::{
    CreateHandoffInput, FeedbackVerdict, HandoffStatus, Kind, MAX_BRIEF_MAX_CHARS,
    MIN_BRIEF_MAX_CHARS, MemoryStore, PageUsageSignals, PruneOptions, Scope, SearchScope,
    SessionCheckpoint, UsageEventInput, UsageSource, WritePageInput, compute_retention_multiplier,
    days_between_ymd, write_checkpoint,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(100);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "agent-memory-it-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn hybrid_search_fts_slash_special_chars_tags_links_boost_isolation_and_expiry() {
    let tmp = TempDir::new("search");
    let store = MemoryStore::open(tmp.path()).expect("open store");

    let proj_a = "acme--alpha";
    let proj_b = "acme--beta";

    // Project A decision with tags + outgoing wiki link to a neighbor note that
    // intentionally does NOT contain the query keyword "jsonrpc".
    store
        .write_page(
            proj_a,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Decision,
                slug: "mcp-stdio".to_owned(),
                title: "MCP Stdio Transport".to_owned(),
                summary: "Use newline-delimited jsonrpc over stdio.".to_owned(),
                body: "See companion note [[notes/framing-guide]] for buffering details."
                    .to_owned(),
                tags: vec!["protocol".to_owned(), "stdio-transport".to_owned()],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();

    store
        .write_page(
            proj_a,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Note,
                slug: "framing-guide".to_owned(),
                title: "Line Buffering Guide".to_owned(),
                summary: "Flush stdout after every response line.".to_owned(),
                body: "Always call flush immediately to avoid deadlocks.".to_owned(),
                tags: vec!["io".to_owned()],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();

    // Incoming backlink page linking TO `decisions/mcp-stdio.md`.
    store
        .write_page(
            proj_a,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Gotcha,
                slug: "stdout-logging".to_owned(),
                title: "Never Log to Stdout".to_owned(),
                summary: "Diagnostics must go to stderr only.".to_owned(),
                body: "Breaks [transport](decisions/mcp-stdio.md) if logs pollute stdout."
                    .to_owned(),
                tags: vec!["logging".to_owned()],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();

    // Global pattern with identical keyword to verify 1.5x project boost over global.
    store
        .write_page(
            proj_a,
            WritePageInput {
                scope: Scope::Global,
                kind: Kind::Pattern,
                slug: "sqlite-wal".to_owned(),
                title: "SQLite WAL Mode".to_owned(),
                summary: "Enable WAL and busy_timeout for concurrent local readers.".to_owned(),
                body: "Standard pattern for sqlite concurrency across processes.".to_owned(),
                tags: vec!["sqlite".to_owned()],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();

    store
        .write_page(
            proj_a,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Note,
                slug: "sqlite-wal".to_owned(),
                title: "SQLite WAL Mode".to_owned(),
                summary: "Enable WAL and busy_timeout for concurrent local readers.".to_owned(),
                body: "Standard pattern for sqlite concurrency across processes.".to_owned(),
                tags: vec!["sqlite".to_owned()],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();

    // Expired page in Project A: must NEVER appear in search results.
    store
        .write_page(
            proj_a,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Note,
                slug: "stale-jsonrpc".to_owned(),
                title: "Old Jsonrpc Draft".to_owned(),
                summary: "Obsolete jsonrpc experiment.".to_owned(),
                body: "jsonrpc jsonrpc jsonrpc expired content.".to_owned(),
                tags: vec!["jsonrpc".to_owned()],
                links: vec![],
                expires_at: Some("2000-01-01".to_owned()),
                pinned: false,
            },
        )
        .unwrap();

    // Secret page in Project B: must NEVER leak into Project A searches.
    store
        .write_page(
            proj_b,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Decision,
                slug: "beta-secret".to_owned(),
                title: "Beta Secret Jsonrpc".to_owned(),
                summary: "Confidential beta jsonrpc architecture.".to_owned(),
                body: "jsonrpc unique_beta_token only for project beta.".to_owned(),
                tags: vec!["jsonrpc".to_owned()],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();

    // 1. Slash-path FTS5 search (`decisions/mcp`).
    let path_hits = store
        .search(proj_a, "decisions/mcp", SearchScope::All, 10)
        .unwrap();
    assert!(!path_hits.is_empty());
    assert_eq!(path_hits[0].page_ref, "project:decisions/mcp-stdio.md");

    // 2. Special punctuation and FTS5 operator words never crash.
    let weird_hits = store
        .search(
            proj_a,
            "NOT \"jsonrpc\" (stdio-transport): /decisions/mcp* ---",
            SearchScope::All,
            10,
        )
        .unwrap();
    assert!(!weird_hits.is_empty());
    assert_eq!(weird_hits[0].page_ref, "project:decisions/mcp-stdio.md");

    // 3. 1-hop link-neighbor expansion (both outgoing `framing-guide` and incoming `stdout-logging`)
    //    plus zero expired hits and zero cross-project leakage!
    let jsonrpc_hits = store
        .search(proj_a, "jsonrpc", SearchScope::All, 10)
        .unwrap();
    let refs: Vec<&str> = jsonrpc_hits.iter().map(|h| h.page_ref.as_str()).collect();
    assert_eq!(refs[0], "project:decisions/mcp-stdio.md");
    assert!(
        refs.contains(&"project:notes/framing-guide.md"),
        "expected outgoing 1-hop neighbor in {refs:?}"
    );
    assert!(
        refs.contains(&"project:gotchas/stdout-logging.md"),
        "expected incoming 1-hop backlink in {refs:?}"
    );
    assert!(
        !refs.contains(&"project:notes/stale-jsonrpc.md"),
        "expired page must be filtered out: {refs:?}"
    );
    assert!(
        !refs.contains(&"project:decisions/beta-secret.md"),
        "project B page must never leak into project A: {refs:?}"
    );

    // Explicitly search for Project B's unique token from Project A -> empty.
    let leak_check = store
        .search(proj_a, "unique_beta_token", SearchScope::All, 10)
        .unwrap();
    assert!(leak_check.is_empty(), "cross-project leak: {leak_check:?}");

    // 4. Tag-only lexical match.
    let tag_hits = store
        .search(proj_a, "stdio-transport", SearchScope::Project, 10)
        .unwrap();
    assert_eq!(tag_hits[0].page_ref, "project:decisions/mcp-stdio.md");

    // 5. Project 1.5x boost over identical global page.
    let wal_hits = store
        .search(proj_a, "sqlite wal concurrency", SearchScope::All, 10)
        .unwrap();
    assert!(wal_hits.len() >= 2);
    assert_eq!(wal_hits[0].page_ref, "project:notes/sqlite-wal.md");
    assert_eq!(wal_hits[1].page_ref, "global:patterns/sqlite-wal.md");
    assert!(wal_hits[0].score > wal_hits[1].score);

    // 6. Global-only scope filter excludes project pages.
    let global_only = store
        .search(proj_a, "sqlite", SearchScope::Global, 10)
        .unwrap();
    assert_eq!(global_only.len(), 1);
    assert_eq!(global_only[0].page_ref, "global:patterns/sqlite-wal.md");
}

#[test]
fn incremental_sync_on_manual_edit_and_delete_plus_full_reindex() {
    let tmp = TempDir::new("sync");
    let store = MemoryStore::open(tmp.path()).expect("open store");
    let proj = "acme--sync";

    store
        .write_page(
            proj,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Note,
                slug: "alpha".to_owned(),
                title: "Alpha Note".to_owned(),
                summary: "Original summary".to_owned(),
                body: "obsoletetokenxyz".to_owned(),
                tags: vec!["v1".to_owned()],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();

    // No changes -> incremental sync reports 0 indexed, 1 unchanged.
    let stats0 = store.sync(proj).unwrap();
    assert_eq!(stats0.indexed, 0);
    assert_eq!(stats0.removed, 0);
    assert_eq!(stats0.unchanged, 1);

    // Manual edit on disk (different size ensures fingerprint changes even on coarse FS mtime).
    let file_path = tmp
        .path()
        .join("projects")
        .join(proj)
        .join("notes/alpha.md");
    fs::write(
        &file_path,
        "# Manually Edited Alpha\n\nUpdated body with manualedittoken999 and extra text.\n",
    )
    .unwrap();

    // Searching triggers incremental sync automatically.
    let hits = store
        .search(proj, "manualedittoken999", SearchScope::All, 5)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "Manually Edited Alpha");

    let old_hits = store
        .search(proj, "obsoletetokenxyz", SearchScope::All, 5)
        .unwrap();
    assert!(old_hits.is_empty());

    // Manual file deletion on disk is picked up on next sync/search.
    fs::remove_file(&file_path).unwrap();
    let stats_del = store.sync(proj).unwrap();
    assert_eq!(stats_del.removed, 1);
    let after_del = store
        .search(proj, "manualedittoken999", SearchScope::All, 5)
        .unwrap();
    assert!(after_del.is_empty());

    // Full reindex rebuilds cleanly across all projects.
    store
        .write_page(
            proj,
            WritePageInput {
                scope: Scope::Global,
                kind: Kind::Tool,
                slug: "cargo-clippy".to_owned(),
                title: "Cargo Clippy".to_owned(),
                summary: "Run clippy with -D warnings.".to_owned(),
                body: "Always deny warnings in CI.".to_owned(),
                tags: vec!["rust".to_owned()],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();

    let reindex_stats = store.reindex(None).unwrap();
    assert_eq!(reindex_stats.indexed, 1);
    let hits2 = store
        .search(proj, "clippy", SearchScope::Global, 5)
        .unwrap();
    assert_eq!(hits2.len(), 1);
    assert_eq!(hits2[0].page_ref, "global:tools/cargo-clippy.md");
}

#[test]
fn briefing_budget_clamping_precedence_and_handoff_lifecycle() {
    let tmp = TempDir::new("brief");
    let store = MemoryStore::open(tmp.path()).expect("open store");
    let proj = "acme--brief";

    // Write global rule, project rule, and several project pages.
    store
        .write_page(
            proj,
            WritePageInput {
                scope: Scope::Global,
                kind: Kind::Rule,
                slug: "english-only".to_owned(),
                title: "English Code".to_owned(),
                summary: "Write all code and comments in English.".to_owned(),
                body: "All code, docs, and commit messages must be in English.".to_owned(),
                tags: vec![],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();

    store
        .write_page(
            proj,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Rule,
                slug: "pure-domain".to_owned(),
                title: "Pure Domain".to_owned(),
                summary: "No I/O or clocks inside domain modules.".to_owned(),
                body: "Keep model.rs strictly pure with zero filesystem or clock calls.".to_owned(),
                tags: vec![],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();

    for i in 0..8 {
        store
            .write_page(
                proj,
                WritePageInput {
                    scope: Scope::Project,
                    kind: Kind::Decision,
                    slug: format!("decision-{i}"),
                    title: format!("Architecture Decision {i}"),
                    summary: format!("Concise summary for architectural decision number {i}."),
                    body: format!("Extended rationale for decision {i}. ").repeat(12),
                    tags: vec!["arch".to_owned()],
                    links: vec![],
                    expires_at: None,
                    pinned: false,
                },
            )
            .unwrap();
    }

    // Create two pending handoffs.
    let h1 = store
        .create_handoff(
            proj,
            CreateHandoffInput {
                title: "First Handoff".to_owned(),
                summary: "Initial scaffolding done.".to_owned(),
                next_steps: vec!["Add tests".to_owned()],
                files: vec!["src/lib.rs".to_owned()],
                from_agent: Some("claude".to_owned()),
            },
        )
        .unwrap();
    let h2 = store
        .create_handoff(
            proj,
            CreateHandoffInput {
                title: "Latest Handoff".to_owned(),
                summary: "Ready for CLI wiring.".to_owned(),
                next_steps: vec!["Wire CLI flags".to_owned(), "Update README".to_owned()],
                files: vec!["crates/cli/src/main.rs".to_owned()],
                from_agent: Some("agy".to_owned()),
            },
        )
        .unwrap();

    // 1. Clamping below minimum (100 -> 1_500) and above maximum (999_999 -> 20_000).
    let tiny = store.brief(proj, 100).unwrap();
    assert_eq!(tiny.stats.max_chars, MIN_BRIEF_MAX_CHARS);
    assert!(tiny.rendered.chars().count() <= MIN_BRIEF_MAX_CHARS);

    let huge = store.brief(proj, 999_999).unwrap();
    assert_eq!(huge.stats.max_chars, MAX_BRIEF_MAX_CHARS);
    assert!(huge.rendered.chars().count() <= MAX_BRIEF_MAX_CHARS);
    assert_eq!(huge.stats.pending_handoffs, 2);
    assert_eq!(huge.stats.global_rules, 1);
    assert_eq!(huge.stats.project_pages, 9);

    // 2. Verify strict precedence order in rendered briefing.
    let pos_handoff = huge.rendered.find("## Pending Handoffs").unwrap();
    let pos_proj_rules = huge.rendered.find("## Project Rules").unwrap();
    let pos_glob_rules = huge.rendered.find("## Global Rules").unwrap();
    let pos_index = huge.rendered.find("## Project Index").unwrap();
    assert!(pos_handoff < pos_proj_rules);
    assert!(pos_proj_rules < pos_glob_rules);
    assert!(pos_glob_rules < pos_index);
    assert!(huge.rendered.contains("Latest Handoff"));
    assert!(
        huge.rendered
            .contains("project rules override global rules")
    );

    // 3. Accept latest pending handoff (h2) with `id = None`.
    let accepted = store.accept_handoff(proj, None).unwrap();
    assert_eq!(accepted.id, h2.id);
    assert_eq!(accepted.status, HandoffStatus::Accepted);

    let pending_after_accept = store.list_handoffs(proj, false).unwrap();
    assert_eq!(pending_after_accept.len(), 1);
    assert_eq!(pending_after_accept[0].id, h1.id);

    // 4. Cancel remaining handoff (h1) explicitly by ID.
    let cancelled = store.cancel_handoff(proj, Some(&h1.id)).unwrap();
    assert_eq!(cancelled.id, h1.id);
    assert_eq!(cancelled.status, HandoffStatus::Cancelled);

    assert!(store.list_handoffs(proj, false).unwrap().is_empty());
    assert_eq!(store.list_handoffs(proj, true).unwrap().len(), 2);

    // Briefing no longer shows pending handoffs section.
    let brief_clean = store.brief(proj, 6_000).unwrap();
    assert_eq!(brief_clean.stats.pending_handoffs, 0);
    assert!(!brief_clean.rendered.contains("## Pending Handoffs"));
}

#[test]
fn project_summary_is_strictly_read_only_and_counts_pages_and_pending_handoffs() {
    use memory::{ProjectVaultSummary, Vault};

    let tmp = TempDir::new("summary");
    let missing_root = tmp.path().join("does-not-exist");
    let missing_vault = Vault::new(missing_root.clone());
    assert_eq!(
        missing_vault.project_summary("acme--demo"),
        ProjectVaultSummary::default()
    );
    assert!(
        !missing_root.exists(),
        "project_summary must never create a missing vault directory"
    );

    let vault_root = tmp.path().join("vault");
    let store = MemoryStore::open(&vault_root).unwrap();
    store
        .write_page(
            "acme--demo",
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Decision,
                slug: "d1".to_owned(),
                title: "D1".to_owned(),
                summary: "S1".to_owned(),
                body: "B1".to_owned(),
                tags: vec![],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();
    store
        .write_page(
            "acme--demo",
            WritePageInput {
                scope: Scope::Global,
                kind: Kind::Rule,
                slug: "g1".to_owned(),
                title: "G1".to_owned(),
                summary: "SG1".to_owned(),
                body: "BG1".to_owned(),
                tags: vec![],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();
    store
        .create_handoff(
            "acme--demo",
            CreateHandoffInput {
                title: "H1".to_owned(),
                summary: "Pending baton".to_owned(),
                next_steps: vec![],
                files: vec![],
                from_agent: Some("claude".to_owned()),
            },
        )
        .unwrap();
    let h2 = store
        .create_handoff(
            "acme--demo",
            CreateHandoffInput {
                title: "H2".to_owned(),
                summary: "Accepted baton".to_owned(),
                next_steps: vec![],
                files: vec![],
                from_agent: Some("agy".to_owned()),
            },
        )
        .unwrap();
    store.accept_handoff("acme--demo", Some(&h2.id)).unwrap();

    let ro_vault = Vault::new(vault_root);
    assert_eq!(
        ro_vault.project_summary("acme--demo"),
        ProjectVaultSummary {
            project_pages: 1,
            global_pages: 1,
            pending_handoffs: 1,
        }
    );
    assert_eq!(
        ro_vault.project_summary("acme--other"),
        ProjectVaultSummary {
            project_pages: 0,
            global_pages: 1,
            pending_handoffs: 0,
        }
    );
}

#[test]
fn retention_multiplier_models_decay_exemption_reinforcement_and_feedback() {
    assert_eq!(days_between_ymd("2026-01-01", "2026-01-31"), Some(30));
    assert_eq!(
        days_between_ymd("2026-01-01T10:00:00Z", "2026-01-01"),
        Some(0)
    );

    // Fresh page with no usage or feedback preserves exact base RRF multiplier (1.0).
    let fresh = compute_retention_multiplier(Kind::Note, false, "2026-12-14", "2026-12-14", None);
    assert!((fresh - 1.0).abs() < 1e-9, "fresh={fresh}");

    // Old unreinforced note decays significantly.
    let old = compute_retention_multiplier(Kind::Note, false, "2026-05-01", "2026-12-14", None);
    assert!(old < 0.35, "old={old}");

    // Rules and pinned pages are exempt from age decay.
    let old_rule =
        compute_retention_multiplier(Kind::Rule, false, "2025-01-01", "2026-12-14", None);
    let old_pinned =
        compute_retention_multiplier(Kind::Note, true, "2025-01-01", "2026-12-14", None);
    assert!((old_rule - 1.0).abs() < 1e-9, "old_rule={old_rule}");
    assert!((old_pinned - 1.0).abs() < 1e-9, "old_pinned={old_pinned}");

    // Frequent reads reinforce an older page above an unreinforced peer.
    let reinforced = compute_retention_multiplier(
        Kind::Note,
        false,
        "2026-05-01",
        "2026-12-14",
        Some(&PageUsageSignals {
            read_count: 6,
            search_hit_count: 4,
            last_accessed_day: Some("2026-12-13".to_owned()),
            helpful_count: 0,
            stale_count: 0,
            wrong_count: 0,
        }),
    );
    assert!(reinforced > old + 0.3, "reinforced={reinforced}, old={old}");

    // Helpful boosts; stale and wrong penalize.
    let helpful = compute_retention_multiplier(
        Kind::Note,
        false,
        "2026-12-14",
        "2026-12-14",
        Some(&PageUsageSignals {
            helpful_count: 2,
            ..Default::default()
        }),
    );
    let wrong = compute_retention_multiplier(
        Kind::Note,
        false,
        "2026-12-14",
        "2026-12-14",
        Some(&PageUsageSignals {
            wrong_count: 2,
            ..Default::default()
        }),
    );
    assert!(helpful > 1.1, "helpful={helpful}");
    assert!(wrong < 0.6, "wrong={wrong}");
}

#[test]
fn search_applies_decay_reinforcement_pinned_and_feedback() {
    let tmp = TempDir::new("salience-search");
    let store = MemoryStore::open(tmp.path()).unwrap();
    let project_id = "acme--salience";

    for slug in ["alpha-cache", "beta-cache"] {
        store
            .write_page(
                project_id,
                WritePageInput {
                    scope: Scope::Project,
                    kind: Kind::Note,
                    slug: slug.to_owned(),
                    title: "Cache Invalidation Guide".to_owned(),
                    summary: "Cache invalidation strategy for worker pools.".to_owned(),
                    body: "Use cache invalidation keys consistently across workers.".to_owned(),
                    tags: vec!["cache".to_owned()],
                    links: vec![],
                    expires_at: None,
                    pinned: false,
                },
            )
            .unwrap();
    }

    // Backdate alpha-cache on disk to 2024 so it decays below fresh beta-cache.
    let alpha_path = tmp
        .path()
        .join("projects")
        .join(project_id)
        .join("notes/alpha-cache.md");
    let alpha_raw = fs::read_to_string(&alpha_path).unwrap();
    let rewritten: String = alpha_raw
        .lines()
        .map(|line| {
            if line.starts_with("updated_at:") {
                "updated_at: \"2024-01-01\"".to_owned()
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&alpha_path, rewritten).unwrap();
    store.reindex(Some(project_id)).unwrap();

    let hits = store
        .search(project_id, "cache invalidation", SearchScope::Project, 5)
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].page_ref, "project:notes/beta-cache.md");
    assert_eq!(hits[1].page_ref, "project:notes/alpha-cache.md");
    assert!(hits[0].score > hits[1].score);

    // Marking beta-cache as wrong + reinforcing alpha-cache flips the ranking.
    store
        .record_feedback(
            project_id,
            "project:notes/beta-cache.md",
            FeedbackVerdict::Wrong,
            Some("Outdated approach"),
            "claude",
        )
        .unwrap();
    store
        .record_feedback(
            project_id,
            "project:notes/alpha-cache.md",
            FeedbackVerdict::Helpful,
            None,
            "claude",
        )
        .unwrap();
    for _ in 0..4 {
        store
            .record_usage(&UsageEventInput {
                ts: None,
                source: UsageSource::Mcp,
                agent: "claude".to_owned(),
                session_key: Some("s1".to_owned()),
                project_id: project_id.to_owned(),
                tool: "memory_read".to_owned(),
                action: None,
                scope: Some("project".to_owned()),
                page_ref: Some("project:notes/alpha-cache.md".to_owned()),
                query: None,
                hit_count: None,
                top_refs: Vec::new(),
                chars_returned: None,
                budget_chars: None,
                truncated: None,
                duration_ms: None,
                ok: true,
            })
            .unwrap();
    }

    let reranked = store
        .search(project_id, "cache invalidation", SearchScope::Project, 5)
        .unwrap();
    assert_eq!(reranked[0].page_ref, "project:notes/alpha-cache.md");
    assert_eq!(reranked[1].page_ref, "project:notes/beta-cache.md");
}

#[test]
fn prune_removes_expired_and_cold_checkpoints_while_protecting_pinned_and_reporting_stale() {
    let tmp = TempDir::new("vault-prune");
    let store = MemoryStore::open(tmp.path()).unwrap();
    let project_id = "acme--prune";

    store
        .write_page(
            project_id,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Note,
                slug: "expired-note".to_owned(),
                title: "Expired Note".to_owned(),
                summary: "Temporary workaround.".to_owned(),
                body: "Delete after migration.".to_owned(),
                tags: vec![],
                links: vec![],
                expires_at: Some("2020-01-01".to_owned()),
                pinned: false,
            },
        )
        .unwrap();
    store
        .write_page(
            project_id,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Note,
                slug: "pinned-note".to_owned(),
                title: "Pinned Reference".to_owned(),
                summary: "Pinned despite expiration date.".to_owned(),
                body: "Keep this.".to_owned(),
                tags: vec![],
                links: vec![],
                expires_at: Some("2020-01-01".to_owned()),
                pinned: true,
            },
        )
        .unwrap();
    store
        .write_page(
            project_id,
            WritePageInput {
                scope: Scope::Project,
                kind: Kind::Gotcha,
                slug: "stale-gotcha".to_owned(),
                title: "Stale Gotcha".to_owned(),
                summary: "Might no longer apply.".to_owned(),
                body: "Check after upgrade.".to_owned(),
                tags: vec![],
                links: vec![],
                expires_at: None,
                pinned: false,
            },
        )
        .unwrap();
    store
        .record_feedback(
            project_id,
            "project:gotchas/stale-gotcha.md",
            FeedbackVerdict::Stale,
            Some("Needs verification"),
            "agy",
        )
        .unwrap();

    write_checkpoint(
        tmp.path(),
        project_id,
        &SessionCheckpoint {
            session_id: "cold-sess".to_owned(),
            agent: "claude".to_owned(),
            event: "stop".to_owned(),
            branch: Some("main".to_owned()),
            updated_at: "2024-01-01T12:00:00Z".to_owned(),
            last_user_prompt: Some("Old task".to_owned()),
            last_assistant_summary: None,
            touched_files: vec![],
            detected_preferences: vec![],
            recent_tools: vec![],
        },
    )
    .unwrap();
    write_checkpoint(
        tmp.path(),
        project_id,
        &SessionCheckpoint {
            session_id: "fresh-sess".to_owned(),
            agent: "agy".to_owned(),
            event: "stop".to_owned(),
            branch: Some("main".to_owned()),
            updated_at: "2099-01-01T12:00:00Z".to_owned(),
            last_user_prompt: Some("Current task".to_owned()),
            last_assistant_summary: None,
            touched_files: vec![],
            detected_preferences: vec![],
            recent_tools: vec![],
        },
    )
    .unwrap();

    let dry = store
        .prune(
            project_id,
            &PruneOptions {
                scope: SearchScope::All,
                checkpoint_max_age_days: 30,
                dry_run: true,
            },
        )
        .unwrap();
    assert!(dry.dry_run);
    assert_eq!(
        dry.expired_pages_removed,
        vec!["project:notes/expired-note.md"]
    );
    assert_eq!(
        dry.cold_checkpoints_removed,
        vec!["_checkpoints/cold-sess.md"]
    );
    assert_eq!(dry.stale_candidates.len(), 1);
    assert_eq!(
        dry.stale_candidates[0].page_ref,
        "project:gotchas/stale-gotcha.md"
    );
    assert!(
        store
            .read_page(project_id, "project:notes/expired-note.md")
            .is_ok()
    );

    let live = store
        .prune(
            project_id,
            &PruneOptions {
                scope: SearchScope::All,
                checkpoint_max_age_days: 30,
                dry_run: false,
            },
        )
        .unwrap();
    assert!(!live.dry_run);
    assert_eq!(
        live.expired_pages_removed,
        vec!["project:notes/expired-note.md"]
    );
    assert_eq!(
        live.cold_checkpoints_removed,
        vec!["_checkpoints/cold-sess.md"]
    );
    assert!(
        store
            .read_page(project_id, "project:notes/expired-note.md")
            .is_err()
    );
    assert!(
        store
            .read_page(project_id, "project:notes/pinned-note.md")
            .is_ok()
    );
    assert!(
        store
            .read_page(project_id, "project:gotchas/stale-gotcha.md")
            .is_ok()
    );
    assert!(
        !tmp.path()
            .join("projects")
            .join(project_id)
            .join("_checkpoints/cold-sess.md")
            .exists()
    );
    assert!(
        tmp.path()
            .join("projects")
            .join(project_id)
            .join("_checkpoints/fresh-sess.md")
            .exists()
    );
}
