//! Minimal JSON-RPC 2.0 MCP stdio server exposing the 8 curated memory and
//! session-continuity tools.
//!
//! Reads newline-delimited JSON-RPC requests from `reader` and writes
//! single-line JSON-RPC responses to `writer`, flushing immediately after each
//! response. Zero network dependencies.

use crate::MemoryStore;
use crate::brief::DEFAULT_BRIEF_MAX_CHARS;
use crate::model::{
    CreateHandoffInput, FeedbackVerdict, Kind, Scope, SearchScope, WritePageInput, render_markdown,
};
use crate::project::resolve_project_id;
use crate::sessions::{
    DEFAULT_SESSION_READ_MAX_CHARS, DEFAULT_SESSION_READ_TURNS, DEFAULT_SESSIONS_LIMIT,
    SessionReadOptions, SessionScope, TranscriptRoots,
};
use crate::telemetry::{UsageEventInput, UsageSource, normalize_agent_label};
use serde_json::{Value, json};
use std::env;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "agent-manager-memory";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

static MCP_SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

/// Configuration for the stdio MCP server.
#[derive(Debug, Clone)]
pub struct McpServerConfig {
    pub project_dir: PathBuf,
    pub project_explicit: bool,
    pub vault_dir: PathBuf,
    pub require_env: Option<String>,
    pub agent: Option<String>,
}

struct SessionContext {
    project_id: String,
    project_dir: PathBuf,
    project_explicit: bool,
    session_key: String,
    agent: String,
    agent_explicit: bool,
}

impl SessionContext {
    fn new(cfg: &McpServerConfig) -> Self {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let seq = MCP_SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let agent_explicit = cfg
            .agent
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        Self {
            project_id: resolve_project_id(&cfg.project_dir),
            project_dir: cfg.project_dir.clone(),
            project_explicit: cfg.project_explicit,
            session_key: format!("mcp-{now_ms}-{pid}-{seq}"),
            agent: normalize_agent_label(cfg.agent.as_deref()),
            agent_explicit,
        }
    }

    fn observe_initialize(&mut self, params: &Value) {
        if !self.agent_explicit {
            if let Some(name) = params
                .get("clientInfo")
                .and_then(|c| c.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.agent = normalize_agent_label(Some(name));
            }
        }
        if !self.project_explicit {
            if let Some(dir) = extract_initialize_project_dir(params) {
                self.project_id = resolve_project_id(&dir);
                self.project_dir = dir;
            }
        }
    }

    fn resolve_call_project(&mut self, args: &Value) -> (String, PathBuf) {
        if let Some(raw_dir) = args
            .get("project_dir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let dir = PathBuf::from(raw_dir);
            let resolved = resolve_project_id(&dir);
            if !self.project_explicit {
                self.project_id = resolved.clone();
                self.project_dir = dir.clone();
            }
            return (resolved, dir);
        }
        (self.project_id.clone(), self.project_dir.clone())
    }
}

