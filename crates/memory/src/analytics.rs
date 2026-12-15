//! Effective-usage analytics, memory health diagnostics, link-graph builder,
//! and briefing inspection over the Markdown vault and SQLite usage telemetry.

use crate::MemoryStore;
use crate::brief::{Briefing, build_brief};
use crate::model::{Handoff, HandoffStatus, Kind, Page, Scope, SearchScope, is_expired};
use crate::telemetry::{UsageEvent, UsageSource};
use crate::vault::{current_utc, current_utc_rfc3339, current_utc_ymd};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

/// Default lookback window (days) for usage analytics and activity timelines.
pub const DEFAULT_ANALYTICS_DAYS: usize = 30;

/// Per-project inventory and activity summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub project_id: String,
    pub total_pages: usize,
    pub rules: usize,
    pub decisions: usize,
    pub gotchas: usize,
    pub notes: usize,
    pub pending_handoffs: usize,
    pub total_handoffs: usize,
    pub total_bytes: usize,
    pub usage_ops: usize,
}

/// Counts of curated pages broken down by kind.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindCounts {
    pub rule: usize,
    pub decision: usize,
    pub gotcha: usize,
    pub note: usize,
    pub pattern: usize,
    pub tool: usize,
}

impl KindCounts {
    fn bump(&mut self, kind: Kind) {
        match kind {
            Kind::Rule => self.rule += 1,
            Kind::Decision => self.decision += 1,
            Kind::Gotcha => self.gotcha += 1,
            Kind::Note => self.note += 1,
            Kind::Pattern => self.pattern += 1,
            Kind::Tool => self.tool += 1,
        }
    }
}

/// Inventory summary for the active project filter (or entire vault).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventorySummary {
    pub total_pages: usize,
    pub project_pages: usize,
    pub global_pages: usize,
    pub by_kind: KindCounts,
    pub total_bytes: usize,
    pub total_links: usize,
    pub unique_tags: usize,
    pub top_tags: Vec<TagCount>,
}

/// Tag frequency item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagCount {
    pub tag: String,
    pub count: usize,
}

/// Operation counts broken down by memory tool.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCounts {
    pub brief: usize,
    pub search: usize,
    pub read: usize,
    pub write: usize,
    pub delete: usize,
    pub handoff: usize,
}

/// Usage breakdown for a single agent label (`claude`, `agy`, `opencode`, `cli`, `unknown`, ...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUsage {
    pub agent: String,
    pub total_ops: usize,
    pub briefs: usize,
    pub searches: usize,
    pub reads: usize,
    pub writes: usize,
    pub deletes: usize,
    pub handoffs: usize,
    pub last_seen: String,
}

/// Core effective-usage KPIs computed from recorded telemetry.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EffectiveUsageSummary {
    pub total_ops: usize,
    pub mcp_ops: usize,
    pub cli_ops: usize,
    pub error_ops: usize,
    pub distinct_mcp_sessions: usize,
    pub by_tool: ToolCounts,
    pub by_agent: Vec<AgentUsage>,
    pub search_total: usize,
    pub search_with_hits: usize,
    pub search_zero_hits: usize,
    pub search_hit_rate_pct: Option<f64>,
    pub search_funnel_eligible: usize,
    pub search_funnel_converted: usize,
    pub search_to_read_rate_pct: Option<f64>,
    pub write_creates: usize,
    pub write_updates: usize,
    pub brief_count: usize,
    pub brief_avg_chars: Option<usize>,
    pub brief_avg_budget: Option<usize>,
    pub brief_avg_utilization_pct: Option<f64>,
    pub brief_truncated_count: usize,
    pub effective_coverage_pct: Option<f64>,
}

/// Contiguous daily memory operations bucket.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyActivity {
    pub day: String,
    pub brief: usize,
    pub search: usize,
    pub read: usize,
    pub write: usize,
    pub handoff: usize,
    pub total: usize,
}

/// Aggregated search query performance (both knowledge gaps and top queries).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryStat {
    pub query: String,
    pub count: usize,
    pub zero_hit_count: usize,
    pub avg_hits: f64,
    pub last_seen: String,
    pub projects: Vec<String>,
    pub agents: Vec<String>,
}

/// Vault curation health counters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthSummary {
    pub active_pages: usize,
    pub read_pages: usize,
    pub never_read_pages: usize,
    pub expired_pages: usize,
    pub orphan_pages: usize,
    pub broken_link_count: usize,
}

/// Per-page effective usage and link-health metrics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageInsight {
    pub key: String,
    pub page_ref: String,
    pub scope: Scope,
    pub project_id: Option<String>,
    pub kind: Kind,
    pub slug: String,
    pub rel_path: String,
    pub title: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub updated_at: String,
    pub expires_at: Option<String>,
    pub is_expired: bool,
    pub size_bytes: usize,
    pub read_count: usize,
    pub search_hit_count: usize,
    pub write_count: usize,
    pub last_read_at: Option<String>,
    pub out_links: usize,
    pub backlink_count: usize,
    pub broken_links: Vec<String>,
    pub is_orphan: bool,
}

/// Handoff item annotated with its owning project and optional cycle time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HandoffInsight {
    pub project_id: String,
    #[serde(flatten)]
    pub handoff: Handoff,
    pub cycle_minutes: Option<f64>,
}

