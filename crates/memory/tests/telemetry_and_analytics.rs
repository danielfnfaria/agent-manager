//! Integration tests for usage telemetry persistence (`usage.sqlite`),
//! effective-usage analytics, knowledge link graph, and briefing inspection.

use memory::{
    InstallAgent, InstallMemoryOptions, McpServerConfig, MemoryStore, Scope, SearchScope,
    UsageSource, WritePageInput, agent_mcp_config_path, build_claude_mcp_json,
    build_opencode_config_json, install_memory, resolve_project_id, run_stdio,
};
use serde_json::{Value, json};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(100);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "agent-memory-analytics-{prefix}-{}-{id}",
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

fn run_mcp(cfg: McpServerConfig, requests: &[Value]) -> Vec<Value> {
    let mut input = String::new();
    for r in requests {
        input.push_str(&serde_json::to_string(r).unwrap());
        input.push('\n');
    }
    let mut output = Vec::new();
    run_stdio(cfg, Cursor::new(input.into_bytes()), &mut output).expect("run_stdio");
    String::from_utf8(output)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn bundles_pass_explicit_agent_labels() {
    let tmp = TempDir::new("bundle-agents");
    let bin = Path::new("/usr/local/bin/agent-manager");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();

    let claude: Value = serde_json::from_str(&build_claude_mcp_json(bin, &repo, None)).unwrap();
    let claude_args = claude["mcpServers"]["agent-memory"]["args"]
        .as_array()
        .unwrap();
    assert!(claude_args.windows(2).any(|w| w == ["--agent", "claude"]));

    let oc: Value =
        serde_json::from_str(&build_opencode_config_json(bin, &repo, None, None)).unwrap();
    let oc_cmd = oc["mcp"]["agent-memory"]["command"].as_array().unwrap();
    assert!(oc_cmd.windows(2).any(|w| w == ["--agent", "opencode"]));

    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    install_memory(&InstallMemoryOptions {
        agents: vec![InstallAgent::Antigravity],
        bin_path: bin.to_path_buf(),
        vault_dir: None,
        include_rules: false,
        include_permissions: false,
        include_hooks: false,
        dry_run: false,
        home_dir: home.clone(),
        xdg_config_home: None,
        claude_config_dir: None,
    })
    .unwrap();
    let agy_cfg: Value = serde_json::from_str(
        &fs::read_to_string(agent_mcp_config_path(
            InstallAgent::Antigravity,
            &home,
            None,
        ))
        .unwrap(),
    )
    .unwrap();
    let agy_args = agy_cfg["mcpServers"]["agent-memory"]["args"]
        .as_array()
        .unwrap();
    assert!(agy_args.windows(2).any(|w| w == ["--agent", "agy"]));
}

#[test]
fn empty_vault_reports_honest_none_ratios() {
    let tmp = TempDir::new("empty");
    let store = MemoryStore::open(tmp.path().join("vault")).unwrap();
    let snap = store.analytics_snapshot(None, 30).unwrap();

    assert_eq!(snap.inventory.total_pages, 0);
    assert_eq!(snap.effective_usage.total_ops, 0);
    assert_eq!(snap.effective_usage.search_hit_rate_pct, None);
    assert_eq!(snap.effective_usage.search_to_read_rate_pct, None);
    assert_eq!(snap.effective_usage.brief_avg_chars, None);
    assert_eq!(snap.effective_usage.brief_avg_utilization_pct, None);
    assert_eq!(snap.effective_usage.effective_coverage_pct, None);
    assert_eq!(snap.handoffs.acceptance_rate_pct, None);
    assert_eq!(snap.handoffs.avg_cycle_minutes, None);
    assert_eq!(snap.daily_activity.len(), 30);
}

#[test]
fn telemetry_survives_index_rebuild_and_computes_effective_usage() {
    let tmp = TempDir::new("effective");
    let project_dir = tmp.path().join("alpha-repo");
    fs::create_dir_all(project_dir.join(".git")).unwrap();
    fs::write(
        project_dir.join(".git/config"),
        "[remote \"origin\"]\n\turl = git@github.com:acme/alpha.git\n",
    )
    .unwrap();
    let vault_dir = tmp.path().join("vault");
    let project_id = resolve_project_id(&project_dir);
    assert_eq!(project_id, "acme--alpha");

    // Seed an unread page, an expired page, and a global pattern directly via store.
    {
        let store = MemoryStore::open(&vault_dir).unwrap();
        store
            .write_page(
                &project_id,
                WritePageInput {
                    scope: Scope::Project,
                    kind: memory::Kind::Note,
                    slug: "orphan-unread".to_owned(),
                    title: "Orphan Unread Note".to_owned(),
                    summary: "Never read and has no links.".to_owned(),
                    body: "Standalone note.".to_owned(),
                    tags: vec!["orphan".to_owned()],
                    links: vec![],
                    expires_at: None,
                    pinned: false,
                },
            )
            .unwrap();
        store
            .write_page(
                &project_id,
                WritePageInput {
                    scope: Scope::Project,
                    kind: memory::Kind::Gotcha,
                    slug: "expired-bug".to_owned(),
                    title: "Old Expired Bug".to_owned(),
                    summary: "Already expired workaround.".to_owned(),
                    body: "Obsolete workaround.".to_owned(),
                    tags: vec![],
                    links: vec![],
                    expires_at: Some("2020-01-01".to_owned()),
                    pinned: false,
                },
            )
            .unwrap();
        store
            .write_page(
                &project_id,
                WritePageInput {
                    scope: Scope::Global,
                    kind: memory::Kind::Pattern,
                    slug: "sqlite-wal".to_owned(),
                    title: "SQLite WAL Pattern".to_owned(),
                    summary: "Use WAL mode with busy_timeout.".to_owned(),
                    body: "Always enable WAL.".to_owned(),
                    tags: vec!["sqlite".to_owned()],
                    links: vec![],
                    expires_at: None,
                    pinned: false,
                },
            )
            .unwrap();
    }

    // Run MCP session 1 (explicit agent = claude): write, update, search (hit -> read), search (zero hit), brief, handoff create+accept.
    let _ = run_mcp(
        McpServerConfig {
            project_dir: project_dir.clone(),
            project_explicit: true,
            vault_dir: vault_dir.clone(),
            require_env: None,
            agent: Some("claude".to_owned()),
        },
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
            // Create decision linking to global:patterns/sqlite-wal.md + broken link
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "memory_write",
                    "arguments": {
                        "kind": "decision",
                        "slug": "mcp-stdio",
                        "title": "Use MCP Stdio",
                        "summary": "Zero-daemon stdio MCP server.",
                        "body": "Links to [[global:patterns/sqlite-wal.md]] and [[notes/does-not-exist.md]].",
                        "tags": ["mcp", "architecture"]
                    }
                }
            }),
            // Update same decision (should count as update)
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "memory_write",
                    "arguments": {
                        "kind": "decision",
                        "slug": "mcp-stdio",
                        "title": "Use MCP Stdio",
                        "summary": "Zero-daemon stdio MCP server (updated).",
                        "body": "Links to [[global:patterns/sqlite-wal.md]] and [[notes/does-not-exist.md]].",
                        "tags": ["mcp", "architecture"]
                    }
                }
            }),
            // Search with hits -> followed by read (converts!)
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "memory_search",
                    "arguments": { "query": "stdio mcp" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "memory_read",
                    "arguments": { "ref": "project:decisions/mcp-stdio.md" }
                }
            }),
            // Search with zero hits (knowledge gap!)
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "memory_search",
                    "arguments": { "query": "kubernetes ingress cert-manager" }
                }
            }),
            // Brief
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "memory_brief",
                    "arguments": { "max_chars": 4000 }
                }
            }),
            // Handoff create & accept
            json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": {
                    "name": "memory_handoff",
                    "arguments": {
                        "action": "create",
                        "title": "Finish dashboard",
                        "summary": "Backend complete",
                        "from_agent": "claude"
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {
                    "name": "memory_handoff",
                    "arguments": { "action": "accept" }
                }
            }),
        ],
    );

    // Run MCP session 2 without explicit `--agent`: infers agent from `clientInfo.name`,
    // executes a hit-bearing search WITHOUT a follow-up read (so funnel is 1/2 = 50%).
    let _ = run_mcp(
        McpServerConfig {
            project_dir: project_dir.clone(),
            project_explicit: true,
            vault_dir: vault_dir.clone(),
            require_env: None,
            agent: None,
        },
        &[
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "clientInfo": { "name": "Antigravity CLI" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "memory_search",
                    "arguments": { "query": "sqlite wal" }
                }
            }),
        ],
    );

    // Delete `index.sqlite` and rebuild it: telemetry in `usage.sqlite` MUST survive intact!
    fs::remove_file(vault_dir.join("index.sqlite")).unwrap();
    let store = MemoryStore::open(&vault_dir).unwrap();
    store.reindex(None).unwrap();

    let snap = store.analytics_snapshot(Some(&project_id), 14).unwrap();
    assert_eq!(snap.window_days, 14);
    assert_eq!(snap.inventory.total_pages, 4); // 3 project + 1 global
    assert_eq!(snap.inventory.project_pages, 3);
    assert_eq!(snap.inventory.global_pages, 1);

    // Health: 1 expired, 3 active (1 read: mcp-stdio, 2 unread: orphan-unread + sqlite-wal), 1 broken link, 2 orphans (orphan-unread, expired-bug).
    assert_eq!(snap.health.expired_pages, 1);
    assert_eq!(snap.health.active_pages, 3);
    assert_eq!(snap.health.read_pages, 1);
    assert_eq!(snap.health.never_read_pages, 2);
    assert_eq!(snap.health.broken_link_count, 1);
    assert_eq!(snap.health.orphan_pages, 2);

    // Effective usage metrics.
    let u = &snap.effective_usage;
    assert_eq!(u.mcp_ops, 9);
    assert_eq!(u.cli_ops, 0);
    assert_eq!(u.distinct_mcp_sessions, 2);
    assert_eq!(u.write_creates, 1);
    assert_eq!(u.write_updates, 1);
    assert_eq!(u.search_total, 3);
    assert_eq!(u.search_with_hits, 2);
    assert_eq!(u.search_zero_hits, 1);
    assert_eq!(u.search_hit_rate_pct, Some(66.7));
    assert_eq!(u.search_funnel_eligible, 2);
    assert_eq!(u.search_funnel_converted, 1);
    assert_eq!(u.search_to_read_rate_pct, Some(50.0));
    assert_eq!(u.brief_count, 1);
    assert!(u.brief_avg_chars.unwrap() > 0);
    assert_eq!(u.brief_avg_budget, Some(4000));
    assert_eq!(u.effective_coverage_pct, Some(33.3));

    // Agent labels: claude + agy (inferred from "Antigravity CLI").
    assert!(
        u.by_agent
            .iter()
            .any(|a| a.agent == "claude" && a.total_ops == 8)
    );
    assert!(
        u.by_agent
            .iter()
            .any(|a| a.agent == "agy" && a.total_ops == 1)
    );
    assert!(
        snap.recent_events
            .iter()
            .all(|e| e.source == UsageSource::Mcp)
    );

    // Zero-result knowledge gaps.
    assert_eq!(snap.zero_result_queries.len(), 1);
    assert_eq!(
        snap.zero_result_queries[0].query,
        "kubernetes ingress cert-manager"
    );
    assert_eq!(snap.zero_result_queries[0].zero_hit_count, 1);

    // Handoffs: 1 accepted -> 100% acceptance rate.
    assert_eq!(snap.handoffs.total, 1);
    assert_eq!(snap.handoffs.accepted, 1);
    assert_eq!(snap.handoffs.acceptance_rate_pct, Some(100.0));

    // Graph: 4 nodes, 1 resolved edge (mcp-stdio -> sqlite-wal), 1 broken edge.
    let graph = store.graph(Some(&project_id)).unwrap();
    assert_eq!(graph.nodes.len(), 4);
    assert_eq!(graph.edges.iter().filter(|e| e.resolved).count(), 1);
    assert_eq!(graph.edges.iter().filter(|e| !e.resolved).count(), 1);

    // Inspect page: resolves outgoing link + backlink without recording usage events!
    let detail_dec = store
        .inspect_page(&project_id, "project:decisions/mcp-stdio.md")
        .unwrap();
    assert_eq!(detail_dec.read_count, 1);
    assert_eq!(detail_dec.outgoing_links.len(), 2);
    assert!(detail_dec.outgoing_links.iter().any(|l| l.exists));
    assert!(detail_dec.outgoing_links.iter().any(|l| !l.exists));

    let detail_global = store
        .inspect_page(&project_id, "global:patterns/sqlite-wal.md")
        .unwrap();
    assert_eq!(detail_global.backlinks.len(), 1);
    assert_eq!(
        detail_global.backlinks[0].page_ref,
        "project:decisions/mcp-stdio.md"
    );

    // Re-running search/inspect directly on store must NOT inflate usage events.
    let _ = store
        .search(&project_id, "stdio", SearchScope::All, 5)
        .unwrap();
    let brief_insp = store.inspect_brief(&project_id, 4000).unwrap();
    assert!(brief_insp.utilization_pct > 0.0);
    assert!(!brief_insp.sections.is_empty());

    let snap2 = store.analytics_snapshot(Some(&project_id), 14).unwrap();
    assert_eq!(snap2.effective_usage.total_ops, 9);
}
