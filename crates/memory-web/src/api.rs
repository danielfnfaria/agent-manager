//! Read-only JSON API and SPA route dispatcher for the memory web interface.
//!
//! All API routes inspect the vault, SQLite index/usage telemetry, and agent
//! session directories without recording usage telemetry or mutating state.

use crate::http::{HttpRequest, HttpResponse};
use memory::{
    DEFAULT_ANALYTICS_DAYS, DEFAULT_BRIEF_MAX_CHARS, Kind, MemoryStore, Scope, SearchScope,
    build_handoffs_analytics, resolve_project_id,
};
use monitor::memory_adoption::{scan_memory_adoption_all, summarize_sessions};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const INDEX_HTML: &str = include_str!("../assets/index.html");
const FAVICON_SVG: &str = include_str!("../assets/favicon.svg");

/// Read-only runtime context shared across HTTP worker threads.
#[derive(Debug, Clone)]
pub struct WebContext {
    pub vault_dir: PathBuf,
    pub default_project_id: String,
    pub default_days: usize,
    pub claude_root: Option<PathBuf>,
    pub agy_root: Option<PathBuf>,
    pub opencode_root: Option<PathBuf>,
    pub codex_root: Option<PathBuf>,
}

/// Dispatches an incoming HTTP request to either the embedded SPA or a read-only JSON endpoint.
pub fn dispatch(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    if req.method != "GET" && req.method != "HEAD" {
        return HttpResponse::error(405, "only GET and HEAD requests are allowed (read-only UI)");
    }

    match req.path.as_str() {
        "/" | "/index.html" => HttpResponse::html(INDEX_HTML.as_bytes()),
        "/favicon.svg" => HttpResponse::svg(FAVICON_SVG.as_bytes()),
        "/api/health" => HttpResponse::json(&json!({
            "status": "ok",
            "version": env!("CARGO_PKG_VERSION"),
            "vault_dir": ctx.vault_dir.to_string_lossy(),
            "default_project_id": ctx.default_project_id,
            "default_days": ctx.default_days,
        })),
        "/api/overview" => handle_overview(ctx, req),
        "/api/pages" => handle_pages(ctx, req),
        "/api/page" => handle_page(ctx, req),
        "/api/search" => handle_search(ctx, req),
        "/api/brief" => handle_brief(ctx, req),
        "/api/graph" => handle_graph(ctx, req),
        "/api/handoffs" => handle_handoffs(ctx, req),
        "/api/adoption" => handle_adoption(ctx, req),
        _ => HttpResponse::error(404, &format!("not found: {}", req.path)),
    }
}

fn open_store(ctx: &WebContext) -> Result<MemoryStore, HttpResponse> {
    MemoryStore::open(&ctx.vault_dir)
        .map_err(|err| HttpResponse::error(500, &format!("failed to open memory store: {err}")))
}

fn parse_project_filter(req: &HttpRequest) -> Option<&str> {
    req.query
        .get("project")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all") && *s != "*")
}

fn parse_days(req: &HttpRequest, default_days: usize) -> usize {
    req.query
        .get("days")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(default_days)
        .clamp(1, 365)
}