/// Handoff effectiveness metrics across the active scope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HandoffsAnalytics {
    pub total: usize,
    pub pending: usize,
    pub accepted: usize,
    pub cancelled: usize,
    pub acceptance_rate_pct: Option<f64>,
    pub avg_cycle_minutes: Option<f64>,
    pub items: Vec<HandoffInsight>,
}

/// Complete analytics snapshot served by `/api/overview`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultAnalytics {
    pub vault_path: String,
    pub generated_at: String,
    pub project_filter: Option<String>,
    pub window_days: usize,
    pub projects: Vec<ProjectSummary>,
    pub inventory: InventorySummary,
    pub effective_usage: EffectiveUsageSummary,
    pub daily_activity: Vec<DailyActivity>,
    pub zero_result_queries: Vec<QueryStat>,
    pub top_queries: Vec<QueryStat>,
    pub health: HealthSummary,
    pub pages: Vec<PageInsight>,
    pub handoffs: HandoffsAnalytics,
    pub recent_events: Vec<UsageEvent>,
}

/// Node in the interactive knowledge link graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub page_ref: String,
    pub scope: Scope,
    pub project_id: Option<String>,
    pub kind: Kind,
    pub title: String,
    pub reads: usize,
    pub in_degree: usize,
    pub out_degree: usize,
    pub expired: bool,
}

/// Directed edge in the knowledge link graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub raw_target: String,
    pub resolved: bool,
}

/// Graph payload served by `/api/graph`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphData {
    pub project_filter: Option<String>,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// Character allocation for a single briefing section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefSectionStat {
    pub name: String,
    pub chars: usize,
}

/// Live briefing preview and budget breakdown served by `/api/brief`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BriefInspection {
    pub briefing: Briefing,
    pub utilization_pct: f64,
    pub estimated_tokens: usize,
    pub sections: Vec<BriefSectionStat>,
}

/// Outgoing link resolution detail for a single page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedLink {
    pub raw: String,
    pub resolved_ref: Option<String>,
    pub resolved_project_id: Option<String>,
    pub resolved_title: Option<String>,
    pub exists: bool,
}

/// Backlink pointing into a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklinkRef {
    pub page_ref: String,
    pub project_id: Option<String>,
    pub scope: Scope,
    pub kind: Kind,
    pub title: String,
}

/// Full page inspection payload served by `/api/page`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageDetail {
    pub page: Page,
    pub size_bytes: usize,
    pub is_expired: bool,
    pub read_count: usize,
    pub search_hit_count: usize,
    pub write_count: usize,
    pub last_read_at: Option<String>,
    pub outgoing_links: Vec<ResolvedLink>,
    pub backlinks: Vec<BacklinkRef>,
    pub recent_events: Vec<UsageEvent>,
}

/// Compiles a complete effective-usage and vault-health snapshot.
pub fn build_analytics_snapshot(
    store: &MemoryStore,
    project_filter: Option<&str>,
    window_days: usize,
) -> Result<VaultAnalytics, String> {
    let days = window_days.clamp(1, 365);
    let now = current_utc();
    let today_ymd = current_utc_ymd();
    let since_day = (now - Duration::days((days as i64).saturating_sub(1)))
        .format("%Y-%m-%d")
        .to_string();

    let all_pages = store.vault().list_all_pages_with_sizes()?;
    let mut project_ids: BTreeSet<String> = store.vault().list_projects()?.into_iter().collect();
    let all_events_window = store.usage().load_events(None, Some(&since_day), 50_000)?;
    for ev in &all_events_window {
        if !ev.project_id.trim().is_empty() {
            project_ids.insert(ev.project_id.clone());
        }
    }
    if let Some(pf) = project_filter.filter(|s| !s.trim().is_empty()) {
        project_ids.insert(pf.to_owned());
    }

    let project_summaries =
        build_project_summaries(store, &project_ids, &all_pages, &all_events_window);

    // Filter pages & events to active scope (`project_filter` includes that project + `_global`).
    let filtered_pages: Vec<&(Page, usize)> = all_pages
        .iter()
        .filter(|(page, _)| match project_filter {
            None => true,
            Some(pid) => {
                page.meta.scope == Scope::Global || page.meta.project_id.as_deref() == Some(pid)
            }
        })
        .collect();

    let filtered_events: Vec<UsageEvent> = match project_filter {
        None => all_events_window,
        Some(pid) => store
            .usage()
            .load_events(Some(pid), Some(&since_day), 50_000)?,
    };

    // Load all-time events (up to 50k) for page read/write/hit counts so page health stays accurate.
    let all_time_events = store.usage().load_events(project_filter, None, 50_000)?;
    let link_analysis = analyze_links(&filtered_pages);
    let page_usage = aggregate_page_usage(&all_time_events);

    let (inventory, health, page_insights) =
        build_inventory_and_page_insights(&filtered_pages, &link_analysis, &page_usage, &today_ymd);

    let (mut effective_usage, daily_activity, zero_result_queries, top_queries) =
        compute_usage_metrics(&filtered_events, now, days);
    effective_usage.effective_coverage_pct = if health.active_pages > 0 {
        Some(round1(
            (health.read_pages as f64 / health.active_pages as f64) * 100.0,
        ))
    } else {
        None
    };

    let handoffs = build_handoffs_analytics(store, project_filter, &project_ids)?;
    let recent_events = filtered_events.into_iter().take(100).collect();

    Ok(VaultAnalytics {
        vault_path: store.vault().root().to_string_lossy().into_owned(),
        generated_at: current_utc_rfc3339(),
        project_filter: project_filter.map(str::to_owned),
        window_days: days,
        projects: project_summaries,
        inventory,
        effective_usage,
        daily_activity,
        zero_result_queries,
        top_queries,
        health,
        pages: page_insights,
        handoffs,
        recent_events,
    })
}

