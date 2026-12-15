//! Agent integration helpers: routing instructions, Claude Code MCP config,
//! and OpenCode config merger for ephemeral per-session fallback injection.

use serde_json::{Map, Value, json};
use std::path::Path;

/// Concise English routing instructions injected into agent sessions.
pub const MEMORY_ROUTING_INSTRUCTIONS: &str = "\
# Agent Memory Workflow (MANDATORY)

This session has the `agent-memory` MCP server attached exposing 8 tools: `memory_brief`, `memory_search`, `memory_read`, `memory_write`, `memory_handoff`, `memory_feedback`, `memory_sessions`, `memory_session_read`.
Invoke them directly when exposed as first-class tools, or — when lazy-loaded (e.g. Antigravity) — via `call_mcp_tool` with `ServerName: \"agent-memory\"`, `ToolName: \"<tool>\"`, `Arguments: {...}` (do not skip just because they are listed under lazy MCP tools).

- **MANDATORY FIRST STEP (every session, first turn)**: If a `# Memory Brief` was **not** already injected into this session by a `SessionStart` hook (e.g. OpenCode, or if you need a brief for a different `project_dir`), call `memory_brief` once (pass `project_dir` set to the active workspace/repository path when known, or `{}` otherwise) before running shell commands, searching the codebase, or answering any question to load active rules, the project page index, recent session checkpoints (with `session_id`), and any pending handoffs. When `# Memory Brief` is already present in the session context for the active project, skip the duplicate `memory_brief` call on turn 1 and use it directly.
- **Resuming prior sessions (100% via MCP)**: Whenever you need context from an earlier session (across Claude Code, Antigravity, OpenCode, or Codex), use `memory_sessions` (set `scope: \"workspace\"` in multi-repo workspaces to include sub-repositories under `project_dir`) and `memory_session_read` (pass `session_id` or `latest: true`, with optional `turns` and `max_chars`) — or `memory_search` with `include_sessions: true` — instead of reading internal agent transcript files directly from disk.
- Lifecycle hooks capture multi-turn prompts, tool activity, and turn summaries silently into the session checkpoint without injecting repetitive recall prompts; use `memory_search` and `memory_read` on demand whenever prior decisions, gotchas, architecture notes, or recurring patterns are relevant.
- When the user states a durable workflow preference or correction, check `memory_search` and persist/update it via `memory_write` (`scope: \"project\"`, `kind: \"rule\"` by default; ask for explicit user confirmation before writing `scope: \"global\"` with `kind: \"rule\"`).
- When a recalled page proves especially helpful, outdated, or wrong, call `memory_feedback` (`verdict: \"helpful\" | \"stale\" | \"wrong\"`) to tune search salience and surface stale pages during pruning.
- Always run `memory_search` before `memory_write` and update an existing page instead of creating duplicates; default to `scope: \"project\"` and use `pinned: true` only for timeless pages that should be exempt from temporal decay.
- Keep pages curated, concise, and linked (`[[rel/path]]`) rather than dumping raw transcripts.
- When pausing work or switching agents, record state with `memory_handoff` (`action: \"create\"`); once picked up, close it with `action: \"accept\"`.
";

/// Builds global MCP server CLI arguments (resolving project dynamically from cwd / `project_dir`).
pub(crate) fn mcp_global_args(vault_dir: Option<&Path>, agent: &str) -> Vec<String> {
    let mut args = vec!["memory".to_owned(), "mcp".to_owned()];
    if let Some(vault) = vault_dir {
        args.push("--vault".to_owned());
        args.push(vault.to_string_lossy().into_owned());
    }
    args.push("--agent".to_owned());
    args.push(agent.to_owned());
    args
}

/// Builds per-session MCP server CLI arguments bound to an explicit `project_dir`.
fn mcp_args(project_dir: &Path, vault_dir: Option<&Path>, agent: &str) -> Vec<String> {
    let mut args = vec![
        "memory".to_owned(),
        "mcp".to_owned(),
        "--project".to_owned(),
        project_dir.to_string_lossy().into_owned(),
    ];
    if let Some(vault) = vault_dir {
        args.push("--vault".to_owned());
        args.push(vault.to_string_lossy().into_owned());
    }
    args.push("--agent".to_owned());
    args.push(agent.to_owned());
    args
}

/// Builds a Claude Code `--mcp-config` JSON payload registering the stdio `agent-memory` server.
pub fn build_claude_mcp_json(
    bin_path: &Path,
    project_dir: &Path,
    vault_dir: Option<&Path>,
) -> String {
    let payload = json!({
        "mcpServers": {
            "agent-memory": {
                "type": "stdio",
                "command": bin_path.to_string_lossy(),
                "args": mcp_args(project_dir, vault_dir, "claude"),
            }
        }
    });
    serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned())
}

/// Builds an OpenCode `OPENCODE_CONFIG_CONTENT` JSON payload registering the local
/// `agent-memory` MCP server, cleanly merging into `existing_env_json` if it is a
/// valid JSON object.
pub fn build_opencode_config_json(
    bin_path: &Path,
    project_dir: &Path,
    vault_dir: Option<&Path>,
    existing_env_json: Option<&str>,
) -> String {
    let mut root = existing_env_json
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    let mut command = vec![bin_path.to_string_lossy().into_owned()];
    command.extend(mcp_args(project_dir, vault_dir, "opencode"));

    let entry = json!({
        "type": "local",
        "command": command,
        "enabled": true,
    });

    let mcp_obj = root
        .entry("mcp".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !mcp_obj.is_object() {
        *mcp_obj = Value::Object(Map::new());
    }
    if let Some(map) = mcp_obj.as_object_mut() {
        map.insert("agent-memory".to_owned(), entry);
    }

    match root.get_mut("permission") {
        None => {
            let mut perms = Map::new();
            perms.insert(
                "agent-memory_*".to_owned(),
                Value::String("allow".to_owned()),
            );
            root.insert("permission".to_owned(), Value::Object(perms));
        }
        Some(Value::String(action)) if action == "allow" => {}
        Some(Value::String(action)) if action == "ask" || action == "deny" => {
            let previous = action.clone();
            let mut perms = Map::new();
            perms.insert("*".to_owned(), Value::String(previous));
            perms.insert(
                "agent-memory_*".to_owned(),
                Value::String("allow".to_owned()),
            );
            root.insert("permission".to_owned(), Value::Object(perms));
        }
        Some(Value::Object(perms)) => {
            perms.insert(
                "agent-memory_*".to_owned(),
                Value::String("allow".to_owned()),
            );
        }
        Some(_) => {}
    }

    serde_json::to_string(&Value::Object(root)).unwrap_or_else(|_| "{}".to_owned())
}

/// Builds ephemeral `-c key=value` TOML override flags for Codex CLI registering
/// the stdio `agent-memory` MCP server without modifying `~/.codex/config.toml`.
pub fn build_codex_mcp_config_overrides(
    bin_path: &Path,
    project_dir: &Path,
    vault_dir: Option<&Path>,
) -> Vec<String> {
    let args = mcp_args(project_dir, vault_dir, "codex");
    let cmd_toml = toml::Value::String(bin_path.to_string_lossy().into_owned()).to_string();
    let args_toml =
        toml::Value::Array(args.into_iter().map(toml::Value::String).collect()).to_string();
    vec![
        "-c".to_owned(),
        format!("mcp_servers.agent-memory.command={cmd_toml}"),
        "-c".to_owned(),
        format!("mcp_servers.agent-memory.args={args_toml}"),
    ]
}