fn extract_initialize_project_dir(params: &Value) -> Option<PathBuf> {
    if let Some(path) = params
        .get("rootPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(PathBuf::from(path));
    }
    if let Some(uri) = params.get("rootUri").and_then(Value::as_str) {
        if let Some(path) = parse_file_uri(uri) {
            return Some(path);
        }
    }
    if let Some(folders) = params.get("workspaceFolders").and_then(Value::as_array) {
        for folder in folders {
            if let Some(uri) = folder.get("uri").and_then(Value::as_str) {
                if let Some(path) = parse_file_uri(uri) {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn parse_file_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.trim().strip_prefix("file://")?;
    let path_str = rest.strip_prefix("localhost").unwrap_or(rest);
    if path_str.is_empty() {
        return None;
    }
    let decoded = percent_decode(path_str);
    if decoded.is_empty() {
        None
    } else {
        Some(PathBuf::from(decoded))
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Runs the newline-delimited JSON-RPC 2.0 MCP server loop over `reader` and `writer`.
pub fn run_stdio(
    cfg: McpServerConfig,
    mut reader: impl BufRead,
    mut writer: impl Write,
) -> io::Result<()> {
    let mut ctx = SessionContext::new(&cfg);
    let mut store: Option<MemoryStore> = None;
    let mut line = String::new();

    loop {
        line.clear();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                write_json_line(
                    &mut writer,
                    &rpc_error(Value::Null, -32700, &format!("parse error: {err}")),
                )?;
                continue;
            }
        };

        let Some(method) = req.get("method").and_then(Value::as_str) else {
            if let Some(id) = req.get("id").cloned() {
                write_json_line(
                    &mut writer,
                    &rpc_error(id, -32600, "invalid request: missing string 'method'"),
                )?;
            }
            continue;
        };

        // Notifications carry no `id` or start with `notifications/` and must not produce a reply.
        let id = req.get("id").cloned();
        if id.is_none() || method.starts_with("notifications/") {
            continue;
        }
        let id = id.unwrap_or(Value::Null);
        let params = req.get("params").cloned().unwrap_or(Value::Null);

        let response = handle_request(method, &params, id, &cfg, &mut ctx, &mut store);
        write_json_line(&mut writer, &response)?;
    }

    Ok(())
}

fn is_enabled(cfg: &McpServerConfig) -> Result<(), String> {
    let Some(var) = cfg.require_env.as_deref() else {
        return Ok(());
    };
    match env::var(var) {
        Ok(val) if !val.trim().is_empty() => Ok(()),
        _ => Err(format!(
            "memory is disabled for this session (required environment variable '{var}' is not set)"
        )),
    }
}

fn handle_request(
    method: &str,
    params: &Value,
    id: Value,
    cfg: &McpServerConfig,
    ctx: &mut SessionContext,
    store: &mut Option<MemoryStore>,
) -> Value {
    match method {
        "server/discover" | "initialize" => {
            ctx.observe_initialize(params);
            rpc_result(
                id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": SERVER_NAME,
                        "version": SERVER_VERSION
                    }
                }),
            )
        }
        "ping" => rpc_result(id, json!({})),
        "resources/list" => rpc_result(id, json!({ "resources": [] })),
        "prompts/list" => rpc_result(id, json!({ "prompts": [] })),
        "tools/list" => {
            if is_enabled(cfg).is_err() {
                rpc_result(id, json!({ "tools": [] }))
            } else {
                rpc_result(id, json!({ "tools": tool_definitions() }))
            }
        }
        "tools/call" => handle_tools_call(params, id, cfg, ctx, store),
        other => rpc_error(id, -32601, &format!("method not found: '{other}'")),
    }
}

fn handle_tools_call(
    params: &Value,
    id: Value,
    cfg: &McpServerConfig,
    ctx: &mut SessionContext,
    store: &mut Option<MemoryStore>,
) -> Value {
    if let Err(msg) = is_enabled(cfg) {
        return rpc_error(id, -32000, &msg);
    }
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return rpc_error(id, -32602, "missing required string parameter 'name'");
    };
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    if store.is_none() {
        match MemoryStore::open(&cfg.vault_dir) {
            Ok(opened) => *store = Some(opened),
            Err(err) => {
                return rpc_error(id, -32000, &format!("failed to open memory store: {err}"));
            }
        }
    }
    let Some(opened_store) = store.as_ref() else {
        return rpc_error(id, -32000, "memory store unavailable");
    };

    let (effective_project_id, effective_project_dir) = ctx.resolve_call_project(&args);
    let started = Instant::now();
    match dispatch_tool(
        opened_store,
        &effective_project_id,
        &effective_project_dir,
        &ctx.agent,
        name,
        &args,
    ) {
        Ok(outcome) => {
            let duration_ms = started.elapsed().as_millis() as u64;
            let text = outcome.text.clone();
            record_tool_success_usage(
                opened_store,
                ctx,
                effective_project_id,
                name,
                outcome,
                duration_ms,
            );
            rpc_result(id, tool_ok(&text))
        }
        Err(ToolError::UnknownTool(tool_name)) => {
            rpc_error(id, -32601, &format!("unknown tool '{tool_name}'"))
        }
        Err(ToolError::Execution(err)) => {
            let duration_ms = started.elapsed().as_millis() as u64;
            record_tool_error_usage(
                opened_store,
                ctx,
                effective_project_id,
                name,
                &args,
                duration_ms,
            );
            rpc_result(id, tool_err(&err))
        }
    }
}