fn build_project_summaries(
    store: &MemoryStore,
    project_ids: &BTreeSet<String>,
    all_pages: &[(Page, usize)],
    all_events_window: &[UsageEvent],
) -> Vec<ProjectSummary> {
    let mut ops_by_project: HashMap<&str, usize> = HashMap::new();
    for ev in all_events_window {
        *ops_by_project.entry(ev.project_id.as_str()).or_insert(0) += 1;
    }

    let mut summaries = Vec::with_capacity(project_ids.len());
    for pid in project_ids {
        let mut total_pages = 0usize;
        let mut rules = 0usize;
        let mut decisions = 0usize;
        let mut gotchas = 0usize;
        let mut notes = 0usize;
        let mut total_bytes = 0usize;
        for (page, bytes) in all_pages {
            if page.meta.scope == Scope::Project && page.meta.project_id.as_deref() == Some(pid) {
                total_pages += 1;
                total_bytes += *bytes;
                match page.meta.kind {
                    Kind::Rule => rules += 1,
                    Kind::Decision => decisions += 1,
                    Kind::Gotcha => gotchas += 1,
                    Kind::Note => notes += 1,
                    Kind::Pattern | Kind::Tool => {}
                }
            }
        }
        let all_handoffs = store.vault().list_handoffs(pid, true).unwrap_or_default();
        let pending_handoffs = all_handoffs
            .iter()
            .filter(|h| h.status == HandoffStatus::Pending)
            .count();
        summaries.push(ProjectSummary {
            project_id: pid.clone(),
            total_pages,
            rules,
            decisions,
            gotchas,
            notes,
            pending_handoffs,
            total_handoffs: all_handoffs.len(),
            total_bytes,
            usage_ops: ops_by_project.get(pid.as_str()).copied().unwrap_or(0),
        });
    }
    summaries.sort_by(|a, b| {
        b.usage_ops
            .cmp(&a.usage_ops)
            .then_with(|| b.total_pages.cmp(&a.total_pages))
            .then_with(|| a.project_id.cmp(&b.project_id))
    });
    summaries
}

fn build_inventory_and_page_insights(
    filtered_pages: &[&(Page, usize)],
    link_analysis: &LinkAnalysis,
    page_usage: &HashMap<String, PageUsageAcc>,
    today_ymd: &str,
) -> (InventorySummary, HealthSummary, Vec<PageInsight>) {
    let mut inventory = InventorySummary::default();
    let mut tag_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut page_insights = Vec::with_capacity(filtered_pages.len());
    let mut health = HealthSummary::default();

    for (page, bytes) in filtered_pages {
        inventory.total_pages += 1;
        inventory.total_bytes += *bytes;
        inventory.total_links += page.meta.links.len();
        inventory.by_kind.bump(page.meta.kind);
        match page.meta.scope {
            Scope::Project => inventory.project_pages += 1,
            Scope::Global => inventory.global_pages += 1,
        }
        for tag in &page.meta.tags {
            *tag_counts.entry(tag.clone()).or_insert(0) += 1;
        }

        let insight = build_single_page_insight(
            page,
            *bytes,
            link_analysis,
            page_usage,
            today_ymd,
            &mut health,
        );
        page_insights.push(insight);
    }

    inventory.unique_tags = tag_counts.len();
    let mut top_tags: Vec<TagCount> = tag_counts
        .into_iter()
        .map(|(tag, count)| TagCount { tag, count })
        .collect();
    top_tags.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
    top_tags.truncate(20);
    inventory.top_tags = top_tags;

    // Sort pages by read_count desc, search_hit_count desc, updated_at desc, page_ref asc.
    page_insights.sort_by(|a, b| {
        b.read_count
            .cmp(&a.read_count)
            .then_with(|| b.search_hit_count.cmp(&a.search_hit_count))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.page_ref.cmp(&b.page_ref))
    });

    (inventory, health, page_insights)
}

