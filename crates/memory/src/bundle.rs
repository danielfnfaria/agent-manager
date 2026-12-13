//! Agent integration helpers: routing instructions, Claude Code MCP config,
//! OpenCode config merger, and isolated per-project Antigravity plugin bundles.

use crate::project::resolve_project_id;
use crate::vault::atomic_write;
use serde_json::{Map, Value, json};
use std::io;
use std::path::{Path, PathBuf};

/// Concise English routing instructions injected into agent sessions.
pub const MEMORY_ROUTING_INSTRUCTIONS: &str = "\
# Agent Memory Workflow (MANDATORY)

This session has the `agent-memory` MCP server attached exposing 5 tools: `memory_brief`, `memory_search`, `memory_read`, `memory_write`, `memory_handoff`.
Invoke them directly when exposed as first-class tools, or — when lazy-loaded (e.g. Antigravity) — via `call_mcp_tool` with `ServerName: \"agent-memory\"`, `ToolName: \"<tool>\"`, `Arguments: {...}` (do not skip just because they are listed under lazy MCP tools).

- **MANDATORY FIRST STEP (every session, first turn)**: Before running shell commands, searching the codebase, or answering any question, call `memory_brief` (`Arguments: {}`) once to load active rules, the project page index, and any pending handoffs. You may run it in parallel with initial read-only inspection, but never skip it on turn 1.
- Before exploring prior decisions, gotchas, architecture notes, or recurring patterns, call `memory_search` first; then call `memory_read` only on relevant hits.
- When saving durable knowledge with `memory_write`, default to `scope: \"project\"`.
- Always run `memory_search` before `memory_write` and update an existing page instead of creating duplicates.
- Ask for explicit user confirmation before writing `scope: \"global\"` with `kind: \"rule\"`.
- Keep pages curated, concise, and linked (`[[rel/path]]`) rather than dumping raw transcripts.
- When pausing work or switching agents, record state with `memory_handoff` (`action: \"create\"`); once picked up, close it with `action: \"accept\"`.
";

/// Builds the MCP server CLI arguments shared across agent integrations.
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

    serde_json::to_string(&Value::Object(root)).unwrap_or_else(|_| "{}".to_owned())
}

/// Materializes an isolated per-project Antigravity bundle atomically at
/// `<bundle_dir>/<project_id>/.agents/mcp_config.json` (workspace-level so the
/// MCP server registers cleanly as `agent-memory` without plugin prefix doubling)
/// alongside `<bundle_dir>/<project_id>/.agents/plugins/agent-memory/{plugin.json, rules/AGENTS.md}`.
///
/// Using `<project_id>` as a subdirectory ensures parallel Antigravity sessions
/// working in different repositories never overwrite each other's bundle.
///
/// Returns the per-project bundle root (`<bundle_dir>/<project_id>`).
pub fn materialize_agy_bundle(
    bundle_dir: &Path,
    bin_path: &Path,
    project_dir: &Path,
    vault_dir: Option<&Path>,
) -> io::Result<PathBuf> {
    let project_id = resolve_project_id(project_dir);
    let project_bundle_root = bundle_dir.join(&project_id);
    let agents_dir = project_bundle_root.join(".agents");
    let plugin_dir = agents_dir.join("plugins").join("agent-memory");

    let plugin_json = serde_json::to_string_pretty(&json!({
        "name": "agent-memory"
    }))
    .unwrap_or_else(|_| "{\n  \"name\": \"agent-memory\"\n}".to_owned())
        + "\n";

    let mcp_config = serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "agent-memory": {
                "command": bin_path.to_string_lossy(),
                "args": mcp_args(project_dir, vault_dir, "agy"),
            }
        }
    }))
    .unwrap_or_else(|_| "{}\n".to_owned())
        + "\n";

    atomic_write(&agents_dir.join("mcp_config.json"), mcp_config.as_bytes())?;
    atomic_write(&plugin_dir.join("plugin.json"), plugin_json.as_bytes())?;
    atomic_write(
        &plugin_dir.join("rules").join("AGENTS.md"),
        MEMORY_ROUTING_INSTRUCTIONS.as_bytes(),
    )?;
    // Clean up legacy plugin-scoped mcp_config.json from earlier installs so `agy`
    // does not register a duplicate `agent-memory_agent-memory` server alongside `agent-memory`.
    let legacy_plugin_mcp = plugin_dir.join("mcp_config.json");
    if let Err(e) = std::fs::remove_file(&legacy_plugin_mcp) {
        if e.kind() != io::ErrorKind::NotFound {
            return Err(e);
        }
    }

    Ok(project_bundle_root)
}