fn record_tool_success_usage(
    store: &MemoryStore,
    ctx: &SessionContext,
    project_id: String,
    tool: &str,
    outcome: DispatchOutcome,
    duration_ms: u64,
) {
    let _ = store.record_usage(&UsageEventInput {
        ts: None,
        source: UsageSource::Mcp,
        agent: ctx.agent.clone(),
        session_key: Some(ctx.session_key.clone()),
        project_id,
        tool: tool.to_owned(),
        action: outcome.action,
        scope: outcome.scope,
        page_ref: outcome.page_ref,
        query: outcome.query,
        hit_count: outcome.hit_count,
        top_refs: outcome.top_refs,
        chars_returned: outcome.chars_returned,
        budget_chars: outcome.budget_chars,
        truncated: outcome.truncated,
        duration_ms: Some(duration_ms),
        ok: true,
    });
}

fn record_tool_error_usage(
    store: &MemoryStore,
    ctx: &SessionContext,
    project_id: String,
    tool: &str,
    args: &Value,
    duration_ms: u64,
) {
    let _ = store.record_usage(&UsageEventInput {
        ts: None,
        source: UsageSource::Mcp,
        agent: ctx.agent.clone(),
        session_key: Some(ctx.session_key.clone()),
        project_id,
        tool: tool.to_owned(),
        action: args
            .get("action")
            .and_then(Value::as_str)
            .map(str::to_owned),
        scope: args.get("scope").and_then(Value::as_str).map(str::to_owned),
        page_ref: args.get("ref").and_then(Value::as_str).map(str::to_owned),
        query: args.get("query").and_then(Value::as_str).map(str::to_owned),
        hit_count: None,
        top_refs: Vec::new(),
        chars_returned: None,
        budget_chars: None,
        truncated: None,
        duration_ms: Some(duration_ms),
        ok: false,
    });
}

enum ToolError {
    UnknownTool(String),
    Execution(String),
}

struct DispatchOutcome {
    text: String,
    action: Option<String>,
    scope: Option<String>,
    page_ref: Option<String>,
    query: Option<String>,
    hit_count: Option<usize>,
    top_refs: Vec<String>,
    chars_returned: Option<usize>,
    budget_chars: Option<usize>,
    truncated: Option<bool>,
}

impl DispatchOutcome {
    fn simple(text: String) -> Self {
        Self {
            text,
            action: None,
            scope: None,
            page_ref: None,
            query: None,
            hit_count: None,
            top_refs: Vec::new(),
            chars_returned: None,
            budget_chars: None,
            truncated: None,
        }
    }
}

fn dispatch_tool(
    store: &MemoryStore,
    project_id: &str,
    project_dir: &Path,
    agent: &str,
    name: &str,
    args: &Value,
) -> Result<DispatchOutcome, ToolError> {
    match name {
        "memory_brief" => tool_memory_brief(store, project_id, args),
        "memory_search" => tool_memory_search(store, project_id, project_dir, args),
        "memory_read" => tool_memory_read(store, project_id, args),
        "memory_write" => tool_memory_write(store, project_id, args),
        "memory_handoff" => tool_memory_handoff(store, project_id, args),
        "memory_feedback" => tool_memory_feedback(store, project_id, agent, args),
        "memory_sessions" => tool_memory_sessions(store, project_id, project_dir, args),
        "memory_session_read" => tool_memory_session_read(store, project_dir, args),
        other => Err(ToolError::UnknownTool(other.to_owned())),
    }
}

fn tool_memory_brief(
    store: &MemoryStore,
    project_id: &str,
    args: &Value,
) -> Result<DispatchOutcome, ToolError> {
    let max_chars = args
        .get("max_chars")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_BRIEF_MAX_CHARS);
    let brief = store
        .brief(project_id, max_chars)
        .map_err(ToolError::Execution)?;
    let chars = brief.stats.chars;
    let budget = brief.stats.max_chars;
    let truncated = chars >= budget.saturating_sub(8);
    let mut out = DispatchOutcome::simple(brief.rendered);
    out.chars_returned = Some(chars);
    out.budget_chars = Some(budget);
    out.truncated = Some(truncated);
    Ok(out)
}