fn build_single_page_insight(
    page: &Page,
    bytes: usize,
    link_analysis: &LinkAnalysis,
    page_usage: &HashMap<String, PageUsageAcc>,
    today_ymd: &str,
    health: &mut HealthSummary,
) -> PageInsight {
    let key = page.sqlite_key();
    let expired = is_expired(page.meta.expires_at.as_deref(), today_ymd);
    let usage = lookup_page_usage(page_usage, page);
    let resolved_out = link_analysis
        .resolved_out_count
        .get(&key)
        .copied()
        .unwrap_or(0);
    let backlinks = link_analysis
        .backlinks_by_key
        .get(&key)
        .map(Vec::len)
        .unwrap_or(0);
    let broken_links = link_analysis
        .broken_by_key
        .get(&key)
        .cloned()
        .unwrap_or_default();
    let is_orphan = resolved_out == 0 && backlinks == 0;

    if expired {
        health.expired_pages += 1;
    } else {
        health.active_pages += 1;
        if usage.reads > 0 {
            health.read_pages += 1;
        } else {
            health.never_read_pages += 1;
        }
    }
    if is_orphan {
        health.orphan_pages += 1;
    }
    health.broken_link_count += broken_links.len();

    PageInsight {
        key,
        page_ref: page.meta.page_ref.clone(),
        scope: page.meta.scope,
        project_id: page.meta.project_id.clone(),
        kind: page.meta.kind,
        slug: page.meta.slug.clone(),
        rel_path: page.meta.rel_path.clone(),
        title: page.meta.title.clone(),
        summary: page.meta.summary.clone(),
        tags: page.meta.tags.clone(),
        updated_at: page.meta.updated_at.clone(),
        expires_at: page.meta.expires_at.clone(),
        is_expired: expired,
        size_bytes: bytes,
        read_count: usage.reads,
        search_hit_count: usage.search_hits,
        write_count: usage.writes,
        last_read_at: usage.last_read_at,
        out_links: page.meta.links.len(),
        backlink_count: backlinks,
        broken_links,
        is_orphan,
    }
}

/// Builds nodes and edges for the interactive knowledge link graph.
pub fn build_graph(store: &MemoryStore, project_filter: Option<&str>) -> Result<GraphData, String> {
    let today_ymd = current_utc_ymd();
    let all_pages = store.vault().list_all_pages_with_sizes()?;
    let filtered_pages: Vec<&(Page, usize)> = all_pages
        .iter()
        .filter(|(page, _)| match project_filter {
            None => true,
            Some(pid) => {
                page.meta.scope == Scope::Global || page.meta.project_id.as_deref() == Some(pid)
            }
        })
        .collect();

    let all_time_events = store.usage().load_events(project_filter, None, 50_000)?;
    let page_usage = aggregate_page_usage(&all_time_events);
    let link_analysis = analyze_links(&filtered_pages);

    let mut nodes = Vec::with_capacity(filtered_pages.len());
    for (page, _) in &filtered_pages {
        let key = page.sqlite_key();
        let reads = lookup_page_usage(&page_usage, page).reads;
        let in_degree = link_analysis
            .backlinks_by_key
            .get(&key)
            .map(Vec::len)
            .unwrap_or(0);
        let out_degree = link_analysis
            .resolved_out_count
            .get(&key)
            .copied()
            .unwrap_or(0);
        nodes.push(GraphNode {
            id: key,
            page_ref: page.meta.page_ref.clone(),
            scope: page.meta.scope,
            project_id: page.meta.project_id.clone(),
            kind: page.meta.kind,
            title: page.meta.title.clone(),
            reads,
            in_degree,
            out_degree,
            expired: is_expired(page.meta.expires_at.as_deref(), &today_ymd),
        });
    }

    Ok(GraphData {
        project_filter: project_filter.map(str::to_owned),
        nodes,
        edges: link_analysis.edges,
    })
}

/// Compiles a live briefing preview with section-level budget breakdown.
pub fn inspect_brief(
    store: &MemoryStore,
    project_id: &str,
    max_chars: usize,
) -> Result<BriefInspection, String> {
    let briefing = build_brief(store, project_id, max_chars)?;
    let utilization_pct = if briefing.stats.max_chars > 0 {
        round1((briefing.stats.chars as f64 / briefing.stats.max_chars as f64) * 100.0)
    } else {
        0.0
    };
    let estimated_tokens = briefing.stats.chars.div_ceil(4);
    let sections = split_brief_sections(&briefing.rendered);

    Ok(BriefInspection {
        briefing,
        utilization_pct,
        estimated_tokens,
        sections,
    })
}

/// Loads full metadata, body, resolved outgoing links, backlinks, and usage
/// history for a single page (read-only: does not record a usage event).
pub fn inspect_page(
    store: &MemoryStore,
    project_id: &str,
    page_ref: &str,
) -> Result<PageDetail, String> {
    let page = store.read_page(project_id, page_ref)?;
    let today_ymd = current_utc_ymd();
    let is_exp = is_expired(page.meta.expires_at.as_deref(), &today_ymd);

    let scoped_pages = store
        .vault()
        .list_pages_with_sizes(project_id, SearchScope::All)?;
    let scoped_refs: Vec<&(Page, usize)> = scoped_pages.iter().collect();
    let size_bytes = scoped_pages
        .iter()
        .find(|(p, _)| p.sqlite_key() == page.sqlite_key())
        .map(|(_, s)| *s)
        .unwrap_or(page.body.len());

    let link_analysis = analyze_links(&scoped_refs);
    let page_by_key: HashMap<String, &Page> = scoped_pages
        .iter()
        .map(|(p, _)| (p.sqlite_key(), p))
        .collect();

    let key = page.sqlite_key();
    let mut outgoing_links = Vec::with_capacity(page.meta.links.len());
    for raw in &page.meta.links {
        if let Some(target_key) = link_analysis.resolve_target(&page, raw) {
            if let Some(target_page) = page_by_key.get(&target_key) {
                outgoing_links.push(ResolvedLink {
                    raw: raw.clone(),
                    resolved_ref: Some(target_page.meta.page_ref.clone()),
                    resolved_project_id: target_page.meta.project_id.clone(),
                    resolved_title: Some(target_page.meta.title.clone()),
                    exists: true,
                });
                continue;
            }
        }
        outgoing_links.push(ResolvedLink {
            raw: raw.clone(),
            resolved_ref: None,
            resolved_project_id: None,
            resolved_title: None,
            exists: false,
        });
    }

    let backlinks = link_analysis
        .backlinks_by_key
        .get(&key)
        .map(|from_keys| {
            from_keys
                .iter()
                .filter_map(|fk| page_by_key.get(fk))
                .map(|p| BacklinkRef {
                    page_ref: p.meta.page_ref.clone(),
                    project_id: p.meta.project_id.clone(),
                    scope: p.meta.scope,
                    kind: p.meta.kind,
                    title: p.meta.title.clone(),
                })
                .collect()
        })
        .unwrap_or_default();

    let events = if page.meta.scope == Scope::Global {
        store.usage().load_events(None, None, 50_000)?
    } else {
        store.usage().load_events(Some(project_id), None, 50_000)?
    };
    let page_usage = aggregate_page_usage(&events);
    let usage = lookup_page_usage(&page_usage, &page);

    let recent_events: Vec<UsageEvent> = events
        .into_iter()
        .filter(|ev| {
            ev.page_ref.as_deref() == Some(page.meta.page_ref.as_str())
                || ev.top_refs.iter().any(|r| r == &page.meta.page_ref)
        })
        .take(30)
        .collect();

    Ok(PageDetail {
        page,
        size_bytes,
        is_expired: is_exp,
        read_count: usage.reads,
        search_hit_count: usage.search_hits,
        write_count: usage.writes,
        last_read_at: usage.last_read_at,
        outgoing_links,
        backlinks,
        recent_events,
    })
}