fn handle_overview(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    let store = match open_store(ctx) {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let project_filter = parse_project_filter(req);
    let days = parse_days(req, ctx.default_days.max(1));
    match store.analytics_snapshot(project_filter, days) {
        Ok(snapshot) => HttpResponse::json(&json!({
            "default_project_id": ctx.default_project_id,
            "analytics": snapshot,
        })),
        Err(err) => HttpResponse::error(500, &err),
    }
}

fn handle_pages(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    let store = match open_store(ctx) {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let project_filter = parse_project_filter(req);
    let days = parse_days(req, DEFAULT_ANALYTICS_DAYS);
    let snapshot = match store.analytics_snapshot(project_filter, days) {
        Ok(s) => s,
        Err(err) => return HttpResponse::error(500, &err),
    };

    let scope_filter = req
        .query
        .get("scope")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "all");
    let kind_filter = req.query.get("kind").and_then(|s| Kind::parse(s).ok());
    let tag_filter = req
        .query
        .get("tag")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let health_filter = req
        .query
        .get("health")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "all");
    let text_filter = req
        .query
        .get("q")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let pages: Vec<_> = snapshot
        .pages
        .into_iter()
        .filter(|p| match scope_filter.as_deref() {
            Some("project") => p.scope == Scope::Project,
            Some("global") => p.scope == Scope::Global,
            _ => true,
        })
        .filter(|p| kind_filter.is_none_or(|k| p.kind == k))
        .filter(|p| {
            tag_filter
                .as_deref()
                .is_none_or(|t| p.tags.iter().any(|pt| pt == t))
        })
        .filter(|p| match health_filter.as_deref() {
            Some("read") => p.read_count > 0 && !p.is_expired,
            Some("unread") => p.read_count == 0 && !p.is_expired,
            Some("expired") => p.is_expired,
            Some("orphan") => p.is_orphan,
            Some("broken") => !p.broken_links.is_empty(),
            _ => true,
        })
        .filter(|p| {
            text_filter.as_deref().is_none_or(|q| {
                p.title.to_ascii_lowercase().contains(q)
                    || p.page_ref.to_ascii_lowercase().contains(q)
                    || p.summary.to_ascii_lowercase().contains(q)
                    || p.tags.iter().any(|t| t.contains(q))
            })
        })
        .collect();

    HttpResponse::json(&json!({
        "count": pages.len(),
        "pages": pages,
    }))
}

fn handle_page(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    let Some(page_ref) = req
        .query
        .get("ref")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return HttpResponse::error(400, "missing required query parameter 'ref'");
    };
    let project_id = parse_project_filter(req).unwrap_or(&ctx.default_project_id);
    let store = match open_store(ctx) {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match store.inspect_page(project_id, page_ref) {
        Ok(detail) => HttpResponse::json(&detail),
        Err(err) if err.contains("not found") => HttpResponse::error(404, &err),
        Err(err) => HttpResponse::error(400, &err),
    }
}

fn handle_search(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    let query = req
        .query
        .get("q")
        .map(String::as_str)
        .map(str::trim)
        .unwrap_or("");
    let scope = match req.query.get("scope").map(String::as_str) {
        Some(raw) if !raw.trim().is_empty() => match SearchScope::parse(raw) {
            Ok(s) => s,
            Err(err) => return HttpResponse::error(400, &err),
        },
        _ => SearchScope::All,
    };
    let limit = req
        .query
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(20)
        .clamp(1, 50);

    let store = match open_store(ctx) {
        Ok(s) => s,
        Err(resp) => return resp,
    };

    if query.is_empty() {
        return HttpResponse::json(&json!({
            "query": "",
            "scope": scope.as_str(),
            "count": 0,
            "hits": [],
        }));
    }

    // If a specific project is selected, run hybrid RRF search directly in that project's scope.
    if let Some(pid) = parse_project_filter(req) {
        return match store.search(pid, query, scope, limit) {
            Ok(hits) => HttpResponse::json(&json!({
                "project_id": pid,
                "query": query,
                "scope": scope.as_str(),
                "count": hits.len(),
                "hits": hits.into_iter().map(|h| json!({
                    "project_id": if h.scope == Scope::Project { Some(pid) } else { None },
                    "page_ref": h.page_ref,
                    "scope": h.scope,
                    "kind": h.kind,
                    "title": h.title,
                    "score": h.score,
                    "snippet": h.snippet,
                    "tags": h.tags,
                    "updated_at": h.updated_at,
                })).collect::<Vec<_>>(),
            })),
            Err(err) => HttpResponse::error(500, &err),
        };
    }

    // All-projects search: aggregate hybrid RRF hits across every project + global without duplicates.
    let mut projects = store.list_projects().unwrap_or_default();
    if projects.is_empty() {
        projects.push(ctx.default_project_id.clone());
    }
    let mut merged: Vec<(f64, serde_json::Value)> = Vec::new();
    let mut seen_global = BTreeSet::new();

    for pid in projects {
        if let Ok(hits) = store.search(&pid, query, scope, limit) {
            for h in hits {
                if h.scope == Scope::Global && !seen_global.insert(h.page_ref.clone()) {
                    continue;
                }
                let score = h.score;
                let owner = if h.scope == Scope::Project {
                    Some(pid.clone())
                } else {
                    None
                };
                merged.push((
                    score,
                    json!({
                        "project_id": owner,
                        "page_ref": h.page_ref,
                        "scope": h.scope,
                        "kind": h.kind,
                        "title": h.title,
                        "score": h.score,
                        "snippet": h.snippet,
                        "tags": h.tags,
                        "updated_at": h.updated_at,
                    }),
                ));
            }
        }
    }
    merged.sort_by(|a, b| b.0.total_cmp(&a.0));
    merged.truncate(limit);
    let hits: Vec<_> = merged.into_iter().map(|(_, v)| v).collect();

    HttpResponse::json(&json!({
        "project_id": serde_json::Value::Null,
        "query": query,
        "scope": scope.as_str(),
        "count": hits.len(),
        "hits": hits,
    }))
}