fn tool_memory_search(
    store: &MemoryStore,
    project_id: &str,
    project_dir: &Path,
    args: &Value,
) -> Result<DispatchOutcome, ToolError> {
    let query = req_str(args, "query").map_err(ToolError::Execution)?;
    let scope = match args.get("scope").and_then(Value::as_str) {
        Some(s) => SearchScope::parse(s).map_err(ToolError::Execution)?,
        None => SearchScope::All,
    };
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 50))
        .unwrap_or(10);
    let include_sessions = args
        .get("include_sessions")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let session_scope = match args.get("session_scope").and_then(Value::as_str) {
        Some(s) => SessionScope::parse(s).map_err(ToolError::Execution)?,
        None => SessionScope::Project,
    };
    let hits = store
        .search(project_id, query, scope, limit)
        .map_err(ToolError::Execution)?;
    let hit_count = hits.len();
    let top_refs: Vec<String> = hits.iter().take(10).map(|h| h.page_ref.clone()).collect();

    let (payload, total_hits) = if include_sessions {
        let session_hits = if scope == SearchScope::Global && args.get("session_scope").is_none() {
            Vec::new()
        } else {
            store
                .search_sessions(project_dir, session_scope, query, limit)
                .map_err(ToolError::Execution)?
        };
        let session_count = session_hits.len();
        (
            json!({
                "project_id": project_id,
                "query": query,
                "scope": scope.as_str(),
                "count": hit_count,
                "hits": hits,
                "session_scope": session_scope.as_str(),
                "session_count": session_count,
                "session_hits": session_hits
            }),
            hit_count + session_count,
        )
    } else {
        (
            json!({
                "project_id": project_id,
                "query": query,
                "scope": scope.as_str(),
                "count": hit_count,
                "hits": hits
            }),
            hit_count,
        )
    };

    let text =
        serde_json::to_string_pretty(&payload).map_err(|e| ToolError::Execution(e.to_string()))?;
    let chars = text.chars().count();
    let mut out = DispatchOutcome::simple(text);
    out.scope = Some(scope.as_str().to_owned());
    out.query = Some(query.to_owned());
    out.hit_count = Some(total_hits);
    out.top_refs = top_refs;
    out.chars_returned = Some(chars);
    Ok(out)
}

fn tool_memory_read(
    store: &MemoryStore,
    project_id: &str,
    args: &Value,
) -> Result<DispatchOutcome, ToolError> {
    let page_ref = req_str(args, "ref").map_err(ToolError::Execution)?;
    let page = store
        .read_page(project_id, page_ref)
        .map_err(ToolError::Execution)?;
    let text = format!(
        "<!-- ref: {} -->\n{}",
        page.meta.page_ref,
        render_markdown(&page)
    );
    let chars = text.chars().count();
    let mut out = DispatchOutcome::simple(text);
    out.scope = Some(page.meta.scope.as_str().to_owned());
    out.page_ref = Some(page.meta.page_ref);
    out.chars_returned = Some(chars);
    Ok(out)
}