/// Lists handoffs and computes acceptance rate + average cycle time.
pub fn build_handoffs_analytics(
    store: &MemoryStore,
    project_filter: Option<&str>,
    known_projects: &BTreeSet<String>,
) -> Result<HandoffsAnalytics, String> {
    let target_projects: Vec<String> = match project_filter {
        Some(pid) => vec![pid.to_owned()],
        None => known_projects.iter().cloned().collect(),
    };

    let mut items = Vec::new();
    let mut pending = 0usize;
    let mut accepted = 0usize;
    let mut cancelled = 0usize;
    let mut cycle_sum = 0.0f64;
    let mut cycle_count = 0usize;

    for pid in target_projects {
        let list = store.vault().list_handoffs(&pid, true).unwrap_or_default();
        for h in list {
            let cycle_minutes = if h.status == HandoffStatus::Accepted {
                compute_cycle_minutes(&h.created_at, &h.updated_at)
            } else {
                None
            };
            match h.status {
                HandoffStatus::Pending => pending += 1,
                HandoffStatus::Accepted => {
                    accepted += 1;
                    if let Some(mins) = cycle_minutes {
                        cycle_sum += mins;
                        cycle_count += 1;
                    }
                }
                HandoffStatus::Cancelled => cancelled += 1,
            }
            items.push(HandoffInsight {
                project_id: pid.clone(),
                handoff: h,
                cycle_minutes: cycle_minutes.map(round1),
            });
        }
    }

    items.sort_by(|a, b| {
        b.handoff
            .created_at
            .cmp(&a.handoff.created_at)
            .then_with(|| b.handoff.id.cmp(&a.handoff.id))
    });

    let closed = accepted + cancelled;
    let acceptance_rate_pct = if closed > 0 {
        Some(round1((accepted as f64 / closed as f64) * 100.0))
    } else {
        None
    };
    let avg_cycle_minutes = if cycle_count > 0 {
        Some(round1(cycle_sum / cycle_count as f64))
    } else {
        None
    };

    Ok(HandoffsAnalytics {
        total: items.len(),
        pending,
        accepted,
        cancelled,
        acceptance_rate_pct,
        avg_cycle_minutes,
        items,
    })
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

#[derive(Default, Clone)]
struct PageUsageAcc {
    reads: usize,
    search_hits: usize,
    writes: usize,
    last_read_at: Option<String>,
}

fn usage_map_key(project_id: &str, page_ref: &str) -> String {
    if page_ref.starts_with("global:") {
        page_ref.to_owned()
    } else {
        format!("{project_id}::{page_ref}")
    }
}

fn aggregate_page_usage(events: &[UsageEvent]) -> HashMap<String, PageUsageAcc> {
    let mut map: HashMap<String, PageUsageAcc> = HashMap::new();
    for ev in events {
        if !ev.ok {
            continue;
        }
        match ev.tool.as_str() {
            "memory_read" => {
                if let Some(pref) = ev.page_ref.as_deref() {
                    let entry = map.entry(usage_map_key(&ev.project_id, pref)).or_default();
                    entry.reads += 1;
                    match &entry.last_read_at {
                        Some(prev) if prev.as_str() >= ev.ts.as_str() => {}
                        _ => entry.last_read_at = Some(ev.ts.clone()),
                    }
                }
            }
            "memory_write" => {
                if let Some(pref) = ev.page_ref.as_deref() {
                    let entry = map.entry(usage_map_key(&ev.project_id, pref)).or_default();
                    entry.writes += 1;
                }
            }
            "memory_search" => {
                for pref in &ev.top_refs {
                    let entry = map.entry(usage_map_key(&ev.project_id, pref)).or_default();
                    entry.search_hits += 1;
                }
            }
            _ => {}
        }
    }
    map
}

fn lookup_page_usage(map: &HashMap<String, PageUsageAcc>, page: &Page) -> PageUsageAcc {
    let key = match page.meta.scope {
        Scope::Global => page.meta.page_ref.clone(),
        Scope::Project => {
            let pid = page.meta.project_id.as_deref().unwrap_or("");
            format!("{pid}::{}", page.meta.page_ref)
        }
    };
    map.get(&key).cloned().unwrap_or_default()
}

#[derive(Default)]
struct QueryAcc {
    display: String,
    count: usize,
    zero_hit_count: usize,
    hit_sum: usize,
    last_seen: String,
    projects: BTreeSet<String>,
    agents: BTreeSet<String>,
}

#[derive(Default)]
struct BriefUtilAcc {
    chars_sum: usize,
    budget_sum: usize,
    util_sum: f64,
    util_count: usize,
}

fn compute_usage_metrics(
    events: &[UsageEvent],
    now: DateTime<Utc>,
    days: usize,
) -> (
    EffectiveUsageSummary,
    Vec<DailyActivity>,
    Vec<QueryStat>,
    Vec<QueryStat>,
) {
    let mut summary = EffectiveUsageSummary::default();
    let mut mcp_sessions: HashSet<String> = HashSet::new();
    let mut by_agent_map: BTreeMap<String, AgentUsage> = BTreeMap::new();
    let mut daily_map = init_daily_buckets(now, days);
    let mut brief_acc = BriefUtilAcc::default();
    let mut queries: HashMap<String, QueryAcc> = HashMap::new();
    let mut session_events: HashMap<&str, Vec<&UsageEvent>> = HashMap::new();

    for ev in events {
        summary.total_ops += 1;
        match ev.source {
            UsageSource::Mcp => {
                summary.mcp_ops += 1;
                if let Some(sk) = ev.session_key.as_deref() {
                    mcp_sessions.insert(sk.to_owned());
                    session_events.entry(sk).or_default().push(ev);
                }
            }
            UsageSource::Cli => summary.cli_ops += 1,
        }
        if !ev.ok {
            summary.error_ops += 1;
        }

        let agent_entry = bump_agent_usage(&mut by_agent_map, ev);
        let daily_entry = daily_map.get_mut(&ev.day);
        record_event_tool_metrics(
            ev,
            &mut summary,
            agent_entry,
            daily_entry,
            &mut brief_acc,
            &mut queries,
        );
    }

    let (eligible, converted) = compute_search_read_funnel(session_events);
    summary.search_funnel_eligible = eligible;
    summary.search_funnel_converted = converted;
    finalize_usage_summary(&mut summary, mcp_sessions.len(), &brief_acc, by_agent_map);

    let daily_activity: Vec<DailyActivity> = daily_map.into_values().collect();
    let (zero_result_queries, top_queries) = finalize_query_stats(queries);

    (summary, daily_activity, zero_result_queries, top_queries)
}

fn init_daily_buckets(now: DateTime<Utc>, days: usize) -> BTreeMap<String, DailyActivity> {
    let mut daily_map = BTreeMap::new();
    for offset in (0..days).rev() {
        let day = (now - Duration::days(offset as i64))
            .format("%Y-%m-%d")
            .to_string();
        daily_map.insert(
            day.clone(),
            DailyActivity {
                day,
                ..DailyActivity::default()
            },
        );
    }
    daily_map
}

fn bump_agent_usage<'a>(
    by_agent_map: &'a mut BTreeMap<String, AgentUsage>,
    ev: &UsageEvent,
) -> &'a mut AgentUsage {
    let agent_entry = by_agent_map
        .entry(ev.agent.clone())
        .or_insert_with(|| AgentUsage {
            agent: ev.agent.clone(),
            total_ops: 0,
            briefs: 0,
            searches: 0,
            reads: 0,
            writes: 0,
            deletes: 0,
            handoffs: 0,
            last_seen: ev.ts.clone(),
        });
    agent_entry.total_ops += 1;
    if ev.ts > agent_entry.last_seen {
        agent_entry.last_seen = ev.ts.clone();
    }
    agent_entry
}

