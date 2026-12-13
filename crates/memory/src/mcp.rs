//! Minimal JSON-RPC 2.0 MCP stdio server exposing the 5 curated memory tools.
//!
//! Reads newline-delimited JSON-RPC requests from `reader` and writes
//! single-line JSON-RPC responses to `writer`, flushing immediately after each
//! response. Zero network dependencies.

use crate::MemoryStore;
use crate::brief::DEFAULT_BRIEF_MAX_CHARS;
use crate::model::{CreateHandoffInput, Kind, Scope, SearchScope, WritePageInput, render_markdown};
use crate::project::resolve_project_id;
use serde_json::{Value, json};
use std::env;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "agent-manager-memory";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Configuration for the stdio MCP server.
#[derive(Debug, Clone)]
pub struct McpServerConfig {
    pub project_dir: PathBuf,
    pub vault_dir: PathBuf,
    pub require_env: Option<String>,
}

/// Runs the newline-delimited JSON-RPC 2.0 MCP server loop over `reader` and `writer`.
pub fn run_stdio(
    cfg: McpServerConfig,
    mut reader: impl BufRead,
    mut writer: impl Write,
) -> io::Result<()> {
    let project_id = resolve_project_id(&cfg.project_dir);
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

        let response = handle_request(method, &params, id, &cfg, &project_id, &mut store);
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
    project_id: &str,
    store: &mut Option<MemoryStore>,
) -> Value {
    match method {
        "server/discover" | "initialize" => rpc_result(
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
        ),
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
        "tools/call" => {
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
                        return rpc_error(
                            id,
                            -32000,
                            &format!("failed to open memory store: {err}"),
                        );
                    }
                }
            }
            let Some(opened_store) = store.as_ref() else {
                return rpc_error(id, -32000, "memory store unavailable");
            };

            match dispatch_tool(opened_store, project_id, name, &args) {
                Ok(text) => rpc_result(id, tool_ok(&text)),
                Err(ToolError::UnknownTool(tool_name)) => {
                    rpc_error(id, -32601, &format!("unknown tool '{tool_name}'"))
                }
                Err(ToolError::Execution(err)) => rpc_result(id, tool_err(&err)),
            }
        }
        other => rpc_error(id, -32601, &format!("method not found: '{other}'")),
    }
}

enum ToolError {
    UnknownTool(String),
    Execution(String),
}

fn dispatch_tool(
    store: &MemoryStore,
    project_id: &str,
    name: &str,
    args: &Value,
) -> Result<String, ToolError> {
    match name {
        "memory_brief" => {
            let max_chars = args
                .get("max_chars")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(DEFAULT_BRIEF_MAX_CHARS);
            let brief = store
                .brief(project_id, max_chars)
                .map_err(ToolError::Execution)?;
            Ok(brief.rendered)
        }
        "memory_search" => {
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
            let hits = store
                .search(project_id, query, scope, limit)
                .map_err(ToolError::Execution)?;
            serde_json::to_string_pretty(&json!({
                "project_id": project_id,
                "query": query,
                "scope": scope.as_str(),
                "count": hits.len(),
                "hits": hits
            }))
            .map_err(|e| ToolError::Execution(e.to_string()))
        }
        "memory_read" => {
            let page_ref = req_str(args, "ref").map_err(ToolError::Execution)?;
            let page = store
                .read_page(project_id, page_ref)
                .map_err(ToolError::Execution)?;
            Ok(format!(
                "<!-- ref: {} -->\n{}",
                page.meta.page_ref,
                render_markdown(&page)
            ))
        }
        "memory_write" => {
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
                    },
                )
                .map_err(ToolError::Execution)?;

            serde_json::to_string_pretty(&json!({
                "page_ref": page.meta.page_ref,
                "scope": page.meta.scope.as_str(),
                "kind": page.meta.kind.as_str(),
                "rel_path": page.meta.rel_path,
                "updated_at": page.meta.updated_at
            }))
            .map_err(|e| ToolError::Execution(e.to_string()))
        }
        "memory_handoff" => {
            let action = req_str(args, "action")
                .map_err(ToolError::Execution)?
                .trim()
                .to_ascii_lowercase();
            match action.as_str() {
                "create" => {
                    let title = req_str(args, "title")
                        .map_err(ToolError::Execution)?
                        .to_owned();
                    let summary = req_str(args, "summary")
                        .map_err(ToolError::Execution)?
                        .to_owned();
                    let next_steps = opt_string_array(args, "next_steps");
                    let files = opt_string_array(args, "files");
                    let from_agent = args
                        .get("from_agent")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let handoff = store
                        .create_handoff(
                            project_id,
                            CreateHandoffInput {
                                title,
                                summary,
                                next_steps,
                                files,
                                from_agent,
                            },
                        )
                        .map_err(ToolError::Execution)?;
                    serde_json::to_string_pretty(&handoff)
                        .map_err(|e| ToolError::Execution(e.to_string()))
                }
                "accept" => {
                    let id = args.get("id").and_then(Value::as_str);
                    let handoff = store
                        .accept_handoff(project_id, id)
                        .map_err(ToolError::Execution)?;
                    serde_json::to_string_pretty(&handoff)
                        .map_err(|e| ToolError::Execution(e.to_string()))
                }
                "cancel" => {
                    let id = args.get("id").and_then(Value::as_str);
                    let handoff = store
                        .cancel_handoff(project_id, id)
                        .map_err(ToolError::Execution)?;
                    serde_json::to_string_pretty(&handoff)
                        .map_err(|e| ToolError::Execution(e.to_string()))
                }
                "list" => {
                    let handoffs = store
                        .list_handoffs(project_id, false)
                        .map_err(ToolError::Execution)?;
                    serde_json::to_string_pretty(&json!({
                        "project_id": project_id,
                        "count": handoffs.len(),
                        "handoffs": handoffs
                    }))
                    .map_err(|e| ToolError::Execution(e.to_string()))
                }
                other => Err(ToolError::Execution(format!(
                    "invalid handoff action '{other}'; expected 'create', 'accept', 'list', or 'cancel'"
                ))),
            }
        }
        other => Err(ToolError::UnknownTool(other.to_owned())),
    }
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
        {
            "name": "memory_brief",
            "description": "Load the compiled session briefing for the active project: pending handoffs, project rules, global rules, and the project page index.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max_chars": {
                        "type": "integer",
                        "description": "Optional character budget (clamped to 1500..=20000, default 6000)."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "memory_search",
            "description": "Search curated memory pages using hybrid FTS5 BM25, tag/entity matching, and 1-hop link expansion.",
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
                        "description": "Search scope (default: 'all' = active project + global)."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum number of hits to return (default: 10, max: 50)."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }
        },
        {
            "name": "memory_read",
            "description": "Read the full Markdown content of a memory page by canonical reference (e.g. 'project:decisions/mcp-stdio.md' or 'global:patterns/sqlite-wal.md').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ref": {
                        "type": "string",
                        "description": "Canonical or relative page reference."
                    }
                },
                "required": ["ref"],
                "additionalProperties": false
            }
        },
        {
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
                    }
                },
                "required": ["kind", "slug", "title", "summary", "body"],
                "additionalProperties": false
            }
        },
        {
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
                    }
                },
                "required": ["action"],
                "additionalProperties": false
            }
        }
    ])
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