fn tool_memory_write(
    store: &MemoryStore,
    project_id: &str,
    args: &Value,
) -> Result<DispatchOutcome, ToolError> {
    let scope = match args.get("scope").and_then(Value::as_str) {
        Some(s) => Scope::parse(s).map_err(ToolError::Execution)?,
        None => Scope::Project,
    };
    let kind_str = req_str(args, "kind").map_err(ToolError::Execution)?;
    let kind = Kind::parse(kind_str).map_err(ToolError::Execution)?;
    let slug = req_str(args, "slug")
        .map_err(ToolError::Execution)?
        .to_owned();
    let title = req_str(args, "title")
        .map_err(ToolError::Execution)?
        .to_owned();
    let summary = req_str(args, "summary")
        .map_err(ToolError::Execution)?
        .to_owned();
    let body = req_str(args, "body")
        .map_err(ToolError::Execution)?
        .to_owned();
    let tags = opt_string_array(args, "tags");
    let links = opt_string_array(args, "links");
    let expires_at = args
        .get("expires_at")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let pinned = args.get("pinned").and_then(Value::as_bool).unwrap_or(false);

    let existed = store.vault().page_exists(project_id, scope, kind, &slug);
    let page = store
        .write_page(
            project_id,
            WritePageInput {
                scope,
                kind,
                slug,
                title,
                summary,
                body,
                tags,
                links,
                expires_at,
                pinned,
            },
        )
        .map_err(ToolError::Execution)?;

    let text = serde_json::to_string_pretty(&json!({
        "page_ref": page.meta.page_ref,
        "scope": page.meta.scope.as_str(),
        "kind": page.meta.kind.as_str(),
        "rel_path": page.meta.rel_path,
        "updated_at": page.meta.updated_at,
        "pinned": page.meta.pinned
    }))
    .map_err(|e| ToolError::Execution(e.to_string()))?;
    let mut out = DispatchOutcome::simple(text);
    out.action = Some(if existed { "update" } else { "create" }.to_owned());
    out.scope = Some(page.meta.scope.as_str().to_owned());
    out.page_ref = Some(page.meta.page_ref);
    Ok(out)
}

fn tool_memory_handoff(
    store: &MemoryStore,
    project_id: &str,
    args: &Value,
) -> Result<DispatchOutcome, ToolError> {
    let action = req_str(args, "action")
        .map_err(ToolError::Execution)?
        .trim()
        .to_ascii_lowercase();
    match action.as_str() {
        "create" => {
            let input = CreateHandoffInput {
                title: req_str(args, "title")
                    .map_err(ToolError::Execution)?
                    .to_owned(),
                summary: req_str(args, "summary")
                    .map_err(ToolError::Execution)?
                    .to_owned(),
                next_steps: opt_string_array(args, "next_steps"),
                files: opt_string_array(args, "files"),
                from_agent: args
                    .get("from_agent")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            };
            let handoff = store
                .create_handoff(project_id, input)
                .map_err(ToolError::Execution)?;
            format_handoff_outcome(&handoff, "create")
        }
        "accept" => {
            let id = args.get("id").and_then(Value::as_str);
            let handoff = store
                .accept_handoff(project_id, id)
                .map_err(ToolError::Execution)?;
            format_handoff_outcome(&handoff, "accept")
        }
        "cancel" => {
            let id = args.get("id").and_then(Value::as_str);
            let handoff = store
                .cancel_handoff(project_id, id)
                .map_err(ToolError::Execution)?;
            format_handoff_outcome(&handoff, "cancel")
        }
        "list" => {
            let handoffs = store
                .list_handoffs(project_id, false)
                .map_err(ToolError::Execution)?;
            let count = handoffs.len();
            let text = serde_json::to_string_pretty(&json!({
                "project_id": project_id,
                "count": count,
                "handoffs": handoffs
            }))
            .map_err(|e| ToolError::Execution(e.to_string()))?;
            let mut out = DispatchOutcome::simple(text);
            out.action = Some("list".to_owned());
            out.hit_count = Some(count);
            Ok(out)
        }
        other => Err(ToolError::Execution(format!(
            "invalid handoff action '{other}'; expected 'create', 'accept', 'list', or 'cancel'"
        ))),
    }
}

fn tool_memory_feedback(
    store: &MemoryStore,
    project_id: &str,
    agent: &str,
    args: &Value,
) -> Result<DispatchOutcome, ToolError> {
    let page_ref = req_str(args, "ref").map_err(ToolError::Execution)?;
    let verdict_raw = req_str(args, "verdict").map_err(ToolError::Execution)?;
    let verdict = FeedbackVerdict::parse(verdict_raw).map_err(ToolError::Execution)?;
    let note = args.get("note").and_then(Value::as_str);

    let feedback = store
        .record_feedback(project_id, page_ref, verdict, note, agent)
        .map_err(ToolError::Execution)?;
    let text =
        serde_json::to_string_pretty(&feedback).map_err(|e| ToolError::Execution(e.to_string()))?;
    let mut out = DispatchOutcome::simple(text);
    out.action = Some(verdict.as_str().to_owned());
    out.page_ref = Some(feedback.page_ref);
    Ok(out)
}