fn record_event_tool_metrics(
    ev: &UsageEvent,
    summary: &mut EffectiveUsageSummary,
    agent_entry: &mut AgentUsage,
    daily_entry: Option<&mut DailyActivity>,
    brief_acc: &mut BriefUtilAcc,
    queries: &mut HashMap<String, QueryAcc>,
) {
    if let Some(d) = daily_entry {
        d.total += 1;
        match ev.tool.as_str() {
            "memory_brief" => d.brief += 1,
            "memory_search" => d.search += 1,
            "memory_read" | "memory_sessions" | "memory_session_read" => d.read += 1,
            "memory_write" | "memory_feedback" => d.write += 1,
            "memory_handoff" => d.handoff += 1,
            _ => {}
        }
    }

    match ev.tool.as_str() {
        "memory_brief" => {
            summary.by_tool.brief += 1;
            agent_entry.briefs += 1;
            record_brief_metrics(ev, summary, brief_acc);
        }
        "memory_search" => {
            summary.by_tool.search += 1;
            agent_entry.searches += 1;
            record_search_metrics(ev, summary, queries);
        }
        "memory_read" | "memory_sessions" | "memory_session_read" => {
            summary.by_tool.read += 1;
            agent_entry.reads += 1;
        }
        "memory_write" => {
            summary.by_tool.write += 1;
            agent_entry.writes += 1;
            if ev.ok {
                match ev.action.as_deref() {
                    Some("update") => summary.write_updates += 1,
                    _ => summary.write_creates += 1,
                }
            }
        }
        "memory_delete" => {
            summary.by_tool.delete += 1;
            agent_entry.deletes += 1;
        }
        "memory_handoff" => {
            summary.by_tool.handoff += 1;
            agent_entry.handoffs += 1;
        }
        _ => {}
    }
}