fn handle_brief(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    let project_id = parse_project_filter(req).unwrap_or(&ctx.default_project_id);
    let max_chars = req
        .query
        .get("max_chars")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(DEFAULT_BRIEF_MAX_CHARS);
    let store = match open_store(ctx) {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match store.inspect_brief(project_id, max_chars) {
        Ok(inspection) => HttpResponse::json(&inspection),
        Err(err) => HttpResponse::error(500, &err),
    }
}

fn handle_graph(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    let store = match open_store(ctx) {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let project_filter = parse_project_filter(req);
    match store.graph(project_filter) {
        Ok(graph) => HttpResponse::json(&graph),
        Err(err) => HttpResponse::error(500, &err),
    }
}

fn handle_handoffs(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    let store = match open_store(ctx) {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let project_filter = parse_project_filter(req);
    let known: BTreeSet<String> = store
        .list_projects()
        .unwrap_or_default()
        .into_iter()
        .collect();
    match build_handoffs_analytics(&store, project_filter, &known) {
        Ok(handoffs) => HttpResponse::json(&handoffs),
        Err(err) => HttpResponse::error(500, &err),
    }
}

fn handle_adoption(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    let days = parse_days(req, ctx.default_days.max(1));
    let cap = req
        .query
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(80)
        .clamp(1, 300);
    let project_filter = parse_project_filter(req);

    let report = scan_memory_adoption_all(
        ctx.claude_root.as_deref(),
        ctx.agy_root.as_deref(),
        ctx.opencode_root.as_deref(),
        ctx.codex_root.as_deref(),
        days,
        cap,
    );

    // Resolve each session's workspace path into its stable `project_id` so the
    // UI can filter session adoption by project consistently with the vault.
    let mut enriched = Vec::with_capacity(report.sessions.len());
    for mut session in report.sessions {
        if let Some(ws) = session.workspace.as_deref() {
            session.project_id = Some(resolve_session_project_id(Path::new(ws)));
        }
        if let Some(target_pid) = project_filter {
            if session.project_id.as_deref() != Some(target_pid) {
                continue;
            }
        }
        enriched.push(session);
    }

    let summarized = summarize_sessions(enriched, days);
    HttpResponse::json(&summarized)
}

/// Resolves a session workspace path to its canonical memory `project_id`.
///
/// When Antigravity CLI is launched with `--add-dir <data>/agy-bundle/<project_id>`,
/// `history.jsonl` can record that bundle directory as the session workspace; recognize
/// it directly so project filtering still matches the real repository's `project_id`.
fn resolve_session_project_id(workspace: &Path) -> String {
    if workspace
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        == Some("agy-bundle")
    {
        if let Some(pid) = workspace.file_name().and_then(|n| n.to_str()) {
            if !pid.is_empty()
                && pid != "."
                && pid != ".."
                && pid
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            {
                return pid.to_owned();
            }
        }
    }
    resolve_project_id(workspace)
}