fn tool_memory_sessions(
    store: &MemoryStore,
    project_id: &str,
    project_dir: &Path,
    args: &Value,
) -> Result<DispatchOutcome, ToolError> {
    let scope = match args.get("scope").and_then(Value::as_str) {
        Some(s) => SessionScope::parse(s).map_err(ToolError::Execution)?,
        None => SessionScope::Project,
    };
    let agent = args.get("agent").and_then(Value::as_str);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_SESSIONS_LIMIT);

    let sessions = store
        .list_sessions(project_dir, scope, agent, limit)
        .map_err(ToolError::Execution)?;
    let count = sessions.len();
    let text = serde_json::to_string_pretty(&json!({
        "project_id": project_id,
        "scope": scope.as_str(),
        "agent": agent,
        "count": count,
        "sessions": sessions
    }))
    .map_err(|e| ToolError::Execution(e.to_string()))?;
    let chars = text.chars().count();
    let mut out = DispatchOutcome::simple(text);
    out.scope = Some(scope.as_str().to_owned());
    out.hit_count = Some(count);
    out.chars_returned = Some(chars);
    Ok(out)
}

fn tool_memory_session_read(
    store: &MemoryStore,
    project_dir: &Path,
    args: &Value,
) -> Result<DispatchOutcome, ToolError> {
    let session_id = args
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let latest = args
        .get("latest")
        .and_then(Value::as_bool)
        .unwrap_or(session_id.is_none());
    let scope = match args.get("scope").and_then(Value::as_str) {
        Some(s) => SessionScope::parse(s).map_err(ToolError::Execution)?,
        None => SessionScope::Project,
    };
    let turns = args
        .get("turns")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_SESSION_READ_TURNS);
    let max_chars = args
        .get("max_chars")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_SESSION_READ_MAX_CHARS);

    let exclude_session_id = current_env_session_id();
    let opts = SessionReadOptions {
        session_id,
        latest,
        scope,
        turns,
        max_chars,
        exclude_session_id,
        roots: TranscriptRoots::from_env(),
    };
    let result = store
        .read_session(project_dir, &opts)
        .map_err(ToolError::Execution)?;

    let mut out = DispatchOutcome::simple(result.rendered);
    out.scope = Some(scope.as_str().to_owned());
    out.page_ref = Some(result.session_id);
    out.chars_returned = Some(result.chars);
    out.budget_chars = Some(result.max_chars);
    out.truncated = Some(result.truncated);
    Ok(out)
}

fn current_env_session_id() -> Option<String> {
    for var in [
        "CLAUDE_SESSION_ID",
        "ANTIGRAVITY_CONVERSATION_ID",
        "OPENCODE_SESSION_ID",
    ] {
        if let Ok(val) = env::var(var) {
            let t = val.trim();
            if !t.is_empty() {
                return Some(t.to_owned());
            }
        }
    }
    None
}

fn format_handoff_outcome(
    handoff: &crate::model::Handoff,
    action: &str,
) -> Result<DispatchOutcome, ToolError> {
    let text =
        serde_json::to_string_pretty(handoff).map_err(|e| ToolError::Execution(e.to_string()))?;
    let mut out = DispatchOutcome::simple(text);
    out.action = Some(action.to_owned());
    out.page_ref = Some(handoff.id.clone());
    Ok(out)
}

fn req_str<'a>(args: &'a Value, field: &str) -> Result<&'a str, String> {
    args.get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing required string argument '{field}'"))
}