fn record_brief_metrics(
    ev: &UsageEvent,
    summary: &mut EffectiveUsageSummary,
    brief_acc: &mut BriefUtilAcc,
) {
    if !ev.ok {
        return;
    }
    summary.brief_count += 1;
    if let Some(c) = ev.chars_returned {
        brief_acc.chars_sum += c;
    }
    if let Some(b) = ev.budget_chars {
        brief_acc.budget_sum += b;
        if b > 0 {
            if let Some(c) = ev.chars_returned {
                brief_acc.util_sum += (c as f64 / b as f64) * 100.0;
                brief_acc.util_count += 1;
            }
        }
    }
    if ev.truncated == Some(true) {
        summary.brief_truncated_count += 1;
    }
}

fn record_search_metrics(
    ev: &UsageEvent,
    summary: &mut EffectiveUsageSummary,
    queries: &mut HashMap<String, QueryAcc>,
) {
    if !ev.ok {
        return;
    }
    summary.search_total += 1;
    let hits = ev.hit_count.unwrap_or(0);
    if hits > 0 {
        summary.search_with_hits += 1;
    } else {
        summary.search_zero_hits += 1;
    }
    let Some(clean) = ev.query.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let norm = clean.to_ascii_lowercase();
    let q = queries.entry(norm).or_insert_with(|| QueryAcc {
        display: clean.to_owned(),
        ..QueryAcc::default()
    });
    q.count += 1;
    q.hit_sum += hits;
    if hits == 0 {
        q.zero_hit_count += 1;
    }
    if ev.ts > q.last_seen {
        q.last_seen = ev.ts.clone();
    }
    q.projects.insert(ev.project_id.clone());
    q.agents.insert(ev.agent.clone());
}

fn compute_search_read_funnel(session_events: HashMap<&str, Vec<&UsageEvent>>) -> (usize, usize) {
    let mut eligible = 0usize;
    let mut converted = 0usize;
    for mut evs in session_events.into_values() {
        evs.sort_by_key(|e| e.id);
        for (idx, ev) in evs.iter().enumerate() {
            if ev.tool == "memory_search"
                && ev.ok
                && ev.hit_count.unwrap_or(0) > 0
                && !ev.top_refs.is_empty()
            {
                eligible += 1;
                let returned: HashSet<&str> = ev.top_refs.iter().map(String::as_str).collect();
                let did_convert = evs[idx + 1..].iter().any(|later| {
                    later.tool == "memory_read"
                        && later.ok
                        && later.page_ref.as_deref().is_some_and(|r| {
                            returned.contains(r)
                                && (r.starts_with("global:") || later.project_id == ev.project_id)
                        })
                });
                if did_convert {
                    converted += 1;
                }
            }
        }
    }
    (eligible, converted)
}

fn finalize_usage_summary(
    summary: &mut EffectiveUsageSummary,
    distinct_sessions: usize,
    brief_acc: &BriefUtilAcc,
    by_agent_map: BTreeMap<String, AgentUsage>,
) {
    summary.distinct_mcp_sessions = distinct_sessions;
    summary.search_hit_rate_pct = if summary.search_total > 0 {
        Some(round1(
            (summary.search_with_hits as f64 / summary.search_total as f64) * 100.0,
        ))
    } else {
        None
    };
    summary.search_to_read_rate_pct = if summary.search_funnel_eligible > 0 {
        Some(round1(
            (summary.search_funnel_converted as f64 / summary.search_funnel_eligible as f64)
                * 100.0,
        ))
    } else {
        None
    };
    summary.brief_avg_chars = brief_acc.chars_sum.checked_div(summary.brief_count);
    summary.brief_avg_budget = brief_acc.budget_sum.checked_div(summary.brief_count);
    if brief_acc.util_count > 0 {
        summary.brief_avg_utilization_pct =
            Some(round1(brief_acc.util_sum / brief_acc.util_count as f64));
    }

    let mut by_agent: Vec<AgentUsage> = by_agent_map.into_values().collect();
    by_agent.sort_by(|a, b| {
        b.total_ops
            .cmp(&a.total_ops)
            .then_with(|| a.agent.cmp(&b.agent))
    });
    summary.by_agent = by_agent;
}

fn finalize_query_stats(queries: HashMap<String, QueryAcc>) -> (Vec<QueryStat>, Vec<QueryStat>) {
    let mut all_query_stats: Vec<QueryStat> = queries
        .into_values()
        .map(|q| QueryStat {
            query: q.display,
            count: q.count,
            zero_hit_count: q.zero_hit_count,
            avg_hits: round1(q.hit_sum as f64 / q.count.max(1) as f64),
            last_seen: q.last_seen,
            projects: q.projects.into_iter().collect(),
            agents: q.agents.into_iter().collect(),
        })
        .collect();

    let mut zero_result_queries: Vec<QueryStat> = all_query_stats
        .iter()
        .filter(|q| q.zero_hit_count > 0)
        .cloned()
        .collect();
    zero_result_queries.sort_by(|a, b| {
        b.zero_hit_count
            .cmp(&a.zero_hit_count)
            .then_with(|| b.last_seen.cmp(&a.last_seen))
            .then_with(|| a.query.cmp(&b.query))
    });
    zero_result_queries.truncate(25);

    all_query_stats.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| b.last_seen.cmp(&a.last_seen))
            .then_with(|| a.query.cmp(&b.query))
    });
    all_query_stats.truncate(25);

    (zero_result_queries, all_query_stats)
}