fn opt_string_array(args: &Value, field: &str) -> Vec<String> {
    args.get(field)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn tool_definitions() -> Value {
    json!([
        tool_def_brief(),
        tool_def_search(),
        tool_def_read(),
        tool_def_write(),
        tool_def_handoff(),
        tool_def_feedback(),
        tool_def_sessions(),
        tool_def_session_read()
    ])
}

fn tool_def_brief() -> Value {
    json!({
        "name": "memory_brief",
        "description": "Load the compiled session briefing for the active project: pending handoffs, project rules, global rules, and the project page index.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "max_chars": {
                    "type": "integer",
                    "description": "Optional character budget (clamped to 1500..=20000, default 6000)."
                },
                "project_dir": {
                    "type": "string",
                    "description": "Optional absolute path of the active repository/workspace directory (overrides process cwd)."
                }
            },
            "additionalProperties": false
        }
    })
}

fn tool_def_search() -> Value {
    json!({
        "name": "memory_search",
        "description": "Search curated memory pages using hybrid FTS5 BM25, tag/entity matching, and 1-hop link expansion. Optionally set include_sessions=true to also search multi-turn session checkpoints via FTS5.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query keywords, tags, or relative path fragments."
                },
                "scope": {
                    "type": "string",
                    "enum": ["all", "project", "global"],
                    "description": "Curated page search scope (default: 'all' = active project + global)."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of hits to return (default: 10, max: 50)."
                },
                "include_sessions": {
                    "type": "boolean",
                    "description": "When true, also search session checkpoints/turns via FTS5 and return matching session_hits (default: false)."
                },
                "session_scope": {
                    "type": "string",
                    "enum": ["project", "workspace", "all"],
                    "description": "Optional scope for session search when include_sessions=true (default: 'project'; 'workspace' includes sub-repos under project_dir)."
                },
                "project_dir": {
                    "type": "string",
                    "description": "Optional absolute path of the active repository/workspace directory (overrides process cwd)."
                }
            },
            "required": ["query"],
            "additionalProperties": false
        }
    })
}

fn tool_def_read() -> Value {
    json!({
        "name": "memory_read",
        "description": "Read the full Markdown content of a memory page by canonical reference (e.g. 'project:decisions/mcp-stdio.md' or 'global:patterns/sqlite-wal.md').",
        "inputSchema": {
            "type": "object",
            "properties": {
                "ref": {
                    "type": "string",
                    "description": "Canonical or relative page reference."
                },
                "project_dir": {
                    "type": "string",
                    "description": "Optional absolute path of the active repository/workspace directory (overrides process cwd)."
                }
            },
            "required": ["ref"],
            "additionalProperties": false
        }
    })
}

fn tool_def_write() -> Value {
    json!({
        "name": "memory_write",
        "description": "Create or update a curated memory page. Defaults to project scope; search first to update existing pages instead of duplicating.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "scope": {
                    "type": "string",
                    "enum": ["project", "global"],
                    "description": "Target scope (default: 'project')."
                },
                "kind": {
                    "type": "string",
                    "enum": ["rule", "decision", "gotcha", "note", "pattern", "tool"],
                    "description": "Page kind. Project supports: rule, decision, gotcha, note. Global supports: rule, pattern, tool."
                },
                "slug": {
                    "type": "string",
                    "description": "URL-safe lowercase filename slug without extension (e.g. 'mcp-stdio')."
                },
                "title": {
                    "type": "string",
                    "description": "Concise human-readable page title."
                },
                "summary": {
                    "type": "string",
                    "description": "One-sentence L0 summary (<= 256 chars)."
                },
                "body": {
                    "type": "string",
                    "description": "Curated Markdown body content."
                },
                "tags": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional lowercase keyword tags."
                },
                "links": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional related page references."
                },
                "expires_at": {
                    "type": "string",
                    "description": "Optional ISO expiration date (YYYY-MM-DD)."
                },
                "pinned": {
                    "type": "boolean",
                    "description": "Optional flag exempting this page from temporal decay and expiration pruning (default: false)."
                },
                "project_dir": {
                    "type": "string",
                    "description": "Optional absolute path of the active repository/workspace directory (overrides process cwd)."
                }
            },
            "required": ["kind", "slug", "title", "summary", "body"],
            "additionalProperties": false
        }
    })
}

fn tool_def_handoff() -> Value {
    json!({
        "name": "memory_handoff",
        "description": "Create, accept, list, or cancel an inter-agent handoff for the active project.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["create", "accept", "list", "cancel"],
                    "description": "Handoff lifecycle action."
                },
                "id": {
                    "type": "string",
                    "description": "Optional handoff ID for 'accept' or 'cancel' (defaults to latest pending)."
                },
                "title": {
                    "type": "string",
                    "description": "Short handoff title (required for 'create')."
                },
                "summary": {
                    "type": "string",
                    "description": "Current status and context summary (required for 'create')."
                },
                "next_steps": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Ordered next steps for the receiving agent."
                },
                "files": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Relevant file paths."
                },
                "from_agent": {
                    "type": "string",
                    "description": "Optional identifier of the agent creating the handoff."
                },
                "project_dir": {
                    "type": "string",
                    "description": "Optional absolute path of the active repository/workspace directory (overrides process cwd)."
                }
            },
            "required": ["action"],
            "additionalProperties": false
        }
    })
}

fn tool_def_feedback() -> Value {
    json!({
        "name": "memory_feedback",
        "description": "Record quality feedback ('helpful', 'stale', or 'wrong') on a curated memory page to tune search salience and surface stale pages during pruning.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "ref": {
                    "type": "string",
                    "description": "Canonical or relative page reference."
                },
                "verdict": {
                    "type": "string",
                    "enum": ["helpful", "stale", "wrong"],
                    "description": "Quality verdict for the page."
                },
                "note": {
                    "type": "string",
                    "description": "Optional brief explanation (e.g. why the page is stale or wrong)."
                },
                "project_dir": {
                    "type": "string",
                    "description": "Optional absolute path of the active repository/workspace directory (overrides process cwd)."
                }
            },
            "required": ["ref", "verdict"],
            "additionalProperties": false
        }
    })
}

fn tool_def_sessions() -> Value {
    json!({
        "name": "memory_sessions",
        "description": "List recent agent session checkpoints (Claude Code, Antigravity, OpenCode, Codex) with metadata, turn counts, first/last goals, and touched files. Use scope='workspace' in multi-repo workspaces to include sub-repositories under project_dir.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "project_dir": {
                    "type": "string",
                    "description": "Optional absolute path of the active repository/workspace directory (overrides process cwd)."
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "workspace", "all"],
                    "description": "Session filter scope: 'project' (default, active repo), 'workspace' (project_dir + subdirectories/sub-repos), or 'all' (all projects in the vault)."
                },
                "agent": {
                    "type": "string",
                    "enum": ["claude", "agy", "opencode", "codex"],
                    "description": "Optional filter by agent label."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of sessions to return (default: 10, max: 50)."
                }
            },
            "additionalProperties": false
        }
    })
}

fn tool_def_session_read() -> Value {
    json!({
        "name": "memory_session_read",
        "description": "Read detailed multi-turn context from a previous agent session (by session_id, or omit/set latest=true for the most recent prior session) for cross-agent continuity without reading raw transcript files from disk.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "session_id": {
                    "type": "string",
                    "description": "Target session ID (from memory_brief or memory_sessions). Omit or set latest=true to read the most recent prior session."
                },
                "latest": {
                    "type": "boolean",
                    "description": "When true (or when session_id is omitted), selects the most recent prior session in project_dir."
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "workspace", "all"],
                    "description": "Optional scope used when resolving latest=true (default: 'project'; use 'workspace' for multi-repo workspaces)."
                },
                "project_dir": {
                    "type": "string",
                    "description": "Optional absolute path of the active repository/workspace directory (overrides process cwd)."
                },
                "turns": {
                    "type": "integer",
                    "description": "Number of most recent chronological turns to include (default: 10, max: 50)."
                },
                "max_chars": {
                    "type": "integer",
                    "description": "Maximum character budget for the returned session transcript (default: 12000, clamped to 1000..=30000)."
                }
            },
            "additionalProperties": false
        }
    })
}

fn tool_ok(text: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

fn tool_err(text: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": true
    })
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn write_json_line(writer: &mut impl Write, value: &Value) -> io::Result<()> {
    let encoded =
        serde_json::to_string(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    writeln!(writer, "{encoded}")?;
    writer.flush()
}