struct LinkAnalysis {
    edges: Vec<GraphEdge>,
    resolved_out_count: HashMap<String, usize>,
    backlinks_by_key: HashMap<String, Vec<String>>,
    broken_by_key: HashMap<String, Vec<String>>,
    global_aliases: HashMap<String, String>,
    project_aliases: HashMap<String, HashMap<String, String>>,
}

impl LinkAnalysis {
    fn resolve_target(&self, from_page: &Page, raw_link: &str) -> Option<String> {
        let norm = normalize_link_target(raw_link);
        if norm.is_empty() {
            return None;
        }
        if let Some(pid) = from_page.meta.project_id.as_deref() {
            if let Some(proj_map) = self.project_aliases.get(pid) {
                if let Some(target) = proj_map.get(&norm) {
                    return Some(target.clone());
                }
            }
        }
        self.global_aliases.get(&norm).cloned()
    }
}

fn analyze_links(pages: &[&(Page, usize)]) -> LinkAnalysis {
    let mut global_aliases: HashMap<String, String> = HashMap::new();
    let mut project_aliases: HashMap<String, HashMap<String, String>> = HashMap::new();

    for (page, _) in pages {
        let key = page.sqlite_key();
        let aliases = page_link_aliases(page);
        match page.meta.scope {
            Scope::Global => {
                for alias in aliases {
                    global_aliases.entry(alias).or_insert_with(|| key.clone());
                }
            }
            Scope::Project => {
                if let Some(pid) = page.meta.project_id.as_deref() {
                    let map = project_aliases.entry(pid.to_owned()).or_default();
                    for alias in aliases {
                        map.entry(alias).or_insert_with(|| key.clone());
                    }
                }
            }
        }
    }

    let mut analysis = LinkAnalysis {
        edges: Vec::new(),
        resolved_out_count: HashMap::new(),
        backlinks_by_key: HashMap::new(),
        broken_by_key: HashMap::new(),
        global_aliases,
        project_aliases,
    };

    for (page, _) in pages {
        let from_key = page.sqlite_key();
        let mut seen_targets: HashSet<String> = HashSet::new();
        for raw in &page.meta.links {
            if let Some(target_key) = analysis.resolve_target(page, raw) {
                if target_key != from_key && seen_targets.insert(target_key.clone()) {
                    *analysis
                        .resolved_out_count
                        .entry(from_key.clone())
                        .or_insert(0) += 1;
                    analysis
                        .backlinks_by_key
                        .entry(target_key.clone())
                        .or_default()
                        .push(from_key.clone());
                    analysis.edges.push(GraphEdge {
                        from: from_key.clone(),
                        to: target_key,
                        raw_target: raw.clone(),
                        resolved: true,
                    });
                }
            } else {
                analysis
                    .broken_by_key
                    .entry(from_key.clone())
                    .or_default()
                    .push(raw.clone());
                analysis.edges.push(GraphEdge {
                    from: from_key.clone(),
                    to: raw.clone(),
                    raw_target: raw.clone(),
                    resolved: false,
                });
            }
        }
    }

    analysis
}

fn page_link_aliases(page: &Page) -> Vec<String> {
    let rel_lower = page.meta.rel_path.to_ascii_lowercase();
    let rel_no_md = rel_lower
        .strip_suffix(".md")
        .unwrap_or(&rel_lower)
        .to_owned();
    let canonical = format!("{}:{rel_lower}", page.meta.scope.as_str());
    let canonical_no_md = format!("{}:{rel_no_md}", page.meta.scope.as_str());
    let slug = Path::new(&rel_lower)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_owned();
    vec![canonical, canonical_no_md, rel_lower, rel_no_md, slug]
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

fn compute_cycle_minutes(created_at: &str, updated_at: &str) -> Option<f64> {
    let start = DateTime::parse_from_rfc3339(created_at).ok()?;
    let end = DateTime::parse_from_rfc3339(updated_at).ok()?;
    let secs = end.signed_duration_since(start).num_seconds();
    if secs < 0 {
        return None;
    }
    Some(secs as f64 / 60.0)
}

fn split_brief_sections(rendered: &str) -> Vec<BriefSectionStat> {
    let mut sections: Vec<BriefSectionStat> = Vec::new();
    let mut current_name = "Header".to_owned();
    let mut current_chars = 0usize;

    for line in rendered.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            if current_chars > 0 {
                sections.push(BriefSectionStat {
                    name: current_name,
                    chars: current_chars,
                });
            }
            current_name = heading.trim().to_owned();
            current_chars = line.chars().count() + 1;
        } else {
            current_chars += line.chars().count() + 1;
        }
    }
    if current_chars > 0 {
        sections.push(BriefSectionStat {
            name: current_name,
            chars: current_chars,
        });
    }
    sections
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}
